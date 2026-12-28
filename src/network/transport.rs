//! Direct HTTPS. Competing connections only perform DNS, TCP and TLS.
//! The HTTP request, including any credentials, goes to one verified peer.
use super::{dns, permitted};
use http_body_util::Full;
use hyper::{
    Uri,
    body::{Body, Bytes, Frame, Incoming, SizeHint},
};
use hyper_util::{
    client::legacy::{
        Client,
        connect::{Connected, Connection},
    },
    rt::{TokioExecutor, TokioIo, TokioTimer},
};
use reqwest::{
    ResponseBuilderExt,
    blocking::{Request, Response},
};
use std::{
    collections::HashMap,
    future::Future,
    io::{self, ErrorKind},
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex, OnceLock},
    task::{Context, Poll},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
    time::{Sleep, sleep, timeout},
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tower_service::Service;

type Http = Client<Direct, Full<Bytes>>;

struct Peer(TlsStream<TcpStream>);

impl Connection for Peer {
    fn connected(&self) -> Connected {
        self.0.get_ref().0.connected()
    }
}

impl AsyncRead for Peer {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}
impl AsyncWrite for Peer {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

#[derive(Clone)]
struct Direct {
    ordinary: TlsConnector,
    short_records: TlsConnector,
    recent: Arc<Mutex<HashMap<String, (Mode, Instant)>>>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Standard,
    Spaced,
    SmallRecords,
}

impl Service<Uri> for Direct {
    type Response = TokioIo<Peer>;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = io::Result<Self::Response>> + Send>>;
    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn call(&mut self, uri: Uri) -> Self::Future {
        let this = self.clone();
        Box::pin(async move {
            let host = uri
                .host()
                .filter(|h| {
                    permitted(h)
                        && uri.scheme_str() == Some("https")
                        && uri.port_u16().unwrap_or(443) == 443
                })
                .ok_or(ErrorKind::InvalidInput)?;
            let peer = timeout(Duration::from_secs(8), this.connect(host)).await??;
            Ok(TokioIo::new(peer))
        })
    }
}

impl Direct {
    #[allow(deprecated)] // Same ring provider as reqwest's rustls-tls feature.
    fn new() -> Self {
        let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .expect("TLS 1.2/1.3")
        .with_root_certificates(rustls::RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        ))
        .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let standard = TlsConnector::from(Arc::new(config.clone()));
        config.max_fragment_size = Some(80);
        Self {
            ordinary: standard,
            short_records: TlsConnector::from(Arc::new(config)),
            recent: Default::default(),
        }
    }
    async fn handshake(&self, host: &str, ip: IpAddr, mode: Mode) -> io::Result<Peer> {
        let socket = dial(SocketAddr::new(ip, 443)).await?;
        socket.set_nodelay(true)?;
        let name = host
            .to_owned()
            .try_into()
            .map_err(|_| ErrorKind::InvalidInput)?;
        if mode == Mode::Standard {
            return self.ordinary.connect(name, socket).await.map(Peer);
        }
        let tls = if mode == Mode::SmallRecords {
            &self.short_records
        } else {
            &self.ordinary
        };
        // Only rustls constructs and authenticates records. Splitting the first
        // write changes TCP scheduling, never the contents of the handshake.
        let mut hello = Vec::new();
        let mut connect = tls.connect_with(name, socket, |session| {
            while session.wants_write() {
                if !matches!(session.write_tls(&mut hello), Ok(n) if n>0) {
                    break;
                }
            }
        });
        let stream = connect.get_mut().ok_or(ErrorKind::InvalidData)?;
        write_hello(stream, &hello, host).await?;
        connect.await.map(Peer)
    }

