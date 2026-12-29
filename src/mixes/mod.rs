use super::*;
mod pool;
pub use pool::Store;

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Serialize, Deserialize)]
pub struct Listen {
    url: String,
    title: String,
    plays: u32,
    #[serde(default)]
    author: String,
    #[serde(default)]
    artwork: Option<String>,
}

#[derive(Default)]
pub struct History {
    path: Option<PathBuf>,
    entries: Vec<Listen>,
}

impl History {
    pub fn open(path: PathBuf) -> Self {
        let entries = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Vec<Listen>>(&bytes) {
                Ok(entries) => entries,
                Err(_) => return Self::default(),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
            Err(_) => return Self::default(),
        };
        Self {
            path: Some(path),
            entries,
        }
    }

    pub(super) fn listened_urls(&self) -> HashSet<Url> {
        self.entries
            .iter()
            .filter_map(|entry| public_link(&entry.url))
            .collect()
    }
    pub fn recent(&self) -> Vec<Song> {
        self.entries
            .iter()
            .take(8)
            .filter_map(|e| {
                Some(Song {
                    url: public_link(&e.url)?,
                    title: e.title.clone(),
                    author: e.author.clone(),
                    artwork: e.artwork.as_deref().and_then(cdn_url),
                    urn: None,
                })
            })
            .collect()
    }
    pub fn record(&mut self, song: &Song) {
        let Some(url) =
            public_link(song.url.as_str()).or_else(|| crate::import::local_file(song.url.as_str()))
        else {
            return;
        };
        let plays = self
            .entries
            .iter()
            .find(|item| item.url == url.as_str())
            .map_or(1, |item| item.plays.saturating_add(1));
        self.entries.retain(|entry| entry.url != url.as_str());
        self.entries.insert(
            0,
            Listen {
                url: url.to_string(),
                title: song.title.clone(),
                author: song.author.clone(),
                artwork: song
                    .artwork
                    .as_ref()
                    .and_then(|u| cdn_url(u.as_str()))
                    .map(|mut u| {
                        u.set_query(None);
                        u.set_fragment(None);
                        u.to_string()
                    }),
                plays,
            },
        );
        self.entries.truncate(80);
        if let Some(path) = &self.path {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(bytes) = serde_json::to_vec(&self.entries) {
                let _ = gio::File::for_path(path).replace_contents(
                    &bytes,
                    None,
                    false,
                    gio::FileCreateFlags::PRIVATE,
                    gio::Cancellable::NONE,
                );
            }
        }
    }
}

#[derive(Clone)]
pub enum Kind {
    Daily,
    Search(String),
    Genre(usize),
    Fresh,
    System(String, Vec<Track>),
    Blend(u64),
    Discover,
    Similar(String),
    Station,
    Replay,
    Local(Vec<Song>),
}

#[derive(Clone)]
pub struct Mix {
    pub title: String,
    pub subtitle: String,
    kind: Kind,
    seeds: Vec<Url>,
    lead: Option<Url>,
    sources: Vec<Track>,
    known: Arc<HashSet<Url>>,
    day: usize,
}

fn combine(lists: Vec<Vec<Track>>, exclude: &HashSet<Url>, day: usize) -> Vec<Track> {
    let mut seen = HashSet::new();
    let mut result = vec![];
    let mut lists: Vec<_> = lists
        .into_iter()
        .map(|mut list| {
            if !list.is_empty() {
                let shift = day % list.len().min(12);
                list.rotate_left(shift);
            }
            list.into_iter()
        })
        .collect();
    loop {
        let previous = result.len();
        for list in &mut lists {
            if let Some(track) = list.find(|t| t.song().is_some_and(|s| !exclude.contains(&s.url) && seen.insert(s.url))) {
                result.push(track);
                if result.len() == 250 {
                    return result;
                }
            }
        }
        if previous == result.len() {
            return result;
        }
    }
}

