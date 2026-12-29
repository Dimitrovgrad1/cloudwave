//! Per-transfer OAuth. The bearer never leaves the worker or enters the saved list.
use super::*;
use reqwest::blocking::{Client, RequestBuilder};
use serde_json::{Value, json};
use std::io::Read;

const ROOT: &str = "https://api.spotify.com/v1";
fn begin(upload: bool) -> Result<(oauth::Login, String), String> {
    let id = std::env::var("SPOTIFY_CLIENT_ID")
        .ok()
        .or_else(|| option_env!("SPOTIFY_CLIENT_ID").map(str::to_owned))
        .filter(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_alphanumeric()))
        .ok_or("Для входа нужен SPOTIFY_CLIENT_ID. Можно импортировать файл экспорта.")?;
    let login = oauth::Login::spotify(&id, upload)?;
    if !browser::open(&login.url) {
        return Err("Не удалось открыть Spotify в браузере".into());
    }
    Ok((login, id))
}

fn json_request(req: RequestBuilder) -> Result<Value, String> {
    let r = req.send().map_err(|_| "Нет ответа от Spotify")?;
    if !r.status().is_success() {
        return Err(format!(
            "Spotify · HTTP {}. Проверь доступ приложения и плейлиста.",
            r.status().as_u16()
        ));
    }
    serde_json::from_reader(r.take(8 * 1024 * 1024))
        .map_err(|_| "Некорректный ответ Spotify".into())
}

