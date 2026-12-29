use crate::authlog;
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
    let mut lines = request.split("\r\n");
    let mut first = lines.next()?.split(' ');
    if first.next()? != "GET" {
        return None;
    }
    let target = first.next()?;
    if !matches!(first.next()?, "HTTP/1.1" | "HTTP/1.0")
        || first.next().is_some()
        || !target.starts_with("/callback?")
        || target.contains('#')
    {
        return None;
    }
    let mut hosts = lines
        .take_while(|line| !line.is_empty())
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("host").then_some(value.trim())
        });
    if hosts.next() != Some("127.0.0.1:43821") || hosts.next().is_some() {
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
        if url.query_pairs().any(|(k, _)| k == "code") {
            return None;
        }
        return Some(Err(match param("error")?.as_str() {
            "access_denied" => "Вход отменён в SoundCloud.",
            "invalid_scope" => "SoundCloud отклонил запрошенные разрешения.",
            "unauthorized_client" => "SoundCloud не разрешил вход для этого приложения.",
            _ => "SoundCloud вернул ошибку на этапе авторизации.",
        }
        .into()));
    }
    Some(Ok(param("code")?))
}

// The listener is dropped as soon as one valid callback arrives. Keep only the
// accepted response open until the user profile is actually validated.
pub struct Reply(Option<std::net::TcpStream>);
impl Reply {
    pub fn success(mut self) {
        self.end("Вход в CloudWave выполнен. Закрой эту вкладку и вернись в приложение.");
    }
    pub fn spotify(mut self, ok: bool) {
        self.end(if ok {
            "Spotify подключён. Вернись в CloudWave."
        } else {
            "Не удалось подключить Spotify. Вернись в CloudWave."
        });
    }
    fn end(&mut self, message: &'static str) {
        if let Some(mut stream) = self.0.take() {
            let _ = write!(
                stream,
                "<style>#wait{{display:none}}</style><p>{message}</p></main>"
            );
        }
    }
}
impl Drop for Reply {
    fn drop(&mut self) {
        self.end("Войти не удалось. Подробности в CloudWave → Настройки → Аккаунт SoundCloud.");
    }
}
const HEADERS: &str = "Content-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'\r\nConnection: close\r\n\r\n";
const PAGE: &str = "<!doctype html><meta charset=utf-8><title>CloudWave</title><style>body{background:#121212;color:white;font:18px system-ui}main{max-width:34em;margin:15vh auto;padding:2rem}b{color:#ff6722}</style><main><b>CloudWave</b>";

impl Login {
    pub fn start(id: &str) -> Result<Self, String> {
        Self::listen(id, "127.0.0.1:43821")
    }
    fn listen(id: &str, endpoint: &str) -> Result<Self, String> {
        Self::authorize(id, endpoint, "https://secure.soundcloud.com/authorize")
    }

    pub fn spotify(id: &str, upload: bool) -> Result<Self, String> {
        let mut login = Self::authorize(
            id,
            "127.0.0.1:43821",
            "https://accounts.spotify.com/authorize",
        )?;
        login.url.query_pairs_mut().append_pair(
            "scope",
            if upload {
                "playlist-modify-private"
            } else {
                "playlist-read-private playlist-read-collaborative"
            },
        );
        Ok(login)
    }

