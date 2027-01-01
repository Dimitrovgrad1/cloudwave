use super::*;
#[path = "vk_import/mod.rs"]
mod vk_import;

fn seconds(raw: &str) -> Option<u64> {
    let val = raw.trim();
    if let Some(iso) = val.strip_prefix("PT") {
        let (h, rest) = iso.split_once('H').unwrap_or(("0", iso));
        let (m, s) = rest.split_once('M').unwrap_or(("0", rest));
        let s = if s.is_empty() {
            "0"
        } else {
            s.strip_suffix('S')?
        };
        return seconds(&format!("{h}:{m}:{s}"));
    }
    let mut total = 0u64;
    let mut parts = val.split(':').peekable();
    for i in 0..3 {
        let part = parts.next()?;
        let n = if parts.peek().is_none() {
            let (n, fraction) = part.split_once('.').unwrap_or((part, ""));
            if !fraction.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            n
        } else {
            part
        }
        .parse::<u64>()
        .ok()?;
        if i > 0 && n >= 60 {
            return None;
        }
        total = total.checked_mul(60)?.checked_add(n)?;
        if parts.peek().is_none() {
            return Some(total);
        }
    }
    None
}

use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    query: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    transferred: Vec<vk_import::Destination>,
    #[serde(default)]
    seconds: Option<u64>,
    #[serde(default)]
    genre: Option<String>,
    #[serde(default)]
    urn: Option<String>,
    #[serde(default)]
    missed: bool,
    #[serde(default)]
    review: bool,
    #[serde(default)]
    manual: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original_file: Option<String>,
    link: Option<String>,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    art: Option<String>,
    #[serde(default)]
    title: String,
}
#[derive(Clone, Serialize, Deserialize)]
struct List {
    name: String,
    items: Vec<Entry>,
}
struct Editor {
    remaining_only: Cell<bool>,
    filter: Cell<u32>,
    path: PathBuf,
    data: Rc<RefCell<List>>,
    body: glib::WeakRef<gtk::Box>,
    run: glib::WeakRef<gtk::Button>,
    status: glib::WeakRef<gtk::Label>,
}

impl Entry {
    fn new(q: &str) -> Self {
        Self {
            query: q.trim().into(),
            transferred: Vec::new(),
            seconds: None,
            genre: None,
            urn: None,
            missed: false,
            review: false,
            manual: false,
            original_file: None,
            link: None,
            artist: String::new(),
            art: None,
            title: String::new(),
        }
    }
    fn from_parts(artist: &str, title: &str) -> Self {
        let mut e = Self::new(&format!("{} {}", artist.trim(), title.trim()));
        e.artist = artist.trim().to_owned();
        e.title = title.trim().to_owned();
        e
    }
    fn valid(&self) -> bool {
        !self.query.is_empty()
            && self.query.chars().count() <= 350
            && !self.query.contains("://")
            && !self.query.contains('\0')
    }
    fn needs_match(&self) -> bool {
        !self.manual
            && (self.link.is_none()
                || (self.link.as_deref().and_then(local_file).is_some() && self.urn.is_none()))
    }
    fn song(&self) -> Option<Song> {
        let link = self.link.as_deref()?;
        let url = public_link(link).or_else(|| local_file(link))?;
        Some(Song {
            url: url.clone(),
            title: if self.title.is_empty() {
                self.query.clone()
            } else {
                self.title.clone()
            },
            author: self.artist.clone(),
            artwork: self.art.as_deref().and_then(cdn_url),
            urn: if url.scheme() == "file" {
                None
            } else {
                self.urn.clone()
            },
        })
    }
    fn choose(&mut self, s: &Song) {
        self.urn = s.urn.clone();
        self.missed = false;
        self.review = false;
        self.link = Some(s.url.to_string());
        self.title = s.title.clone();
        self.artist = s.author.clone();
        self.art = s.artwork.as_ref().map(|u| {
            let mut u = u.clone();
            u.set_query(None);
            u.to_string()
        });
    }
}
impl Entry {
    fn matched(&mut self, track: Track) {
        let Some(song) = track.song() else {
            self.missed = true;
            return;
        };
        let local = self
            .link
            .as_deref()
            .and_then(local_file)
            .map(|u| u.to_string());
        self.choose(&song);
        // Keep playback offline even if we found a matching SoundCloud track.
        if let Some(local) = local {
            self.link = Some(local);
        }
        if let Some(genre) = track.genre.filter(|s| !s.trim().is_empty()) {
            self.genre = Some(genre);
        }
        self.seconds = self.seconds.or(track.duration.map(|ms| ms / 1000));
    }
}

impl List {
    fn batch(&self) -> Vec<usize> {
        // Persisted misses are checkpoints. Resume unfinished work first.
        // Only a separate retry action searches already examined misses.
        let retry = self.items.iter().all(|e| !e.needs_match() || e.missed);
        self.items
            .iter()
            .enumerate()
            .filter_map(|(index, e)| (e.needs_match() && (retry || !e.missed)).then_some(index))
            .collect()
    }
}

pub(super) fn local_file(link: &str) -> Option<Url> {
    let url = Url::parse(link).ok()?;
    if url.scheme() != "file"
        || url.host_str().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.to_file_path().ok()?;
    matches!(
        path.extension()?.to_str()?.to_lowercase().as_str(),
        "mp3" | "aac" | "flac" | "opus" | "ogg" | "m4a" | "wav" | "aiff" | "wma" | "alac"
    )
    .then_some(url)
}
fn csv_fields(raw: &str, separator: char) -> Vec<String> {
    let mut fields = vec![];
    let mut value = String::new();
    let mut quoted = false;
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            if quoted && chars.peek() == Some(&'"') {
                value.push('"');
                chars.next();
            } else {
                quoted = !quoted;
            }
        } else if c == separator && !quoted {
            fields.push(value.trim().to_owned());
            value.clear();
        } else {
            value.push(c);
        }
    }
    fields.push(value.trim().to_owned());
    fields
}