    async fn candidates(&self, host: &str, ips: &[IpAddr]) -> Option<Peer> {
        if ips.is_empty() {
            return None;
        }
        // Alternate between direct TLS, different TCP write schedules and
        // smaller TLS records. A successful handshake cancels the rest.
        let mut modes = [
            Mode::Standard,
            Mode::SmallRecords,
            Mode::Spaced,
            Mode::SmallRecords,
        ];
        // Keep only the successful scheduling mode, never URLs, DNS addresses
        // or request data. A change of network can replace it immediately.
        if let Ok(mut recent) = self.recent.lock() {
            recent.retain(|_, (_, when)| when.elapsed() < Duration::from_secs(300));
            if let Some((last, _)) = recent.get(host)
                && let Some(index) = modes.iter().position(|m| m == last)
            {
                modes.swap(0, index);
            }
        }
        let mut tasks = tokio::task::JoinSet::new();
        for (i, mode) in modes.into_iter().enumerate() {
            let tls = self.clone();
            let host = host.to_owned();
            let ip = ips[i % ips.len()];
            tasks.spawn(async move {
                if i > 0 {
                    sleep(Duration::from_millis(330 * i as u64)).await;
                }
                let peer = timeout(Duration::from_millis(2300), tls.handshake(&host, ip, mode))
                    .await
                    .ok()?
                    .ok()?;
                Some((peer, mode))
            });
        }
        while let Some(outcome) = tasks.join_next().await {
            if let Ok(Some((peer, mode))) = outcome {
                #[cfg(test)]
                eprintln!("{host} verified {mode:?}");
                if let Ok(mut recent) = self.recent.lock() {
                    if recent.len() >= 64 {
                        recent.clear();
                    }
                    recent.insert(host.to_owned(), (mode, Instant::now()));
                }
                return Some(peer);
            }
        }
        None
    }

    async fn connect(&self, host: &str) -> io::Result<Peer> {
        let system = dns::lookup(host).await;
        if let Some(peer) = self.candidates(host, &system).await {
            return Ok(peer);
        }
        let extra = dns::fallback(host).await;
        self.candidates(host, &extra)
            .await
            .ok_or(ErrorKind::NotConnected.into())
    }
}

async fn dial(addr: SocketAddr) -> io::Result<TcpStream> {
    #[cfg(all(test, target_os = "linux"))]
    if let Ok(device) = std::env::var("CLOUDWAVE_TEST_INTERFACE") {
        let sock = if addr.is_ipv4() {
            tokio::net::TcpSocket::new_v4()?
        } else {
            tokio::net::TcpSocket::new_v6()?
        };
        socket2::SockRef::from(&sock).bind_device(Some(device.as_bytes()))?;
        return sock.connect(addr).await;
    }
    TcpStream::connect(addr).await
}

async fn write_hello(
    stream: &mut (impl AsyncWrite + Unpin),
    bytes: &[u8],
    host: &str,
) -> io::Result<()> {
    // A name can span two short TLS records. In that case the midpoint
    // of the initial flight still gives us two bounded, in-order writes.
    let split = bytes
        .windows(host.len())
        .position(|v| v.eq_ignore_ascii_case(host.as_bytes()))
        .map_or(bytes.len() / 2, |pos| pos + host.len() / 2);
    let (first, rest) = bytes.split_at(split);
    stream.write_all(first).await?;
    sleep(Duration::from_millis(18)).await;
    stream.write_all(rest).await
}

// Limit time to the last byte, including streamed media. Dropping the
// consumer also drops Incoming and releases the connection.
struct TimedBody {
    body: Incoming,
    deadline: Pin<Box<Sleep>>,
}
impl Body for TimedBody {
    type Data = Bytes;
    type Error = io::Error;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        if self.deadline.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Some(Err(ErrorKind::TimedOut.into())));
        }
        Pin::new(&mut self.body)
            .poll_frame(cx)
            .map_err(io::Error::other)
    }
    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

fn prepare(request: &Request) -> io::Result<hyper::Request<Full<Bytes>>> {
    if !super::routed(request.url()) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let body = match request.body() {
        None => Bytes::new(),
        Some(b) => Bytes::copy_from_slice(b.as_bytes().ok_or(ErrorKind::InvalidInput)?),
    };
    let mut result = hyper::Request::builder()
        .method(request.method().clone())
        .uri(request.url().as_str())
        .body(Full::new(body))
        .map_err(|_| ErrorKind::InvalidInput)?;
    *result.headers_mut() = request.headers().clone();
    result
        .headers_mut()
        .entry(hyper::header::USER_AGENT)
        .or_insert(hyper::header::HeaderValue::from_static(concat!(
            "CloudWave/",
            env!("CARGO_PKG_VERSION")
        )));
    Ok(result)
}