impl Mix {
    pub fn genre(title: &str, term: &str) -> Self {
        Self {
            title: title.into(),
            subtitle: term.into(),
            kind: Kind::Search(term.into()),
            lead: None,
            sources: vec![],
            seeds: vec![],
            known: Default::default(),
            day: 0,
        }
    }
    pub fn diversify_covers(mixes: &mut [Mix], similar: &[Mix], store: &Store) {
        let mut seen: HashSet<_> = similar.iter().filter_map(|m| m.artwork(store)).collect();
        for m in mixes {
            if let Some(current) = m.artwork(store)
                && !seen.insert(current)
                && matches!(m.kind, Kind::Genre(_))
                && let Some(art) = m
                    .sources
                    .iter()
                    .filter_map(Track::artwork)
                    .find(|url| seen.insert(url.clone()))
            {
                // Existing saved pools always retain their own pinned cover.
                m.lead = Some(art);
            }
        }
    }
    pub fn for_profile(&self) -> bool {
        matches!(self.kind, Kind::Genre(_) | Kind::System(..))
    }
    pub fn is_local(&self) -> bool {
        matches!(self.kind, Kind::Local(_))
    }
    pub fn load(&self, session: Arc<Mutex<Option<Session>>>) -> Result<Vec<Track>, String> {
        let mut lists = vec![];
        let mut error = None;
        if let Kind::Search(query) = &self.kind {
            return session
                .lock()
                .map_err(|_| "Ошибка сеанса")?
                .as_mut()
                .ok_or("Войди через SoundCloud")?
                .search(query);
        }
        for seed in &self.seeds {
            // Release the credential lock between seeds to let playback requests through.
            let response = (|| {
                let mut guard = session.lock().map_err(|_| "Ошибка подключения к API.")?;
                let api = guard.as_mut().ok_or("Подключи SoundCloud в настройках.")?;
                let track = if let Some(t) = self
                    .sources
                    .iter()
                    .find(|t| public_link(&t.permalink_url).as_ref() == Some(seed))
                {
                    t.clone()
                } else {
                    match api.resolve(seed)? {
                        CatalogItem::Track(track) => *track,
                        CatalogItem::Playlist(list) => return Ok(list.tracks),
                    }
                };
                if matches!(self.kind, Kind::Replay) {
                    return Ok(vec![track]);
                }
                let urn = track.urn.as_deref().ok_or("У трека нет идентификатора.")?;
                let mut tracks = match api.station(urn) {
                    Ok(list) => list.tracks,
                    Err(e)
                        if matches!(self.kind, Kind::Daily | Kind::Genre(_))
                            && !e.contains("HTTP 429") =>
                    {
                        Vec::new()
                    }
                    Err(error) => return Err(error),
                };
                if matches!(self.kind, Kind::Daily | Kind::Genre(_)) {
                    tracks.insert(0, track);
                }
                Ok::<_, String>(tracks)
            })();
            match response {
                Ok(tracks) => lists.push(tracks),
                Err(message) => {
                    let limited = message.contains("HTTP 429");
                    error = Some(message);
                    if limited {
                        break;
                    }
                }
            }
        }
        let exclude = match self.kind {
            Kind::Discover | Kind::Similar(_) => self.known.clone(),
            Kind::Station => Arc::new(self.seeds.iter().cloned().collect()),
            _ => Arc::default(),
        };
        let tracks = combine(lists, &exclude, self.day);
        if tracks.is_empty() {
            return Err(error.unwrap_or_else(|| {
                "Не нашлось доступных треков. Попробуй другую подборку.".into()
            }));
        }
        Ok(tracks)
    }
}

