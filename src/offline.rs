use super::*;
use std::{fs, io::Read, path::Path, process::Command};
pub fn key(url: &Url) -> String {
    glib::compute_checksum_for_string(glib::ChecksumType::Sha256, url.as_str())
        .unwrap()
        .into()
}
pub fn path(dir: &Path, url: &Url) -> PathBuf {
    dir.join("offline").join(key(url)).with_extension("mp3")
}
static WRITER: Mutex<()> = Mutex::new(());
fn managed(file: &Path) -> Option<Song> {
    let meta = file.with_extension("json");
    let stem = file.file_stem()?.to_str()?;
    if file.extension()? != "mp3"
        || stem.len() != 64
        || !fs::symlink_metadata(file).is_ok_and(|m| m.is_file())
        || !fs::symlink_metadata(&meta).is_ok_and(|m| m.is_file() && m.len() <= 65536)
    {
        return None;
    }
    let (link, title, author, urn, _) =
        serde_json::from_slice::<(String, String, String, Option<String>, String)>(
            &fs::read(meta).ok()?,
        )
        .ok()?;
    let url = public_link(&link)?;
    (stem == key(&url)).then_some(Song {
        url,
        title,
        author,
        urn,
        artwork: None,
    })
}
fn inventory(dir: &Path) -> (Vec<Song>, u64) {
    let mut songs = vec![];
    let mut size = 0;
    for file in fs::read_dir(dir).into_iter().flatten().flatten() {
        if let Some(song) = managed(&file.path())
            && let Ok(meta) = file.metadata()
        {
            size += meta.len();
            songs.push(song);
        }
    }
    songs.sort_by_cached_key(|s| (s.author.to_lowercase(), s.title.to_lowercase()));
    (songs, size)
}
pub fn usage(dir: PathBuf, status: &gtk::Label) {
    let weak = status.downgrade();
    glib::spawn_future_local(async move {
        if let Ok((songs, size)) =
            gio::spawn_blocking(move || inventory(&dir.join("offline"))).await
            && let Some(status) = weak.upgrade()
        {
            status.set_label(&format!(
                "В кэше · {} треков · {:.1} МБ",
                songs.len(),
                size as f64 / 1048576.
            ));
        }
    });
}
fn trim(dir: &Path, limit: u64) {
    if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return;
    }
    let mut items = vec![];
    let mut total = 0;
    for f in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = f.path();
        if p.extension().is_some_and(|x| x == "mp3")
            && p.file_stem().is_some_and(|s| s.len() == 64)
            && let Ok(m) = f.metadata()
        {
            total += m.len();
            items.push((m.modified().ok(), p, m.len()))
        }
    }
    if total <= limit {
        return;
    }
    items.retain(|(_, p, n)| {
        if managed(p).is_some() {
            true
        } else {
            total -= n;
            false
        }
    });
    items.sort();
    for (_, p, n) in items {
        if total <= limit {
            break;
        }
        if fs::remove_file(&p).is_ok() {
            total -= n;
            let _ = fs::remove_file(p.with_extension("json"));
        }
    }
}
fn cache(
    session: &Mutex<Option<Session>>,
    profile: Option<u64>,
    dir: &Path,
    s: Song,
    limit: u64,
) -> Option<()> {
    let to = path(dir, &s.url);
    if to.exists() {
        return managed(&to).map(|_| ());
    }
    let (link, track) = {
        let mut lock = session.lock().ok()?;
        let api = lock.as_mut()?;
        if api.profile().and_then(|u| u.id()) != profile {
            return None;
        }
        let t = api.track(&s).ok()?;
        (api.download_url(t.urn.as_deref()?)?, t)
    };
    let root = to.parent()?;
    fs::create_dir_all(root).ok()?;
    let raw = to.with_extension("source");
    let cover = to.with_extension("jpg");
    let tmp = to.with_extension("part");
    let result = (|| {
        let client = network::client()
            .timeout(std::time::Duration::from_secs(120))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .ok()?;
        use crate::network::Dispatch;
        let r = client
            .get(link)
            .timeout(std::time::Duration::from_secs(120))
            .transmit()
            .ok()?
            .error_for_status()
            .ok()?;
        if !r.status().is_success() {
            return None;
        }
        let mut file = fs::File::create(&raw).ok()?;
        let size = std::io::copy(&mut r.take(limit + 1), &mut file).ok()?;
        drop(file);
        if size == 0 || size > limit {
            return None;
        }
        #[cfg(target_os = "linux")]
        let mut cmd = Command::new("ffmpeg");
        #[cfg(target_os = "windows")]
        let mut cmd = {
            use std::os::windows::process::CommandExt;
            let mut c = Command::new(std::env::current_exe().ok()?.with_file_name("ffmpeg.exe"));
            c.creation_flags(0x08000000);
            c
        };
        cmd.args([
            "-nostdin",
            "-loglevel",
            "error",
            "-y",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            "mp3,wav,flac,ogg,mov,mp4,m4a,3gp,3g2,mj2,aac,aiff",
            "-i",
        ])
        .arg(&raw);
        if let Some(b) = track.artwork().and_then(fetch_artwork) {
            fs::write(&cover, b).ok()?;
            cmd.args(["-f", "image2", "-pattern_type", "none", "-i"])
                .arg(&cover)
                .args([
                    "-map",
                    "0:a:0",
                    "-map",
                    "1:v:0",
                    "-c:v",
                    "mjpeg",
                    "-disposition:v",
                    "attached_pic",
                ]);
        } else {
            cmd.args(["-map", "0:a:0"]);
        }
        let genre = track.genre.unwrap_or_default();
        let out = cmd
            .args([
                "-map_metadata",
                "-1",
                "-metadata",
                &format!("title={}", s.title),
                "-metadata",
                &format!("artist={}", s.author),
                "-metadata",
                &format!("genre={genre}"),
                "-c:a",
                "libmp3lame",
                "-q:a",
                "2",
                "-f",
                "mp3",
            ])
            .arg(&tmp)
            .output()
            .ok()?;
        if !out.status.success() || fs::metadata(&tmp).ok()?.len() > limit {
            return None;
        }
        let data = serde_json::json!([s.url.as_str(), s.title, s.author, s.urn, genre]);
        if !settings::save(to.with_extension("json"), data.to_string().as_bytes()) {
            return None;
        }
        fs::rename(&tmp, &to).ok()?;
        trim(root, limit);
        Some(())
    })();
    for p in [raw, cover, tmp] {
        let _ = fs::remove_file(p);
    }
    result
}
impl App {
    pub fn download(self: &Rc<Self>, songs: Vec<Song>) -> gtk::Button {
        self.download_set(songs, None, None)
    }
    pub fn download_set(
        self: &Rc<Self>,
        songs: Vec<Song>,
        list: Option<String>,
        link: Option<Url>,
    ) -> gtk::Button {
        let b = gtk::Button::with_label("↓ Офлайн");
        b.set_tooltip_text(Some("Скачать разрешённые треки · нужен FFmpeg"));
        let weak = Rc::downgrade(self);
        b.connect_clicked(move |b| {
            let Some(a) = weak.upgrade() else { return };
            let dir = a.player.profile.borrow().clone();
            let limit = a.player.prefs.borrow().cache as u64 * 1024 * 1024 * 1024;
            let session = a.session.clone();
            let profile = a
                .account
                .borrow()
                .user
                .as_ref()
                .and_then(soundcloud::User::id);
            let mut songs = songs.clone();
            let list = list.clone();
            let link = link.clone();
            b.set_sensitive(false);
            b.set_label("Загрузка…");
            let b = b.clone();
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || {
                    let _guard = WRITER.lock().ok()?;
                    if let Some(path) = list {
                        let mut next = None;
                        let mut seen = std::collections::HashSet::new();
                        loop {
                            let page = {
                                let mut guard = session.lock().ok()?;
                                let api = guard.as_mut()?;
                                if api.profile().and_then(|u| u.id()) != profile {
                                    return None;
                                }
                                api.page(&path, next).ok()?
                            };
                            songs.extend(page.tracks.iter().filter_map(Track::song));
                            next = page.next;
                            if next.is_none() {
                                break;
                            }
                            if !seen.insert(next.clone()) {
                                return None;
                            }
                        }
                    }
                    let n = songs.len();
                    let mut order = Vec::new();
                    for song in songs {
                        let url = song.url.clone();
                        if cache(&session, profile, &dir, song, limit).is_some() {
                            order.push(url);
                        }
                    }
                    order.retain(|url| path(&dir, url).is_file());
                    let count = order.len();
                    if let Some(link) = link.filter(|_| count > 0) {
                        let entries = order.iter().map(Url::as_str).collect::<Vec<_>>();
                        if !settings::save(
                            playlist_index(&dir, &link),
                            &serde_json::to_vec(&entries).ok()?,
                        ) {
                            return None;
                        }
                    }
                    Some((count, n))
                })
                .await;
                b.set_sensitive(true);
                b.set_label(&match result {
                    Ok(Some((n, total))) if n > 0 => format!("Скачано {n} из {total}"),
                    _ => "Нет доступных файлов · проверь FFmpeg".into(),
                });
            });
        });
        b
    }
    pub fn offline_list(self: &Rc<Self>) {
        let Some(w) = self.window.upgrade() else {
            return;
        };
        let body = page();
        let parent = w
            .application()
            .and_then(|a| a.active_window())
            .unwrap_or_else(|| w.clone().upcast());
        let win = gtk::Window::builder()
            .transient_for(&parent)
            .title("Офлайн")
            .default_width(650)
            .default_height(420)
            .child(&scroller(&body))
            .build();
        let dir = self.player.profile.borrow().clone();
        let loading = label("Читаем кэш…", "subtitle");
        body.append(&loading);
        win.present();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let folder = dir.join("offline");
            let Ok((songs, size)) = gio::spawn_blocking(move || inventory(&folder)).await else {
                loading.set_label("Не удалось прочитать кэш");
                return;
            };
            let Some(app) = weak.upgrade() else { return };
            if body.root().is_none() || dir != *app.player.profile.borrow() {
                return;
            }
            if songs.is_empty() {
                loading.set_label("Кэш пуст");
                return;
            }
            loading.set_label(&format!(
                "Офлайн · {} треков · {:.1} МБ",
                songs.len(),
                size as f64 / 1048576.
            ));
            let v = Rc::new(songs);
            app.rows(&body, v.len(), 0, move |a, i| {
                a.track_row(v[i].clone(), None, Some((v.clone(), i)), None, false)
            });
        });
    }
    pub fn folder(self: &Rc<Self>) {
        let Some(win) = self.window.upgrade() else {
            return;
        };
        let a = self.clone();
        let profile = self.cloud_epoch.get();
        glib::spawn_future_local(async move {
            let Ok(f) = gtk::FileDialog::new()
                .select_folder_future(Some(&win))
                .await
            else {
                return;
            };
            let Some(dir) = f.path() else { return };
            let name = dir
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let songs = gio::spawn_blocking(move || {
                let mut v = vec![];
                let mut todo = vec![dir];
                while let Some(d) = todo.pop() {
                    for e in fs::read_dir(d).into_iter().flatten().flatten() {
                        let Ok(t) = e.file_type() else { continue };
                        let path = e.path();
                        if t.is_dir() {
                            todo.push(path)
                        } else if t.is_file()
                            && let Ok(u) = Url::from_file_path(&path)
                            && let Some(url) = import::local_file(u.as_str())
                        {
                            v.push(Song {
                                url,
                                title: path
                                    .file_stem()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .into(),
                                author: "На устройстве".into(),
                                artwork: None,
                                urn: None,
                            });
                        }
                    }
                }
                v.sort_by(|x, y| x.url.as_str().cmp(y.url.as_str()));
                v
            })
            .await;
            if let Ok(v) = songs
                && profile == a.cloud_epoch.get()
                && !v.is_empty()
            {
                a.local_playlist(name, &v)
            }
        });
    }
    pub fn link(self: &Rc<Self>, text: &str) -> bool {
        let Some(url) = public_link(text).or_else(|| public_link(&format!("https://{text}")))
        else {
            return false;
        };
        if url.path().starts_with("/discover/sets/") {
            return false;
        }
        if url.path().contains("/sets/") {
            let session = self.session.clone();
            let dir = self.player.profile.borrow().clone();
            let a = self.clone();
            let epoch = a.cloud_epoch.get();
            let id = a.player.generation_id();
            glib::spawn_future_local(async move {
                let list = gio::spawn_blocking(move || {
                    if let Some(CatalogItem::Playlist(l)) = session
                        .lock()
                        .ok()
                        .and_then(|mut s| s.as_mut()?.resolve(&url).ok())
                    {
                        let songs: Vec<_> = l.tracks.iter().filter_map(Track::song).collect();
                        if !songs.is_empty() {
                            return (songs, false);
                        }
                    }
                    (read_playlist(&dir, &url), true)
                })
                .await;
                if a.cloud_epoch.get() != epoch || a.player.generation_id() != id {
                    return;
                }
                if let Ok((v, cached)) = list
                    && !v.is_empty()
                {
                    let count = v.len();
                    a.player.start_queue((Rc::new(v), 0));
                    if cached {
                        a.player.status.set_label(&format!("Из кэша · доступно треков — {count}"));
                    }
                    return;
                }
                a.player.status.set_label("Плейлист недоступен")
            });
            return true;
        }
        if self.player.is_playing() && self.player.song().is_some_and(|s| s.url == url) {
            return true;
        }
        let mut song = Song {
            title: link_title(&url),
            author: "SoundCloud".into(),
            artwork: None,
            urn: None,
            url,
        };
        if let Ok(b) =
            fs::read(path(&self.player.profile.borrow(), &song.url).with_extension("json"))
            && let Ok((_, title, author, urn, _)) =
                serde_json::from_slice::<(String, String, String, Option<String>, String)>(&b)
        {
            song.title = title;
            song.author = author;
            song.urn = urn
        }
        self.player.start_queue((Rc::new(vec![song]), 0));
        true
    }
}

