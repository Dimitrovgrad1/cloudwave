use super::*;
use std::collections::HashMap;
use std::rc::Weak;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Database {
    pools: HashMap<String, Pool>,
    local: HashMap<String, LocalPool>,
    pins: Vec<String>,
    penalties: HashMap<String, u32>,
    preferences: Vec<String>,
    blends: Vec<(u64, String)>,
}
#[derive(Default, Serialize, Deserialize)]
struct LocalPool {
    updated_at: u64,
    urls: Vec<String>,
    #[serde(default)]
    cover: Option<String>,
    played_ids: HashSet<String>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Pool {
    updated_at: u64,
    tracks: Vec<Track>,
    #[serde(default)]
    cover: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    remaining: Vec<Track>,
    played_ids: HashSet<String>,
    genre: Option<String>,
    #[serde(default)]
    title: Option<String>,
    overlap: Option<usize>,
    #[serde(default)]
    blend_sample: Option<[usize; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}
impl Pool {
    fn set_soundcloud_order(&mut self, tracks: Vec<Track>) {
        let mut ids = HashSet::new();
        let mut urls = HashSet::new();
        let mut ordered = tracks
            .into_iter()
            .filter(|t| {
                t.song()
                    .is_some_and(|s| ids.insert(id(&s)) && urls.insert(s.url))
            })
            .map(|mut t| {
                clean(&mut t);
                t
            });
        self.tracks = ordered.by_ref().take(40).collect();
        self.remaining = ordered.collect();
    }

    fn artwork(&self) -> Option<Url> {
        self.cover
            .as_deref()
            .and_then(cdn_url)
            .or_else(|| self.tracks.iter().find_map(Track::artwork))
    }

    fn pin_cover(&mut self, lead: Option<Url>) {
        self.cover = lead.or_else(|| self.artwork()).map(|mut u| {
            u.set_query(None);
            u.set_fragment(None);
            u.to_string()
        });
    }

    // Keep the full playback order alive even as old entries leave the persisted window.
    fn append(&mut self, queue: &[Song], extra: Vec<Track>) -> Vec<Song> {
        if self.cover.is_none() {
            self.pin_cover(None);
        }
        let mut next = queue.to_vec();
        next.extend(extra.iter().filter_map(Track::song));
        self.tracks.extend(extra);
        self.tracks.drain(..self.tracks.len().saturating_sub(50));
        next
    }
}
type QueueBinding = (Weak<Vec<Song>>, String, u64);
#[derive(Default)]
pub struct Store {
    epoch: Cell<u64>,
    path: RefCell<Option<PathBuf>>,
    db: RefCell<Database>,
    queues: RefCell<Vec<QueueBinding>>,
    loading: RefCell<HashSet<(String, u64)>>,
}
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn id(s: &Song) -> String {
    s.urn.clone().unwrap_or_else(|| s.url.to_string())
}
fn artist(s: &Song) -> String {
    s.author.trim().to_lowercase()
}
fn personalized(input: &str) -> Option<String> {
    let u =
        public_link(input.trim()).or_else(|| public_link(&format!("https://{}", input.trim())))?;
    if u.host_str() != Some("soundcloud.com") {
        return None;
    }
    let path = u.path().replace("%3A", ":").replace("%3a", ":");
    let suffix = path.strip_prefix("/discover/sets/personalized-tracks::")?;
    if suffix.is_empty()
        || suffix.len() > 220
        || !suffix
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b':'))
    {
        return None;
    }
    Some(format!(
        "soundcloud:system-playlists:personalized-tracks::{suffix}"
    ))
}
impl Mix {
    pub fn artwork(&self, store: &Store) -> Option<Url> {
        let db = store.db.borrow();
        if let Kind::Local(songs) = &self.kind {
            return db
                .local
                .get(&format!("local:{}", self.title))
                .and_then(|p| p.cover.as_deref().and_then(cdn_url))
                .or_else(|| songs.iter().find_map(|s| s.artwork.clone()));
        }
        if matches!(self.kind, Kind::Station) && self.lead.is_some() {
            return self.lead.clone();
        }
        db.pools
            .get(&self.key())
            .and_then(Pool::artwork)
            .or_else(|| self.lead.clone())
    }
    pub fn cover_slot(&self, default: usize) -> usize {
        match self.kind {
            Kind::Genre(i) => i + 4,
            Kind::System(..) | Kind::Blend(_) => self.key().bytes().fold(0usize, |acc, b| {
                acc.wrapping_mul(31).wrapping_add(b as usize)
            }),
            Kind::Local(_) => match self.title.as_str() {
                "Мой день" => 0,
                "На повторе" => 1,
                "Открытия" => 2,
                _ => 3,
            },
            _ => default,
        }
    }
    fn key(&self) -> String {
        match &self.kind {
            Kind::Similar(artist) => format!("similar:{artist}"),
            Kind::Station => format!("radio:{}", self.seeds[0]),
            Kind::System(urn, _) => urn.clone(),
            Kind::Blend(uid) => format!("blend:{uid}"),
            _ => self.title.clone(),
        }
    }
    fn valid(&self, p: &Pool, time: u64) -> bool {
        let period = match self.kind {
            Kind::Discover => 604800,
            Kind::Similar(_)
            | Kind::Search(_)
            | Kind::Daily
            | Kind::Fresh
            | Kind::Genre(_)
            | Kind::Replay => 86400,
            _ => return true,
        };
        time.saturating_sub(p.updated_at) < period
    }
}
impl Store {
    pub fn open(&self, path: PathBuf) {
        self.epoch.set(self.epoch.get().wrapping_add(1));
        self.queues.borrow_mut().clear();
        self.loading.borrow_mut().clear();
        self.path.replace(None);
        self.db.replace(Database::default());
        match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(db) => {
                    self.db.replace(db);
                }
                Err(_) => return,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => return,
        }
        self.path.replace(Some(path));
    }
    fn save(&self) -> bool {
        let Some(path) = self.path.borrow().clone() else {
            return false;
        };
        let Ok(bytes) = serde_json::to_vec(&*self.db.borrow()) else {
            return false;
        };
        std::fs::create_dir_all(path.parent().unwrap()).is_ok()
            && gio::File::for_path(path)
                .replace_contents(
                    &bytes,
                    None,
                    false,
                    gio::FileCreateFlags::PRIVATE,
                    gio::Cancellable::NONE,
                )
                .is_ok()
    }
    pub(super) fn local(
        &self,
        title: &str,
        items: Vec<Song>,
        library: &[Song],
        force: bool,
    ) -> (Rc<Vec<Song>>, u64) {
        if title == "Все записи" {
            return (Rc::new(items), 0);
        }
        let key = format!("local:{title}");
        let mut db = self.db.borrow_mut();
        let p = db.local.entry(key.clone()).or_default();
        let available: HashMap<_, _> = library.iter().map(|s| (s.url.as_str(), s)).collect();
        let cached: Vec<_> = p
            .urls
            .iter()
            .filter_map(|u| available.get(u.as_str()).map(|s| (*s).clone()))
            .collect();
        let rebuild = force || cached.is_empty() || now().saturating_sub(p.updated_at) >= 86400;
        let ordered = if rebuild {
            p.urls = items.iter().map(|s| s.url.to_string()).collect();
            p.cover = items.iter().find_map(|s| s.artwork.clone()).map(|mut u| {
                u.set_query(None);
                u.set_fragment(None);
                u.to_string()
            });
            p.updated_at = now().max(p.updated_at.saturating_add(1));
            p.played_ids.clear();
            items
        } else {
            cached
        };
        let version = p.updated_at;
        drop(db);
        if rebuild {
            self.save();
        }
        let q = Rc::new(ordered);
        self.bind(&q, key, version);
        (q, version)
    }
    pub(super) fn extend(&self, mixes: &mut Vec<Mix>) {
        let db = self.db.borrow();
        for urn in &db.pins {
            if !mixes.iter().any(|m| m.key() == *urn) {
                mixes.push(system(urn, "SoundCloud", vec![]));
            }
        }
        for (uid, name) in &db.blends {
            mixes.push(Mix {
                title: format!("Совместная волна · {name}"),
                subtitle: "Blend".into(),
                kind: Kind::Blend(*uid),
                known: Default::default(),
                lead: None,
                sources: vec![],
                seeds: vec![],
                day: 0,
            });
        }
        for m in mixes {
            if let Some(p) = db.pools.get(&m.key()) {
                if let Some(title) = &p.title {
                    m.title = title.clone();
                }
                if let Some(g) = &p.genre {
                    m.subtitle = g.clone()
                }
                if let Some(n) = p.overlap {
                    m.subtitle = format!("{n}% совпадения")
                }
            }
        }
    }
    fn bind(&self, q: &Rc<Vec<Song>>, key: String, version: u64) {
        let mut queues = self.queues.borrow_mut();
        queues.retain(|(w, _, _)| w.strong_count() > 0);
        queues.push((Rc::downgrade(q), key, version));
    }
    pub(crate) fn restore_binding(&self, songs: &Rc<Vec<Song>>, key: String, version: u64) {
        let db = self.db.borrow();
        if db.local.get(&key).is_some_and(|p| p.updated_at == version)
            || db.pools.get(&key).is_some_and(|p| p.updated_at == version)
        {
            self.bind(songs, key, version);
        }
    }
    pub(crate) fn source(&self, q: &Rc<Vec<Song>>) -> Option<(String, u64)> {
        self.queues
            .borrow()
            .iter()
            .find(|(w, _, _)| w.ptr_eq(&Rc::downgrade(q)))
            .map(|(_, k, v)| (k.clone(), *v))
    }
    pub fn linked(&self, old: &Rc<Vec<Song>>, current: &Rc<Vec<Song>>) -> bool {
        self.source(old)
            .is_some_and(|source| Some(source) == self.source(current))
    }
    pub fn inherit(&self, old: &Rc<Vec<Song>>, new: &Rc<Vec<Song>>) {
        if let Some((key, v)) = self.source(old) {
            self.bind(new, key, v)
        }
    }
}
pub(super) fn system(urn: &str, title: &str, fallback: Vec<Track>) -> Mix {
    Mix {
        title: title.into(),
        subtitle: "Подборка SoundCloud".into(),
        lead: fallback
            .iter()
            .filter_map(Track::song)
            .find_map(|s| s.artwork),
        sources: vec![],
        kind: Kind::System(urn.into(), fallback),
        seeds: vec![],
        known: Default::default(),
        day: 0,
    }
}
fn clean(t: &mut Track) {
    let strip = |s: &mut Option<String>| {
        if let Some(v) = s {
            v.truncate(v.find(['?', '#']).unwrap_or(v.len()))
        }
    };
    strip(&mut t.artwork_url);
    strip(&mut t.waveform_url);
    if let Some(u) = &mut t.user {
        strip(&mut u.avatar_url);
        strip(&mut u.permalink_url)
    }
    if let Some(url) = public_link(&t.permalink_url) {
        t.permalink_url = url.into()
    }
    t.description = None;
}
// De-prioritize overlap only when building a new personalized pool.
// Preserve SoundCloud's order and keep all candidates for sparse stations.
fn diversify(key: &str, tracks: &mut [Track], db: &Database, time: u64) {
    let daily = |key: &str| key.starts_with("Daily Mix ") || key.starts_with("similar:");
    if !daily(key) {
        return;
    }
    let mut ids = HashSet::new();
    let mut links = HashSet::new();
    for (other, pool) in &db.pools {
        if other == key || !daily(other) || time.saturating_sub(pool.updated_at) >= 86400 {
            continue;
        }
        for t in pool.tracks.iter().take(20) {
            if let Some(song) = t.song() {
                ids.insert(id(&song));
                links.insert(song.url);
            }
        }
    }
    tracks.sort_by_cached_key(|t| {
        t.song()
            .is_some_and(|s| ids.contains(&id(&s)) || links.contains(&s.url))
    });
}