pub fn build(bookmarks: &[String], history: &History, day: usize) -> Vec<Mix> {
    let mut distinct = HashSet::new();
    let saved: Vec<_> = bookmarks.iter().filter_map(|s| public_link(s))
        .filter(|url| distinct.insert(url.clone())).collect();
    let recent: Vec<_> = history
        .entries
        .iter()
        .filter_map(|e| public_link(&e.url))
        .collect();
    let mut favorites = history.entries.clone();
    favorites.sort_by_key(|e| std::cmp::Reverse(e.plays));
    let mut known = distinct;
    known.extend(recent.iter().cloned());
    if known.is_empty() {
        return vec![];
    }
    let known = Arc::new(known);
    let mut ranked = Vec::with_capacity(known.len());
    let mut added = HashSet::with_capacity(known.len());
    let mut push = |url: Url| {
        if added.insert(url.clone()) {
            ranked.push(url)
        }
    };
    if let Some(url) = recent.first() {
        push(url.clone());
    }
    if let Some(url) = saved.first() {
        push(url.clone());
    }
    for e in favorites.iter().take(3) {
        if let Some(url) = public_link(&e.url) {
            push(url);
        }
    }
    for u in saved.iter().chain(&recent) {
        push(u.clone());
    }
    let mut seeds = ranked;
    if seeds.len() > 2 {
        let n = seeds.len() - 1;
        seeds[1..].rotate_left(day % n);
    }
    let daily = seeds.iter().take(3).cloned().collect();
    let discover = seeds.iter().rev().take(3).cloned().collect();
    let mix = |title: &str, subtitle: &str, kind, seeds, day| Mix {
        title: title.into(),
        subtitle: subtitle.into(),
        kind,
        lead: None,
        sources: vec![],
        seeds,
        known: known.clone(),
        day,
    };
    let mut mixes = vec![
        mix(
            "Моя волна",
            if recent.is_empty() {
                "По твоим закладкам"
            } else if saved.is_empty() {
                "По прослушиваниям"
            } else {
                "По закладкам и истории"
            },
            Kind::Daily,
            daily,
            day,
        ),
        mix(
            "Открытия недели",
            "Новое для тебя",
            Kind::Discover,
            discover,
            day + 5,
        ),
        mix(
            "На повторе",
            if recent.is_empty() {
                "Из медиатеки"
            } else {
                "Недавние треки"
            },
            Kind::Replay,
            if recent.is_empty() {
                saved
            } else {
                favorites
                    .iter()
                    .filter_map(|e| public_link(&e.url))
                    .collect()
            }
            .into_iter()
            .take(40)
            .collect(),
            0,
        ),
    ];
    mixes.push(mix(
        "Плейлист дня",
        "Каждый день",
        Kind::Daily,
        seeds.iter().rev().take(4).cloned().collect(),
        day + 1,
    ));
    for i in 0..3.min(seeds.len()) {
        mixes.push(mix(
            &format!("Daily Mix {}", i + 1),
            "По жанрам",
            Kind::Genre(i),
            seeds.iter().skip(i).step_by(3).take(4).cloned().collect(),
            day + i,
        ));
    }
    mixes.push(mix(
        "Новинки для тебя",
        "Свежие релизы",
        Kind::Fresh,
        seeds.into_iter().take(4).collect(),
        day,
    ));
    mixes
}

// Use the same library snapshot for the genre, artwork and station requests.
fn personalize(mixes: &mut [Mix], tracks: &[Track], history: &History) {
    let genres = pool::genre_groups(tracks);
    let mut by_url = std::collections::HashMap::new();
    for track in tracks {
        if let Some(url) = public_link(&track.permalink_url) {
            by_url.entry(url).or_insert(track);
        }
    }
    let mut used = HashSet::new();
    for m in mixes {
        if let Kind::Genre(i) = m.kind
            && let Some(genre) = genres.get(i)
        {
            let mut artists = HashSet::new();
            let key = pool::normalize_genre(genre);
            m.seeds = tracks
                .iter()
                .filter(|t| {
                    t.genre
                        .as_deref()
                        .is_some_and(|g| pool::normalize_genre(g) == key)
                })
                .filter_map(Track::song)
                .filter(|s| artists.insert(s.author.to_lowercase()))
                .map(|s| s.url)
                .take(4)
                .collect();
            m.subtitle = genre.clone();
        }
        m.sources = m.seeds.iter().filter_map(|u| by_url.get(u).copied().cloned()).collect();
        let artwork = |url: &Url| {
            by_url.get(url).and_then(|t| t.artwork())
                .or_else(|| {
                    history
                        .entries
                        .iter()
                        .find(|e| e.url == url.as_str())?
                        .artwork
                        .as_deref()
                        .and_then(cdn_url)
                })
        };
        m.lead = m
            .seeds
            .iter()
            .filter_map(artwork)
            .find(|u| used.insert(u.clone()))
            .or_else(|| m.seeds.iter().find_map(artwork));
    }
}

