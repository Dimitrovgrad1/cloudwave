use super::*;
use crate::{
    import::local_file,
    soundcloud::{public_link, track_id},
};
use serde::{Deserialize, Serialize};
use std::path::Path;

const LIMIT: u64 = 16 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
struct Record {
    url: String,
    title: String,
    author: String,
    urn: Option<String>,
}

fn location(s: &str) -> Option<reqwest::Url> {
    local_file(s).or_else(|| {
        let u = public_link(s)?;
        // Private share links can contain a secret in a third path component.
        (u.host_str() == Some("soundcloud.com") && u.path_segments()?.count() == 2).then_some(u)
    })
}
impl Record {
    fn capture(song: &Song) -> Option<Self> {
        let url = location(song.url.as_str())?;
        let urn = song
            .urn
            .clone()
            .filter(|v| url.scheme() == "https" && track_id(v).is_ok());
        Some(Self {
            url: url.into(),
            title: song.title.clone(),
            author: song.author.clone(),
            urn,
        })
    }
    fn song(self) -> Option<Song> {
        let url = location(&self.url)?;
        if url.scheme() == "file" && !url.to_file_path().ok()?.is_file() {
            return None;
        }
        Some(Song {
            urn: self
                .urn
                .filter(|v| url.scheme() == "https" && track_id(v).is_ok()),
            url,
            title: self.title,
            author: self.author,
            artwork: None,
        })
    }
}
#[derive(Serialize, Deserialize)]
struct Snapshot {
    version: u8,
    tracks: Vec<Option<Record>>,
    index: usize,
    seconds: f64,
    repeat: bool,
    shuffle: bool,
    mix: Option<(String, u64)>,
}
impl Snapshot {
    fn read(path: &Path) -> Option<(Self, Vec<Song>)> {
        let stat = std::fs::symlink_metadata(path).ok()?;
        if !stat.is_file() || stat.len() > LIMIT {
            return None;
        }
        let mut state: Self = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        if state.version != 1
            || state.index >= state.tracks.len()
            || !state.seconds.is_finite()
            || state.seconds < 0.
        {
            return None;
        }
        let mut songs = vec![];
        let mut selected = None;
        let mut before = 0;
        for (i, record) in std::mem::take(&mut state.tracks).into_iter().enumerate() {
            let Some(song) = record.and_then(Record::song) else {
                continue;
            };
            if i < state.index {
                before += 1;
            }
            if i == state.index {
                selected = Some(songs.len());
            }
            songs.push(song);
        }
        if songs.is_empty() {
            return None;
        }
        if selected.is_none() {
            state.seconds = 0.;
        }
        state.index = selected.unwrap_or_else(|| before.min(songs.len() - 1));
        Some((state, songs))
    }
}
impl Player {
    pub fn save_queue(&self) -> bool {
        cfg!(test) || self.save_to(&self.profile.borrow().join("queue.json"))
    }
    fn save_to(&self, path: &Path) -> bool {
        if !self.prefs.borrow().resume || self.prefs.borrow().streamer {
            return true;
        }
        let Some(song) = self.song() else { return true };
        let (songs, index) = self
            .queue()
            .filter(|(v, i)| v.get(*i).is_some_and(|s| s.url == song.url))
            .unwrap_or_else(|| (Rc::new(vec![song]), 0));
        let pos = if self.loaded.get() {
            self.seek.value()
        } else {
            self.start_at.get()
        };
        let snapshot = Snapshot {
            version: 1,
            tracks: songs.iter().map(Record::capture).collect(),
            index,
            seconds: if self.loaded.get() && self.seek.adjustment().upper() - pos < 4. {
                0.
            } else {
                pos
            },
            repeat: self.repeat.is_active(),
            shuffle: self.shuffle.is_active(),
            mix: self
                .store
                .source(&songs)
                .filter(|(key, _)| !key.contains(['?', '#']) && !key.contains("/s-")),
        };
        if !serde_json::to_vec(&snapshot).is_ok_and(|bytes| {
            bytes.len() as u64 <= LIMIT && crate::settings::write_private(path.into(), &bytes)
        }) {
            crate::system::event("Не удалось сохранить очередь");
            return false;
        }
        true
    }
    pub fn restore_queue(self: &Rc<Self>) {
        if cfg!(test) {
            return;
        }
        self.restore_from_profile();
    }
    fn restore_from_profile(self: &Rc<Self>) {
        if !self.prefs.borrow().resume || self.prefs.borrow().streamer || self.song().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let generation = self.generation_id();
        let dir = self.profile.borrow().clone();
        let path = dir.join("queue.json");
        glib::spawn_future_local(async move {
            let Ok(Some((state, songs))) = gio::spawn_blocking(move || Snapshot::read(&path)).await
            else {
                return;
            };
            let Some(p) = weak.upgrade() else { return };
            if p.generation_id() != generation
                || *p.profile.borrow() != dir
                || p.song().is_some()
                || !p.prefs.borrow().resume
                || p.prefs.borrow().streamer
            {
                return;
            }
            let q = Rc::new(songs);
            if let Some((key, version)) = state.mix {
                p.store.restore_binding(&q, key, version);
            }
            let s = q[state.index].clone();
            p.title.set_label(&s.title);
            p.title.set_tooltip_text(Some(&s.title));
            p.set_status(&format!("Продолжить · {}", s.author));
            p.position
                .set_label(&format_duration((state.seconds * 1000.) as u64));
            p.current.replace(Some(s));
            p.start_at.set(state.seconds);
            p.repeat.set_active(state.repeat);
            p.shuffle.set_active(state.shuffle);
            p.replace_queue((q, state.index));
            p.toggle.set_sensitive(true);
            // Do not call on_queue: it marks the song as played before Play is pressed.
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "GTK, temporary profiles and no network"]
    fn queue_restart() {
        gtk::disable_setlocale();
        gtk::test_synced(|| {
            let folder = std::env::temp_dir().join(glib::uuid_string_random().as_str());
            std::fs::create_dir_all(&folder).unwrap();
            let src = Player::new(Default::default());
            let mut tracks = vec![];
            for id in 0..4 {
                let file = folder.join(format!("{id}.wav"));
                if id != 0 {
                    std::fs::write(&file, b"fixture").unwrap();
                }
                tracks.push(Song {
                    url: reqwest::Url::from_file_path(file).unwrap(),
                    title: id.to_string(),
                    author: "Artist".into(),
                    artwork: None,
                    urn: None,
                });
            }
            src.current.replace(Some(tracks[2].clone()));
            src.replace_queue((Rc::new(tracks), 2));
            src.start_at.set(31.);
            src.shuffle.set_active(true);
            src.repeat.set_active(true);
            let path = folder.join("queue.json");
            assert!(src.save_to(&path));
            assert!(!path.exists());
            src.prefs.borrow_mut().resume = true;
            assert!(!src.save_to(&folder.join("1.wav/queue.json")));
            assert!(src.save_to(&path));
            let player = Player::new(Default::default());
            player.prefs.borrow_mut().resume = true;
            player.profile.replace(folder.clone());
            glib::MainContext::default().block_on(async {
                player.restore_from_profile();
                player.profile.replace(folder.join("other"));
                glib::timeout_future(Duration::from_millis(80)).await;
                assert!(player.queue().is_none());
                player.profile.replace(folder.clone());
                player.restore_from_profile();
                for _ in 0..50 {
                    glib::timeout_future(Duration::from_millis(20)).await;
                    if player.queue().is_some() {
                        break;
                    }
                }
                let (v, i) = player.queue().unwrap();
                assert_eq!((v.len(), i, player.start_at.get()), (3, 1, 31.));
                assert_eq!(player.song().unwrap().title, "2");
                assert!(player.shuffle.is_active() && player.repeat.is_active());
                assert!(player.toggle.is_sensitive() && !player.is_playing());
            });
            std::fs::remove_dir_all(folder).unwrap();
        });
    }
    #[test]
    fn queue_filters_secrets_and_keeps_duplicates() {
        let song = Song {
            title: "Track".into(),
            author: "Artist".into(),
            url: reqwest::Url::parse("https://soundcloud.com/test/t?secret_token=hidden").unwrap(),
            urn: Some("soundcloud:tracks:9".into()),
            artwork: None,
        };
        let mut snapshot = Snapshot {
            version: 1,
            tracks: vec![None, Record::capture(&song), None, Record::capture(&song)],
            index: 3,
            seconds: 44.,
            shuffle: true,
            repeat: false,
            mix: None,
        };
        let path = std::env::temp_dir().join(glib::uuid_string_random().as_str());
        let bytes = serde_json::to_string(&snapshot).unwrap();
        assert!(!bytes.contains("hidden"));
        assert!(location("https://soundcloud.com/user/song/s-secret").is_none());
        assert!(location("https://i1.sndcdn.com/song.mp3").is_none());
        std::fs::write(&path, bytes).unwrap();
        let (state, list) = Snapshot::read(&path).unwrap();
        assert_eq!((state.index, state.seconds, list.len()), (1, 44., 2));
        snapshot.index = 2;
        std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
        let (state, _) = Snapshot::read(&path).unwrap();
        assert_eq!((state.index, state.seconds), (1, 0.));
        std::fs::write(&path, b"{").unwrap();
        assert!(Snapshot::read(&path).is_none());
        std::fs::remove_file(path).unwrap();
    }
}