fn playlist_index(dir: &Path, u: &Url) -> PathBuf {
    dir.join("offline")
        .join("playlists")
        .join(key(u))
        .with_extension("json")
}
fn read_playlist(dir: &Path, u: &Url) -> Vec<Song> {
    let Some(entries) = fs::read(playlist_index(dir, u))
        .ok()
        .and_then(|v| serde_json::from_slice::<Vec<String>>(&v).ok())
    else {
        return vec![];
    };
    entries
        .into_iter()
        .filter_map(|s| {
            let url = public_link(&s)?;
            let file = path(dir, &url);
            if !file.is_file() {
                return None;
            }
            let meta = fs::read(file.with_extension("json")).ok()?;
            let (source, title, author, urn, _) =
                serde_json::from_slice::<(String, String, String, Option<String>, String)>(&meta)
                    .ok()?;
            (public_link(&source)? == url).then_some(Song {
                url,
                title,
                author,
                urn,
                artwork: None,
            })
        })
        .collect()
}

pub fn enforce(dir: PathBuf, limit: u32) {
    if cfg!(test) {
        return;
    }
    std::thread::spawn(move || {
        if let Ok(_lock) = WRITER.lock() {
            trim(&dir.join("offline"), limit as u64 * 1024 * 1024 * 1024)
        }
    });
}
#[test]
fn trim_removes_only_managed_files() {
    let d = std::env::temp_dir().join(glib::uuid_string_random().as_str());
    fs::create_dir_all(&d).unwrap();
    for name in ["one.mp3", "one.json", "original.flac"] {
        fs::write(d.join(name), b"audio").unwrap()
    }
    let url = public_link("https://soundcloud.com/user/valid").unwrap();
    let owned = d.join(key(&url)).with_extension("mp3");
    let other = d.join("a".repeat(64)).with_extension("mp3");
    for file in [&owned, &other] {
        fs::write(file, b"audio").unwrap();
        fs::write(
            file.with_extension("json"),
            serde_json::json!([url.as_str(), "test", "artist", null, ""]).to_string(),
        )
        .unwrap();
    }
    let (tracks, size) = inventory(&d);
    assert_eq!(tracks.len(), 1);
    assert_eq!(size, 5);
    trim(&d, 2);
    assert!(!owned.exists() && !owned.with_extension("json").exists());
    assert!(other.exists() && other.with_extension("json").exists());
    assert!(
        d.join("one.mp3").exists()
            && d.join("one.json").exists()
            && d.join("original.flac").is_file()
    );
    fs::remove_dir_all(d).unwrap()
}

#[test]
fn offline_playlist_keeps_order_and_skips_evicted_or_untrusted_entries() {
    let root = std::env::temp_dir().join(glib::uuid_string_random().as_str());
    let link = public_link("https://soundcloud.com/artist/sets/music").unwrap();
    let index = playlist_index(&root, &link);
    fs::create_dir_all(index.parent().unwrap()).unwrap();
    let urls = [
        "https://soundcloud.com/a/b",
        "file:///etc/hosts",
        "https://soundcloud.com/a/c",
        "https://soundcloud.com/a/d",
    ];
    fs::write(index, serde_json::to_vec(&urls).unwrap()).unwrap();
    for &source in &[urls[0], urls[3]] {
        let file = path(&root, &public_link(source).unwrap());
        fs::write(&file, b"local-fixture").unwrap();
        fs::write(
            file.with_extension("json"),
            serde_json::json!([source, "Song", "Artist", null, ""]).to_string(),
        )
        .unwrap();
    }
    let songs = read_playlist(&root, &link);
    assert_eq!(
        songs.iter().map(|s| s.url.as_str()).collect::<Vec<_>>(),
        [urls[0], urls[3]]
    );
    fs::remove_dir_all(root).unwrap();
}