fn local_mixes(songs: &[Song], history: &History, day: usize) -> Vec<Mix> {
    use std::hash::{Hash, Hasher};
    let plays: std::collections::HashMap<_, _> = history.entries.iter()
        .map(|e| (e.url.as_str(), e.plays)).collect();
    let mut ranked: Vec<_> = songs
        .iter()
        .map(|song| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (day, &song.url).hash(&mut h);
            let count = plays.get(song.url.as_str()).copied().unwrap_or(0);
            (song, h.finish(), count)
        })
        .collect();
    let mut result = vec![];
    let mut add = |title: &str, subtitle: &str, items: Vec<Song>| {
        if !items.is_empty() {
            result.push(Mix {
                title: title.into(),
                subtitle: subtitle.into(),
                kind: Kind::Local(items),
                day,
                known: Default::default(),
                lead: None,
                sources: vec![],
                seeds: vec![],
            });
        }
    };
    ranked.sort_unstable_by_key(|(_, shuffle, n)| shuffle / (1 + u64::from((*n).min(5))));
    add(
        "Мой день",
        "Из файлов на устройстве",
        ranked.iter().take(40).map(|t| t.0.clone()).collect(),
    );
    ranked.sort_by_key(|(_, _, n)| std::cmp::Reverse(*n));
    add(
        "На повторе",
        "Чаще всего слушаешь",
        ranked
            .iter()
            .take_while(|t| t.2 > 0)
            .take(25)
            .map(|t| t.0.clone())
            .collect(),
    );
    if ranked.iter().any(|t| t.2 > 0) {
        add(
            "Открытия",
            "Ещё не слушал в CloudWave",
            ranked
                .iter()
                .rev()
                .take_while(|t| t.2 == 0)
                .take(25)
                .map(|t| t.0.clone())
                .collect(),
        );
    }
    add("Все записи", "По названию", {
        let mut all = songs.to_vec();
        all.sort_by_cached_key(|s| s.title.to_lowercase());
        all
    });
    result
}