fn select(
    candidates: Vec<Track>,
    queue: &[Song],
    pool: &Pool,
    db: &Database,
    known: &HashSet<Url>,
    wave: bool,
    limit: usize,
) -> Vec<Track> {
    let mut seen: HashSet<_> = queue
        .iter()
        .map(id)
        .chain(pool.played_ids.iter().cloned())
        .collect();
    let mut urls: HashSet<_> = queue.iter().map(|s| s.url.clone()).collect();
    let recording = |s: &Song| (artist(s), s.title.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase());
    let mut recordings: HashSet<_> = queue.iter().map(recording).collect();
    let mut recent = VecDeque::new();
    for name in queue.iter().rev().map(artist) {
        if !name.is_empty() && !recent.contains(&name) {
            recent.push_back(name);
            if recent.len() == 3 { break; }
        }
    }
    let has = |k: &str| wave && db.preferences.iter().any(|s| s == k);
    let preferred_genre = pool.genre.as_deref().map(normalize_genre);
    // Resolve metadata once per candidate. Repeated URL parsing in the
    // cooldown scan can otherwise stall the UI on single-artist stations.
    let mut candidates: Vec<_> = candidates
        .into_iter()
        .filter_map(|t| {
            let s = t.song()?;
            let familiar = known.contains(&s.url);
            let ru = t
                .title
                .chars()
                .any(|c| ('А'..='я').contains(&c) || matches!(c, 'Ё' | 'ё'));
            if has("RU") && !ru
                || has("EN") && (ru || !t.title.chars().any(|c| c.is_ascii_alphabetic()))
                || has("До 5 мин") && t.duration.is_none_or(|n| n > 300000)
                || has("Без мата")
                    && (t.explicit == Some(true) || t.title.to_lowercase().contains("explicit"))
                || has("Новое") && familiar
                || urls.contains(&s.url)
                || !seen.insert(id(&s))
                || (!s.author.trim().is_empty() && !recordings.insert(recording(&s)))
            {
                return None;
            }
            let name = artist(&s);
            urls.insert(s.url);
            let penalty = db.penalties.get(&name).copied().unwrap_or_default();
            let other_genre = preferred_genre
                .as_ref()
                .is_some_and(|g| t.genre.as_ref().is_none_or(|x| normalize_genre(x) != *g));
            let mood = wave && {
                let tags = format!(
                    "{} {} {}",
                    t.genre.as_deref().unwrap_or_default(),
                    t.tag_list.as_deref().unwrap_or_default(),
                    t.title
                )
                .to_lowercase();
                [
                    ("Бодрое", ["dance", "house", "techno", "rock"]),
                    ("Спокойное", ["chill", "slow", "acoustic", "soul"]),
                    ("Для фона", ["ambient", "lofi", "instrumental", "piano"]),
                ]
                .iter()
                .any(|(m, words)| has(m) && words.iter().any(|w| tags.contains(w)))
            };
            Some((t, name, familiar, (penalty, !mood, other_genre)))
        })
        .collect();
    candidates.sort_by_key(|(_, _, _, rank)| *rank);
    let mut result = vec![];
    while result.len() < limit {
        let eligible = |name: &String| name.is_empty() || !recent.contains(name);
        let pos = has("Любимое+новое")
            .then(|| {
                candidates.iter().position(|(_, name, familiar, _)| {
                    eligible(name) && *familiar == (queue.len() + result.len()).is_multiple_of(3)
                })
            })
            .flatten();
        // If a small source cannot satisfy the full cooldown, pick the least
        // recently heard artist. Never discard the rest of a single-artist set.
        let Some(i) =
            pos.or_else(|| candidates.iter().position(|(_, name, _, _)| eligible(name)))
                .or_else(|| {
                    recent.iter().rev().find_map(|oldest| {
                        candidates.iter().position(|(_, name, _, _)| name == oldest)
                    })
                })
        else {
            break;
        };
        let (mut t, name, _, _) = candidates.remove(i);
        clean(&mut t);
        recent.retain(|a| a != &name);
        recent.push_front(name);
        recent.truncate(3);
        result.push(t);
    }
    result
}
pub(super) fn normalize_genre(genre: &str) -> String {
    genre.trim().trim_start_matches('#').trim().to_lowercase()
}

