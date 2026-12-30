//! Per-transfer OAuth. The bearer never leaves the worker or enters the saved list.
use super::*;
use reqwest::blocking::{Client, RequestBuilder};
use serde_json::{Value, json};
use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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
    if r.status().as_u16() == 429 {
        let delay = crate::network::retry_seconds(&r);
        return Err(format!("Spotify · HTTP 429. Повтори попытку через {delay} с."));
    }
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
    fn playlist(&self, id: &str, title: String, stop: &AtomicBool) -> Result<List, String> {
        let mut items = Vec::new();
        let mut offset = 0;
        let mut total = None;
        loop {
            if stop.load(Ordering::Acquire) {
                return Err("Импорт отменён".into());
            }
            let page = json_request(
                self.0
                    .get(format!(
                        "{ROOT}/playlists/{id}/items?limit=50&offset={offset}"
                    ))
                    .bearer_auth(&self.1),
            )?;
            let next = next_offset(&page, offset, &mut total)?;
            let tracks = files::parse_json(&page);
            if tracks.len() != page["items"].as_array().unwrap().len() {
                return Err("В Spotify есть недоступные записи. Для частичного импорта открой файл экспорта.".into());
            }
            items.extend(tracks);
            let Some(next) = next else { break };
            offset = next;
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

    fn search(
        &self,
        list: &List,
        cancel: &AtomicBool,
        checked: &AtomicUsize,
    ) -> Result<Vec<(usize, String)>, String> {
        let mut uris = Vec::new();
        for (index, entry) in list.items.iter().enumerate() {
            if cancel.load(Ordering::Acquire) {
                return Err("Перенос отменён".into());
            }
            checked.store(index, Ordering::Relaxed);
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
                uris.push((index, uri));
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        if uris.is_empty() {
            return Err("Точных совпадений в Spotify нет. Плейлист не создан.".into());
        }
        Ok(uris)
    }

    fn export(&self, title: String, uris: Vec<String>) -> Result<usize, String> {
        let created = json_request(
            self.0
                .post(format!("{ROOT}/me/playlists"))
                .bearer_auth(&self.1)
                .json(&json!({"name":title,"public":false})),
        )?;
        let id = created["id"]
            .as_str()
            .filter(|id| valid_id(id))
            .ok_or("Spotify не подтвердил создание плейлиста")?;
        Ok(confirmed_items(&uris, |batch| {
            json_request(
                self.0
                    .post(format!("{ROOT}/playlists/{id}/items"))
                    .bearer_auth(&self.1)
                    .json(&json!({"uris":batch})),
            )
        }))
    }
}

fn confirmed_items(uris: &[String], mut send: impl FnMut(&[String]) -> Result<Value, String>) -> usize {
    let mut sent = 0;
    for batch in uris.chunks(100) {
        if !send(batch).is_ok_and(|v| v["snapshot_id"].as_str().is_some_and(|s| !s.is_empty())) {
            // A failed POST may have reached Spotify. Never replay it.
            break;
        }
        sent += batch.len();
    }
    sent
}

#[test]
fn export_only_marks_confirmed_batches_and_never_replays_a_post() {
    let uris: Vec<_> = (0..205).map(|i| i.to_string()).collect();
    let mut calls = Vec::new();
    let sent = confirmed_items(&uris, |batch| {
        calls.push(batch[0].clone());
        if calls.len() == 2 { return Err("interrupted".into()); }
        Ok(json!({"snapshot_id":"ok"}))
    });
    assert_eq!(calls, ["0", "100"]);
    assert_eq!(sent, 100);
    assert_eq!(confirmed_items(&uris, |_| Ok(json!({"snapshot_id":""}))), 0);
    assert_eq!(confirmed_items(&uris, |_| Ok(json!({"snapshot_id":"ok"}))), 205);
}

// Follow offsets on the fixed Spotify endpoint, never a URL from a response.
fn next_offset(
    page: &Value,
    offset: usize,
    total: &mut Option<u64>,
) -> Result<Option<usize>, String> {
    let bad = "Spotify вернул неполный или изменившийся список. Повтори импорт.";
    let count = page["items"].as_array().ok_or(bad)?.len();
    let size = page["total"].as_u64().ok_or(bad)?;
    let end = offset.checked_add(count).ok_or(bad)?;
    if page["offset"].as_u64() != Some(offset as u64)
        || *total.get_or_insert(size) != size
        || size > 10000
        || count > 50
    {
        return Err(bad.into());
    }
    match page.get("next") {
        Some(Value::Null) if end as u64 == size => Ok(None),
        Some(Value::String(next)) if !next.is_empty() && count > 0 && (end as u64) < size => {
            Ok(Some(end))
        }
        _ => Err(bad.into()),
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
    let active = Rc::new(RefCell::new(None::<Arc<AtomicBool>>));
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
            if let Some(flag) = active.borrow().as_ref() {
                flag.store(true, Ordering::Release);
                status.set_label("Отменяем импорт Spotify…");
                b.set_sensitive(false);
                return;
            }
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
            let stop = login.0.cancel.clone();
            active.replace(Some(stop.clone()));
            let active = active.clone();
            let hidden = status.connect_unmap({
                let stop = stop.clone();
                move |_| stop.store(true, Ordering::Release)
            });
            b.set_label("Отменить импорт");
            status.set_label("Разреши чтение плейлиста в браузере");
            let b = b.clone();
            glib::spawn_future_local(async move {
                let flag = stop.clone();
                let result =
                    gio::spawn_blocking(move || Api::connect(login)?.playlist(&id, title, &flag))
                        .await;
                active.take();
                status.disconnect(hidden);
                b.set_label("Войти в Spotify");
                b.set_sensitive(true);
                if stop.load(Ordering::Acquire) {
                    status.set_label("Импорт Spotify отменён");
                    return;
                }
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

pub(super) fn export_button(
    app: &Rc<App>,
    bar: &gtk::Box,
    popup: &gtk::Popover,
    header: &gtk::Box,
    editor: &Rc<Editor>,
    filter: &gtk::DropDown,
) {
    let b = gtk::Button::with_label("Подобрать треки в Spotify");
    b.set_tooltip_text(Some("Передать Spotify названия и исполнителей для поиска. Создание плейлиста потребует подтверждения."));
    bar.append(&b);
    let cancel = gtk::Button::with_label("Отменить перенос");
    cancel.set_visible(false);
    header.append(&cancel);
    b.connect_clicked(glib::clone!(
        #[weak] app, #[strong] editor, #[weak] popup, #[weak] cancel, #[weak] filter,
        move |b| {
            popup.popdown();
            let (Some(status), Some(run)) = (editor.status.upgrade(), editor.run.upgrade()) else { return };
            if run.label().as_deref() == Some("Остановить") {
                status.set_label("Дождись завершения подбора SoundCloud.");
                return;
            }
            let Some(win) = status.root().and_downcast::<gtk::Window>() else {return};
            let login = match begin(true) {
                Ok(l) => l,
                Err(e) => { status.set_label(&e); return; }
            };
            let stop = login.0.cancel.clone();
            let clicked = cancel.connect_clicked({
                let stop = stop.clone();
                move |b| { stop.store(true,Ordering::Release); b.set_sensitive(false); }
            });
            let hidden = status.connect_unmap({
                let stop = stop.clone();
                move |_| stop.store(true,Ordering::Release)
            });
            let editor = editor.clone();
            let list = editor.data.borrow().clone();
            let total = list.items.len();
            let title = list.name.clone();
            let checked = Arc::new(AtomicUsize::new(0));
            let tick = glib::timeout_add_local(std::time::Duration::from_millis(300),{
                let status=status.clone();
                let checked=checked.clone();
                move || {
                    let n=checked.load(Ordering::Relaxed);
                    if n>0 { status.set_label(&format!("Spotify · проверено {n} из {total}")); }
                    glib::ControlFlow::Continue
                }
            });
            b.set_sensitive(false);
            let was_visible = run.is_visible();
            filter.set_sensitive(false);
            run.set_visible(false);
            cancel.set_sensitive(true);
            cancel.set_visible(true);
            status.set_label("Разреши доступ в браузере для поиска в Spotify");
            let b=b.clone();
            glib::spawn_future_local(async move {
                let flag=stop.clone();
                let result = gio::spawn_blocking(move || {
                    let api=Api::connect(login)?;
                    let uris=api.search(&list,&flag,&checked)?;
                    Ok::<_,String>((api,uris))
                }).await;
                tick.remove();
                cancel.disconnect(clicked);
                cancel.set_visible(false);
                let message = async {
                    if stop.load(Ordering::Acquire) {return "Перенос отменён".to_owned()}
                    let (api,uris)=match result {
                        Ok(Ok(pair)) => pair,
                        Ok(Err(e)) => return e,
                        Err(_) => return "Ошибка поиска Spotify".into(),
                    };
                    let dialog=gtk::AlertDialog::builder()
                        .message("Создать приватный плейлист в Spotify?")
                        .detail(format!("«{title}» · найдено {} из {total}. Остальные записи останутся на устройстве.",uris.len()))
                        .buttons(["Отмена","Создать"]).cancel_button(0).default_button(0).build();
                    if dialog.choose_future(Some(&win)).await != Ok(1) || stop.load(Ordering::Acquire) {
                        return "Плейлист не создан".into()
                    }
                    status.set_label("Создаём плейлист Spotify…");
                    let (indices, uris): (Vec<_>, Vec<_>) = uris.into_iter().unzip();
                    match gio::spawn_blocking(move ||api.export(title,uris)).await {
                        Ok(Ok(sent)) => {
                            let mut message = format!("Приватный плейлист Spotify · подтверждено {sent} из {total}.");
                            if sent < indices.len() {
                                message.push_str(" Перенос прервался. Проверь плейлист перед повтором.");
                            }
                            if sent > 0 && app.record_transfer(&editor, Destination::Spotify, &indices[..sent]).is_err() {
                                message.push_str(" Локальные отметки не сохранены.");
                            }
                            message
                        }
                        Ok(Err(msg)) => msg,
                        Err(_)=>"Проверь плейлисты Spotify перед повтором".into(),
                    }
                }.await;
                filter.set_sensitive(true);
                run.set_visible(was_visible);
                status.disconnect(hidden);
                status.set_label(&message);
                b.set_sensitive(true);
            });
        }
    ));
}

#[test]
fn cancel_prevents_search_requests() {
    let api = Api(Client::new(), String::new());
    let list = List {
        name: "Demo".into(),
        items: vec![Entry::from_parts("Artist", "Track")],
    };
    let checked = AtomicUsize::new(0);
    assert_eq!(
        api.search(&list, &AtomicBool::new(true), &checked)
            .unwrap_err(),
        "Перенос отменён"
    );
    assert_eq!(checked.load(Ordering::Relaxed), 0);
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

#[test]
fn pagination_rejects_missing_or_changed_pages() {
    let mut total = None;
    let first = json!({"offset":0,"total":2,"items":[{}],"next":"unused"});
    assert_eq!(next_offset(&first, 0, &mut total).unwrap(), Some(1));
    assert!(next_offset(&first, 1, &mut total).is_err());
    let mut last = json!({"offset":1,"total":2,"items":[{}],"next":null});
    assert_eq!(next_offset(&last, 1, &mut total).unwrap(), None);
    last["total"] = json!(3);
    assert!(next_offset(&last, 1, &mut total).is_err());
    assert!(next_offset(&last, 1, &mut None).is_err());
    last["items"] = json!([]);
    last["next"] = json!("unused");
    assert!(next_offset(&last, 1, &mut None).is_err());
}