struct Api(Client, String);
impl Api {
    fn connect((login, id): (oauth::Login, String)) -> Result<Self, String> {
        let client = Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map_err(|_| "Ошибка клиента Spotify")?;
        let (code, verifier, reply) = login.wait()?;
        let token = json_request(
            client
                .post("https://accounts.spotify.com/api/token")
                .form(&[
                    ("client_id", id.as_str()),
                    ("code", &code),
                    ("code_verifier", &verifier),
                    ("grant_type", "authorization_code"),
                    ("redirect_uri", oauth::CALLBACK),
                ]),
        )
        .and_then(|v| {
            v["access_token"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .ok_or("Spotify не выдал токен".into())
        });
        reply.spotify(token.is_ok());
        Ok(Self(client, token?))
    }
    fn playlist(&self, id: &str, title: String) -> Result<List, String> {
        let mut items = Vec::new();
        let mut offset = 0;
        loop {
            let page = json_request(
                self.0
                    .get(format!(
                        "{ROOT}/playlists/{id}/items?limit=50&offset={offset}"
                    ))
                    .bearer_auth(&self.1),
            )?;
            let n = page["items"]
                .as_array()
                .ok_or("Spotify не вернул список")?
                .len();
            items.extend(files::parse_json(&page));
            if page["next"].is_null() {
                break;
            }
            offset += n;
            if n == 0 || offset >= 10000 {
                return Err("Не удалось получить весь плейлист Spotify".into());
            }
        }
        if items.is_empty() {
            return Err("Нет доступных записей Spotify".into());
        }
        Ok(List {
            name: if title.is_empty() {
                format!("Spotify {id}")
            } else {
                title
            },
            items,
        })
    }

    fn export(&self, list: List) -> Result<String, String> {
        let mut uris = Vec::new();
        for entry in &list.items {
            let (artist, title) = transfer::parts(entry);
            if artist.is_empty() {
                continue;
            }
            let q = format!("track:{title} artist:{artist}");
            let result = json_request(
                self.0
                    .get(format!("{ROOT}/search"))
                    .query(&[("q", q.as_str()), ("type", "track"), ("limit", "5")])
                    .bearer_auth(&self.1),
            )?;
            if let Some(uri) = exact_match(&result, artist, title, entry.seconds) {
                uris.push(uri);
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        if uris.is_empty() {
            return Err("Точных совпадений в Spotify нет. Плейлист не создан.".into());
        }
        let created = json_request(
            self.0
                .post(format!("{ROOT}/me/playlists"))
                .bearer_auth(&self.1)
                .json(&json!({"name":list.name,"public":false})),
        )?;
        let id = created["id"]
            .as_str()
            .filter(|id| valid_id(id))
            .ok_or("Spotify не подтвердил создание плейлиста")?;
        let mut sent = 0;
        for batch in uris.chunks(100) {
            let response = json_request(
                self.0
                    .post(format!("{ROOT}/playlists/{id}/items"))
                    .bearer_auth(&self.1)
                    .json(&json!({"uris":batch})),
            );
            if !response.is_ok_and(|v| v["snapshot_id"].is_string()) {
                return Err(format!(
                    "Плейлист создан. Подтверждено {sent} записей. Проверь список в Spotify перед повтором."
                ));
            }
            sent += batch.len();
        }
        Ok(format!(
            "Приватный плейлист Spotify · добавлено {sent} из {}",
            list.items.len()
        ))
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 22 && id.bytes().all(|c| c.is_ascii_alphanumeric())
}
fn exact_match(v: &Value, artist: &str, title: &str, seconds: Option<u64>) -> Option<String> {
    let same = |v: &Value, s: &str| {
        v.as_str()
            .is_some_and(|x| x.trim().to_lowercase() == s.trim().to_lowercase())
    };
    v["tracks"]["items"].as_array()?.iter().find_map(|t| {
        let id = t["id"].as_str()?;
        (valid_id(id)
            && same(&t["name"], title)
            && same(&t["artists"][0]["name"], artist)
            && seconds.is_none_or(|n| {
                t["duration_ms"]
                    .as_u64()
                    .is_some_and(|ms| ms.abs_diff(n.saturating_mul(1000)) <= 5000)
            }))
        .then(|| format!("spotify:track:{id}"))
    })
}

pub(in crate::import) fn import_button(
    app: &Rc<App>,
    bar: &gtk::Box,
    input: &gtk::TextView,
    name: &gtk::Entry,
    status: &gtk::Label,
) {
    let b = gtk::Button::with_label("Войти в Spotify");
    b.set_tooltip_text(Some(
        "Вставь ссылку своего приватного плейлиста и разреши чтение в браузере",
    ));
    bar.append(&b);
    b.connect_clicked(glib::clone!(
        #[weak]
        app,
        #[weak]
        input,
        #[weak]
        name,
        #[weak]
        status,
        move |b| {
            let buf = input.buffer();
            let text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
            let Some(url) =
                playlist_url(text.trim()).filter(|u| u.host_str() == Some("open.spotify.com"))
            else {
                status.set_label("Сначала вставь ссылку на плейлист Spotify");
                return;
            };
            let id = url.path().rsplit('/').next().unwrap_or("").to_owned();
            if !valid_id(&id) {
                status.set_label("Неверная ссылка Spotify");
                return;
            }
            let login = match begin(false) {
                Ok(l) => l,
                Err(e) => {
                    status.set_label(&e);
                    return;
                }
            };
            let title = name.text().trim().to_owned();
            let dir = app.list_dir();
            b.set_sensitive(false);
            status.set_label("Разреши чтение плейлиста в браузере");
            let b = b.clone();
            glib::spawn_future_local(async move {
                let result =
                    gio::spawn_blocking(move || Api::connect(login)?.playlist(&id, title)).await;
                b.set_sensitive(true);
                if dir != app.list_dir() || status.root().is_none() {
                    return;
                }
                match result {
                    Ok(Ok(list)) => app.save_list(list),
                    Ok(Err(e)) => status.set_label(&e),
                    _ => status.set_label("Ошибка импорта Spotify"),
                }
            });
        }
    ));
}

pub(super) fn export_button(bar: &gtk::Box, data: &Rc<RefCell<List>>, status: &gtk::Label) {
    let b = gtk::Button::with_label("Создать приватный плейлист Spotify");
    b.set_tooltip_text(Some(
        "Передать Spotify названия и исполнителей для поиска точных совпадений",
    ));
    bar.append(&b);
    b.connect_clicked(glib::clone!(
        #[strong]
        data,
        #[weak]
        status,
        move |b| {
            let login = match begin(true) {
                Ok(l) => l,
                Err(e) => {
                    status.set_label(&e);
                    return;
                }
            };
            let list = data.borrow().clone();
            b.set_sensitive(false);
            b.set_label("Перенос в Spotify…");
            let b = b.clone();
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || Api::connect(login)?.export(list)).await;
                b.set_sensitive(true);
                b.set_label("Создать приватный плейлист Spotify");
                match result {
                    Ok(Ok(msg) | Err(msg)) => status.set_label(&msg),
                    _ => status.set_label("Ошибка экспорта Spotify"),
                }
            });
        }
    ));
}

#[test]
fn exact_versions_only() {
    let v = json!({"tracks":{"items":[{"name":"Song","artists":[{"name":"Band"}],"duration_ms":90000,"id":"1234567890123456789012"}]}});
    assert!(exact_match(&v, "band", "Song", Some(95)).is_some());
    assert!(exact_match(&v, "band", "Song", Some(96)).is_none());
    assert!(exact_match(&v, "band", "Song (Live)", None).is_none());
    assert!(!valid_id("../me"));
    let page = json!({"items":[{"item":v["tracks"]["items"][0]}]});
    assert_eq!(files::parse_json(&page)[0].seconds, Some(90));
}
