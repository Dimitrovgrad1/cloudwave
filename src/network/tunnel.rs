//! A loopback-only transport for SoundCloud HTTPS. The browser, reqwest and
//! libmpv keep end-to-end TLS. Only the initial public handshake can be retried.
use super::{DOMAINS, dns, permitted};
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::{sleep, timeout};

pub(super) fn start() -> io::Result<String> {
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let addr = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let listener = {
        let _entered = rt.enter();
        TcpListener::from_std(listener)?
    };
    std::thread::Builder::new()
        .name("cloudwave-net".into())
        .spawn(move || {
            rt.block_on(async move {
                let permits = Arc::new(Semaphore::new(64));
                loop {
                    let Ok((client, peer)) = listener.accept().await else {
                        sleep(Duration::from_millis(100)).await;
                        continue;
                    };
                    if !peer.ip().is_loopback() {
                        continue;
                    }
                    let Ok(permit) = permits.clone().try_acquire_owned() else {
                        continue;
                    };
                    tokio::spawn(async move {
                        let _permit = permit;
                        if let Err(_error) = serve(client).await {
                            #[cfg(test)]
                            eprintln!("connection error: {_error:?}");
                        }
                    });
                }
            });
        })?;
    Ok(format!("http://{addr}"))
}

fn authority(line: &str) -> Option<String> {
    let mut fields = line.split(' ');
    if fields.next()? != "CONNECT" {
        return None;
    }
    let host = fields.next()?.strip_suffix(":443")?.to_ascii_lowercase();
    (matches!(fields.next()?, "HTTP/1.1" | "HTTP/1.0")
        && fields.next().is_none()
        && permitted(&host))
    .then_some(host)
}

