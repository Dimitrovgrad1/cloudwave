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
fn trim(dir: &Path, limit: u64) {
    let mut items = vec![];
    let mut total = 0;
    for f in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = f.path();
        if p.extension().is_some_and(|x| x == "mp3")
            && let Ok(m) = f.metadata()
        {
            total += m.len();
            items.push((m.modified().ok(), p, m.len()))
        }
    }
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
    if to.is_file() {
        return Some(());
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
        self.download_set(songs, None)
    }
    pub fn download_set(
        self: &Rc<Self>,
        songs: Vec<Song>,
        list: Option<(String, Option<Url>)>,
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
            b.set_sensitive(false);
            b.set_label("Загрузка…");
            let b = b.clone();
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || {
                    let _guard = WRITER.lock().ok()?;
                    let link = list.as_ref().and_then(|(_, u)| u.clone());
                    if let Some((path, _)) = list {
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
                    let mut count = 0;
                    let mut order = Vec::new();
                    for song in songs {
                        let url = song.url.clone();
                        if cache(&session, profile, &dir, song, limit).is_some() {
                            order.push(url);
                            count += 1
                        }
                    }
                    if let Some(link) = link.filter(|_| count > 0) {
                        let entries = order
                            .iter()
                            .filter(|url| path(&dir, url).is_file())
                            .map(Url::as_str)
                            .collect::<Vec<_>>();
                        count = entries.len();
                        settings::save(
                            playlist_index(&dir, &link),
                            &serde_json::to_vec(&entries).ok()?,
                        );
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
        let mut songs = vec![];
        for f in fs::read_dir(dir.join("offline"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if !f.path().extension().is_some_and(|v| v == "json") {
                continue;
            }
            if let Ok(b) = fs::read(f.path())
                && let Ok((url, title, author, urn, _)) =
                    serde_json::from_slice::<(String, String, String, Option<String>, String)>(&b)
                && let Some(url) = public_link(&url)
                && path(&dir, &url).is_file()
            {
                songs.push(Song {
                    url,
                    title,
                    author,
                    urn,
                    artwork: None,
                })
            }
        }
        let v = Rc::new(songs);
        if v.is_empty() {
            body.append(&label("Кэш пуст", "subtitle"))
        }
        for (i, s) in v.iter().enumerate() {
            body.append(&self.track_row(s.clone(), None, Some((v.clone(), i)), None, false))
        }
        win.present();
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
                    let local = read_playlist(&dir, &url);
                    if !local.is_empty() {
                        return local;
                    }
                    if let Some(CatalogItem::Playlist(l)) = session
                        .lock()
                        .ok()
                        .and_then(|mut s| s.as_mut()?.resolve(&url).ok())
                    {
                        return l.tracks.iter().filter_map(Track::song).collect();
                    }
                    Vec::new()
                })
                .await;
                if a.cloud_epoch.get() != epoch || a.player.generation_id() != id {
                    return;
                }
                if let Ok(v) = list
                    && !v.is_empty()
                {
                    a.player.start_queue((Rc::new(v), 0));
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
    trim(&d, 2);
    assert!(
        !d.join("one.mp3").exists()
            && !d.join("one.json").exists()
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