// Each Daily Mix uses a different cluster. Variants like "House" and
// "#HOUSE" must not consume two of the three slots.
pub(super) fn genre_groups(tracks: &[Track]) -> Vec<String> {
    let mut counts = HashMap::new();
    let mut seen = HashSet::new();
    for t in tracks {
        if let (Some(genre), Some(song)) = (&t.genre, t.song()) {
            let key = normalize_genre(genre);
            if !key.is_empty() && seen.insert(id(&song)) {
                let display = genre.trim().trim_start_matches('#').trim();
                let (n, name) = counts.entry(key).or_insert((0usize, display));
                *n += 1;
                if display < *name {
                    *name = display;
                }
            }
        }
    }
    let mut groups: Vec<_> = counts.into_iter().collect();
    groups.sort_by_key(|(key, (n, _))| (std::cmp::Reverse(*n), key.clone()));
    groups
        .into_iter()
        .map(|(_, (_, name))| name.to_owned())
        .collect()
}

// The same exclusions apply after broadening a station and on every refill.
// The title keys are the existing on-disk keys, independent of the UI theme.
fn candidates_for(key: &str, tracks: &mut Vec<Track>, known: &HashSet<Url>) {
    if key == "Открытия недели" || key.starts_with("similar:") {
        tracks.retain(|t| t.song().is_some_and(|s| !known.contains(&s.url)));
    } else if let Some(seed) = key.strip_prefix("radio:") {
        tracks.retain(|t| t.song().is_some_and(|s| s.url.as_str() != seed));
    } else if key == "Новинки для тебя" {
        tracks.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    }
}

fn blend_likes(
    mut page: impl FnMut(Option<Url>) -> Result<soundcloud::cloud::Page, String>,
) -> Result<Vec<Track>, String> {
    let mut tracks = Vec::new();
    let mut next = None;
    let mut cursors = HashSet::new();
    let mut seen = HashSet::new();
    for _ in 0..3 {
        let response = match page(next.take()) {
            Ok(response) => response,
            Err(_) if !tracks.is_empty() => break,
            Err(error) => return Err(error),
        };
        tracks.extend(response.tracks.into_iter().filter(|t| {
            t.song().is_some_and(|s| seen.insert(id(&s)))
        }));
        let Some(url) = response.next else { break };
        if !cursors.insert(url.clone()) { break; }
        next = Some(url);
    }
    Ok(tracks)
}