    fn authorize(id: &str, endpoint: &str, provider: &str) -> Result<Self, String> {
        authlog::begin();
        let listener = TcpListener::bind(endpoint).map_err(|e| {
            let reason = if e.kind() == std::io::ErrorKind::AddrInUse {
                "Порт 43821 занят. Закрой другое окно входа и повтори."
            } else {
                "Не удалось открыть локальный порт 43821."
            };
            authlog::failure("Запуск callback", reason);
            reason
        })?;
        listener
            .set_nonblocking(true)
            .map_err(|_| "Не удалось открыть локальный порт.")?;
        let state = random()?;
        let verifier = random()?;
        let url = Url::parse_with_params(
            provider,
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
        authlog::callback(true);
        Ok(Self {
            listener,
            state,
            verifier,
            url,
            cancel: Arc::default(),
        })
    }
    pub fn wait(self) -> Result<(String, String, Reply), String> {
        let result = self.until(Instant::now() + Duration::from_secs(300));
        authlog::callback(false);
        result
    }
    fn until(self, until: Instant) -> Result<(String, String, Reply), String> {
        while Instant::now() < until && !self.cancel.load(Ordering::Acquire) {
            let (mut stream, peer) = match self.listener.accept() {
                Ok(pair) => pair,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(40));
                    continue;
                }
                Err(_) => {
                    authlog::failure("Callback", "Ошибка локального подключения");
                    return Err("Не удалось принять callback. Повтори вход.".into());
                }
            };
            if !peer.ip().is_loopback() {
                continue;
            }
            // Winsock can inherit the listener's nonblocking mode. Only accept()
            // should poll: a partial browser request must wait for its headers.
            if stream.set_nonblocking(false).is_err()
                || stream
                    .set_read_timeout(Some(Duration::from_millis(350)))
                    .is_err()
                || stream
                    .set_write_timeout(Some(Duration::from_secs(1)))
                    .is_err()
            {
                authlog::failure("Callback", "Не удалось настроить локальное подключение");
                continue;
            }
            let mut data = [0u8; 16384];
            let mut len = 0;
            let deadline = Instant::now() + Duration::from_secs(2);
            while len < data.len()
                && Instant::now() < deadline
                && !self.cancel.load(Ordering::Acquire)
            {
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
            if self.cancel.load(Ordering::Acquire) || Instant::now() >= until {
                let _ = write!(
                    stream,
                    "HTTP/1.1 400 Bad Request\r\n{HEADERS}{PAGE}<p>Вход отменён или время истекло.</p>"
                );
                break;
            }
            if len == 0 {
                continue;
            }
            let req = std::str::from_utf8(&data[..len])
                .ok()
                .and_then(|v| v.split_once("\r\n\r\n").map(|(h, _)| h));
            let Some(result) = req.and_then(|s| parse(s, &self.state)) else {
                if req.is_some_and(|s| s.starts_with("GET /callback?")) {
                    authlog::failure("Проверка callback", "Некорректный state или параметры");
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 400 Bad Request\r\n{HEADERS}{PAGE}<p>Ссылка недействительна. Используй текущую ссылку из CloudWave.</p>"
                );
                continue;
            };
            authlog::mark("Callback получен, state проверен");
            let _ = write!(stream, "HTTP/1.1 200 OK\r\n{HEADERS}{PAGE}");
            match result {
                Ok(code) => {
                    let _ = write!(
                        stream,
                        "<p id=wait>Авторизация обрабатывается…</p>{:1024}",
                        ""
                    );
                    let _ = stream.flush();
                    return Ok((code, self.verifier, Reply(Some(stream))));
                }
                Err(reason) => {
                    let reason = if self.url.host_str() == Some("accounts.spotify.com") {
                        "Вход в Spotify отменён или отклонён.".to_string()
                    } else {
                        reason
                    };
                    authlog::failure(
                        "Ответ провайдера",
                        if reason.contains("отменён") {
                            "Отмена"
                        } else {
                            "Доступ отклонён"
                        },
                    );
                    let _ = write!(stream, "<p>{reason}</p></main>");
                    return Err(reason);
                }
            }
        }
        let reason = if self.cancel.load(Ordering::Acquire) {
            "Вход отменён."
        } else {
            "Время ожидания входа истекло. Попробуй снова."
        };
        authlog::failure("Ожидание callback", reason);
        Err(reason.into())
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
        let wait = std::thread::spawn(move || {
            let (code, verifier, reply) = login.wait().unwrap();
            reply.success();
            (code, verifier)
        });
        for (state, status) in [("wrong", "400"), ("match", "200")] {
            let mut socket = std::net::TcpStream::connect(addr).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            // A browser may deliver the request line and headers separately.
            write!(
                socket,
                "GET /callback?code=example&state={state} HTTP/1.1\r\n"
            )
            .unwrap();
            std::thread::sleep(Duration::from_millis(100));
            socket.write_all(b"Host: 127.0.0.1:43821\r\n\r\n").unwrap();
            let mut response = String::new();
            socket.read_to_string(&mut response).unwrap();
            assert!(response.starts_with(&format!("HTTP/1.1 {status}")));
            assert!(!response.contains("example"));
            assert_eq!(response.contains("выполнен"), state == "match");
        }
        assert_eq!(wait.join().unwrap(), ("example".into(), "verifier".into()));
    }
    #[test]
    fn cancellation_timeout_and_busy_port_release_listener() {
        let login = Login::listen("demo", "127.0.0.1:0").unwrap();
        let addr = login.listener.local_addr().unwrap();
        assert!(
            Login::listen("demo", &addr.to_string())
                .err()
                .unwrap()
                .contains("занят")
        );
        login.cancel.store(true, Ordering::Release);
        assert!(login.wait().err().unwrap().contains("отменён"));
        let login = Login::listen("demo", &addr.to_string()).unwrap();
        assert!(
            login
                .until(Instant::now())
                .err()
                .unwrap()
                .contains("истекло")
        );
        assert!(TcpListener::bind(addr).is_ok());
    }
    #[test]
    fn only_a_valid_profile_can_complete_the_browser_page() {
        let login = Login::listen("demo", "127.0.0.1:0").unwrap();
        let addr = login.listener.local_addr().unwrap();
        let mut browser = std::net::TcpStream::connect(addr).unwrap();
        browser
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        write!(
            browser,
            "GET /callback?code=private&state={} HTTP/1.1\r\nHost: 127.0.0.1:43821\r\n\r\n",
            login.state
        )
        .unwrap();
        let (_, _, pending) = login.wait().unwrap();
        assert!(std::net::TcpStream::connect(addr).is_err());
        drop(pending);
        let mut body = String::new();
        browser.read_to_string(&mut body).unwrap();
        assert!(body.contains("обрабатывается") && body.contains("Войти не удалось"));
        assert!(!body.contains("выполнен") && !body.contains("private"));
    }

