//! Optional user-controlled HTTP CONNECT endpoint. Browser login remains external.
use super::*;
use std::sync::OnceLock;
pub fn validate(s: &str) -> Option<Url> {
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
fn config() -> PathBuf {
    settings::dir().join("proxy")
}
pub fn endpoint() -> Option<&'static str> {
    static PROXY: OnceLock<Option<Url>> = OnceLock::new();
    PROXY
        .get_or_init(|| {
            if cfg!(test) {
                None
            } else {
                std::fs::read_to_string(config())
                    .ok()
                    .and_then(|v| validate(&v))
            }
        })
        .as_ref()
        .map(Url::as_str)
}
pub fn client() -> reqwest::blocking::ClientBuilder {
    let c = reqwest::blocking::Client::builder();
    match endpoint().and_then(|u| reqwest::Proxy::https(u).ok()) {
        Some(p) => c.proxy(p),
        None => c,
    }
}
pub fn panel(body: &gtk::Box) {
    body.append(&label("Сеть SoundCloud · HTTP CONNECT", "section-title"));
    body.append(&label("Необязательно. Укажи адрес своего доверенного прокси без пароля. Изменения вступят в силу при перезапуске. Браузер использует собственные настройки.","subtitle"));
    let line = row(6);
    let e = gtk::Entry::builder()
        .hexpand(true)
        .placeholder_text("http://адрес:порт")
        .text(std::fs::read_to_string(config()).unwrap_or_default())
        .build();
    let b = gtk::Button::with_label("Сохранить");
    line.append(&e);
    line.append(&b);
    body.append(&line);
    b.connect_clicked(move |b| {
        let v = e.text();
        let v = v.trim();
        if !v.is_empty() && validate(v).is_none() {
            b.set_label("Проверь адрес");
            return;
        }
        b.set_label(if settings::save(config(), v.as_bytes()) {
            "Перезапусти CloudWave"
        } else {
            "Не удалось сохранить"
        })
    });
}
#[test]
fn no_proxy_secrets() {
    assert!(validate("http://localhost:3128").is_some());
    for s in [
        "http://user:pass@localhost",
        "http://host/?key=value",
        "http://foo/bar",
        "file:///tmp",
    ] {
        assert!(validate(s).is_none())
    }
}
