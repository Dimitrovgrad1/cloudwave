//! SoundCloud traffic uses authenticated direct HTTPS. No CONNECT server or PAC.
use super::*;
use reqwest::blocking::{Client, Request, RequestBuilder, Response};
use std::io;
use std::sync::OnceLock;
use std::time::Duration;

mod dns;
mod hostlist;
mod transport;

const DOMAINS: [&str; 3] = ["soundcloud.com", "sndcdn.com", "soundcloud.cloud"];

fn permitted(host: &str) -> bool {
    dns::valid_name(host)
        && DOMAINS
            .iter()
            .any(|d| host == *d || host.strip_suffix(d).is_some_and(|s| s.ends_with('.')))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Route {
    Direct,
    System,
}

impl Route {
    fn parse(value: &str) -> Self {
        match value.trim() {
            "system" => Self::System,
            _ => Self::Direct,
        }
    }

    fn saved() -> Self {
        if cfg!(test) {
            return Self::Direct;
        }
        // Preserve the user's explicit system mode. Never load a legacy proxy URL.
        Self::parse(&std::fs::read_to_string(settings::dir().join("proxy")).unwrap_or_default())
    }
}

pub fn direct() -> bool {
    static ROUTE: OnceLock<Route> = OnceLock::new();
    *ROUTE.get_or_init(Route::saved) == Route::Direct
}

pub(crate) fn routed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.host_str().is_some_and(permitted)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

pub fn client() -> reqwest::blocking::ClientBuilder {
    let c = Client::builder();
    if direct() { c.no_proxy() } else { c }
}

fn io_error(e: reqwest::Error) -> io::Error {
    if e.is_timeout() {
        io::ErrorKind::TimedOut.into()
    } else {
        io::ErrorKind::ConnectionAborted.into()
    }
}

// Request creation stays in reqwest. Never resubmit a failed POST or
// automatically follow a redirect with the original credentials.
pub fn execute(http: &Client, request: Request) -> io::Result<Response> {
    if direct() && routed(request.url()) {
        transport::execute(request)
    } else {
        http.execute(request).map_err(io_error)
    }
}

pub trait Dispatch {
    fn transmit(self) -> io::Result<Response>;
}

impl Dispatch for RequestBuilder {
    fn transmit(self) -> io::Result<Response> {
        let (http, request) = self.build_split();
        execute(&http, request.map_err(io_error)?)
    }
}

pub const REGION: &str = "CloudFront запрещает доступ к SoundCloud из страны текущего IP. Повторный вход не снимет ограничение.";

// CloudFront also uses 403 for unrelated policy errors. Report a country
// restriction only for its explicit reply, never expose arbitrary response text.
pub fn country_blocked(response: Response) -> bool {
    use std::io::Read;
    if response.status() != reqwest::StatusCode::FORBIDDEN
        || !response
            .headers()
            .get(reqwest::header::SERVER)
            .is_some_and(|s| s.as_bytes().eq_ignore_ascii_case(b"CloudFront"))
    {
        return false;
    }
    let mut buffer = Vec::new();
    response.take(8192).read_to_end(&mut buffer).is_ok()
        && String::from_utf8_lossy(&buffer)
            .to_ascii_lowercase()
            .contains("distribution is configured to block access from your country")
}

pub(crate) fn retry_seconds(response: &Response) -> u64 {
    response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|h| h.to_str().ok()?.trim().parse::<u64>().ok())
        .unwrap_or(60)
        .clamp(1, 86400)
}

fn status(result: io::Result<Response>, api: bool) -> String {
    match result {
        Ok(response) => {
            let code = response.status().as_u16();
            if code == 429 {
                let seconds = retry_seconds(&response);
                return format!(
                    "HTTP 429 · слишком много запросов. Повтори проверку через {seconds} с."
                );
            }
            if api && code == 403 && country_blocked(response) {
                return format!("HTTP 403 · {REGION}");
            }
            if api && code == 401 {
                return "HTTP 401 · сервер запросил вход".into();
            }
            format!("HTTP {code}")
        }
        Err(e) if e.kind() == io::ErrorKind::TimedOut => "таймаут".into(),
        Err(_) => "нет связи".into(),
    }
}

// Probe /me with no credentials. The ordinary answer is a 401 challenge,
// whereas a regional denial occurs before the request reaches the API.
fn diagnose() -> String {
    let Ok(http) = client()
        .timeout(Duration::from_secs(9))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("CloudWave/", env!("CARGO_PKG_VERSION")))
        .build()
    else {
        return "Не удалось создать клиент.".into();
    };
    let targets = [
        ("API /me", "api.soundcloud.com"),
        ("Сайт", "soundcloud.com"),
        ("Вход", "secure.soundcloud.com"),
        ("Обложки", "i1.sndcdn.com"),
        ("Аудио", "playback.media-streaming.soundcloud.cloud"),
    ];
    let reports = std::thread::scope(|scope| {
        targets
            .map(|(name, host)| {
                let http = &http;
                scope.spawn(move || {
                    let api = host == "api.soundcloud.com";
                    let request = if api {
                        http.get("https://api.soundcloud.com/me")
                            .header(reqwest::header::ACCEPT, "application/json")
                    } else {
                        http.head(format!("https://{host}/"))
                    };
                    let code = status(request.timeout(Duration::from_secs(9)).transmit(), api);
                    format!("{name} · {code}")
                })
            })
            .map(|task| task.join().unwrap_or_default())
    });
    let mode = if direct() {
        "Напрямую"
    } else {
        "Как в системе"
    };
    format!(
        "{mode} · проверка без токена и воспроизведения\n{}\nКод ответа на корневой адрес не показывает доступность отдельного трека.",
        reports.join("\n")
    )
}