    #[test]
    fn different_users_never_share_their_state_or_pkce_pair() {
        let one = Login::listen("demo", "127.0.0.1:0").unwrap();
        let two = Login::listen("demo", "127.0.0.1:0").unwrap();
        assert!(one.state != two.state && one.verifier != two.verifier);
        for login in [one, two] {
            let get = |key: &str| {
                login
                    .url
                    .query_pairs()
                    .find(|(k, _)| k == key)
                    .unwrap()
                    .1
                    .into_owned()
            };
            assert_eq!(get("redirect_uri"), CALLBACK);
            assert_eq!(get("code_challenge"), challenge(&login.verifier));
            assert_eq!(get("code_challenge_method"), "S256");
            assert!(get("state") == login.state);
            assert!(!login.url.as_str().contains(&login.verifier));
            let cancel = format!(
                "GET /callback?error=access_denied&error_description=private&state={} HTTP/1.1\r\nHost: 127.0.0.1:43821\r\n\r\n",
                login.state
            );
            let error = parse(&cancel, &login.state).unwrap().unwrap_err();
            assert!(error.contains("отменён") && !error.contains("private"));
        }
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
            req.replace("code=ok", "code=a&error=access_denied"),
            req.replace("state=nonce", "state=nonce&state=nonce"),
            req.replace("Host:", "Host: evil.test\r\nHost:"),
            req.replace("callback", "wrong"),
        ] {
            assert!(parse(&bad, "nonce").is_none());
        }
    }
}