impl App {
    pub fn personal_mixes(&self) -> Vec<Mix> {
        let library = self.library.borrow();
        let mut saved = library.links.as_deref().unwrap_or(&[]).to_vec();
        let cloud = self.account.borrow();
        let mut history = History {
            entries: self.history.borrow().entries.clone(),
            ..History::default()
        };
        if let Some(page) = cloud.pages.get(account::LIKES) {
            saved.extend(
                page.tracks
                    .iter()
                    .filter_map(|t| t.song().map(|s| s.url.to_string())),
            );
        }
        if let Some(page) = cloud.pages.get(account::RECENT) {
            for song in page.tracks.iter().filter_map(Track::song) {
                if !history.entries.iter().any(|e| e.url == song.url.as_str()) {
                    history.entries.push(Listen {
                        url: song.url.to_string(),
                        title: song.title,
                        author: song.author,
                        artwork: None,
                        plays: 1,
                    });
                }
            }
        }
        let day = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            / 86400;
        if (self.guest.get() || !self.api_enabled.get()) && !self.local_songs.borrow().is_empty() {
            return local_mixes(&self.local_songs.borrow(), &history, day as usize);
        }
        let mut mixes = build(&saved, &history, day as usize);
        if cloud.user.is_some()
            && let Some(m) = mixes.first_mut()
        {
            m.subtitle = "По твоей медиатеке и истории".into();
        }
        let tracks: Vec<_> = [account::LIKES, account::RECENT]
            .into_iter()
            .filter_map(|key| cloud.pages.get(key))
            .flat_map(|page| &page.tracks)
            .filter(|t| t.song().is_some())
            .cloned()
            .collect();
        personalize(&mut mixes, &tracks, &history);
        if let Some(page) = cloud.pages.get(account::STATIONS) {
            let mut ids = HashSet::new();
            let official = page.lists.iter().filter_map(|list| {
                let urn = list.urn.as_deref()?;
                if !urn.starts_with("soundcloud:system-playlists:personalized-tracks::")
                    || !ids.insert(urn)
                {
                    return None;
                }
                let mut mix = pool::system(urn, &list.title, list.tracks.clone());
                mix.lead = mix
                    .lead
                    .or_else(|| list.artwork_url.as_deref().and_then(cdn_url));
                Some(mix)
            });
            mixes.splice(0..0, official);
        }
        self.store.extend(&mut mixes);
        mixes
    }
    pub fn play_mix(self: &Rc<Self>, mix: Mix, autoplay: bool) {
        if let Kind::Local(songs) = mix.kind {
            let order = self.local_order(&mix.title, songs);
            self.detail_page(&mix.title);
            self.details.append(&label(&mix.title, "heading"));
            let save = gtk::Button::with_label("Сохранить как плейлист");
            self.details.append(&save);
            if mix.title != "Все записи" {
                let refresh = gtk::Button::with_label("Обновить микс");
                self.details.append(&refresh);
                let name = mix.title.clone();
                refresh.connect_clicked(glib::clone!(
                    #[weak(rename_to=app)]
                    self,
                    move |_| {
                        let Some(mut item) =
                            app.personal_mixes().into_iter().find(|m| m.title == name)
                        else {
                            return;
                        };
                        if let Kind::Local(songs) = &mut item.kind {
                            if songs.len() > 1 {
                                songs.rotate_left(1)
                            }
                            app.store
                                .local(&name, songs.clone(), &app.local_songs.borrow(), true);
                            app.schedule_home();
                        }
                        app.play_mix(item, false)
                    }
                ));
            }
            let name = mix.title.clone();
            save.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                #[strong]
                order,
                move |_| app.local_playlist(name.clone(), &order)
            ));
            if autoplay {
                self.play_order(order.clone());
            }
            self.rows(&self.details, order.len(), 0, move |app, i| {
                app.track_row(
                    order[i].clone(),
                    None,
                    Some((order.clone(), i)),
                    None,
                    false,
                )
            });
            return;
        }
        self.open_mix(mix, autoplay, false);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn track(id: usize) -> Track {
        serde_json::from_value(serde_json::json!({"title":id.to_string(),"permalink_url":format!("https://soundcloud.com/test/{id}")})).unwrap()
    }
    #[test]
    fn large_library_shares_snapshot_and_keeps_distinct_seeds() {
        let tracks: Vec<_> = (0..500).map(track).collect();
        let links: Vec<_> = tracks.iter().chain(&tracks).map(|t| t.permalink_url.clone()).collect();
        let history = History::default();
        let mut mixes = build(&links, &history, 42);
        personalize(&mut mixes, &tracks, &history);
        assert_eq!(mixes[0].known.len(), 500);
        for m in &mixes {
            assert!(Arc::ptr_eq(&m.known, &mixes[0].known));
            assert_eq!(m.seeds.len(), m.sources.len());
            assert_eq!(m.seeds.iter().collect::<HashSet<_>>().len(), m.seeds.len());
        }
    }

    #[test]
    fn interleaves_stations_without_repeats_blocked_or_known_tracks() {
        let mut blocked = track(5);
        blocked.access = Some("blocked".into());
        let songs = combine(
            vec![
                vec![track(1), track(2), blocked, track(3)],
                vec![track(2), track(4), track(3)],
            ],
            &HashSet::from([track(1).song().unwrap().url]),
            0,
        );
        assert_eq!(
            songs.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(),
            ["2", "4", "3"]
        );
    }
    #[test]
    fn offline_mix_uses_only_the_current_library() {
        let local: Vec<_> = (0..60)
            .map(|i| {
                let mut s = track(i).song().unwrap();
                s.url = Url::parse(&format!("file:///C:/tmp/{i}.wav")).unwrap();
                s
            })
            .collect();
        let mut h = History::default();
        for i in [3, 0, 3] {
            h.record(&local[i]);
        }
        let mixes = local_mixes(&local, &h, 0);
        let get = |i: usize| match &mixes[i].kind {
            Kind::Local(v) => v,
            _ => panic!(),
        };
        assert_eq!(get(0).len(), 40);
        assert_eq!(get(1)[0].url, local[3].url);
        assert_eq!(get(1).len(), 2);
        assert!(
            get(2)
                .iter()
                .all(|s| s.url != local[0].url && s.url != local[3].url)
        );
        assert_eq!(get(3).len(), 60);
        assert!(h.recent().is_empty());
        assert!(build(&[], &h, 0).is_empty());
    }
    #[test]
    fn history_persists_counts_and_changes_seeds() {
        let path =
            std::env::temp_dir().join(format!("cloudwave-history-{}", glib::uuid_string_random()));
        let mut h = History::open(path.clone());
        assert!(build(&[], &h, 1).is_empty());
        let saved = vec![track(1).permalink_url];
        assert_eq!(build(&saved, &h, 0)[0].seeds.len(), 1);
        for id in [2, 3, 2] {
            h.record(&track(id).song().unwrap());
        }
        let h = History::open(path.clone());
        assert_eq!(h.entries.len(), 2);
        assert_eq!(h.entries[0].plays, 2);
        let mixes = build(&saved, &h, 0);
        assert_eq!(mixes[0].seeds[0], track(2).song().unwrap().url);
        assert_eq!(mixes[1].known.len(), 3);
        assert!(mixes.iter().all(|mix| Arc::ptr_eq(&mixes[0].known, &mix.known)));
        assert_eq!(mixes[2].seeds.len(), 2);
        std::fs::remove_file(path).unwrap();
    }
}
