use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Url;
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub const CALLBACK: &str = "http://127.0.0.1:43821/callback";
pub fn grant<'a>(code: &'a str, verifier: &'a str) -> [(&'static str, &'a str); 4] {
    [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", CALLBACK),
    ]
}

pub struct Login {
    listener: TcpListener,
    state: String,
    verifier: String,
    pub url: Url,
    pub cancel: Arc<AtomicBool>,
}

fn random() -> Result<String, String> {
    let mut bytes = [0; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "Не удалось начать защищённый вход.")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()))
}
fn parse(request: &str, state: &str) -> Option<Result<String, String>> {
    let mut lines = request.lines();
    let target = lines
        .next()?
        .strip_prefix("GET ")?
        .split_whitespace()
        .next()?;
    if !target.starts_with("/callback?")
        || !lines.any(|l| l.eq_ignore_ascii_case("Host: 127.0.0.1:43821"))
    {
        return None;
    }
    let url = Url::parse(CALLBACK).ok()?.join(target).ok()?;
    let param = |name: &str| {
        let mut p = url.query_pairs().filter(|(k, _)| k == name);
        let value = p.next()?.1.into_owned();
        (p.next().is_none() && !value.is_empty()).then_some(value)
    };
    if param("state")?.as_str() != state {
        return None;
    }
    if url.query_pairs().any(|(k, _)| k == "error") {
        return Some(Err("Вход отменён в SoundCloud.".into()));
    }
    Some(Ok(param("code")?))
}

impl Login {
    pub fn start(id: &str) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:43821")
            .map_err(|_| "Порт 43821 занят. Закрой другое окно входа и повтори.")?;
        listener
            .set_nonblocking(true)
            .map_err(|_| "Не удалось открыть локальный порт.")?;
        let state = random()?;
        let verifier = random()?;
        let url = Url::parse_with_params(
            "https://secure.soundcloud.com/authorize",
            [
                ("client_id", id),
                ("redirect_uri", CALLBACK),
                ("response_type", "code"),
                ("code_challenge", &challenge(&verifier)),
                ("code_challenge_method", "S256"),
                ("state", &state),
            ],
        )
        .map_err(|_| "Ошибка адреса SoundCloud.")?;
        Ok(Self {
            listener,
            state,
            verifier,
            url,
            cancel: Arc::default(),
        })
    }
    pub fn wait(self) -> Result<(String, String), String> {
        let until = Instant::now() + Duration::from_secs(300);
        while Instant::now() < until && !self.cancel.load(Ordering::Relaxed) {
            let Ok((mut stream, _)) = self.listener.accept() else {
                std::thread::sleep(Duration::from_millis(75));
                continue;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut data = [0u8; 16384];
            let mut len = 0;
            while len < data.len() {
                let Ok(n) = stream.read(&mut data[len..]) else {
                    break;
                };
                if n == 0 {
                    break;
                }
                len += n;
                if data[..len].windows(4).any(|s| s == b"\r\n\r\n") {
                    break;
                }
            }
            let parsed = std::str::from_utf8(&data[..len])
                .ok()
                .and_then(|s| parse(s, &self.state));
            let (status, body) = if parsed.is_some() {
                (
                    "200 OK",
                    "Вернись в CloudWave. Результат входа появится в приложении.",
                )
            } else {
                (
                    "400 Bad Request",
                    "Начни вход из CloudWave. Эту вкладку можно закрыть.",
                )
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}"
            );
            if let Some(result) = parsed {
                return Ok((result?, self.verifier));
            }
        }
        Err("Время ожидания истекло или вход отменён. Попробуй снова.".into())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loopback_accepts_only_matching_callback() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let login = Login {
            listener,
            state: "match".into(),
            verifier: "verifier".into(),
            url: Url::parse(CALLBACK).unwrap(),
            cancel: Arc::default(),
        };
        let wait = std::thread::spawn(move || login.wait());
        for (state, status) in [("wrong", "400"), ("match", "200")] {
            let mut socket = std::net::TcpStream::connect(addr).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            write!(
                socket,
                "GET /callback?code=example&state={state} HTTP/1.1\r\nHost: 127.0.0.1:43821\r\n\r\n"
            )
            .unwrap();
            let mut response = String::new();
            socket.read_to_string(&mut response).unwrap();
            assert!(response.starts_with(&format!("HTTP/1.1 {status}")));
            assert!(!response.contains("example"));
        }
        assert_eq!(
            wait.join().unwrap().unwrap(),
            ("example".into(), "verifier".into())
        );
    }
    #[test]
    fn pkce_and_callback() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let req = "GET /callback?code=ok&state=nonce HTTP/1.1\r\nHost: 127.0.0.1:43821\r\n\r\n";
        assert_eq!(parse(req, "nonce"), Some(Ok("ok".into())));
        assert!(parse(req, "other").is_none());
        for bad in [
            req.replace("127.0.0.1", "example.org"),
            req.replace("code=ok", "code=a&code=b"),
            req.replace("callback", "wrong"),
        ] {
            assert!(parse(&bad, "nonce").is_none());
        }
    }
}