fn prepare(m: &Mix, session: Arc<Mutex<Option<Session>>>) -> Result<(Pool, Vec<Track>), String> {
    let mut p = Pool {
        updated_at: now(),
        ..Default::default()
    };
    p.reason = match &m.kind {
        Kind::Station | Kind::Similar(_) | Kind::Replay => Some(format!("{} · {}", m.title, m.subtitle)),
        Kind::Discover => Some("Открытия недели · исключены уже знакомые треки".into()),
        Kind::Fresh => Some("Новинки для тебя · приоритет свежим релизам".into()),
        _ => None,
    };
    let mut tracks = if let Kind::System(urn, fallback) = &m.kind {
        let mut guard = session.lock().map_err(|_| "Ошибка сеанса")?;
        let api = guard.as_mut().ok_or("Войди через SoundCloud")?;
        match api.system_playlist(urn) {
            Ok(list) => {
                if !list.title.trim().is_empty() {
                    p.title = Some(list.title);
                }
                list.tracks
            }
            Err(_) if !fallback.is_empty() => fallback.clone(),
            Err(e) => return Err(e),
        }
    } else if let Kind::Blend(uid) = m.kind {
        let mut guard = session.lock().map_err(|_| "Ошибка сеанса")?;
        let api = guard.as_mut().ok_or("Нужен вход")?;
        if api.profile().and_then(|u| u.id()) == Some(uid) {
            return Err("Выбери другой профиль".into());
        }
        let a = blend_likes(|next| api.page(account::LIKES, next))?;
        let path = format!("/users/soundcloud:users:{uid}/likes/tracks");
        let b = blend_likes(|next| api.page(&path, next))?;
        let artists = |ts: &[Track]| {
            ts.iter()
                .filter_map(Track::song)
                .map(|s| artist(&s))
                .filter(|n| !n.is_empty())
                .collect::<HashSet<_>>()
        };
        let (x, y) = (artists(&a), artists(&b));
        if x.is_empty() || y.is_empty() {
            return Err("Нужны открытые лайки обоих пользователей".into());
        }
        let common = x.intersection(&y).count();
        let total = x.union(&y).count();
        p.overlap = Some(100 * common / total);
        p.blend_sample = Some([a.len(), b.len(), total]);
        combine(vec![a, b], &HashSet::new(), 0)
    } else {
        m.load(session.clone())?
    };
    if tracks
        .iter()
        .filter_map(Track::song)
        .map(|s| id(&s))
        .collect::<HashSet<_>>()
        .len()
        < 30
        && !matches!(m.kind, Kind::Replay | Kind::Blend(_) | Kind::System(..))
    {
        let seeds: Vec<_> = tracks
            .iter()
            .rev()
            .filter_map(|t| t.urn.clone())
            .take(3)
            .collect();
        for urn in seeds {
            if let Ok(mut guard) = session.lock()
                && let Some(api) = guard.as_mut()
                && let Ok(list) = api.station(&urn)
            {
                tracks.extend(list.tracks)
            }
            if tracks.len() >= 80 {
                break;
            }
        }
    }
    if let Kind::Genre(i) = m.kind {
        p.genre = if m.subtitle != "По жанрам" {
            Some(m.subtitle.clone())
        } else {
            genre_groups(&tracks).into_iter().nth(i)
        };
    }
    Ok((p, tracks))
}
impl App {
    pub fn pin_mix(self: &Rc<Self>, input: &str) -> bool {
        let Some(urn) = personalized(input) else {
            return false;
        };
        if !self.signed_in() {
            self.edit_settings();
            return true;
        }
        let mut d = self.store.db.borrow_mut();
        if !d.pins.contains(&urn) {
            d.pins.push(urn.clone())
        }
        drop(d);
        self.store.save();
        self.schedule_home();
        self.play_mix(system(&urn, "SoundCloud", vec![]), false);
        true
    }
    pub fn mix_inputs(self: &Rc<Self>, main: &gtk::Box) {
        if !self.signed_in() {
            return;
        }
        let line = row(6);
        let input = gtk::Entry::new();
        input.set_hexpand(true);
        input.set_placeholder_text(Some("Ссылка на подборку или профиль SoundCloud"));
        line.append(&input);
        let add = gtk::Button::with_label("+ Мой микс");
        let blend = gtk::Button::with_label("Совместная волна");
        line.append(&add);
        line.append(&blend);
        main.append(&line);
        let status = column(2);
        main.append(&status);
        add.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[weak]
            input,
            #[weak]
            status,
            move |_| {
                clear(&status);
                if !app.pin_mix(input.text().trim()) {
                    status.append(&label(
                        "Нужна ссылка discover/sets/personalized-tracks::…",
                        "subtitle",
                    ))
                }
            }
        ));
        blend.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[weak]
            input,
            #[weak]
            status,
            move |_| {
                clear(&status);
                let Some(url) = browse::artist_url(input.text().trim()) else {
                    status.append(&label("Вставь ссылку на профиль друга", "subtitle"));
                    return;
                };
                app.request(
                    &status,
                    move |api| api.user_link(&url),
                    |app, status, u| {
                        if let Some(uid) = u.id() {
                            if app.account.borrow().user.as_ref().and_then(|u| u.id()) == Some(uid)
                            {
                                status.append(&label("Выбери другой профиль", "subtitle"));
                                return;
                            }
                            let mut d = app.store.db.borrow_mut();
                            d.blends.retain(|(k, _)| *k != uid);
                            d.blends.push((uid, u.username));
                            drop(d);
                            app.store.save();
                            app.schedule_home();
                            if let Some(m) = app.personal_mixes().pop() {
                                app.play_mix(m, false)
                            }
                        }
                    },
                )
            }
        ));
    }
    fn station_mix(s: &Song) -> Mix {
        Mix {
            kind: Kind::Station,
            title: format!("Радио · {}", s.title),
            subtitle: s.author.clone(),
            lead: s.artwork.clone(),
            sources: vec![],
            seeds: vec![s.url.clone()],
            known: Default::default(),
            day: 0,
        }
    }
    pub fn more_like_yours(&self) -> Vec<Mix> {
        let account = self.account.borrow();
        let tracks = [account::LIKES, account::RECENT]
            .into_iter()
            .filter_map(|key| account.pages.get(key).map(|p| (key, p)))
            .flat_map(|(key, page)| page.tracks.iter().map(move |t| (key, t)));
        let mut known = self.history.borrow().listened_urls();
        known.extend(
            self.library
                .borrow()
                .links
                .iter()
                .flatten()
                .filter_map(|u| public_link(u)),
        );
        let history = self.history.borrow();
        let plays: HashMap<_, _> = history
            .entries
            .iter()
            .map(|e| (e.url.as_str(), e.plays))
            .collect();
        let mut weights = HashMap::<String, u64>::new();
        let mut groups = Vec::<Mix>::new();
        let mut indices = HashMap::<String, usize>::new();
        let mut seen = HashSet::new();
        let mut ranked = Vec::new();
        for (section, t) in tracks {
            let Some(song) = t.song() else { continue };
            known.insert(song.url.clone());
            if song.author.trim().is_empty() || song.urn.is_none() || !seen.insert(song.url.clone())
            {
                continue;
            }
            let key = t
                .user
                .as_ref()
                .and_then(|u| u.id())
                .map(|id| id.to_string())
                .unwrap_or_else(|| format!("name:{}", artist(&song)));
            // Score every distinct source, independently of the three station requests.
            let repeats = plays.get(song.url.as_str()).copied().unwrap_or(0).min(10);
            let base = if section == account::LIKES { 8 } else { 2 };
            let score = base + u64::from(repeats);
            *weights.entry(key.clone()).or_default() += score;
            ranked.push((score, key, song, t));
        }
        // Keep source order for ties. A frequently played track can lead even
        // when it falls outside the first three likes from this artist.
        ranked.sort_by_key(|(score, ..)| std::cmp::Reverse(*score));
        for (_, key, song, t) in ranked {
            if let Some(&index) = indices.get(&key) {
                let m = &mut groups[index];
                if m.seeds.len() < 3 {
                    m.seeds.push(song.url);
                    m.sources.push(t.clone());
                }
            } else {
                indices.insert(key.clone(), groups.len());
                groups.push(Mix {
                    title: format!("{} Mix", song.author),
                    subtitle: format!("По треку «{}»", song.title),
                    kind: Kind::Similar(key),
                    seeds: vec![song.url],
                    lead: song.artwork,
                    sources: vec![t.clone()],
                    known: Default::default(),
                    day: (now() / 86400) as usize,
                });
            }
        }
        let db = self.store.db.borrow();
        groups.sort_by_cached_key(|m| {
            let penalty = m
                .sources
                .first()
                .and_then(Track::song)
                .and_then(|s| db.penalties.get(&artist(&s)))
                .copied()
                .unwrap_or(0);
            let weight = match &m.kind {
                Kind::Similar(key) => weights[key],
                _ => 0,
            };
            (penalty, std::cmp::Reverse(weight))
        });
        groups.truncate(12);
        let known = Arc::new(known);
        for m in &mut groups {
            if m.lead.is_none()
                && let Some(s) = m
                    .sources
                    .iter()
                    .filter_map(Track::song)
                    .find(|s| s.artwork.is_some())
            {
                m.lead = s.artwork;
                m.subtitle = format!("По треку «{}»", s.title);
            }
            m.known = known.clone();
        }
        groups
    }

    pub fn suggested_stations(&self) -> Vec<Mix> {
        let account = self.account.borrow();
        let mut artists = HashSet::new();
        let mut urls = HashSet::new();
        [account::RECENT, account::LIKES]
            .into_iter()
            .filter_map(|key| account.pages.get(key))
            .flat_map(|p| &p.tracks)
            .filter_map(|t| {
                let song = t.song()?;
                if song.urn.is_none()
                    || !urls.insert(song.url.clone())
                    || (!song.author.is_empty() && !artists.insert(artist(&song)))
                {
                    return None;
                }
                let mut mix = Self::station_mix(&song);
                mix.title = song.title;
                mix.sources.push(t.clone());
                Some(mix)
            })
            .take(12)
            .collect()
    }
    pub fn radio(self: &Rc<Self>, s: &Song) {
        self.play_mix(Self::station_mix(s), true)
    }
    pub fn station_preview(self: &Rc<Self>, pane: &gtk::Box, head: &gtk::Box, s: Song) {
        let key = Self::station_mix(&s).key();
        let launch = round_button("media-playback-start-symbolic", "Радио по треку");
        head.append(&launch);
        launch.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[strong]
            s,
            move |_| app.radio(&s)
        ));
        let Some(urn) = s.urn.clone() else { return };
        let cached = self.store.db.borrow().pools.get(&key).cloned();
        if let Some(p) = cached {
            self.pool_rows(pane, self.order_for(&key, &p), &p, false);
            return;
        }
        let epoch = self.store.epoch.get();
        self.request(
            pane,
            move |api| api.station(&urn),
            move |app, pane, list| {
                if epoch != app.store.epoch.get() {
                    return;
                }
                let mut p = Pool {
                    updated_at: now(),
                    ..Default::default()
                };
                p.tracks = select(
                    list.tracks,
                    std::slice::from_ref(&s),
                    &p,
                    &app.store.db.borrow(),
                    &HashSet::new(),
                    false,
                    40,
                );
                if p.tracks.is_empty() {
                    pane.append(&label("Нет доступных треков.", "subtitle"));
                    return;
                }
                p.pin_cover(s.artwork.clone());
                let p = app
                    .store
                    .db
                    .borrow_mut()
                    .pools
                    .entry(key.clone())
                    .or_insert(p)
                    .clone();
                app.store.save();
                app.pool_rows(pane, app.order_for(&key, &p), &p, false)
            },
        );
    }
    pub fn play_system(self: &Rc<Self>, list: &soundcloud::cloud::Collection, play: bool) {
        if let Some(urn) = &list.urn {
            self.play_mix(system(urn, &list.title, list.tracks.clone()), play)
        }
    }
    pub(super) fn open_mix(self: &Rc<Self>, m: Mix, play: bool, force: bool) {
        if self.guest.get() || !self.api_enabled.get() {
            if let Kind::Search(term) = &m.kind {
                self.query.set_text(term);
                self.search(Some("Микс"), play)
            } else {
                self.edit_settings()
            }
            return;
        }
        if self.busy.get() {
            return;
        }
        self.stack.set_visible_child_name("search");
        self.scroll_top();
        self.reset_results();
        self.query.set_text("");
        let key = m.key();
        let cached = self.store.db.borrow().pools.get(&key).cloned();
        if !force
            && let Some(p) = &cached
            && (m.valid(p, now()) || self.current_mix(&key, p.updated_at).is_some())
        {
            self.render_mix(m, p, play);
            return;
        }
        self.set_busy(true);
        self.search_status.set_label("Собираю микс…");
        let epoch = self.store.epoch.get();
        let generation = self.player.generation_id();
        let session = self.session.clone();
        let app = self.clone();
        let mut request = m.clone();
        if force {
            request.day += glib::random_int_range(1, 12) as usize
        }
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || prepare(&request, session)).await;
            app.set_busy(false);
            if epoch != app.store.epoch.get() {
                return;
            }
            let result = result
                .unwrap_or_else(|_| Err("Ошибка загрузки".into()))
                .and_then(|(mut p, tracks)| {
                    let mut tracks = tracks;
                    if force && tracks.len() > 1 && !matches!(m.kind, Kind::System(..)) {
                        let offset = glib::random_int_range(1, tracks.len() as i32) as usize;
                        tracks.rotate_left(offset)
                    }
                    if key == "Моя волна"
                        && app
                            .store
                            .db
                            .borrow()
                            .preferences
                            .iter()
                            .any(|s| s == "Любимое+новое")
                        && let Some(likes) = app.account.borrow().pages.get(account::LIKES)
                    {
                        tracks.extend(likes.tracks.clone());
                    }
                    candidates_for(&key, &mut tracks, &m.known);
                    diversify(&key, &mut tracks, &app.store.db.borrow(), now());
                    if matches!(m.kind, Kind::System(..)) {
                        p.set_soundcloud_order(tracks);
                    } else {
                        p.tracks = select(
                            tracks,
                            &[],
                            &p,
                            &app.store.db.borrow(),
                            &m.known,
                            key == "Моя волна",
                            40,
                        );
                    }
                    if p.tracks.is_empty() {
                        return Err("Нет подходящих треков".into());
                    }
                    p.pin_cover(
                        if matches!(m.kind, Kind::Station | Kind::Similar(_) | Kind::Genre(_)) {
                            m.lead.clone()
                        } else {
                            None
                        },
                    );
                    if let Some(old) = &cached {
                        p.updated_at = p.updated_at.max(old.updated_at.saturating_add(1))
                    }
                    app.store.db.borrow_mut().pools.insert(key, p.clone());
                    app.store.save();
                    app.schedule_home();
                    Ok(p)
                });
            match result {
                Ok(p) => app.render_mix(
                    m,
                    &p,
                    play && generation == app.player.generation_id()
                        && app.window.upgrade().is_some(),
                ),
                Err(e) => {
                    if let Some(p) = cached {
                        app.render_mix(m, &p, false)
                    }
                    app.search_status.set_label(&e)
                }
            }
        });
    }
    pub(super) fn current_mix(&self, key: &str, version: u64) -> Option<Rc<Vec<Song>>> {
        let (order, _) = self.player.queue()?;
        let (source, updated) = self.store.source(&order)?;
        (source == key && updated == version).then_some(order)
    }

    pub(super) fn play_order(&self, order: Rc<Vec<Song>>) {
        if self
            .player
            .queue()
            .is_some_and(|(q, _)| Rc::ptr_eq(&q, &order))
            && self.player.song().is_some()
        {
            if !self.player.is_playing() {
                self.player.toggle_playback();
            }
        } else if !order.is_empty() {
            self.player.start_queue((order, 0));
        }
    }

    pub(super) fn local_order(&self, title: &str, songs: Vec<Song>) -> Rc<Vec<Song>> {
        let key = format!("local:{title}");
        let version = self.store.db.borrow().local.get(&key).map(|p| p.updated_at);
        if let Some(active) = version.and_then(|v| self.current_mix(&key, v)) {
            return active;
        }
        self.store
            .local(title, songs, &self.local_songs.borrow(), false)
            .0
    }

    fn order_for(&self, key: &str, p: &Pool) -> Rc<Vec<Song>> {
        self.current_mix(key, p.updated_at).unwrap_or_else(|| {
            let songs = Rc::new(p.tracks.iter().filter_map(Track::song).collect::<Vec<_>>());
            self.store.bind(&songs, key.into(), p.updated_at);
            songs
        })
    }

    fn render_mix(self: &Rc<Self>, mut m: Mix, p: &Pool, play: bool) {
        let key = m.key();
        if let Some(title) = &p.title {
            m.title = title.clone();
        }
        let songs = self.order_for(&key, p);
        let subtitle = p
            .overlap
            .map(|n| match p.blend_sample {
                Some([mine, theirs, total]) => format!(
                    "{n}% общих исполнителей из {total} · учтено лайков — {mine} и {theirs}"
                ),
                None => format!("{n}% общих исполнителей по первой странице лайков"),
            })
            .or(p.genre.clone())
            .unwrap_or_default();
        self.search_status
            .set_label(&format!("{}  ·  {}   {}", m.title, songs.len(), subtitle));
        let actions = row(6);
        if let Some(art) = m.artwork(&self.store) {
            actions.append(&self.artwork(Some(art), 72));
        }
        let listen = round_button("media-playback-start-symbolic", "Слушать микс");
        listen.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[strong]
            songs,
            move |_| app.play_order(songs.clone())
        ));
        actions.append(&listen);
        actions.set_valign(gtk::Align::Center);
        self.results.append(&actions);
        listen.set_valign(gtk::Align::Center);
        let refresh = gtk::Button::with_label("Обновить микс");
        refresh.set_valign(gtk::Align::Center);
        actions.append(&refresh);
        let save = gtk::Button::with_label("Сохранить как плейлист");
        save.set_valign(gtk::Align::Center);
        actions.append(&save);
        let msg = column(2);
        self.results.append(&msg);
        let urns: Vec<_> = songs.iter().filter_map(|s| s.urn.clone()).collect();
        if self.store.path.borrow().is_none() && !cfg!(test) {
            msg.append(&label(
                "Не удалось открыть хранилище миксов. Изменения останутся в памяти.",
                "subtitle",
            ))
        }
        let title = m.title.clone();
        save.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[weak]
            msg,
            #[strong]
            songs,
            move |button| {
                if !app.signed_in() {
                    app.local_playlist(title.clone(), &songs);
                    return;
                }
                let title = title.clone();
                let ids = urns.clone();
                if ids.len() != songs.len() {
                    msg.append(&label(
                        "У части треков нет идентификатора SoundCloud",
                        "subtitle",
                    ));
                    return;
                }
                button.set_sensitive(false);
                app.request(
                    &msg,
                    move |api| api.create_private_playlist(&title, ids),
                    |app, msg, _| {
                        msg.append(&label("Приватный плейлист сохранён", "subtitle"));
                        app.refresh_cloud()
                    },
                )
            }
        ));
        refresh.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| app.open_mix(m.clone(), false, true)
        ));
        if key == "Моя волна" {
            let chips = gtk::FlowBox::new();
            chips.set_selection_mode(gtk::SelectionMode::None);
            for group in [
                &["По вкусу", "Новое", "Любимое+новое"][..],
                &["Бодрое", "Спокойное", "Для фона"],
                &["Без мата"],
                &["До 5 мин"],
                &["RU", "EN", "Всё"],
            ] {
                let mut first = None;
                for &name in group {
                    let b = gtk::ToggleButton::with_label(if name == "Без мата" {
                        "Скрыть Explicit"
                    } else {
                        name
                    });
                    match name {
                        "RU" | "EN" => b.set_tooltip_text(Some("По буквам в названии. Язык вокала может отличаться.")),
                        "Без мата" => b.set_tooltip_text(Some("Пропускает треки с отметкой Explicit. У некоторых треков нет маркировки.")),
                        _ => (),
                    }
                    if let Some(peer) = &first {
                        b.set_group(Some(peer))
                    } else if group.len() > 1 {
                        first = Some(b.clone())
                    }
                    b.set_active(self.store.db.borrow().preferences.iter().any(|s| s == name));
                    b.connect_toggled(glib::clone!(
                        #[weak(rename_to=app)]
                        self,
                        move |b| {
                            let mut db = app.store.db.borrow_mut();
                            if b.is_active() {
                                db.preferences.retain(|s| !group.contains(&s.as_str()));
                                db.preferences.push(name.into())
                            } else {
                                db.preferences.retain(|s| s != name)
                            }
                            drop(db);
                            app.store.save();
                        }
                    ));
                    chips.insert(&b, -1);
                }
            }
            self.results.append(&chips);
            self.results.append(&label("Настройки применятся при догрузке или обновлении. Язык и явный контент определяются по метаданным.","subtitle"));
        }
        self.pool_rows(&self.results, songs, p, play);
    }
    fn pool_rows(self: &Rc<Self>, body: &gtk::Box, songs: Rc<Vec<Song>>, p: &Pool, play: bool) {
        // The persisted pool is a sliding window. An active queue may contain
        // earlier tracks, drag-and-drop edits, and a freshly appended tail.
        let tracks: HashMap<_, _> = p
            .tracks
            .iter()
            .filter_map(|t| t.song().map(|s| (s.url, t.clone())))
            .collect();
        let order = songs.clone();
        self.rows(body, songs.len(), 0, move |app, i| {
            let t = tracks.get(&order[i].url);
            app.track_row(
                order[i].clone(),
                t.and_then(|t| t.duration),
                Some((order.clone(), i)),
                t,
                false,
            )
        });
        if play {
            self.play_order(songs)
        }
    }
    pub fn feedback_label(&self, s: &Song) -> &'static str {
        if self.store.db.borrow().penalties.contains_key(&artist(s)) {
            "Отменить «Меньше такого»"
        } else {
            "👎 Меньше такого"
        }
    }
    pub fn less(&self, s: &Song) {
        let name = artist(s);
        if name.is_empty() {
            return;
        }
        let mut db = self.store.db.borrow_mut();
        let reduced = db.penalties.remove(&name).is_none();
        if reduced {
            db.penalties.insert(name, 1);
        }
        drop(db);
        let saved = self.store.save();
        self.player.status.set_label(if !saved {
            "Изменение только до закрытия приложения"
        } else if reduced {
            "Реже в следующих миксах · нажми ещё раз для отмены"
        } else {
            "Ограничение снято"
        });
    }
    pub fn mix_reason(&self) -> Option<String> {
        let (q, _) = self.player.queue()?;
        let (key, _) = self.store.source(&q)?;
        let db = self.store.db.borrow();
        if let Some(reason) = db.pools.get(&key).and_then(|p| p.reason.clone()) {
            return Some(reason);
        }
        if key.starts_with("similar:") {
            return Some("Похожие треки по лайкам и недавним прослушиваниям".into());
        }
        if key.starts_with("radio:") {
            return Some("Радио по выбранному треку".into());
        }
        if key.starts_with("blend:") {
            return Some("Совместная волна по лайкам двух профилей".into());
        }
        if let Some(title) = key.strip_prefix("local:") {
            return Some(format!("Медиатека · {title}"));
        }
        let pool = db.pools.get(&key)?;
        if let Some(genre) = &pool.genre {
            return Some(format!("{key} · по жанру {genre}"));
        }
        if key.starts_with("soundcloud:") {
            return Some(
                pool.title
                    .clone()
                    .unwrap_or_else(|| "Подборка SoundCloud".into()),
            );
        }
        Some(key)
    }
    pub fn mix_step(self: &Rc<Self>) {
        let Some((q, i)) = self.player.queue() else {
            return;
        };
        let Some((key, version)) = self.store.source(&q) else {
            return;
        };
        let Some(song) = q.get(i) else { return };
        if key.starts_with("local:") {
            let mut db = self.store.db.borrow_mut();
            let Some(p) = db.local.get_mut(&key).filter(|p| p.updated_at == version) else {
                return;
            };
            let mut changed = p.played_ids.insert(id(song));
            if q.len().saturating_sub(i + 1) <= 5 && key == "local:Мой день" {
                let mut next = (*q).clone();
                let mut seen: HashSet<_> = q
                    .iter()
                    .map(id)
                    .chain(p.played_ids.iter().cloned())
                    .collect();
                for s in self.local_songs.borrow().iter() {
                    if next.len() >= q.len() + 12 {
                        break;
                    }
                    if !s.author.is_empty()
                        && next.iter().rev().take(3).any(|a| artist(a) == artist(s))
                    {
                        continue;
                    }
                    if seen.insert(id(s)) {
                        next.push(s.clone())
                    }
                }
                if next.len() > q.len() {
                    p.urls = next
                        .iter()
                        .skip(next.len().saturating_sub(50))
                        .map(|s| s.url.to_string())
                        .collect();
                    let next = Rc::new(next);
                    self.store.bind(&next, key, version);
                    self.player.replace_queue((next, i));
                    self.refresh_queue_view();
                    changed = true;
                }
            }
            drop(db);
            if changed {
                self.store.save();
            }
            return;
        }
        {
            let mut db = self.store.db.borrow_mut();
            let Some(p) = db.pools.get_mut(&key).filter(|p| p.updated_at == version) else {
                return;
            };
            let changed = p.played_ids.insert(id(song));
            if q.len().saturating_sub(i + 1) <= 5 && !p.remaining.is_empty() {
                let mut seen: HashSet<_> = q.iter().map(id).collect();
                let mut urls: HashSet<_> = q.iter().map(|s| s.url.clone()).collect();
                p.remaining.retain(|t| {
                    t.song().is_some_and(|s| {
                        !p.played_ids.contains(&id(&s)) && seen.insert(id(&s)) && urls.insert(s.url)
                    })
                });
                let extra = p
                    .remaining
                    .drain(..12.min(p.remaining.len()))
                    .collect::<Vec<_>>();
                if !extra.is_empty() {
                    let next = Rc::new(p.append(&q, extra));
                    drop(db);
                    self.store.save();
                    self.store.bind(&next, key, version);
                    self.player.replace_queue((next, i));
                    self.update_up();
                    self.refresh_queue_view();
                    return;
                }
            }
            drop(db);
            if changed {
                self.store.save();
            }
        }
        if q.len().saturating_sub(i + 1) > 5 || key == "На повторе" {
            return;
        }
        let binding = (key.clone(), version);
        if !self.store.loading.borrow_mut().insert(binding.clone()) {
            return;
        }
        // If a sparse response needs a retry, choose earlier seeds as the
        // cursor advances rather than fetching the same three stations.
        let skip = 5usize.saturating_sub(q.len().saturating_sub(i + 1));
        let mut seeds: Vec<_> = q.iter().rev().filter_map(|s| s.urn.clone()).collect();
        if !seeds.is_empty() {
            let offset = skip % seeds.len();
            seeds.rotate_left(offset);
            seeds.truncate(3);
        }
        let session = self.session.clone();
        let app = self.clone();
        let epoch = self.store.epoch.get();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                let mut lists = vec![];
                for urn in seeds {
                    if let Ok(mut guard) = session.lock()
                        && let Some(api) = guard.as_mut()
                        && let Ok(p) = api.station(&urn)
                    {
                        lists.push(p.tracks)
                    }
                }
                combine(lists, &HashSet::new(), 0)
            })
            .await;
            if epoch != app.store.epoch.get() {
                return;
            }
            app.store.loading.borrow_mut().remove(&binding);
            let Ok(candidates) = result else { return };
            let Some((current, index)) = app.player.queue() else {
                return;
            };
            if app.store.source(&current) != Some((key.clone(), version))
                || current.len().saturating_sub(index + 1) > 5
            {
                return;
            }
            let mut known: HashSet<_> = app
                .history
                .borrow()
                .entries
                .iter()
                .filter_map(|e| public_link(&e.url))
                .collect();
            known.extend(
                app.library
                    .borrow()
                    .links
                    .iter()
                    .flatten()
                    .filter_map(|s| public_link(s)),
            );
            for section in [account::LIKES, account::RECENT] {
                if let Some(page) = app.account.borrow().pages.get(section) {
                    known.extend(page.tracks.iter().filter_map(Track::song).map(|s| s.url))
                }
            }
            let mut candidates = candidates;
            candidates_for(&key, &mut candidates, &known);
            if key == "Моя волна"
                && app
                    .store
                    .db
                    .borrow()
                    .preferences
                    .iter()
                    .any(|s| s == "Любимое+новое")
                && let Some(likes) = app.account.borrow().pages.get(account::LIKES)
            {
                candidates.extend(likes.tracks.clone())
            }
            let mut db = app.store.db.borrow_mut();
            let Some(p) = db.pools.get(&key).filter(|p| p.updated_at == version) else {
                return;
            };
            let extra = select(candidates, &current, p, &db, &known, key == "Моя волна", 12);
            if extra.is_empty() || (extra.len() < 10 && index + 1 < current.len()) {
                return;
            }
            let next = db.pools.get_mut(&key).unwrap().append(&current, extra);
            drop(db);
            app.store.save();
            let next = Rc::new(next);
            app.store.bind(&next, key, version);
            app.player.replace_queue((next, index));
            app.update_up();
            app.refresh_queue_view();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn track(i: usize) -> Track {
        serde_json::from_value(serde_json::json!({"title":format!("Song {i}"),"urn":format!("soundcloud:tracks:{i}"),"permalink_url":format!("https://soundcloud.com/a/{i}?x=1"),"user":{"username":format!("Artist {}",i%7)},"duration":180000})).unwrap()
    }
    #[test]
    fn reuploads_do_not_repeat_but_remixes_remain() {
        let mut duplicate = track(8);
        duplicate.title = "  SONG   1 ".into();
        let mut remix = track(15);
        remix.title = "Song 1 (Remix)".into();
        let list = select(vec![duplicate, remix, track(2)], &[track(1).song().unwrap()],
            &Pool::default(), &Database::default(), &HashSet::new(), false, 10);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].title, "Song 2");
        assert_eq!(list[1].title, "Song 1 (Remix)");
    }
    #[test]
    fn blend_limits_pages_and_keeps_partial_results() {
        let mut calls = 0;
        let tracks = blend_likes(|next| {
            assert_eq!(next.is_none(), calls == 0);
            calls += 1;
            Ok(soundcloud::cloud::Page {
                tracks: vec![track(1), track(calls)],
                next: Some(Url::parse(&format!("https://api.soundcloud.com/me/likes/tracks?page={calls}")).unwrap()),
                ..Default::default()
            })
        }).unwrap();
        assert_eq!((calls, tracks.len()), (3, 3));
        let cursor = Url::parse("https://api.soundcloud.com/me/likes/tracks?page=2").unwrap();
        let mut calls = 0;
        let list = blend_likes(|_| {
            calls += 1;
            Ok(soundcloud::cloud::Page {
                tracks: vec![track(1)], next: Some(cursor.clone()), ..Default::default()
            })
        }).unwrap();
        assert_eq!((calls, list.len()), (2, 1));
        assert!(blend_likes(|_| Err("403".into())).is_err());
        assert_eq!(blend_likes(|next| {
            if next.is_some() { return Err("429".into()); }
            Ok(soundcloud::cloud::Page {
                tracks: vec![track(1)], next: Some(cursor.clone()), ..Default::default()
            })
        }).unwrap().len(), 1);
    }
    #[test]
    fn soundcloud_order_and_cover_survive_refill_and_restart() {
        let mut pool = Pool::default();
        let mut lead = track(0);
        lead.artwork_url = Some("https://i1.sndcdn.com/lead.jpg?secret=value".into());
        let mut blocked = track(23);
        blocked.access = Some("blocked".into());
        pool.set_soundcloud_order(
            [blocked, lead.clone(), lead]
                .into_iter()
                .chain((1..65).map(track))
                .collect(),
        );
        pool.pin_cover(None);
        assert_eq!(pool.tracks.len(), 40);
        assert_eq!(pool.remaining.len(), 25);
        let q = pool
            .tracks
            .iter()
            .filter_map(Track::song)
            .collect::<Vec<_>>();
        let extra = pool.remaining.drain(..12).collect();
        let order = pool.append(&q, extra);
        assert_eq!(order.len(), 52);
        for (i, s) in order.iter().enumerate() {
            assert_eq!(s.title, format!("Song {i}"));
        }
        let data = serde_json::to_string(&pool).unwrap();
        assert!(!data.contains("secret"));
        let restored: Pool = serde_json::from_str(&data).unwrap();
        assert_eq!(
            restored.artwork().unwrap().as_str(),
            "https://i1.sndcdn.com/lead.jpg"
        );
        assert_eq!(restored.remaining[0].title, "Song 52");
    }

    #[test]
    fn other_daily_mixes_rank_overlaps_last_without_losing_candidates() {
        let mut db = Database::default();
        db.pools.insert(
            "similar:1".into(),
            Pool {
                tracks: vec![track(1), track(3)],
                updated_at: 10,
                ..Default::default()
            },
        );
        let mut tracks = (1..=4).map(track).collect::<Vec<_>>();
        let names = |v: &[Track]| v.iter().map(|t| t.title.clone()).collect::<Vec<_>>();
        diversify("similar:1", &mut tracks, &db, 13);
        assert_eq!(names(&tracks), ["Song 1", "Song 2", "Song 3", "Song 4"]);
        diversify("Daily Mix 1", &mut tracks, &db, 86410);
        assert_eq!(names(&tracks), ["Song 1", "Song 2", "Song 3", "Song 4"]);
        diversify("Daily Mix 1", &mut tracks, &db, 13);
        assert_eq!(names(&tracks), ["Song 2", "Song 4", "Song 1", "Song 3"]);
    }
    #[test]
    fn genre_seeds_and_art_are_distinct() {
        let tracks: Vec<_> = (0..12)
            .map(|i| {
                let mut t = track(i);
                t.genre = Some(["House", "Rock", "Pop"][i % 3].into());
                t.artwork_url = Some(format!("https://i1.sndcdn.com/{i}.jpg"));
                t
            })
            .collect();
        let links = tracks
            .iter()
            .map(|t| t.permalink_url.clone())
            .collect::<Vec<_>>();
        let mut mixes = build(&links, &History::default(), 11);
        personalize(&mut mixes, &tracks, &History::default());
        let daily: Vec<_> = mixes
            .iter()
            .filter(|m| matches!(m.kind, Kind::Genre(_)))
            .collect();
        assert_eq!(daily.len(), 3);
        assert_eq!(
            daily
                .iter()
                .filter_map(|m| m.artwork(&Store::default()))
                .collect::<HashSet<_>>()
                .len(),
            3
        );
        let prior = daily[0].artwork(&Store::default());
        let mut changed = vec![daily[0].clone()];
        Mix::diversify_covers(&mut changed, &[daily[0].clone()], &Store::default());
        assert_ne!(changed[0].artwork(&Store::default()), prior);
        assert!(changed[0].seeds == daily[0].seeds);
        for m in daily {
            assert_eq!(m.seeds.len(), 4);
            assert!(
                m.sources
                    .iter()
                    .all(|t| t.genre.as_ref() == Some(&m.subtitle))
            );
        }
    }

    #[test]
    fn sparse_mix_uses_all_unique_tracks_and_alternates_two_artists() {
        let items: Vec<_> = (0..20).map(|i| track(i * 7 + i % 2)).collect();
        let selected = select(
            items,
            &[],
            &Pool::default(),
            &Database::default(),
            &HashSet::new(),
            false,
            20,
        );
        assert_eq!(selected.len(), 20);
        for pair in selected.windows(2) {
            assert_ne!(
                artist(&pair[0].song().unwrap()),
                artist(&pair[1].song().unwrap())
            );
        }
    }
    #[test]
    fn refill_preserves_order_version_and_cooldown() {
        let mut pool = Pool {
            updated_at: 101,
            tracks: (0..40).map(track).collect(),
            ..Default::default()
        };
        let q: Vec<_> = pool.tracks.iter().filter_map(Track::song).collect();
        pool.played_ids.insert(id(&track(41).song().unwrap()));
        let mut db = Database::default();
        db.penalties.insert("artist 0".into(), 1);
        let extra = select(
            (0..90).map(track).collect(),
            &q,
            &pool,
            &db,
            &HashSet::new(),
            true,
            12,
        );
        assert_eq!(extra.len(), 12);
        assert!(extra.iter().all(|t| t.title != "Song 41"
            && artist(&t.song().unwrap()) != "artist 0"
            && !t.permalink_url.contains('?')));
        let next = pool.append(&q, extra);
        assert_eq!(next.len(), 52);
        assert!(q.iter().zip(&next).all(|(a, b)| a.url == b.url));
        assert_eq!(next.iter().map(id).collect::<HashSet<_>>().len(), 52);
        for w in next.windows(4) {
            assert_eq!(w.iter().map(artist).collect::<HashSet<_>>().len(), 4)
        }
        assert_eq!(pool.tracks.len(), 50);
        assert_eq!(pool.updated_at, 101);
    }
    #[test]
    fn pins_require_soundcloud_and_valid_segment() {
        let u = "https://soundcloud.com/discover/sets/personalized-tracks::user-1:abc?utm=1";
        assert_eq!(
            personalized(u).as_deref(),
            Some("soundcloud:system-playlists:personalized-tracks::user-1:abc")
        );
        for bad in [
            u.replace("soundcloud.com", "soundcloud.com.invalid"),
            u.replace("user-1", "%2f"),
            u.replace("user-1", "x/y"),
        ] {
            assert!(personalized(&bad).is_none())
        }
    }
    #[test]
    fn restart_isolation_and_expiry() {
        let root = std::env::temp_dir().join(glib::uuid_string_random().as_str());
        let store = Store::default();
        let path = root.join("one.json");
        store.open(path.clone());
        let p = Pool {
            tracks: vec![track(1)],
            updated_at: 10,
            played_ids: HashSet::from(["42".into()]),
            ..Default::default()
        };
        let mixes = build(&[track(1).permalink_url], &History::default(), 0);
        assert!(mixes[0].valid(&p, 86409));
        assert!(!mixes[0].valid(&p, 86410));
        assert!(mixes[1].valid(&p, 86410));
        assert!(!mixes[1].valid(&p, 604810));
        store.db.borrow_mut().pools.insert("mix".into(), p);
        assert!(store.save());
        let order = Rc::new(vec![track(1).song().unwrap()]);
        store.bind(&order, "mix".into(), 10);
        store.open(root.join("two.json"));
        assert!(store.source(&order).is_none());
        assert!(store.db.borrow().pools.is_empty());
        store.open(path);
        assert!(store.db.borrow().pools["mix"].played_ids.contains("42"));
        std::fs::remove_dir_all(root).unwrap()
    }
    #[test]
    #[ignore = "GTK, локальные данные миксов и ленты"]
    fn mix_window() {
        gtk::disable_setlocale();
        gtk::test_synced(|| {
            let application = gtk::Application::builder()
                .application_id(APP_ID)
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            application.register(gio::Cancellable::NONE).unwrap();
            let app = build_window(&application, false);
            let win = app.window.upgrade().unwrap();
            let urn = "soundcloud:system-playlists:personalized-tracks::demo";
            let mut first = track(1);
            first.artwork_url = Some("https://i1.sndcdn.com/demo.jpg".into());
            let list = soundcloud::cloud::Collection {
                playlist_type: None,
                is_album: None,
                title: "Test mix".into(),
                urn: Some(urn.into()),
                tracks: vec![first.clone()],
                artwork_url: None,
                track_count: Some(1),
                permalink_url: None,
            };
            app.store.db.borrow_mut().pins.push(urn.into());
            app.account.borrow_mut().pages.insert(
                account::STATIONS.into(),
                soundcloud::cloud::Page {
                    lists: vec![list.clone(), list],
                    ..Default::default()
                },
            );
            app.account.borrow_mut().pages.insert(
                account::LIKES.into(),
                soundcloud::cloud::Page {
                    tracks: vec![first.clone(), track(8), track(2)],
                    ..Default::default()
                },
            );
            let mixes = app.personal_mixes();
            assert_eq!(mixes[0].key(), urn);
            assert_eq!(mixes.iter().filter(|m| m.key() == urn).count(), 1);
            assert_eq!(mixes[0].artwork(&app.store), first.artwork());
            let similar = app.more_like_yours();
            assert_eq!(similar.len(), 2);
            assert_eq!(similar[0].seeds.len(), 2);
            assert_eq!(similar[0].artwork(&app.store), first.artwork());
            assert!(!similar[0].for_profile());
            assert!(mixes[0].for_profile());
            let mut candidates = vec![first.clone(), track(2), track(8), track(22)];
            candidates_for(&similar[0].key(), &mut candidates, &similar[0].known);
            assert_eq!(candidates.len(), 1);
            assert_eq!(candidates[0].title, "Song 22");
            let stations = app.suggested_stations();
            assert_eq!(stations.len(), 2);
            assert_eq!(stations[0].artwork(&app.store), first.artwork());
            app.account
                .borrow_mut()
                .pages
                .get_mut(account::LIKES)
                .unwrap()
                .tracks = [1, 8, 15, 2, 9, 16, 23].into_iter().map(track).collect();
            let ranked = app.more_like_yours();
            assert_eq!(ranked[0].title, "Artist 2 Mix");
            assert_eq!(ranked[0].seeds.len(), 3);
            let favorite = track(23).song().unwrap();
            app.history.borrow_mut().record(&favorite);
            let personalized = app.more_like_yours();
            assert_eq!(personalized[0].seeds[0], favorite.url);
            assert_eq!(personalized[0].sources[0].title, favorite.title);
            assert_eq!(personalized[0].seeds.len(), 3);
            let disliked = track(2).song().unwrap();
            app.less(&disliked);
            assert_eq!(app.more_like_yours()[0].title, "Artist 1 Mix");
            app.less(&disliked);
            assert_eq!(app.more_like_yours()[0].title, "Artist 2 Mix");
            app.account.borrow_mut().pages.clear();
            app.store.db.borrow_mut().pins.clear();
            let lib: Vec<_> = (0..85)
                .map(|i| {
                    let mut s = track(i).song().unwrap();
                    s.url = Url::parse(&format!("file:///C:/tmp/{i}.wav")).unwrap();
                    s.urn = None;
                    s
                })
                .collect();
            app.local_songs.replace(lib.clone());
            let (q, v) = app.store.local("Мой день", lib[..40].to_vec(), &lib, false);
            app.player.replace_queue((q.clone(), 33));
            app.mix_step();
            assert_eq!(app.player.queue().unwrap().0.len(), 40);
            app.player.replace_queue((q.clone(), 34));
            app.mix_step();
            app.mix_step();
            let (next, index) = app.player.queue().unwrap();
            assert_eq!((next.len(), index), (52, 34));
            assert!(app.store.linked(&q, &next));
            assert_eq!(app.store.source(&next).unwrap().1, v);
            let m = build(&[track(1).permalink_url], &History::default(), 0).remove(0);
            let pool = Pool {
                tracks: (0..40).map(track).collect(),
                updated_at: now(),
                ..Default::default()
            };
            app.store
                .db
                .borrow_mut()
                .pools
                .insert(m.key(), pool.clone());
            app.api_enabled.set(true);
            app.guest.set(false);
            app.play_mix(m, false);
            app.less(&lib[1]);
            assert_eq!(app.player.queue().unwrap().1, 34);
            let wait = || glib::timeout_future(std::time::Duration::from_millis(130));
            glib::MainContext::default().block_on(async{
                design::apply(&win,"classic");wait().await;
                app.reset_results();app.filtered(pool.tracks.clone());wait().await;
                assert!(app.results.first_child().unwrap().has_css_class("track"));
                app.reset_results();
                let t=track(5);let song=t.song().unwrap();let (wave,markers)=app.waveform(&t,&song);
                let page=serde_json::from_str(r#"{"collection":[{"timestamp":11000,"body":"Hey","user":{"username":"Mira"}}]}"#).unwrap();
                markers.add(&app,&song,&page);app.results.append(&wave);
                design::apply(&win,"sc-dark");wait().await;
                let menu = std::iter::successors(app.player.bar.first_child(), |w| w.next_sibling())
                    .filter_map(|w| w.downcast::<gtk::MenuButton>().ok())
                    .find(|b| b.icon_name().as_deref()==Some("view-more-symbolic"))
                    .expect("Меню действий доступно в обеих раскладках");
                menu.popup();
                wait().await;
            });
            win.close();
        });
    }
}