fn parse(input: &str) -> Vec<Entry> {
    let text = input.trim_start_matches('\u{feff}').trim();
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
        return vk_import::files::parse_json(&value);
    }
    if text.starts_with('<') || text.contains("data-audio=") {
        return vk_import::metadata(text);
    }
    if text.starts_with('{') || text.starts_with("[{") {
        return vec![];
    }
    let is_m3u = text.starts_with("#EXTM3U");
    let mut result = vec![];
    let mut pending = Vec::new();
    let mut duration_col = None;
    let mut genre_col = None;
    let mut csv: Option<(usize, usize, char)> = None;
    let lines: Vec<_> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let time = |l: &str| {
        l.split_once(':').is_some_and(|(m, s)| {
            !m.is_empty()
                && m.len() <= 3
                && s.len() == 2
                && m.bytes().chain(s.bytes()).all(|b| b.is_ascii_digit())
        })
    };
    let multiline = lines.iter().any(|l| time(l));
    for raw in lines {
        if let Some(line) = raw.strip_prefix("#EXTINF:") {
            if let Some((sec, q)) = line.split_once(',') {
                let mut e = Entry::new(q);
                if let Some((a, t)) = q.split_once(" - ").or_else(|| q.split_once(" — ")) {
                    e.artist = a.into();
                    e.title = t.into();
                }
                e.seconds = seconds(sec);
                result.push(e);
            }
            continue;
        }
        if is_m3u
            || raw.starts_with('#')
            || (csv.is_none() && (raw.contains("://") || raw.starts_with("vk.com/")))
        {
            continue;
        }
        if time(raw) {
            if !pending.is_empty() {
                let start = pending.len().saturating_sub(2);
                let mut e = Entry::new(&pending[start..].join(" "));
                e.seconds = seconds(raw);
                result.push(e);
                pending.clear();
            }
            continue;
        }
        let line = raw.trim_matches('"');
        if line.chars().all(|c| c.is_ascii_digit() || c == '.') {
            continue;
        }
        if let Some(sep) = csv
            .map(|c| c.2)
            .or_else(|| ['\t', ';', ','].into_iter().find(|&sep| line.contains(sep)))
        {
            let cols = csv_fields(raw, sep);
            let names: Vec<_> = cols.iter().map(|s| s.to_lowercase()).collect();
            if let (Some(a), Some(t)) = (
                names.iter().position(|k| {
                    matches!(
                        k.as_str(),
                        "артист"
                            | "исполнитель"
                            | "artist"
                            | "artist name"
                            | "artists"
                            | "artist name(s)"
                    )
                }),
                names.iter().position(|k| {
                    matches!(
                        k.as_str(),
                        "название" | "трек" | "track" | "title" | "track name"
                    )
                }),
            ) {
                genre_col = names
                    .iter()
                    .position(|k| matches!(k.as_str(), "genre" | "genres" | "жанр" | "жанры"));
                duration_col = names
                    .iter()
                    .position(|k| {
                        matches!(
                            k.as_str(),
                            "duration"
                                | "duration (ms)"
                                | "длительность"
                                | "duration_ms"
                                | "duration (s)"
                                | "durationms"
                        )
                    })
                    .map(|i| (i, names[i].contains("ms")));
                csv = Some((a, t, sep));
                continue;
            }
            if let Some((a, t, _)) = csv {
                if let (Some(artist), Some(title)) = (cols.get(a), cols.get(t))
                    && !title.is_empty()
                {
                    let mut e = Entry::from_parts(artist, title);
                    e.genre = genre_col
                        .and_then(|i| cols.get(i))
                        .filter(|s| !s.is_empty())
                        .cloned();
                    e.seconds = duration_col.and_then(|(i, ms)| {
                        seconds(cols.get(i)?).map(|d| if ms { d / 1000 } else { d })
                    });
                    result.push(e);
                }
                continue;
            }
            if sep != ',' && cols.len() >= 2 {
                let mut entry = Entry::from_parts(&cols[0], &cols[1]);
                entry.seconds = cols.get(2).and_then(|v| seconds(v));
                result.push(entry);
                continue;
            }
        }
        if multiline && ![" — ", " - ", " – "].iter().any(|sep| line.contains(sep)) {
            pending.push(line);
            continue;
        }
        result.push(Entry::new(line));
    }
    result.retain(Entry::valid);
    result
}
fn save(path: &Path, list: &List) -> Result<(), String> {
    let parent = path.parent().ok_or("Нет папки медиатеки")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(list).map_err(|e| e.to_string())?;
    gio::File::for_path(path)
        .replace_contents(
            &bytes,
            None,
            false,
            gio::FileCreateFlags::PRIVATE,
            gio::Cancellable::NONE,
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}
fn read_text(path: PathBuf) -> Result<String, String> {
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(2_000_001).read_to_string(&mut text))
        .map_err(|_| "Нужен текстовый файл в UTF-8.")?;
    if text.len() > 2_000_000 {
        return Err("Файл больше 2 МБ.".into());
    }
    // Never pass a private page or its cookies to the editor or network.
    if text.trim_start_matches('\u{feff}').trim_start().starts_with('<') || text.contains("data-audio=") {
        let entries = vk_import::metadata(&text);
        if entries.is_empty() {
            return Err("В сохранённой странице нет доступных названий. Попробуй файл экспорта.".into());
        }
        let rows: Vec<_> = entries.into_iter().map(|e| serde_json::json!({
            "artist": e.artist, "title": e.title, "duration": e.seconds, "genre": e.genre
        })).collect();
        return serde_json::to_string(&rows).map_err(|_| "Ошибка чтения списка.".into());
    }
    Ok(text)
}
impl App {
    fn list_dir(&self) -> PathBuf {
        self.library.borrow().path.with_file_name("playlists")
    }
    pub fn local_matches(&self, query: &str) -> Vec<Song> {
        let q = finder::normal(query);
        if q.is_empty() {
            return vec![];
        }
        self.local_songs
            .borrow()
            .iter()
            .filter(|s| {
                let title = finder::normal(&format!("{} {}", s.author, s.title));
                q.split_whitespace().all(|word| title.contains(word))
            })
            .take(50)
            .cloned()
            .collect()
    }
    pub fn render_lists(self: &Rc<Self>) {
        self.local_songs.borrow_mut().clear();
        let mut seen = std::collections::HashSet::new();
        clear(&self.imports);
        let Ok(dir) = std::fs::read_dir(self.list_dir()) else {
            return;
        };
        let mut files: Vec<_> = dir
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|s| s == "json"))
            .collect();
        files.sort();
        for path in files {
            let Some(list) = std::fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<List>(&b).ok())
            else {
                continue;
            };
            self.local_songs.borrow_mut().extend(
                list.items
                    .iter()
                    .filter_map(Entry::song)
                    .filter(|s| s.url.scheme() == "file" && seen.insert(s.url.clone())),
            );
            let b = icon_button(
                "view-list-symbolic",
                &format!("{}  ·  {}", list.name, list.items.len()),
                "bare",
            );
            b.set_halign(gtk::Align::Start);
            b.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                move |_| {
                    let current = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok());
                    if let Some(list) = current {
                        app.open_list(path.clone(), list);
                    } else {
                        app.bookmark_status.set_label("Не удалось открыть сохранённый плейлист.");
                    }
                }
            ));
            self.imports.append(&b);
        }
    }
    fn save_list(self: &Rc<Self>, list: List) {
        let path = self
            .list_dir()
            .join(format!("{}.json", glib::uuid_string_random()));
        if let Err(e) = save(&path, &list) {
            self.bookmark_status.set_label(&e);
            return;
        }
        self.render_lists();
        self.schedule_home();
        self.open_list(path, list);
    }
    pub fn pick_local(self: &Rc<Self>) {
        let Some(win) = self.window.upgrade() else {
            return;
        };
        let app = self.clone();
        let dir = self.list_dir();
        glib::spawn_future_local(async move {
            let dialog = gtk::FileDialog::builder()
                .title("Добавить аудиофайлы")
                .build();
            let Ok(files) = dialog.open_multiple_future(Some(&win)).await else {
                return;
            };
            if dir != app.list_dir() {
                return;
            }
            let mut items = vec![];
            for i in 0..files.n_items() {
                let Some(file) = files.item(i).and_downcast::<gio::File>() else {
                    continue;
                };
                let Some(url) = local_file(&file.uri()) else {
                    continue;
                };
                let Some(path) = file.path() else { continue };
                let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let mut e = Entry::new(name);
                e.link = Some(url.to_string());
                e.artist = "На устройстве".into();
                items.push(e);
            }
            if items.is_empty() {
                app.bookmark_status
                    .set_label("Выбери аудиофайлы, например MP3, FLAC или WAV.");
                return;
            }
            let name = items[0].query.clone();
            app.save_list(List { name, items });
        });
    }
    pub fn import_vk(self: &Rc<Self>) {
        self.detail_page("Импорт плейлистов");
        self.details.append(&label("Импорт плейлиста", "heading"));
        self.details.append(&label("ВК, SoundCloud, Spotify, Яндекс Музыка · Вставь публичную ссылку или список «Исполнитель — Трек». Поддерживаются JSON, CSV, TXT, M3U и сохранённые HTML-страницы. Для личных плейлистов войди на сайте ВК и открой свой экспорт. Не вставляй данные входа.","subtitle"));
        let name = gtk::Entry::builder()
            .placeholder_text("Название плейлиста")
            .max_length(110)
            .build();
        self.details.append(&name);
        let picker = gtk::DropDown::from_strings(&[]);
        picker.set_visible(false);
        picker.set_tooltip_text(Some("Выбрать плейлист из экспорта"));
        self.details.append(&picker);
        let input = gtk::TextView::new();
        input.set_wrap_mode(gtk::WrapMode::WordChar);
        let view = gtk::ScrolledWindow::builder()
            .min_content_height(170)
            .child(&input)
            .build();
        view.add_css_class("text-input");
        self.details.append(&view);
        let status = label(
            "Будут сохранены названия. Подбор версий в SoundCloud запускается отдельно.",
            "subtitle",
        );
        self.details.append(&status);
        let actions = row(10);
        let file = gtk::Button::with_label("Открыть файл");
        let add = gtk::Button::with_label("Сохранить в медиатеку");
        add.add_css_class("accent");
        let sources = row(6);
        for (caption, address) in [
            ("ВК ↗", "https://vk.com/music"),
            ("Spotify ↗", "https://open.spotify.com/collection/playlists"),
            (
                "Яндекс Музыка ↗",
                "https://music.yandex.ru/collection/playlists",
            ),
            ("SoundCloud ↗", "https://soundcloud.com/you/sets"),
        ] {
            let button = gtk::Button::with_label(caption);
            let status = status.clone();
            button.set_tooltip_text(Some("Открыть в браузере и скопировать ссылку на плейлист"));
            button.connect_clicked(move |_| open_url(&Url::parse(address).unwrap(), &status));
            sources.append(&button);
        }
        self.details.insert_child_after(&sources, Some(&picker));
        vk_import::spotify::import_button(self, &actions, &input, &name, &status);
        actions.append(&file);
        actions.append(&add);
        self.details.append(&actions);
        let archive = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
        picker.connect_selected_notify(glib::clone!(
            #[strong]
            archive,
            #[weak]
            input,
            #[weak]
            name,
            move |p| {
                if let Some((title, text)) = archive.borrow().get(p.selected() as usize) {
                    name.set_text(title);
                    input.buffer().set_text(text);
                }
            }
        ));
        file.connect_clicked(glib::clone!(
            #[weak]
            picker,
            #[weak]
            name,
            #[weak(rename_to=app)]
            self,
            #[weak]
            input,
            #[weak]
            status,
            move |_| {
                let Some(window) = app.window.upgrade() else {
                    return;
                };
                let archive = archive.clone();
                glib::spawn_future_local(async move {
                    let Ok(f) = gtk::FileDialog::new().open_future(Some(&window)).await else {
                        return;
                    };
                    let Some(path) = f.path() else { return };
                    let title = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Плейлист")
                        .to_owned();
                    match gio::spawn_blocking(move || {
                        let text = read_text(path)?;
                        let lists = vk_import::archive(&text);
                        Ok::<_, String>((text, lists))
                    })
                    .await
                    {
                        Ok(Ok((s, lists))) => {
                            name.set_text(&title);
                            picker.set_visible(!lists.is_empty());
                            if let Some((title, text)) = lists.first() {
                                input.buffer().set_text(text);
                                name.set_text(title);
                            } else {
                                input.buffer().set_text(&s);
                            }
                            let model = gtk::StringList::new(
                                &lists
                                    .iter()
                                    .map(|(title, _)| title.as_str())
                                    .collect::<Vec<_>>(),
                            );
                            archive.replace(lists);
                            picker.set_model(Some(&model));
                        }
                        Ok(Err(message)) => status.set_label(&message),
                        Err(_) => status.set_label("Открой текстовый файл UTF-8 до 2 МБ."),
                    }
                });
            }
        ));
        add.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |add_button| {
                let buf = input.buffer();
                let text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
                if text.len() > 2_000_000 {
                    status.set_label("Список больше 2 МБ.");
                    return;
                }
                if text.to_ascii_lowercase().contains("remixsid=") {
                    status.set_label("Удали данные входа. Для импорта достаточно списка названий.");
                    return;
                }
                if text.trim().lines().count() == 1
                    && (text.trim().starts_with("https://")
                        || vk_import::playlist_url(text.trim()).is_some())
                {
                    let source = text.trim().to_owned();
                    let title = name.text().trim().to_owned();
                    let session = app.session.clone();
                    let dir = app.list_dir();
                    let status = status.clone();
                    status.set_label("Загрузка списка…");
                    let add = add_button.clone();
                    add.set_sensitive(false);
                    glib::spawn_future_local(async move {
                        let result = gio::spawn_blocking(move || {
                            if let Some(url) = public_link(&source) {
                                let mut guard = session.lock().map_err(|_| "Ошибка сеанса.")?;
                                let api = guard.as_mut().ok_or("Войди через SoundCloud.")?;
                                let CatalogItem::Playlist(p) = api.resolve(&url)? else {
                                    return Err("Нужна ссылка на плейлист.".into());
                                };
                                let items = p
                                    .tracks
                                    .iter()
                                    .filter_map(|t| {
                                        let song = t.song()?;
                                        let mut e =
                                            Entry::new(&format!("{} {}", song.author, song.title));
                                        e.choose(&song);
                                        e.genre = t.genre.clone();
                                        e.seconds = t.duration.map(|ms| ms / 1000);
                                        Some(e)
                                    })
                                    .collect();
                                let total = p.track_count.unwrap_or_default().max(p.tracks.len());
                                Ok((List {
                                    name: if title.is_empty() { p.title } else { title },
                                    items,
                                }, total))
                            } else {
                                vk_import::load(&source, title).map(|list| (list, 0))
                            }
                        })
                        .await;
                        add.set_sensitive(true);
                        if app.list_dir() != dir || status.root().is_none() {
                            return;
                        }
                        match result {
                            Ok(Ok((list, total))) if !list.items.is_empty() => {
                                if total == 0 || list.items.len() < total {
                                    let Some(window) = app.window.upgrade() else { return };
                                    let detail = if total == 0 {
                                        format!("На странице найдено треков — {}. Сервис мог показать только часть плейлиста. Для полного переноса можно импортировать файл.", list.items.len())
                                    } else {
                                        format!("SoundCloud вернул {} доступных треков из {total}. Остальные записи будут пропущены.", list.items.len())
                                    };
                                    let confirm = gtk::AlertDialog::builder()
                                        .message("Сохранить найденные треки?")
                                        .detail(detail)
                                        .buttons(["Отмена", "Сохранить"])
                                        .cancel_button(0).default_button(0).build();
                                    add.set_sensitive(false);
                                    let choice = confirm.choose_future(Some(&window)).await;
                                    add.set_sensitive(true);
                                    if choice != Ok(1) || app.list_dir() != dir || status.root().is_none() {
                                        status.set_label("Плейлист не сохранён.");
                                        return;
                                    }
                                }
                                status.set_label("");
                                app.save_list(list);
                            }
                            Ok(Err(e)) => status.set_label(&e),
                            _ => status.set_label("Не удалось получить список треков."),
                        }
                    });
                    return;
                }
                let source = text.to_string();
                let name = name.text().trim().to_owned();
                let dir = app.list_dir();
                let add = add_button.clone();
                let status = status.clone();
                status.set_label("Чтение списка…");
                add.set_sensitive(false);
                glib::spawn_future_local(async move {
                    let result = gio::spawn_blocking(move || parse(&source)).await;
                    add.set_sensitive(true);
                    if app.list_dir() != dir || status.root().is_none() {
                        return;
                    }
                    match result {
                        Ok(items) if !items.is_empty() => app.save_list(List {
                            name: if name.is_empty() {
                                "Плейлист".into()
                            } else {
                                name
                            },
                            items,
                        }),
                        _ => status.set_label("Вставь названия треков или открой файл экспорта."),
                    }
                });
            }
        ));
    }
    fn open_list(self: &Rc<Self>, path: PathBuf, list: List) {
        self.detail_page(&list.name);
        let header = row(10);
        let title = single_line(&list.name, "heading");
        title.set_hexpand(true);
        header.append(&title);
        let data = Rc::new(RefCell::new(list));
        let body = column(4);
        let status = label("", "subtitle");
        let run = gtk::Button::with_label("Найти в SoundCloud");
        run.add_css_class("accent");
        header.append(&run);
        let progress = gtk::ProgressBar::new();
        progress.set_show_text(true);
        progress.set_visible(false);
        self.details.append(&header);
        self.details.append(&progress);
        let filter = gtk::DropDown::from_strings(&[
            "Все записи", "Подобрано", "Проверить версию", "Не найдено", "Ждут поиска",
            "Перенос в ВК", "Перенос в Яндекс Музыку", "Перенос в Spotify"
        ]);
        filter.set_tooltip_text(Some("Результаты подбора и перенос по трекам"));
        let summary = row(10);
        status.set_hexpand(true);
        summary.append(&status);
        summary.append(&filter);
        self.details.append(&summary);
        self.details.append(&body);
        let editor = Rc::new(Editor {
            remaining_only: Cell::new(false),
            filter: Cell::new(0),
            path: path.clone(),
            data: data.clone(),
            body: body.downgrade(),
            run: run.downgrade(),
            status: status.downgrade(),
        });
        self.transfer_buttons(&header, &editor, &status, &run, &filter);
        filter.connect_selected_notify(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[strong]
            editor,
            move |filter| {
                editor.filter.set(filter.selected());
                app.list_rows(&editor, 0);
            }
        ));
        self.list_rows(&editor, 0);
        let running = Rc::new(Cell::new(false));
        let current = Rc::new(RefCell::new(None::<tokio::task::AbortHandle>));
        run.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[weak]
            body,
            move |btn| {
                if running.replace(true) {
                    running.set(false);
                    if let Some(job) = current.borrow_mut().take() {
                        job.abort();
                    }
                    btn.set_sensitive(false);
                    return;
                }
                if app.guest.get() || !app.api_enabled.get() {
                    running.set(false);
                    app.edit_settings();
                    return;
                }
                let Ok(worker) = vk_import::matching::worker() else {
                    running.set(false);
                    status.set_label("Не удалось запустить подбор.");
                    return;
                };
                let owner = app
                    .account
                    .borrow()
                    .user
                    .as_ref()
                    .and_then(soundcloud::User::id);
                let current = current.clone();
                let progress = progress.clone();
                progress.set_fraction(0.);
                progress.set_visible(true);
                btn.set_label("Остановить");
                body.set_sensitive(false);
                filter.set_sensitive(false);
                let filter = filter.clone();
                let editor = editor.clone();
                let btn = btn.clone();
                let running = running.clone();
                let data = data.clone();
                let path = path.clone();
                let status = status.clone();
                glib::spawn_future_local(async move {
                    let batch = data.borrow().batch();
                    let count = batch.len();
                    let mut problem = None;
                    progress.set_text(Some(&format!("0 из {count}")));
                    for (step, i) in batch.into_iter().enumerate() {
                        if !running.get()
                            || body.root().is_none()
                            || path.parent() != Some(&app.list_dir())
                        {
                            break;
                        }
                        let q = {
                            let list = data.borrow();
                            if !list.items[i].needs_match() {
                                continue;
                            }
                            list.items[i].clone()
                        };
                        status.set_label(&format!("Поиск · {}", q.query));
                        let session = app.session.clone();
                        let job = worker.spawn(vk_import::matching::find(session, q, owner));
                        current.replace(Some(job.abort_handle()));
                        let result = job.await;
                        current.take();
                        if !running.get() {
                            break;
                        }
                        progress.set_fraction((step + 1) as f64 / count as f64);
                        progress.set_text(Some(&format!("{} из {count}", step + 1)));
                        if body.root().is_none() || path.parent() != Some(&app.list_dir()) {
                            break;
                        }
                        use vk_import::matching::Selection;
                        match result {
                            Ok(Ok(Selection::Matched(track))) => {
                                data.borrow_mut().items[i].matched(track)
                            }
                            Ok(Ok(selection)) => {
                                let mut list = data.borrow_mut();
                                list.items[i].missed = true;
                                list.items[i].review = matches!(selection, Selection::Review);
                            }
                            Ok(Err(e)) => {
                                problem = Some(e);
                                break;
                            }
                            Err(_) => {
                                problem = Some("Не удалось продолжить поиск.".into());
                                break;
                            }
                        }
                        if (step == 0 || step % 10 == 9)
                            && let Err(e) = save(&path, &data.borrow())
                        {
                            problem = Some(e);
                            break;
                        }
                    }
                    running.set(false);
                    progress.set_visible(false);
                    btn.set_sensitive(true);
                    body.set_sensitive(true);
                    filter.set_sensitive(true);
                    btn.set_label("Найти в SoundCloud");
                    if path.parent() == Some(&app.list_dir()) {
                        if let Err(e) = save(&path, &data.borrow()) {
                            problem = Some(e);
                        }
                        app.render_lists();
                        app.schedule_home();
                        app.list_rows(&editor, 0);
                        if let Some(e) = problem {
                            status.set_label(&e);
                        }
                    }
                });
            }
        ));
    }
    fn list_rows(self: &Rc<Self>, editor: &Rc<Editor>, focus: usize) {
        let (Some(body), Some(run), Some(status)) = (
            editor.body.upgrade(),
            editor.run.upgrade(),
            editor.status.upgrade(),
        ) else {
            return;
        };
        clear(&body);
        if let Some(target) = vk_import::Destination::from_filter(editor.filter.get()) {
            run.set_visible(false);
            self.transfer_rows(editor, &body, &status, target);
            return;
        }
        let list = editor.data.borrow();
        let mut songs = vec![];
        let positions: Vec<_> = list
            .items
            .iter()
            .map(|e| {
                let s = e.song()?;
                songs.push(s);
                Some(songs.len() - 1)
            })
            .collect();
        let songs = Rc::new(songs);
        let review = list.items.iter().filter(|e| e.review).count();
        let missing = list.items.iter().filter(|e| e.missed && !e.review).count();
        status.set_wrap(true);
        status.set_label(&format!(
            "Доступно · {} из {}    Проверить · {review}    Не найдено · {missing}",
            songs.len(),
            list.items.len()
        ));
        run.set_visible(list.items.iter().any(Entry::needs_match));
        run.set_label(if list.items.iter().all(|e| !e.needs_match() || e.missed) {
            "Повторить поиск"
        } else if list.items.iter().any(|e| e.missed || e.urn.is_some()) {
            "Продолжить подбор"
        } else if list
            .items
            .iter()
            .any(|e| e.link.as_deref().and_then(local_file).is_some())
        {
            "Подобрать обложки и жанры"
        } else {
            "Найти в SoundCloud"
        });
        let visible: Vec<_> = list.items.iter().enumerate().filter_map(|(i, e)| {
            let category = if e.review { 2 } else if e.missed { 3 }
                else if e.needs_match() { 4 } else { 1 };
            (editor.filter.get() == 0 || editor.filter.get() == category).then_some(i)
        }).collect();
        drop(list);
        if visible.is_empty() {
            body.append(&label("Нет записей с этим статусом", "subtitle"));
            return;
        }
        let page_focus = visible.partition_point(|&i| i < focus).min(visible.len()-1);
        let editor = editor.clone();
        self.rows(&body, visible.len(), page_focus, move |app, position| {
            let i = visible[position];
            let q = editor.data.borrow().items[i].query.clone();
            let line = if let Some(index) = positions[i] {
                app.track_row(
                    songs[index].clone(),
                    None,
                    Some((songs.clone(), index)),
                    None,
                    false,
                )
            } else {
                let line = row(8);
                line.add_css_class("track");
                let title = single_line(&q, "track-title");
                title.set_hexpand(true);
                line.append(&title);
                line
            };
            let entry = &editor.data.borrow().items[i];
            if entry.review {
                let reason = label("Проверить версию", "subtitle");
                reason.set_tooltip_text(Some(
                    "Несколько близких совпадений или другая версия. Выбери запись вручную.",
                ));
                line.append(&reason);
            } else if entry.missed {
                line.append(&label("Не найдено", "subtitle"));
            }
            if let Some(genre) = &entry.genre {
                let genre = single_line(genre, "subtitle");
                genre.set_max_width_chars(14);
                line.append(&genre);
            }
            let choose = if positions[i].is_some() {
                gtk::Button::from_icon_name("document-edit-symbolic")
            } else {
                gtk::Button::with_label("Подобрать")
            };
            choose.set_valign(gtk::Align::Center);
            choose.set_tooltip_text(Some(&format!("Выбрать версию · {q}")));
            choose.connect_clicked(glib::clone!(
                #[weak]
                app,
                #[strong]
                editor,
                move |_| app.pick_version(editor.clone(), i)
            ));
            line.append(&choose);
            line
        });
    }

    fn set_version(
        self: &Rc<Self>,
        editor: &Rc<Editor>,
        i: usize,
        song: Option<&Song>,
    ) -> Result<(), String> {
        if editor.path.parent() != Some(&self.list_dir()) || editor.body.upgrade().is_none() {
            return Err("Медиатека изменилась. Открой плейлист заново.".into());
        }
        let mut list: List = std::fs::read(&editor.path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .ok_or("Не удалось прочитать плейлист.")?;
        let e = list.items.get_mut(i).ok_or("Запись удалена.")?;
        if e.query != editor.data.borrow().items[i].query {
            return Err("Порядок записей изменился.".into());
        }
        let seconds = e.seconds;
        let genre = e.genre.clone();
        let transferred = std::mem::take(&mut e.transferred);
        let original = e.original_file.take().or_else(|| {
            e.link.as_deref().filter(|_| !e.manual).and_then(local_file).map(|u| u.to_string())
        });
        *e = Entry::new(&e.query);
        if song.is_some() {
            e.original_file = original;
        } else {
            e.link = original;
        }
        e.transferred = transferred;
        e.seconds = seconds;
        e.genre = genre;
        e.manual = song.is_some();
        if let Some(song) = song {
            e.choose(song);
        }
        save(&editor.path, &list)?;
        editor.data.replace(list);
        self.render_lists();
        self.schedule_home();
        self.list_rows(editor, i);
        Ok(())
    }

    fn pick_version(self: &Rc<Self>, editor: Rc<Editor>, i: usize) {
        let Some(win) = self.window.upgrade() else {
            return;
        };
        let dialog = gtk::Window::builder()
            .transient_for(&win)
            .modal(true)
            .destroy_with_parent(true)
            .title("Выбрать версию")
            .default_width(680)
            .default_height(win.height().clamp(420, 650) - 60)
            .build();
        dialog.add_css_class("cloudwave");
        design::inherit(&win, &dialog);
        let content = page();
        dialog.set_child(Some(&content));
        let original = editor.data.borrow().items[i].clone();
        content.append(&label(&original.query, "section-title"));
        let actions = row(8);
        let input = gtk::Entry::builder()
            .text(&original.query)
            .hexpand(true)
            .max_length(350)
            .build();
        let search = gtk::Button::with_label("Найти");
        let reset = gtk::Button::with_label("Снять выбор");
        reset.set_visible(original.link.is_some() && (original.manual || original.urn.is_some()
            || original.link.as_deref().and_then(local_file).is_none()));
        actions.append(&input);
        actions.append(&search);
        actions.append(&reset);
        content.append(&actions);
        let status = label("", "subtitle");
        content.append(&status);
        let results = column(8);
        content.append(&scroller(&results));
        let apply = Rc::new(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[weak]
            dialog,
            #[weak]
            status,
            move |song: Option<&Song>| {
                match app.set_version(&editor, i, song) {
                    Ok(()) => dialog.close(),
                    Err(e) => status.set_label(&e),
                }
            }
        ));
        reset.connect_clicked(glib::clone!(
            #[strong]
            apply,
            move |_| apply(None)
        ));
        let preview = Rc::new(player::Preview::default());
        let render = Rc::new(glib::clone!(
            #[weak]
            status,
            #[weak(rename_to=app)]
            self,
            move |target: &gtk::Box, songs: Vec<Song>| {
                for song in songs.into_iter().take(12) {
                    let line = row(10);
                    line.add_css_class("track");
                    line.append(&app.artwork(song.artwork.clone(), 42));
                    let info = column(2);
                    info.set_hexpand(true);
                    info.append(&single_line(&song.title, "track-title"));
                    info.append(&single_line(&song.author, "subtitle"));
                    line.append(&info);
                    line.append(&preview.button(&app.player, song.clone(), &status));
                    let select = gtk::Button::with_label("Выбрать");
                    select.connect_clicked(glib::clone!(
                        #[strong]
                        apply,
                        move |_| apply(Some(&song))
                    ));
                    line.append(&select);
                    target.append(&line);
                }
            }
        ));
        search.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[weak]
            results,
            #[weak]
            input,
            #[weak]
            status,
            move |_| {
                let q = input.text().trim().to_owned();
                if q.is_empty() {
                    return;
                }
                clear(&results);
                let local = app.local_matches(&q);
                let found = !local.is_empty();
                render(&results, local);
                if app.guest.get() || !app.api_enabled.get() {
                    status.set_label(if found {
                        "На устройстве"
                    } else {
                        "Нет совпадений. Добавь аудиофайлы или войди в SoundCloud."
                    });
                    return;
                }
                status.set_label("Выбери запись для этого плейлиста");
                let remote = column(8);
                results.append(&remote);
                let show = render.clone();
                app.request(
                    &remote,
                    move |api| {
                        if let Some(url) = public_link(&q) {
                            return match api.resolve(&url)? {
                                CatalogItem::Track(t) => Ok(t.song().into_iter().collect()),
                                _ => Err("Нужна ссылка на один трек.".into()),
                            };
                        }
                        Ok(finder::combine(&q, vec![], api.search(&q)?)
                            .iter()
                            .filter_map(Track::song)
                            .collect::<Vec<_>>())
                    },
                    move |_, body, songs| {
                        if songs.is_empty() {
                            body.append(&label("В SoundCloud ничего не найдено.", "subtitle"));
                        }
                        show(body, songs);
                    },
                );
            }
        ));
        input.connect_activate(glib::clone!(
            #[weak]
            search,
            move |_| search.emit_clicked()
        ));
        dialog.present();
        if original.link.as_deref().and_then(local_file).is_some()
            && !self.guest.get()
            && self.api_enabled.get()
        {
            status.set_label("Нажми «Найти», чтобы найти версию по названию в SoundCloud.");
        } else {
            search.emit_clicked();
        }
    }
}
impl App {
    pub fn local_playlist(self: &Rc<Self>, name: String, songs: &[Song]) {
        let items = songs
            .iter()
            .map(|s| {
                let mut e = Entry::new(&s.title);
                e.choose(s);
                e.manual = s.url.scheme() != "file";
                e
            })
            .collect();
        self.save_list(List { name, items })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resume_skips_completed_misses_and_manual_selections() {
        let mut list = List {
            name: "A".into(),
            items: parse("One\nTwo\nThree\nFour"),
        };
        list.items[0].manual = true;
        list.items[1].missed = true;
        list.items[2].link = Some("https://soundcloud.com/band/test".into());
        let mut restored: List =
            serde_json::from_slice(&serde_json::to_vec(&list).unwrap()).unwrap();
        assert_eq!(restored.batch(), vec![3]);
        restored.items[3].missed = true;
        assert_eq!(restored.batch(), vec![1, 3]);
    }

    #[test]
    fn metadata_never_replaces_local_source() {
        let mut e = Entry::new("One");
        e.missed = true;
        e.link = Some("file:///C:/tmp/fixture.wav".into());
        let track=serde_json::from_value(serde_json::json!({
            "title":"One", "duration":120000, "genre":"Rock", "permalink_url":"https://soundcloud.com/artist/one",
            "artwork_url":"https://i1.sndcdn.com/artworks-123-large.jpg?signature=test",
            "user":{"username":"Artist"}, "urn":"soundcloud:tracks:1"
        })).unwrap();
        e.matched(track);
        assert!(e.art.as_ref().is_some_and(|s| !s.contains('?')));
        assert_eq!(e.genre.as_deref(), Some("Rock"));
        assert!(!e.missed && !e.needs_match());
        assert_eq!(e.song().unwrap().url.scheme(), "file");
        assert!(e.song().unwrap().urn.is_none());
    }

    #[test]
    fn private_html_import_keeps_metadata_only() {
        let path = std::env::temp_dir().join(glib::uuid_string_random().as_str());
        std::fs::write(&path, r#"<div data-audio='[1,2,"sensitive","Track","Artist",185]'>remixsid=hidden</div>"#).unwrap();
        let data = read_text(path.clone()).unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(!data.contains("sensitive") && !data.contains("hidden"));
        let list = parse(&data);
        assert_eq!(list[0].query, "Artist Track");
        assert_eq!(list[0].seconds, Some(185));
    }

    #[test]
    fn csv_preserves_spotify_rows_with_remote_links() {
        let rows = parse(
            "Track URI,Track Name,Artist Name(s),Duration (ms),Genres,URL\nspotify:track:1,Name,Band,26000,Rock,https://open.spotify.com/track/1",
        );
        assert_eq!(rows[0].genre.as_deref(), Some("Rock"));
        assert_eq!(rows[0].seconds, Some(26));
        assert_eq!(seconds("1:02:03.4"), Some(3723));
        assert_eq!(seconds("PT1H2M3S"), Some(3723));
        assert!(rows[0].link.is_none());
    }

    #[test]
    fn playlist_round_trip() {
        let dir = std::env::temp_dir().join(glib::uuid_string_random().as_str());
        let path = dir.join("saved.json");
        let mut items = parse("Artist — One\nArtist — Two");
        items[0].link = Some("https://soundcloud.com/artist/one".into());
        save(
            &path,
            &List {
                name: "Из ВК".into(),
                items,
            },
        )
        .unwrap();
        let saved: List = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved.items.len(), 2);
        assert!(saved.items[0].song().is_some());
        assert_eq!(saved.items[1].query, "Artist — Two");
        assert!(saved.items[1].song().is_none());
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn vk_input() {
        for text in [
            "A — One\nB - Two",
            "Artist;Title\nA;One\nB;Two",
            "One\nA\n3:20\nTwo\nB\n2:10",
            r#"{"response":{"items":[{"artist":"A","title":"One"},{"artist":"B","title":"Two"}]}}"#,
            "#EXTM3U\n#EXTINF:1,A - One\nhttps://example.com/1\n#EXTINF:1,B - Two\nfile:///tmp/x",
        ] {
            let e = parse(text);
            assert_eq!(e.len(), 2);
            assert!(e.iter().all(|t| t.link.is_none()));
            assert!(e[0].query.contains("One"));
        }
        let list = parse("Artist,Title\n\"A, B\",\"Name, part \"\"2\"\"\"\nC,");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].query, "A, B Name, part \"2\"");
        assert!(parse("https://vk.com/music/playlist/1").is_empty());
        assert!(local_file("file:///C:/tmp/demo.wav").is_some());
        assert!(local_file("file:///C:/tmp/no.txt").is_none());
    }
    #[test]
    fn duration_and_manual_selection_survive_reload() {
        let mut entry =
            parse("Artist Name(s),Track Name,Duration (ms)\nExample,Song,143000").remove(0);
        assert_eq!(entry.seconds, Some(143));
        assert_eq!(seconds("PT2M23S"), Some(143));
        entry.link = Some("file:///C:/tmp/fixture.wav".into());
        entry.manual = true;
        let restored: Entry = serde_json::from_slice(&serde_json::to_vec(&entry).unwrap()).unwrap();
        assert!(!restored.needs_match());
        assert_eq!(restored.seconds, Some(143));
    }