// One dedicated browser profile may fetch this file. No system-wide changes.
fn pac(addr: std::net::SocketAddr) -> String {
    let rules = DOMAINS
        .map(|d| format!(r#"(host === "{d}" || dnsDomainIs(host, ".{d}"))"#))
        .join(" || ");
    let body = format!(
        r#"function FindProxyForURL(url,host){{
        host=host.toLowerCase();
        if(url.indexOf("https:") === 0 && ({rules}))return "PROXY {addr}";
        return "DIRECT";
    }}"#
    );
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

async fn serve(mut client: TcpStream) -> io::Result<()> {
    let Some((host, hello)) = timeout(Duration::from_secs(5), accept(&mut client)).await?? else {
        return Ok(());
    };
    let (mut upstream, first) =
        timeout(Duration::from_millis(7350), connect(&host, &hello)).await??;
    client.write_all(&first).await?;
    copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}

async fn accept(client: &mut TcpStream) -> io::Result<Option<(String, Hello)>> {
    let mut header = Vec::with_capacity(512);
    // Do not over-read pipelined TLS bytes.
    loop {
        if header.len() >= 8192 {
            return Err(ErrorKind::InvalidData.into());
        }
        header.push(client.read_u8().await?);
        if header.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let line = std::str::from_utf8(&header)
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default();
    if matches!(
        line,
        "GET /cloudwave.pac HTTP/1.1" | "GET /cloudwave.pac HTTP/1.0"
    ) {
        client
            .write_all(pac(client.local_addr()?).as_bytes())
            .await?;
        return Ok(None);
    }
    let Some(host) = authority(line) else {
        client
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await?;
        return Ok(None);
    };
    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;
    let hello = read_hello(client, &host).await?;
    Ok(Some((host, hello)))
}

struct Hello {
    bytes: Vec<u8>,
    split: usize,
}

async fn read_hello(client: &mut TcpStream, host: &str) -> io::Result<Hello> {
    let invalid = || io::Error::from(ErrorKind::InvalidData);
    let mut parser = rustls::server::Acceptor::default();
    let mut bytes = Vec::new();
    let mut size = 0;
    for _ in 0..8 {
        let mut header = [0; 5];
        client.read_exact(&mut header).await?;
        let n = u16::from_be_bytes([header[3], header[4]]) as usize;
        if header[0] != 22 || header[1] != 3 || !(1..=16384).contains(&n) || size + n > 32768 {
            return Err(invalid());
        }
        let start = bytes.len();
        bytes.extend_from_slice(&header);
        bytes.resize(start + 5 + n, 0);
        client.read_exact(&mut bytes[start + 5..]).await?;
        size += n;
        let mut input = &bytes[start..];
        while !input.is_empty() {
            if parser.read_tls(&mut input)? == 0 {
                return Err(invalid());
            }
        }
        let Some(accepted) = parser.accept().map_err(|_| invalid())? else {
            continue;
        };
        let hello = accepted.client_hello();
        let name = hello
            .server_name()
            .filter(|n| n.eq_ignore_ascii_case(host))
            .ok_or_else(invalid)?;
        // Do not forward extra messages, early data or an unrelated TLS virtual host.
        if bytes[5] != 1
            || bytes[6] != 0
            || usize::from(u16::from_be_bytes([bytes[7], bytes[8]])) + 4 != size
        {
            return Err(invalid());
        }
        let split = bytes
            .windows(name.len())
            .position(|v| v.eq_ignore_ascii_case(name.as_bytes()))
            .map(|pos| pos + name.len() / 2)
            .unwrap_or(bytes.len() / 2);
        return Ok(Hello { bytes, split });
    }
    Err(invalid())
}

// TCP writes can be separated without changing a single byte of TLS.
// Try another path only before the server handshake starts. No request,
// cookie, OAuth code or other application data is ever buffered/replayed.
async fn handshake(
    mut socket: TcpStream,
    hello: &Hello,
    spaced: bool,
) -> io::Result<(TcpStream, [u8; 5])> {
    socket.set_nodelay(true)?;
    if spaced {
        socket.write_all(&hello.bytes[..hello.split]).await?;
        sleep(Duration::from_millis(18)).await;
        socket.write_all(&hello.bytes[hello.split..]).await?;
    } else {
        socket.write_all(&hello.bytes).await?;
    }
    let mut first = [0; 5];
    socket.read_exact(&mut first).await?;
    if first[0] != 22 || first[1] != 3 {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok((socket, first))
}

async fn try_addresses(
    ips: &[IpAddr],
    hello: &Hello,
    spaced: bool,
) -> Option<(TcpStream, [u8; 5])> {
    if ips.is_empty() {
        return None;
    }
    let mut attempts = tokio::task::JoinSet::new();
    for (i, &ip) in ips.iter().take(4).enumerate() {
        attempts.spawn(async move {
            sleep(Duration::from_millis(180 * i as u64)).await;
            TcpStream::connect((ip, 443)).await
        });
    }
    while let Some(attempt) = attempts.join_next().await {
        if let Ok(Ok(socket)) = attempt {
            if let Ok(Ok(pair)) = timeout(
                Duration::from_millis(1150),
                handshake(socket, hello, spaced),
            )
            .await
            {
                return Some(pair);
            }
        }
    }
    None
}

async fn connect(host: &str, hello: &Hello) -> io::Result<(TcpStream, [u8; 5])> {
    let ips = dns::lookup(host).await;
    #[cfg(test)]
    eprintln!("{host}: {} system addresses", ips.len());
    let attempt = |spaced| {
        timeout(
            Duration::from_millis(1800),
            try_addresses(&ips, hello, spaced),
        )
    };
    if let Ok(Some(ok)) = attempt(true).await {
        return Ok(ok);
    }
    // Resolver trouble and transport trouble look similar to a TLS client.
    // Race a normal connection against a lookup independent of the OS cache.
    let mut direct = Box::pin(attempt(false));
    let mut other = Box::pin(async {
        let extra = dns::fallback(host).await;
        #[cfg(test)]
        eprintln!("{host}: {} fallback addresses", extra.len());
        if let Ok(Some(pair)) = timeout(
            Duration::from_millis(1700),
            try_addresses(&extra, hello, true),
        )
        .await
        {
            return Some(pair);
        }
        try_addresses(&extra, hello, false).await
    });
    let outcome = tokio::select! {
        result=&mut direct=> match result {Ok(Some(ok))=>Some(ok),_=>other.await},
        result=&mut other=>match result {Some(ok)=>Some(ok),_=>direct.await.ok().flatten()},
    };
    outcome.ok_or_else(|| ErrorKind::NotConnected.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    // Only generate a local parser fixture, using the provider already linked
    // by reqwest. No remote peer or certificate is involved in this unit test.
    #[allow(deprecated)]
    fn hello(host: &'static str) -> Vec<u8> {
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
        let mut client =
            rustls::ClientConnection::new(Arc::new(config), host.try_into().unwrap()).unwrap();
        let mut bytes = Vec::new();
        client.write_tls(&mut bytes).unwrap();
        bytes
    }

    async fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let first = TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
        (first, l.accept().await.unwrap().0)
    }

    #[tokio::test]
    async fn route_checks_authority_and_sni_and_keeps_application_bytes() {
        for name in [
            "localhost",
            "soundcloud.com.evil.example",
            "evil-soundcloud.com",
            "client@api.soundcloud.com",
            "foo..soundcloud.com",
            "127.0.0.1",
            "api.soundcloud.com:80",
        ] {
            assert!(authority(&format!("CONNECT {name}:443 HTTP/1.1")).is_none());
        }
        let bytes = hello("api.soundcloud.com");
        let (mut client, mut local) = pair().await;
        client
            .write_all(
                b"CONNECT api.soundcloud.com:443 HTTP/1.1\r\nHost: api.soundcloud.com:443\r\n\r\n",
            )
            .await
            .unwrap();
        client.write_all(&bytes).await.unwrap();
        client.write_all(b"next").await.unwrap();
        let (_, got) = accept(&mut local).await.unwrap().unwrap();
        assert_eq!(got.bytes, bytes);
        let mut rest = [0; 4];
        local.read_exact(&mut rest).await.unwrap();
        assert_eq!(&rest, b"next");
        let (mut client, mut local) = pair().await;
        client.write_all(&bytes).await.unwrap();
        assert!(
            read_hello(&mut local, "secure.soundcloud.com")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn ordinary_and_spaced_writes_keep_tls_bytes_intact() {
        for spaced in [true, false] {
            let bytes = hello("i1.sndcdn.com");
            let (mut local, mut remote) = pair().await;
            local.write_all(&bytes).await.unwrap();
            let hello = read_hello(&mut remote, "i1.sndcdn.com").await.unwrap();
            let upstream = tokio::spawn(async move {
                let mut got = vec![0; bytes.len()];
                remote.read_exact(&mut got).await.unwrap();
                assert_eq!(got, bytes);
                remote.write_all(&[22, 3, 3, 0, 1]).await.unwrap();
            });
            assert_eq!(
                handshake(local, &hello, spaced).await.unwrap().1,
                [22, 3, 3, 0, 1]
            );
            upstream.await.unwrap();
        }
    }

    #[tokio::test]
    async fn pac_is_local_and_no_open_forwarding() {
        let (mut client, local) = pair().await;
        let addr = local.local_addr().unwrap();
        tokio::spawn(serve(local));
        client
            .write_all(b"GET /cloudwave.pac HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let mut result = String::new();
        client.read_to_string(&mut result).await.unwrap();
        assert!(result.contains(&format!("PROXY {addr}")));
        assert!(result.contains("DIRECT") && result.contains("sndcdn.com"));
        let (mut client, local) = pair().await;
        tokio::spawn(serve(local));
        client
            .write_all(b"CONNECT unrelated.example:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let mut result = String::new();
        client.read_to_string(&mut result).await.unwrap();
        assert!(result.starts_with("HTTP/1.1 403"));
    }

    #[test]
    #[ignore = "Только HEAD к корням доменов SoundCloud без авторизации или аудио"]
    fn soundcloud_connection_probe() {
        let endpoint = start().unwrap();
        let client = super::super::through(&endpoint)
            .timeout(Duration::from_secs(9))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        for host in [
            "api.soundcloud.com",
            "secure.soundcloud.com",
            "i1.sndcdn.com",
            "playback.media-streaming.soundcloud.cloud",
            "soundcloud.com",
        ] {
            let response = client.head(format!("https://{host}/")).send().unwrap();
            assert!(response.remote_addr().unwrap().ip().is_loopback());
            eprintln!("{host} HTTP {}", response.status().as_u16());
        }
    }
}
