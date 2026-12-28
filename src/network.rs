//! Application-scoped routing. No system proxy, credentials, or TLS termination.
use super::*;
use std::sync::OnceLock;
use std::time::Duration;

mod dns;
mod tunnel;

const DOMAINS: [&str; 3] = ["soundcloud.com", "sndcdn.com", "soundcloud.cloud"];

fn permitted(host: &str) -> bool {
    dns::valid_name(host)
        && DOMAINS
            .iter()
            .any(|d| host == *d || host.strip_suffix(d).is_some_and(|s| s.ends_with('.')))
}

fn validate(s: &str) -> Option<Url> {
    let u = Url::parse(s.trim()).ok()?;
    (u.scheme() == "http"
        && u.host_str().is_some()
        && u.username().is_empty()
        && u.password().is_none()
        && u.query().is_none()
        && u.fragment().is_none()
        && u.path() == "/")
        .then_some(u)
}

#[derive(Clone, Debug, PartialEq)]
enum Route {
    Auto,
    System,
    Manual(Url),
}

impl Route {
    fn parse(value: &str) -> Self {
        match value.trim() {
            "" | "auto" => Self::Auto,
            "system" => Self::System,
            other => validate(other).map(Self::Manual).unwrap_or(Self::System),
        }
    }

    fn saved() -> Self {
        if cfg!(test) {
            return Self::System;
        }
        Self::parse(&std::fs::read_to_string(settings::dir().join("proxy")).unwrap_or_default())
    }
}

fn current() -> &'static Route {
    static ROUTE: OnceLock<Route> = OnceLock::new();
    ROUTE.get_or_init(Route::saved)
}

pub fn automatic_endpoint() -> Option<&'static str> {
    static LOCAL: OnceLock<Option<String>> = OnceLock::new();
    if *current() != Route::Auto {
        return None;
    }
    LOCAL.get_or_init(|| tunnel::start().ok()).as_deref()
}

pub fn endpoint() -> Option<&'static str> {
    match current() {
        Route::Manual(url) => Some(url.as_str()),
        _ => automatic_endpoint(),
    }
}

fn routed(url: &Url) -> bool {
    url.scheme() == "https" && url.port().is_none() && url.host_str().is_some_and(permitted)
}

fn through(address: &str) -> reqwest::blocking::ClientBuilder {
    let address = address.to_owned();
    reqwest::blocking::Client::builder().proxy(reqwest::Proxy::custom(move |url| {
        routed(url).then(|| address.clone())
    }))
}

pub fn client() -> reqwest::blocking::ClientBuilder {
    if let Some(address) = automatic_endpoint() {
        return through(address);
    }
    let c = reqwest::blocking::Client::builder();
    match endpoint().and_then(|u| reqwest::Proxy::https(u).ok()) {
        Some(p) => c.proxy(p),
        None => c,
    }
}

// HEAD checks validate HTTP/TLS reachability only. Never send account data.
fn diagnose() -> String {
    let Ok(http) = client()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("CloudWave/", env!("CARGO_PKG_VERSION")))
        .build()
    else {
        return "Не удалось создать клиент.".into();
    };
    let targets = [
        ("Вход", "secure.soundcloud.com"),
        ("API", "api.soundcloud.com"),
        ("Обложки", "i1.sndcdn.com"),
        ("Аудио", "playback.media-streaming.soundcloud.cloud"),
    ];
    let reports = std::thread::scope(|scope| {
        let http = &http;
        targets
            .map(|(name, host)| {
                scope.spawn(move || {
                    let code = match http.head(format!("https://{host}/")).send() {
                        Ok(response) => format!("HTTP {}", response.status().as_u16()),
                        Err(e) if e.is_timeout() => "таймаут".into(),
                        Err(_) => "нет связи".into(),
                    };
                    format!("{name} · {code}")
                })
            })
            .map(|task| task.join().unwrap_or_default())
    });
    format!(
        "{}\nКод HTTP означает, что сервер ответил. Проверка не выполняет вход.",
        reports.join("   ")
    )
}

pub fn panel(body: &gtk::Box) {
    body.append(&label("Сеть SoundCloud", "section-title"));
    let saved = Route::saved();
    let mode = gtk::DropDown::from_strings(&[
        "Автоматически · без VPN",
        "Как в системе",
        "Свой HTTP CONNECT-прокси",
    ]);
    mode.set_selected(match saved {
        Route::Auto => 0,
        Route::System => 1,
        Route::Manual(_) => 2,
    });
    let field = gtk::Entry::builder()
        .hexpand(true)
        .placeholder_text("http://адрес:порт")
        .text(if let Route::Manual(u) = &saved {
            u.as_str()
        } else {
            ""
        })
        .visible(mode.selected() == 2)
        .build();
    let info = label(
        "В авторежиме CloudWave подключается к SoundCloud сам. При недоступности адреса может запросить IP у Cloudflare по HTTPS. Доступность зависит от сети.",
        "subtitle",
    );
    mode.connect_selected_notify(glib::clone!(
        #[weak]
        field,
        #[weak]
        info,
        move |m| {
            field.set_visible(m.selected() == 2);
            info.set_label(match m.selected() {
                1 => "Сетевые параметры по умолчанию. Изменения вступят в силу после перезапуска.",
                2 => {
                    "Укажи доверенный адрес без пароля. Изменения вступят в силу после перезапуска."
                }
                _ => "Автоподключение без ручного ввода. Резервный DNS — Cloudflare по HTTPS.",
            });
        }
    ));
    let line = row(8);
    let save = gtk::Button::with_label("Сохранить");
    let test = gtk::Button::with_label("Проверить подключение");
    line.append(&save);
    line.append(&test);
    let result = label("", "subtitle");
    body.append(&mode);
    body.append(&info);
    body.append(&field);
    body.append(&line);
    body.append(&result);
    if *current() == Route::Auto && automatic_endpoint().is_none() {
        result.set_label("Локальная служба недоступна. Используется обычное подключение.");
    }
    save.connect_clicked(glib::clone!(
        #[weak]
        result,
        move |_| {
            let text = field.text();
            let value = match mode.selected() {
                0 => "auto",
                1 => "system",
                _ if validate(&text).is_some() => text.trim(),
                _ => return result.set_label("Проверь адрес HTTP-прокси."),
            };
            result.set_label(
                if !settings::save(settings::dir().join("proxy"), value.as_bytes()) {
                    "Не удалось сохранить."
                } else if &Route::parse(value) == current() {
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
fn no_proxy_secrets() {
    assert_eq!(Route::parse(""), Route::Auto);
    assert_eq!(Route::parse("system"), Route::System);
    assert!(matches!(
        Route::parse("http://localhost:3128"),
        Route::Manual(_)
    ));
    for s in [
        "http://user:pass@localhost",
        "http://host/?key=value",
        "http://foo/bar",
        "file:///tmp",
    ] {
        assert!(validate(s).is_none());
    }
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