async fn transmit(request: Request) -> io::Result<Response> {
    static POOL: OnceLock<Http> = OnceLock::new();
    let pool = POOL.get_or_init(|| {
        Client::builder(TokioExecutor::new())
            .pool_timer(TokioTimer::new())
            .pool_idle_timeout(Duration::from_secs(30))
            .pool_max_idle_per_host(6)
            .retry_canceled_requests(false)
            .build(Direct::new())
    });
    let limit = request
        .timeout()
        .copied()
        .unwrap_or(Duration::from_secs(14));
    let deadline = tokio::time::Instant::now() + limit;
    let message = prepare(&request)?;
    let response = tokio::time::timeout_at(deadline, pool.request(message))
        .await?
        .map_err(|_| ErrorKind::ConnectionAborted)?;
    let (parts, body) = response.into_parts();
    let mut result = hyper::Response::builder()
        .url(request.url().clone())
        .status(parts.status)
        .version(parts.version)
        .body(reqwest::Body::wrap(TimedBody {
            body,
            deadline: Box::pin(tokio::time::sleep_until(deadline)),
        }))
        .map_err(|_| ErrorKind::InvalidData)?;
    *result.headers_mut() = parts.headers;
    result.extensions_mut().extend(parts.extensions);
    Ok(result.into())
}

pub(super) fn execute(request: Request) -> io::Result<Response> {
    static RUNTIME: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    let rt = RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .thread_name("cloudwave-https")
                .worker_threads(2)
                .enable_all()
                .build()
                .ok()
        })
        .as_ref()
        .ok_or(ErrorKind::NotConnected)?;
    rt.block_on(transmit(request))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::Dispatch;
    use tokio::io::AsyncReadExt;

    #[test]
    fn preserves_request_and_rejects_other_destinations() {
        let c = crate::network::client().build().unwrap();
        let request = c
            .post("https://api.soundcloud.com/playlists?linked_partitioning=true")
            .header("Accept", "application/json")
            .form(&[("title", "1 + 2")])
            .build()
            .unwrap();
        let prepared = prepare(&request).unwrap();
        assert_eq!(prepared.uri().query(), Some("linked_partitioning=true"));
        assert_eq!(prepared.method(), hyper::Method::POST);
        assert_eq!(prepared.headers()["accept"], "application/json");
        assert_eq!(
            prepared.body().size_hint().exact(),
            Some(request.body().unwrap().as_bytes().unwrap().len() as u64)
        );
        for uri in [
            "https://unrelated.invalid/",
            "http://soundcloud.com/",
            "https://api.soundcloud.com:4433/me",
        ] {
            assert!(prepare(&c.get(uri).build().unwrap()).is_err());
        }
    }

    #[tokio::test]
    async fn scheduling_never_changes_tls_bytes() {
        for value in [b"head-api.soundcloud.com-tail".as_slice(), b"other"] {
            let (mut client, mut server) = tokio::io::duplex(128);
            write_hello(&mut client, value, "api.soundcloud.com")
                .await
                .unwrap();
            drop(client);
            let mut result = Vec::new();
            server.read_to_end(&mut result).await.unwrap();
            assert_eq!(result, value);
        }
    }

    #[test]
    #[ignore = "Только HEAD к корням доменов SoundCloud без авторизации или аудио"]
    fn soundcloud_connection_probe() {
        let c = crate::network::client()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let mut failed = Vec::new();
        for host in [
            "secure.soundcloud.com",
            "api.soundcloud.com",
            "i1.sndcdn.com",
            "playback.media-streaming.soundcloud.cloud",
            "soundcloud.com",
            "wave.sndcdn.com",
        ] {
            let result = c.head(format!("https://{host}/")).transmit();
            match result {
                Ok(response) => {
                    let address = response.remote_addr().expect("direct connection");
                    assert!(!address.ip().is_loopback() && address.port() == 443);
                    assert_eq!(response.url().host_str(), Some(host));
                    eprintln!("{host} direct HTTPS {}", response.status().as_u16());
                }
                Err(e) => {
                    eprintln!("{host} {:?}", e.kind());
                    failed.push(host);
                }
            }
        }
        assert!(failed.is_empty(), "{failed:?}");
    }
}