    fn button(widget: &gtk::Widget, name: &str) -> Option<gtk::Button> {
        if let Some(b) = widget.downcast_ref::<gtk::Button>()
            && (b.label().as_deref() == Some(name) || b.icon_name().as_deref() == Some(name))
        {
            return Some(b.clone());
        }
        let mut next = widget.first_child();
        while let Some(w) = next {
            if let Some(b) = button(&w, name) {
                return Some(b);
            }
            next = w.next_sibling();
        }
        None
    }

    #[test]
    #[ignore = "GTK, локальная медиатека и импорт ВК без сети"]
    fn edit_import() {
        gtk::disable_setlocale();
        gtk::test_synced(|| {
            let application = gtk::Application::builder()
                .application_id(APP_ID)
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            application.register(gio::Cancellable::NONE).unwrap();
            let app = build_window(&application, false);
            let win = app.window.upgrade().unwrap();
            let root = std::env::temp_dir().join(glib::uuid_string_random().as_str());
            app.library
                .replace(Library::open(root.join("guest/bookmarks.json")));
            app.guest.set(true);
            let dir = app.list_dir();
            let mut song = Entry::new("North — Air");
            song.link = Some("file:///C:/tmp/fixture.wav".into());
            save(
                &dir.join("files.json"),
                &List {
                    name: "Local".into(),
                    items: vec![song],
                },
            )
            .unwrap();
            let list = List {
                name: "Из ВК".into(),
                items: parse("North — Air\nSouth — Sun"),
            };
            let path = dir.join("vk.json");
            save(&path, &list).unwrap();
            let read = || serde_json::from_slice::<List>(&std::fs::read(&path).unwrap()).unwrap();
            let dialog = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Window>().ok())
                    .find(|w| {
                        w.transient_for().as_ref() == Some(win.upcast_ref()) && w.is_visible()
                    })
                    .unwrap()
            };
            let wait = || glib::timeout_future(std::time::Duration::from_millis(220));
            glib::MainContext::default().block_on(async {
                app.render_lists();
                assert_eq!(app.local_matches("nort ai").len(), 1);
                app.open_list(path.clone(), list);
                wait().await;
                let filter = || app.details.last_child().unwrap().prev_sibling().unwrap()
                    .last_child().unwrap().downcast::<gtk::DropDown>().unwrap();
                let mark = || app.details.last_child().unwrap().first_child().unwrap()
                    .next_sibling().unwrap().last_child().unwrap()
                    .downcast::<gtk::CheckButton>().unwrap();
                filter().set_selected(5);
                let only_remaining = || app.details.last_child().unwrap().first_child().unwrap()
                    .last_child().unwrap().last_child().unwrap().downcast::<gtk::CheckButton>().unwrap();
                assert!(button(app.details.upcast_ref(), "Сверить с файлом…").is_some());
                only_remaining().set_active(true);
                mark().set_active(true);
                assert!(!mark().is_active());
                assert!(only_remaining().is_active());
                only_remaining().set_active(false);
                assert!(mark().is_active());
                assert!(read().items[0].transferred == [vk_import::Destination::Vk]);
                filter().set_selected(6);
                assert!(!mark().is_active());
                mark().set_active(true);
                app.open_list(path.clone(), read());
                filter().set_selected(6);
                assert!(mark().is_active());
                mark().set_active(false);
                assert!(read().items[0].transferred == [vk_import::Destination::Vk]);
                filter().set_selected(0);
                button(app.details.upcast_ref(), "Подобрать")
                    .unwrap()
                    .emit_clicked();
                wait().await;
                let preview = button(dialog().upcast_ref(), "media-playback-start-symbolic").unwrap();
                let generation = app.player.generation_id();
                preview.emit_clicked();
                preview.emit_clicked();
                assert_eq!(app.player.generation_id(), generation);
                button(dialog().upcast_ref(), "Выбрать")
                    .unwrap()
                    .emit_clicked();
                wait().await;
                assert_eq!(read().items[0].song().unwrap().url.scheme(), "file");
                assert!(read().items[1].song().is_none());
                button(app.details.upcast_ref(), "document-edit-symbolic")
                    .unwrap()
                    .emit_clicked();
                wait().await;
                button(dialog().upcast_ref(), "Снять выбор")
                    .unwrap()
                    .emit_clicked();
                wait().await;
                assert!(read().items[0].song().is_none());
                assert_eq!(read().items[0].query, "North — Air");
                assert!(read().items[0].transferred == [vk_import::Destination::Vk]);
                let files = dir.join("files.json");
                let local_list = || serde_json::from_slice::<List>(&std::fs::read(&files).unwrap()).unwrap();
                let mut matched = local_list();
                matched.items[0].urn = Some("soundcloud:tracks:1".into());
                save(&files, &matched).unwrap();
                app.open_list(files.clone(), matched);
                wait().await;
                button(app.details.upcast_ref(), "document-edit-symbolic").unwrap().emit_clicked();
                wait().await;
                button(dialog().upcast_ref(), "Снять выбор").unwrap().emit_clicked();
                wait().await;
                assert_eq!(local_list().items[0].song().unwrap().url.scheme(), "file");
                assert!(local_list().items[0].urn.is_none());
                let local = app.personal_mixes().remove(0);
                assert!(local.is_local());
                app.play_mix(local, false);
                assert!(
                    button(app.details.upcast_ref(), "media-playback-start-symbolic").is_some()
                );
                app.library
                    .replace(Library::open(root.join("other/bookmarks.json")));
                app.render_lists();
                assert!(app.local_songs.borrow().is_empty());
                assert!(app.imports.first_child().is_none());
                assert!(app.personal_mixes().is_empty());
            });
            win.close();
            std::fs::remove_dir_all(root).unwrap();
        });
    }
}