pub fn panel(body: &gtk::Box) {
    body.append(&label("Сеть SoundCloud", "section-title"));
    let mode = gtk::DropDown::from_strings(&["Напрямую · без прокси", "Как в системе"]);
    mode.set_selected(u32::from(Route::saved() == Route::System));
    let info = label(
        "В прямом режиме CloudWave сам выбирает соединение с SoundCloud. Если обычный DNS не отвечает или сервер недоступен, приложение может запросить IP у Cloudflare по HTTPS.",
        "subtitle",
    );
    info.set_wrap(true);
    let line = row(8);
    let save = gtk::Button::with_label("Сохранить");
    let test = gtk::Button::with_label("Проверить подключение");
    line.append(&save);
    line.append(&test);
    let result = label("", "subtitle");
    result.set_wrap(true);
    body.append(&mode);
    body.append(&info);
    body.append(&line);
    body.append(&result);
    hostlist::controls(body);
    save.connect_clicked(glib::clone!(
        #[weak]
        result,
        move |_| {
            let value = if mode.selected() == 0 {
                "direct"
            } else {
                "system"
            };
            result.set_label(
                if !settings::save(settings::dir().join("proxy"), value.as_bytes()) {
                    "Не удалось сохранить."
                } else if (mode.selected() == 0) == direct() {
                    "Сохранено."
                } else {
                    "Сохранено. Перезапусти CloudWave."
                },
            );
        }
    ));
    test.connect_clicked(glib::clone!(
        #[weak]
        result,
        move |button| {
            button.set_sensitive(false);
            result.set_label("Проверяем текущее подключение…");
            let weak = button.downgrade();
            let result = result.clone();
            glib::spawn_future_local(async move {
                let report = gio::spawn_blocking(diagnose)
                    .await
                    .unwrap_or_else(|_| "Не удалось выполнить проверку.".into());
                result.set_label(&report);
                if let Some(b) = weak.upgrade() {
                    b.set_sensitive(true)
                }
            });
        }
    ));
}

#[test]
fn no_legacy_proxy() {
    for old in [
        "",
        "auto",
        "direct",
        "http://localhost:3128",
        "http://user:pass@localhost",
    ] {
        assert_eq!(Route::parse(old), Route::Direct);
    }
    assert_eq!(Route::parse("system"), Route::System);
}

#[test]
fn only_soundcloud_https() {
    for s in [
        "https://soundcloud.com",
        "https://api.soundcloud.com/me",
        "https://i1.sndcdn.com/a",
        "https://playback.media-streaming.soundcloud.cloud",
    ] {
        assert!(routed(&Url::parse(s).unwrap()));
    }
    for s in [
        "http://api.soundcloud.com",
        "https://u@api.soundcloud.com/",
        "https://api.soundcloud.com/#anything",
        "https://notsoundcloud.com",
        "https://api.soundcloud.com.bad.org",
        "https://api.soundcloud.com:8443",
        "https://localhost:43821/callback",
        "https://127.0.0.1",
        "https://github.com",
        "https://alasca.89-125-234-128.sslip.io/token",
    ] {
        assert!(!routed(&Url::parse(s).unwrap()));
    }
}

#[test]
#[ignore = "Проверка соединения через GET /me без токена и HEAD, без аудио"]
fn soundcloud_diagnostics_probe() {
    let report = diagnose();
    eprintln!("{report}");
    assert!(report.contains("API /me · HTTP"));
    assert!(!report.contains("https://"));
}

#[test]
fn country_error_requires_explicit_provider_message() {
    let signature = "The Amazon CloudFront distribution is configured to block access from your country. private stuff";
    for (code, server, text, expected) in [
        (403, "CloudFront", signature, true),
        (403, "CloudFront", "Access Denied", false),
        (403, "other", signature, false),
        (401, "CloudFront", signature, false),
    ] {
        let r = hyper::Response::builder()
            .status(code)
            .header("server", server)
            .body(text)
            .unwrap();
        let message = status(Ok(r.into()), true);
        assert_eq!(message.contains(REGION), expected);
        assert!(!message.contains("private"));
    }
}

#[test]
fn diagnostic_rate_limit_uses_only_numeric_wait_times() {
    for (header, expected) in [("123", 123), ("0", 1), ("999999", 86400), ("private", 60)] {
        let response = hyper::Response::builder()
            .status(429)
            .header("retry-after", header)
            .body("private")
            .unwrap();
        let message = status(Ok(response.into()), true);
        assert!(message.contains(&format!("через {expected} с.")));
        assert!(!message.contains("private"));
    }
}
