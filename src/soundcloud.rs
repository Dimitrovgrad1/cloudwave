#[path = "cloud.rs"]
pub mod cloud;
#[path = "vault.rs"]
mod vault;
use crate::authlog;
use crate::network::Dispatch;
use std::io::Read;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::blocking::{Client, Response};
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderValue};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

const TOKEN_URL: &str = "https://secure.soundcloud.com/oauth/token";
const TRACKS_URL: &str = "https://api.soundcloud.com/tracks";
const KEYRING_ACCOUNT: [&str; 2] = ["application", "io.github.cloudwave"];

#[derive(Clone, Deserialize, Serialize, PartialEq)]
pub struct Credentials {
    pub id: String,
    pub secret: String,
}

impl Credentials {
    pub fn from_environment() -> Option<Self> {
        let id = std::env::var("SOUNDCLOUD_CLIENT_ID").ok()?;
        let secret = std::env::var("SOUNDCLOUD_CLIENT_SECRET").ok()?;
        if id.trim().is_empty() || secret.trim().is_empty() {
            return None;
        }
        Some(Self { id, secret })
    }
}

#[derive(Deserialize, Serialize)]
struct KeyringEntry {
    #[serde(default)]
    pending_profile: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relay: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<User>,
    #[serde(flatten)]
    credentials: Credentials,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token: Option<CachedToken>,
}

impl KeyringEntry {
    fn from_keyring() -> Option<Self> {
        let done = gtk::glib::user_config_dir().join("cloudwave/.keyring-051");
        if let Some(entry) = Self::lookup(KEYRING_ACCOUNT[1]) {
            let _ = std::fs::File::create_new(done);
            return Some(entry);
        }
        if done.exists() {
            return None;
        }
        let _ = std::fs::create_dir_all(done.parent().unwrap());
        for old in [
            "io.github.alasca.desktop",
            "io.github.volna.desktop",
            "alasca",
            "volna",
        ] {
            if let Some(entry) = Self::lookup(old) {
                if entry.save_to_keyring().is_ok() {
                    let _ = std::fs::File::create_new(done);
                }
                return Some(entry);
            }
        }
        None
    }
}

fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Serialize, Deserialize)]
struct CachedToken {
    token: Token,
    expires_at: u64,
}

impl CachedToken {
    fn new(token: Token, now: u64) -> Self {
        let ttl = token.expires_in.saturating_sub(30).min(86_400);
        Self {
            token,
            expires_at: now.saturating_add(ttl),
        }
    }

    fn valid(&self, now: u64) -> bool {
        !self.token.access_token.is_empty()
            && now < self.expires_at
            && self.expires_at - now <= self.token.expires_in.min(86_400)
    }
}

#[derive(Serialize, Deserialize)]
struct Token {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Track {
    pub created_at: Option<String>,
    pub tag_list: Option<String>,
    pub explicit: Option<bool>,
    pub description: Option<String>,
    pub user_favorite: Option<bool>,
    pub urn: Option<String>,
    pub access: Option<String>,
    pub title: String,
    pub permalink_url: String,
    pub duration: Option<u64>,
    pub artwork_url: Option<String>,
    pub waveform_url: Option<String>,
    pub genre: Option<String>,
    pub comment_count: Option<u64>,
    pub playback_count: Option<u64>,
    pub user: Option<User>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct User {
    #[serde(rename = "id", default, deserialize_with = "timestamp", skip_serializing_if = "Option::is_none")]
    legacy_id: Option<u64>,
    pub city: Option<String>,
    pub country: Option<String>,
    pub track_count: Option<u64>,
    pub followings_count: Option<u64>,
    pub urn: Option<String>,
    pub followers_count: Option<u64>,
    pub permalink_url: Option<String>,
    pub username: String,
    pub avatar_url: Option<String>,
}

fn timestamp<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_u64().or_else(|| v.as_str()?.parse().ok()))
}

#[derive(Deserialize)]
pub struct Comment {
    #[serde(default, deserialize_with = "timestamp")]
    pub timestamp: Option<u64>,
    pub body: String,
    pub user: Option<User>,
}

#[derive(Deserialize)]
pub struct Comments {
    pub collection: Vec<Comment>,
    pub next_href: Option<String>,
}

#[derive(Deserialize)]
pub struct Playlist {
    pub title: String,
    pub track_count: Option<usize>,
    #[serde(deserialize_with = "playlist_tracks")]
    pub tracks: Vec<Track>,
}

// Unavailable or deleted entries can be represented by an ID alone.
fn playlist_tracks<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Track>, D::Error> {
    let entries = Option::<Vec<serde_json::Value>>::deserialize(d)?.unwrap_or_default();
    Ok(entries
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect())
}

impl User {
    pub fn id(&self) -> Option<u64> {
        match self.urn.as_deref() {
            Some(urn) => urn.strip_prefix("soundcloud:users:")?.parse().ok(),
            None => self.legacy_id,
        }
    }
}

impl Track {
    pub fn song(&self) -> Option<Song> {
        if matches!(self.access.as_deref(), Some("blocked" | "preview")) {
            return None;
        }
        Some(Song {
            artwork: self.artwork(),
            url: public_link(&self.permalink_url)?,
            urn: self.urn.clone(),
            title: self.title.clone(),
            author: self
                .user
                .as_ref()
                .map(|u| u.username.clone())
                .unwrap_or_default(),
        })
    }

    pub fn artwork(&self) -> Option<Url> {
        self.artwork_url
            .as_deref()
            .or_else(|| self.user.as_ref()?.avatar_url.as_deref())
            .and_then(cdn_url)
    }
}

#[derive(Deserialize)]
struct Tracks {
    collection: Vec<Track>,
}

#[derive(Clone)]
pub struct Song {
    pub artwork: Option<Url>,
    pub url: Url,
    pub title: String,
    pub author: String,
    pub urn: Option<String>,
}

#[derive(Deserialize)]
struct Streams {
    hls_aac_160_url: Option<String>,
    hls_aac_96_url: Option<String>,
    hls_mp3_128_url: Option<String>,
}

const UNAVAILABLE: &str = "SoundCloud не разрешил воспроизведение этого трека.";
const INVALID_STREAM: &str = "SoundCloud вернул неподдерживаемый адрес потока.";

fn is_api_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("api.soundcloud.com")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

fn location(response: &Response) -> Result<Url, String> {
    response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| response.url().join(value).ok())
        .ok_or_else(|| INVALID_STREAM.to_owned())
}

pub enum CatalogItem {
    Track(Box<Track>),
    Playlist(Playlist),
}

pub(crate) fn track_id(urn: &str) -> Result<u64, String> {
    urn.strip_prefix("soundcloud:tracks:")
        .unwrap_or(urn)
        .parse()
        .map_err(|_| "Некорректный номер трека.".into())
}

fn track_endpoint(urn: &str, action: Option<&str>) -> Result<Url, String> {
    track_id(urn)?;
    let mut url = Url::parse(TRACKS_URL).expect("fixed URL");
    url.path_segments_mut()
        .expect("https")
        .push(urn)
        .extend(action);
    Ok(url)
}

fn valid_comments_page(link: &Url, urn: &str) -> bool {
    let Some(id) = link
        .path()
        .strip_prefix("/tracks/")
        .and_then(|p| p.strip_suffix("/comments"))
    else {
        return false;
    };
    let id = id.replace("%3A", ":").replace("%3a", ":");
    is_api_url(link)
        && track_id(&id).is_ok_and(|n| Some(n) == track_id(urn).ok())
        && link.query().is_some()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connection {
    client_id: String,
    token_url: String,
}
fn bundled() -> Result<Connection, String> {
    serde_json::from_str(include_str!("../cloudwave-login.json"))
        .map_err(|_| "Не удалось прочитать параметры входа.".into())
}

pub struct Session {
    http: Client,
    entry: KeyringEntry,
    remember: bool,
    profile_retry: Option<Instant>,
    last_search: Option<(String, Instant, Vec<Track>)>,
}

impl Session {
    pub fn new(credentials: Credentials) -> Result<Self, String> {
        let http = crate::network::client()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(14))
            .user_agent(concat!("CloudWave/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| "Не удалось запустить HTTP-клиент.".to_owned())?;
        Ok(Self {
            http,
            entry: KeyringEntry {
                pending_profile: false,
                relay: None,
                profile: None,
                credentials,
                token: None,
            },
            remember: false,
            profile_retry: None,
            last_search: None,
        })
    }

    pub fn load() -> Result<Option<Self>, String> {
        let config = bundled()?;
        let saved = KeyringEntry::load_saved().filter(|e| {
            let valid = match e.relay.as_deref() {
                Some(url) => {
                    url == config.token_url
                        && e.credentials.id == config.client_id
                        && e.credentials.secret.is_empty()
                }
                None => !e.credentials.secret.is_empty() && !e.credentials.id.is_empty(),
            };
            if !valid {
                authlog::failure(
                    "Восстановление",
                    "Сохранённые параметры входа не совпали с конфигурацией",
                );
            }
            valid
        });
        let Some(entry) = saved else {
            // Developer override is opt-in in debug builds only. The release
            // executable is self-contained and cannot inherit an unrelated ID.
            if cfg!(debug_assertions)
                && let Some(credentials) = Credentials::from_environment()
            {
                return Self::new(credentials).map(Some);
            }
            let mut session = Self::new(Credentials {
                id: config.client_id,
                secret: String::new(),
            })?;
            session.entry.relay = Some(config.token_url);
            session.token_url()?;
            return Ok(Some(session));
        };
        authlog::mark("Восстановление из защищённого хранилища");
        let mut session = Self::new(entry.credentials)?;
        session.entry.relay = entry.relay;
        session.token_url()?;
        session.entry.token = entry.token;
        session.entry.profile = entry.profile;
        session.entry.pending_profile = entry.pending_profile;
        session.remember = true;
        Ok(Some(session))
    }

    pub fn profile(&self) -> Option<User> {
        self.entry.profile.clone()
    }
    pub fn client_id(&self) -> String {
        self.entry.credentials.id.clone()
    }
    fn token_url(&self) -> Result<Url, String> {
        let Some(endpoint) = &self.entry.relay else {
            return Ok(Url::parse(TOKEN_URL).unwrap());
        };
        let invalid = "Некорректный адрес сервера входа.";
        let url = Url::parse(endpoint).map_err(|_| invalid)?;
        let config = bundled()?;
        if endpoint != &config.token_url
            || self.entry.credentials.id != config.client_id
            || !self.entry.credentials.secret.is_empty()
            || self.entry.credentials.id.is_empty()
            || url.scheme() != "https"
            || url.host_str().is_none()
            || url.path() != "/token"
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(invalid.into());
        }
        Ok(url)
    }
    pub fn relay_host(&self) -> Option<String> {
        self.entry.relay.as_ref()?;
        Some(self.token_url().ok()?.host_str()?.to_owned())
    }
    fn exchange_request(
        &self,
        params: &[(&str, &str)],
    ) -> Result<reqwest::blocking::Request, String> {
        let mut fields = params.to_vec();
        fields.push(("client_id", &self.entry.credentials.id));
        if self.entry.relay.is_none() {
            fields.push(("client_secret", &self.entry.credentials.secret));
        }
        let url = self.token_url()?;
        let mut request = self.http.post(url).header(ACCEPT, "application/json");
        if self.entry.relay.is_some() {
            request = request.header("X-CloudWave-Request-ID", authlog::id());
        }
        request
            .form(&fields)
            .build()
            .map_err(|_| "Не удалось подготовить запрос обмена токена.".into())
    }

    fn exchange(&self, params: &[(&str, &str)]) -> Result<Response, String> {
        // The loopback listener is consumed once. Neither HTTP nor application retries an exchange.
        let request = self.exchange_request(params)?;
        crate::network::execute(&self.http, request).map_err(|e| {
            let stage = if self.entry.relay.is_some() {
                "Ошибка сервера авторизации CloudWave"
            } else {
                "Ошибка обмена токена SoundCloud"
            };
            let reason = if e.kind() == std::io::ErrorKind::TimedOut {
                "истекло время ожидания"
            } else {
                "соединение не установлено"
            };
            authlog::failure(stage, reason);
            format!("{stage} · {reason}. Начни вход заново.")
        })
    }

    fn should_store_login(&self, requested: bool) -> bool {
        // Migration and the previous account's choice are not consent for this login.
        requested
    }

    pub fn pending_profile(&self) -> bool {
        self.entry.pending_profile
    }

    pub fn sign_in(
        &mut self,
        code: &str,
        verifier: &str,
        save: bool,
    ) -> Result<(User, bool), String> {
        let mut next = Self::new(self.entry.credentials.clone())?;
        next.entry.relay = self.entry.relay.clone();
        authlog::mark("Начат обмен кода");
        let response = next.exchange(&crate::oauth::grant(code, verifier))?;
        let token = decode_token(response, next.entry.relay.is_some(), false)?;
        next.entry.token = Some(CachedToken::new(token, unix_time()));
        next.entry.pending_profile = true;
        next.remember = self.should_store_login(save);
        if self.remember && !next.remember && KeyringEntry::forget_saved().is_err() {
            authlog::failure("Хранилище", "Не удалось подтвердить очистку старого входа");
        }
        *self = next;
        // A crash during /me must not lose a single-use grant.
        if self.remember && self.entry.save().is_err() {
            authlog::failure("Сохранение токена", "Доступен только сеанс в памяти");
        }
        self.complete_sign_in()
    }

    pub fn complete_sign_in(&mut self) -> Result<(User, bool), String> {
        if !self.pending_profile() {
            return Err("Начни вход через SoundCloud.".into());
        }
        // A failed /me is not an invalid grant. Keep the token, but do not expose any
        // account data until its stable user ID has been verified.
        if let Some(wait) = self.retry_message() {
            return Err(wait);
        }
        authlog::mark("Загрузка профиля /me");
        let response = self.get(&Url::parse("https://api.soundcloud.com/me").unwrap());
        self.finish_profile(response)
    }

    fn retry_message(&self) -> Option<String> {
        let delay = self.profile_retry?.checked_duration_since(Instant::now())?;
        Some(format!("Профиль /me · HTTP 429. Повтори загрузку через {} с. Вход сохранён в текущем сеансе.", delay.as_secs() + 1))
    }

    fn finish_profile(
        &mut self,
        response: Result<Response, String>,
    ) -> Result<(User, bool), String> {
        let status = response.as_ref().ok().map(|r| r.status().as_u16());
        self.profile_retry = response.as_ref().ok()
            .filter(|r| r.status() == StatusCode::TOO_MANY_REQUESTS)
            .map(|r| Instant::now() + Duration::from_secs(crate::network::retry_seconds(r)));
        let result = response
            .map_err(|e| format!("Ошибка загрузки профиля /me · {e}"))
            .and_then(decode_profile);
        let reason = if result.is_ok() {
            None
        } else {
            Some(match status {
                Some(401) => "Пользовательская авторизация отклонена",
                Some(403)
                    if result
                        .as_ref()
                        .is_err_and(|e| e.contains(crate::network::REGION)) =>
                {
                    crate::network::REGION
                }
                Some(403) => "Доступ к /me запрещён",
                Some(429) => "Лимит запросов профиля",
                Some(200) => "Некорректный профиль",
                Some(_) => "Ошибка профиля",
                None => "Ошибка подключения или обновления токена",
            })
        };
        authlog::record("Профиль /me", status, reason);
        if let Ok(user) = &result {
            self.entry.profile = Some(user.clone());
            self.entry.pending_profile = false;
        }
        let persisted = !self.remember || self.entry.save().is_ok();
        if self.remember && !persisted {
            authlog::failure("Сохранение сеанса", "Защищённое хранилище недоступно");
        } else {
            authlog::mark(if self.remember {
                "Сеанс сохранён"
            } else {
                "Сеанс только в памяти"
            });
        }
        result.map(|u| (u, persisted)).map_err(|e| self.retry_message().unwrap_or(e))
    }

    pub fn sign_out(&mut self) -> Result<(), String> {
        if self.entry.profile.is_none() && !self.pending_profile() {
            return Ok(());
        }
        let revoked = if self.ensure_token().is_ok() {
            let mut auth = HeaderValue::from_str(&format!(
                "OAuth {}",
                self.entry.token.as_ref().unwrap().token.access_token
            ))
            .map_err(|_| "Ошибка сеанса.")?;
            auth.set_sensitive(true);
            self.http
                .post("https://api.soundcloud.com/disconnect")
                .header(AUTHORIZATION, auth)
                .transmit()
                .is_ok_and(|r| r.status().is_success())
        } else {
            false
        };
        self.entry.profile = None;
        self.entry.pending_profile = false;
        self.entry.token = None;
        self.last_search = None;
        if self.remember {
            self.remember = false;
            self.entry.save()?;
        }
        if !revoked {
            return Err("Локальный выход выполнен. Проверь доступ приложения в SoundCloud.".into());
        }
        Ok(())
    }

    pub fn resolve(&mut self, url: &Url) -> Result<CatalogItem, String> {
        let mut response = self.get(&resolve_url(url)?)?;
        if response.status().is_redirection() {
            let resource = location(&response)?;
            if !["/tracks/", "/playlists/", "/system-playlists/"]
                .iter()
                .any(|prefix| resource.path().starts_with(prefix))
            {
                return Err("Вставь ссылку на трек, плейлист или станцию SoundCloud.".into());
            }
            response = self.get(&resource)?;
        }
        let value: serde_json::Value = decode(response)?;
        if value.get("tracks").is_some() {
            serde_json::from_value(value)
                .map(CatalogItem::Playlist)
                .map_err(|_| "Не удалось открыть список треков.".into())
        } else {
            serde_json::from_value(value)
                .map(CatalogItem::Track)
                .map_err(|_| "Трек недоступен.".into())
        }
    }

    pub fn track(&mut self, song: &Song) -> Result<Box<Track>, String> {
        match &song.urn {
            Some(urn) => decode(self.get(&track_endpoint(urn, None)?)?),
            None => match self.resolve(&song.url)? {
                CatalogItem::Track(track) => Ok(track),
                _ => Err("Выбери отдельный трек.".into()),
            },
        }
    }

    pub fn comments(&mut self, urn: &str, next: Option<&str>) -> Result<Comments, String> {
        let mut url = track_endpoint(urn, Some("comments"))?;
        if let Some(next) = next {
            let link = Url::parse(next).map_err(|_| INVALID_STREAM)?;
            if !valid_comments_page(&link, urn) {
                return Err("Некорректная ссылка на комментарии.".into());
            }
            url.set_query(link.query());
        } else {
            url.query_pairs_mut()
                .append_pair("linked_partitioning", "true")
                .append_pair("limit", "30");
        }
        decode(self.get(&url)?)
    }

    pub fn station(&mut self, urn: &str) -> Result<Playlist, String> {
        let id = track_id(urn)?;
        let url = Url::parse(&format!(
            "https://api.soundcloud.com/system-playlists/track-stations:{id}"
        ))
        .map_err(|_| INVALID_STREAM)?;
        let response = self.get(&url)?;
        if response.status().is_success() {
            let list: Playlist = decode(response)?;
            if list.tracks.iter().any(|t| t.song().is_some()) {
                return Ok(list);
            }
        } else if !matches!(
            response.status(),
            StatusCode::NOT_FOUND | StatusCode::FORBIDDEN | StatusCode::BAD_REQUEST
        ) {
            return decode(response);
        }
        let mut related = track_endpoint(urn, Some("related"))?;
        related
            .query_pairs_mut()
            .append_pair("linked_partitioning", "true")
            .append_pair("limit", "30")
            .append_pair("access", "playable");
        let tracks: Tracks = decode(self.get(&related)?)?;
        Ok(Playlist {
            title: "Похожие треки".into(),
            track_count: Some(tracks.collection.len()),
            tracks: tracks.collection,
        })
    }

    pub fn search(&mut self, query: &str) -> Result<Vec<Track>, String> {
        if let Some((previous, at, tracks)) = &self.last_search
            && previous == query
            && at.elapsed() < Duration::from_secs(60)
        {
            return Ok(tracks.clone());
        }
        let mut tracks = self.request_tracks(query, "40")?;
        let normalized = crate::finder::normal(query);
        if tracks
            .iter()
            .all(|t| crate::finder::score(&normalized, t) == 0)
            && normalized.chars().count() >= 4
        {
            let words: Vec<_> = normalized.split_whitespace().collect();
            let relaxed = if words.len() > 1 {
                words[..words.len() - 1].join(" ")
            } else {
                normalized
                    .chars()
                    .take(normalized.chars().count() - 1)
                    .collect()
            };
            if relaxed != normalized
                && let Ok(extra) = self.request_tracks(&relaxed, "30")
            {
                tracks.extend(
                    extra
                        .into_iter()
                        .filter(|t| crate::finder::score(&normalized, t) > 0),
                );
            }
        }
        self.last_search = Some((query.to_owned(), Instant::now(), tracks.clone()));
        Ok(tracks)
    }

    pub fn import_search(&mut self, query: &str) -> Result<(Vec<Track>, Option<u64>), String> {
        let response = self.track_response(query, "40")?;
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            let wait = response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse().ok())
                .unwrap_or(2);
            return Ok((vec![], Some(wait)));
        }
        Ok((decode::<Tracks>(response)?.collection, None))
    }

    pub fn create_private_playlist(
        &mut self,
        title: &str,
        urns: Vec<String>,
    ) -> Result<(), String> {
        if self.profile().is_none() || urns.is_empty() {
            return Err("Войди и выбери треки SoundCloud.".into());
        }
        let mut tracks = Vec::new();
        for urn in urns {
            let id = track_id(&urn)?;
            tracks.push(serde_json::json!({"urn":format!("soundcloud:tracks:{id}")}));
        }
        self.ensure_token()?;
        let token = &self.entry.token.as_ref().ok_or("Нет сеанса.")?.token;
        let mut auth = HeaderValue::from_str(&format!("OAuth {}", token.access_token))
            .map_err(|_| "Ошибка сеанса.")?;
        auth.set_sensitive(true);
        let response = self.http.post("https://api.soundcloud.com/playlists")
            .header(AUTHORIZATION,auth)
            .json(&serde_json::json!({"playlist":{"title":title,"sharing":"private","tracks":tracks}}))
            .transmit().map_err(network_error)?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(format!(
                "SoundCloud не создал плейлист ({})",
                response.status()
            ))
        }
    }

    fn request_tracks(&mut self, query: &str, limit: &str) -> Result<Vec<Track>, String> {
        Ok(decode::<Tracks>(self.track_response(query, limit)?)?.collection)
    }
    fn track_response(&mut self, query: &str, limit: &str) -> Result<Response, String> {
        let url = Url::parse_with_params(
            TRACKS_URL,
            [
                ("q", query),
                ("limit", limit),
                ("access", "playable"),
                ("linked_partitioning", "true"),
            ],
        )
        .map_err(|_| "Ошибка в поисковом запросе.")?;
        self.get(&url)
    }

    fn get(&mut self, url: &Url) -> Result<Response, String> {
        if !is_api_url(url) {
            return Err(INVALID_STREAM.into());
        }
        if self.pending_profile() && url.path() != "/me" {
            return Err("Заверши загрузку профиля в настройках.".into());
        }
        for attempt in 0..2 {
            self.ensure_token()?;
            let token = &self
                .entry
                .token
                .as_ref()
                .ok_or("Войди через SoundCloud.")?
                .token;
            let mut auth = HeaderValue::from_str(&format!("OAuth {}", token.access_token))
                .map_err(|_| "Некорректный токен SoundCloud.")?;
            auth.set_sensitive(true);
            let response = self
                .http
                .get(url.clone())
                .header(AUTHORIZATION, auth)
                .header(ACCEPT, "application/json")
                .transmit()
                .map_err(network_error)?;
            if response.status() != StatusCode::UNAUTHORIZED
                || attempt == 1
                || (self.pending_profile() && token.refresh_token.is_none())
            {
                return Ok(response);
            }
            if let Some(cached) = &mut self.entry.token {
                cached.expires_at = 0;
            }
        }
        Err("Не удалось обновить токен SoundCloud.".into())
    }

    pub fn stream(
        &mut self,
        mut song: Song,
        mp3_only: bool,
        current: impl Fn() -> bool,
    ) -> Result<(Song, Url, bool), String> {
        // A newer selection can supersede this request while waiting on the session lock.
        let mut get = |url: &Url| {
            if current() {
                self.get(url)
            } else {
                Err("Запрос отменён.".to_string())
            }
        };
        if song.urn.is_none() {
            let resolve = resolve_url(&song.url)?;
            let mut response = get(&resolve)?;
            if response.status() == StatusCode::NOT_FOUND {
                return Err("Ссылка недействительна или трек недоступен.".into());
            }
            if response.status().is_redirection() {
                let resource = location(&response)?;
                if !resource.path().starts_with("/tracks/") {
                    return Err("Для воспроизведения выбери ссылку на отдельный трек.".into());
                }
                response = get(&resource)?;
            }
            let track: Track = decode(response)?;
            if matches!(track.access.as_deref(), Some("blocked" | "preview")) {
                return Err(UNAVAILABLE.into());
            }
            if let Some(permalink) = public_link(&track.permalink_url) {
                song.url = permalink;
            }
            song.artwork = track.artwork();
            song.title = track.title;
            song.author = track.user.map(|u| u.username).unwrap_or_default();
            song.urn = track.urn;
        }
        let urn = song.urn.as_deref().ok_or(UNAVAILABLE)?;
        let endpoint = track_endpoint(urn, Some("streams"))?;
        let response = get(&endpoint)?;
        if matches!(
            response.status(),
            StatusCode::NOT_FOUND | StatusCode::FORBIDDEN
        ) {
            if crate::network::country_blocked(response) {
                return Err(format!(
                    "SoundCloud /streams (HTTP 403) · {}",
                    crate::network::REGION
                ));
            }
            return Err(UNAVAILABLE.into());
        }
        let streams: Streams = decode(response)?;
        let can_retry = streams.hls_mp3_128_url.is_some();
        let mut last_error = UNAVAILABLE.to_string();
        for (address, mp3) in [
            (streams.hls_aac_160_url, false),
            (streams.hls_aac_96_url, false),
            (streams.hls_mp3_128_url, true),
        ] {
            if mp3_only && !mp3 {
                continue;
            }
            let Some(address) = address else { continue };
            match resolve_stream(&address, &mut get) {
                Ok(url) => return Ok((song, url, !mp3 && can_retry)),
                Err(error)
                    if error == INVALID_STREAM
                        || error == UNAVAILABLE
                        || (!mp3 && can_retry && error.starts_with("Не удалось связаться")) =>
                {
                    last_error = error
                }
                Err(error) => return Err(error),
            }
        }
        Err(last_error)
    }

    fn ensure_token(&mut self) -> Result<(), String> {
        if self
            .entry
            .token
            .as_ref()
            .is_some_and(|cached| cached.valid(unix_time()))
        {
            return Ok(());
        }

        let refresh = self
            .entry
            .token
            .as_ref()
            .and_then(|cached| cached.token.refresh_token.as_deref());
        let refreshed = match refresh {
            Some(refresh) => {
                authlog::mark("Обновление токена");
                let response =
                    self.exchange(&[("grant_type", "refresh_token"), ("refresh_token", refresh)])?;
                Some(decode_token(response, self.entry.relay.is_some(), true)?)
            }
            None => None,
        };

        if refreshed.is_none() && (self.entry.profile.is_some() || self.pending_profile()) {
            return Err("Сеанс SoundCloud истёк. Войди снова через профиль.".into());
        }
        if refreshed.is_none() && self.entry.relay.is_some() {
            return Err("Войди через SoundCloud, чтобы продолжить.".into());
        }
        let token: Token = match refreshed {
            Some(token) => token,
            None => {
                let response = self
                    .http
                    .post(TOKEN_URL)
                    .header(ACCEPT, "application/json")
                    .basic_auth(
                        &self.entry.credentials.id,
                        Some(&self.entry.credentials.secret),
                    )
                    .form(&[("grant_type", "client_credentials")])
                    .transmit()
                    .map_err(network_error)?;
                decode(response)?
            }
        };
        self.entry.token = Some(CachedToken::new(token, unix_time()));
        // Never recreate a removed key or overwrite a replacement from another session.
        if self.remember
            && KeyringEntry::load_saved().is_some_and(|saved| {
                saved.relay == self.entry.relay
                    && saved.credentials == self.entry.credentials
                    && saved.profile.as_ref().and_then(|u| u.urn.as_ref())
                        == self.entry.profile.as_ref().and_then(|u| u.urn.as_ref())
            })
        {
            if self.entry.save().is_err() {
                authlog::failure("Обновление сеанса", "Ошибка хранилища");
            }
        }
        Ok(())
    }
}

fn resolve_stream(
    address: &str,
    get: &mut impl FnMut(&Url) -> Result<Response, String>,
) -> Result<Url, String> {
    let mut target = Url::parse(address).map_err(|_| INVALID_STREAM)?;
    for _ in 0..3 {
        if !is_api_url(&target) {
            return playback_url(target.as_str()).ok_or_else(|| INVALID_STREAM.to_owned());
        }
        let response = get(&target)?;
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            return Err("Достигнут лимит прослушиваний SoundCloud.".into());
        }
        if !response.status().is_redirection() {
            return Err(UNAVAILABLE.into());
        }
        target = location(&response)?;
    }
    Err(INVALID_STREAM.into())
}

fn network_error(error: std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::TimedOut {
        "SoundCloud не ответил вовремя. Попробуй ещё раз.".into()
    } else {
        "Не удалось связаться с SoundCloud. Проверь подключение к интернету.".into()
    }
}

fn reason_label(code: &str) -> Option<&'static str> {
    Some(match code {
        "invalid_client" => "Проверь регистрацию приложения",
        "invalid_grant" => "Код или токен обновления истёк либо отозван",
        "duplicate_code" => "Этот код уже использован",
        "invalid_redirect" => "Не совпал адрес возврата",
        "invalid_verifier" => "Некорректные параметры PKCE",
        "invalid_scope" => "Не разрешён запрошенный доступ",
        "unauthorized_client" => "Для приложения отключён этот вид входа",
        "invalid_request" => "Неверные параметры запроса",
        "access_denied" => "SoundCloud отклонил доступ",
        "rate_limited" => "Слишком много запросов, повтори позже",
        "upstream_timeout" => "Истекло время ожидания SoundCloud",
        "upstream_unavailable" => "Нет связи с SoundCloud",
        "invalid_token_response" => "Некорректный ответ SoundCloud",
        "require_https" => "На сервере не подтверждено подключение HTTPS",
        "origin_forbidden" => "Сервер отклонил заголовок Origin",
        _ => return None,
    })
}

fn decode_token(response: Response, relay: bool, refresh: bool) -> Result<Token, String> {
    let source = match response
        .headers()
        .get("x-cloudwave-stage")
        .and_then(|v| v.to_str().ok())
    {
        Some("soundcloud") => "SoundCloud",
        Some("relay") => "сервер авторизации CloudWave",
        _ if relay => "сервер авторизации CloudWave или SoundCloud",
        _ => "SoundCloud",
    };
    let operation = if refresh {
        "обновления"
    } else {
        "обмена"
    };
    let stage = format!("Ошибка {operation} токена · {source}");
    let status = response.status();
    let label = match (refresh, source) {
        (true, "SoundCloud") => "Обновление токена · SoundCloud",
        (false, "SoundCloud") => "Обмен кода · SoundCloud",
        (true, _) => "Обновление токена · сервер CloudWave",
        _ => "Обмен кода · сервер CloudWave",
    };
    let code = status.as_u16();
    if !status.is_success() {
        let reason = response
            .headers()
            .get("x-cloudwave-error")
            .and_then(|v| v.to_str().ok())
            .and_then(reason_label);
        authlog::record(
            label,
            Some(code),
            Some(reason.unwrap_or("Сервер отклонил запрос")),
        );
        if let Some(reason) = reason {
            return Err(format!("{stage} (HTTP {code}) · {reason}."));
        }
    }
    let token: Token = decode_at(response, &stage).inspect_err(|_| {
        if status.is_success() {
            authlog::record(label, Some(code), Some("Неверный формат ответа"));
        }
    })?;
    if token.access_token.trim().is_empty()
        || token.expires_in == 0
        || !token.access_token.bytes().all(|b| b.is_ascii_graphic())
    {
        authlog::record(label, Some(code), Some("Некорректные данные токена"));
        return Err(format!("{stage} (HTTP {code}) · некорректный ответ."));
    }
    authlog::record(label, Some(code), None);
    Ok(token)
}

fn decode_profile(response: Response) -> Result<User, String> {
    let stage = "Ошибка загрузки профиля SoundCloud /me";
    let status = response.status();
    let data: serde_json::Value = decode_at(response, stage)?;
    let legacy_id = data
        .get("id")
        .and_then(|id| id.as_u64().or_else(|| id.as_str()?.parse().ok()));
    let mut me: User = serde_json::from_value(data).map_err(|_| {
        format!(
            "{stage} (HTTP {}) · неверные данные профиля.",
            status.as_u16()
        )
    })?;
    if me.urn.is_none()
        && let Some(id) = legacy_id
    {
        me.urn = Some(format!("soundcloud:users:{id}"));
    }
    me.id()
        .ok_or_else(|| format!("{stage} (HTTP {}) · нет идентификатора.", status.as_u16()))?;
    Ok(me)
}

fn decode<T: DeserializeOwned>(response: Response) -> Result<T, String> {
    decode_at(response, "Ошибка запроса SoundCloud")
}

fn decode_at<T: DeserializeOwned>(response: Response, stage: &str) -> Result<T, String> {
    // Do not display raw bodies, headers, request URLs, OAuth codes or tokens.
    let status = response.status();
    let detail = match status {
        code if code.is_success() => {
            return response.json().map_err(|_| {
                format!(
                    "{stage} (HTTP {}) · неожиданный формат ответа.",
                    status.as_u16()
                )
            });
        }
        StatusCode::BAD_REQUEST => "запрос отклонён. Проверь параметры входа.",
        StatusCode::UNAUTHORIZED => "авторизация отклонена. Повтори вход.",
        StatusCode::FORBIDDEN => {
            if crate::network::country_blocked(response) {
                crate::network::REGION
            } else {
                "доступ запрещён."
            }
        }
        StatusCode::TOO_MANY_REQUESTS => "превышен лимит запросов. Попробуй позже.",
        _ => "запрос не выполнен.",
    };
    Err(format!("{stage} (HTTP {}) · {detail}", status.as_u16()))
}

fn resolve_url(url: &Url) -> Result<Url, String> {
    let link = public_link(url.as_str()).ok_or("Некорректная ссылка.")?;
    Url::parse_with_params(
        "https://api.soundcloud.com/resolve",
        [("url", link.as_str())],
    )
    .map_err(|_| "Некорректная ссылка.".into())
}

pub fn search_url(query: &str) -> Url {
    let mut url = Url::parse("https://soundcloud.com/search/sounds").expect("fixed URL");
    url.query_pairs_mut().append_pair("q", query);
    url
}

fn playback_url(input: &str) -> Option<Url> {
    if let Some(url) = cdn_url(input) {
        return Some(url);
    }
    let url = Url::parse(input).ok()?;
    (url.scheme() == "https"
        && url.host_str() == Some("playback.media-streaming.soundcloud.cloud")
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none())
    .then_some(url)
}

pub fn cdn_url(input: &str) -> Option<Url> {
    let url = Url::parse(input).ok()?;
    if url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url
            .host_str()
            .is_some_and(|host| host.ends_with(".sndcdn.com"))
    {
        Some(url)
    } else {
        None
    }
}

pub fn fetch_artwork(url: Url) -> Option<Vec<u8>> {
    if let Some(hq) = larger_art(&url)
        && let Some(data) = fetch_cdn(hq, false)
    {
        return Some(data);
    }
    fetch_cdn(url, false)
}
fn larger_art(url: &Url) -> Option<Url> {
    let (path, ext) = url.path().rsplit_once('.')?;
    let stem = path
        .strip_suffix("-large")
        .or_else(|| path.strip_suffix("-t100x100"))?;
    let mut larger = url.clone();
    larger.set_path(&format!("{stem}-t500x500.{ext}"));
    Some(larger)
}

pub fn fetch_cdn(url: Url, waveform: bool) -> Option<Vec<u8>> {
    cdn_url(url.as_str())?;

    const LIMIT: u64 = 4 * 1024 * 1024;
    static HTTP: OnceLock<Option<Client>> = OnceLock::new();
    let http = HTTP
        .get_or_init(|| {
            crate::network::client()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(5))
                .build()
                .ok()
        })
        .as_ref()?;
    let response = http
        .get(url)
        .timeout(Duration::from_secs(8))
        .transmit()
        .ok()?;
    let media_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)?
        .to_str()
        .ok()?;
    let media_type = media_type.split(';').next()?.trim();
    let allowed = matches!(media_type, "image/jpeg" | "image/png" | "image/webp")
        || (waveform && matches!(media_type, "application/json" | "text/plain"));
    if !response.status().is_success()
        || !allowed
        || response.content_length().is_some_and(|size| size > LIMIT)
    {
        return None;
    }
    let mut bytes = Vec::new();
    response.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= LIMIT).then_some(bytes)
}

pub fn public_link(input: &str) -> Option<Url> {
    let mut url = Url::parse(input).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let segments = url
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .count();
    match url.host_str()? {
        "soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com" if segments >= 2 => {
            url.set_host(Some("soundcloud.com")).ok()?;
        }
        "on.soundcloud.com" if segments >= 1 => {}
        _ => return None,
    }
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_response(code: u16, body: &'static str) -> Response {
        use std::{io::Write, net::TcpListener};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buffer = [0; 4096];
            let _ = socket.read(&mut buffer).unwrap();
            write!(socket,"HTTP/1.1 {code} Test\r\nContent-Length: {}\r\nX-CloudWave-Stage: soundcloud\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        });
        let response = Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{addr}"))
            .send()
            .unwrap();
        server.join().unwrap();
        response
    }
    #[test]
    #[ignore = "Explicit user consent required. Interactive browser, optional read-only library probe, no storage"]
    fn interactive_profile_probe() -> Result<(), String> {
        let config = bundled()?;
        let mut session = Session::new(Credentials {
            id: config.client_id,
            secret: String::new(),
        })?;
        session.entry.relay = Some(config.token_url);
        session.token_url()?;
        let login = crate::oauth::Login::start(&session.client_id())?;
        if !crate::browser::open(&login.url) {
            return Err("Не удалось открыть браузер".into());
        }
        eprintln!("Ожидание подтверждения в браузере");
        let (code, verifier, reply) = login.wait()?;
        let (profile, _) = session.sign_in(&code, &verifier, false)?;
        assert!(profile.id().is_some() && !session.remember && !session.pending_profile());
        reply.success();
        eprintln!("Профиль подтверждён");
        if std::env::var("CW_PROBE_LIBRARY").as_deref() == Ok("1") {
            let mut failed = false;
            for (name, path) in [("Лайки", crate::account::LIKES), ("Плейлисты", crate::account::SETS)] {
                match session.page(path, None) {
                    Ok(_) => eprintln!("{name} · первая страница загружена"),
                    Err(error) => {
                        eprintln!("{name} · {error}");
                        failed = true;
                    }
                }
                assert!(session.profile().and_then(|u| u.id()) == profile.id());
            }
            if failed {
                return Err("Не все разделы доступны. Профиль остался авторизован.".into());
            }
        }
        drop(session);
        eprintln!("Сеанс в памяти закрыт");
        Ok(())
    }

    #[test]
    fn profile_retry_preserves_grant_and_denied_page_preserves_profile() {
        let mut s = Session::new(Credentials {
            id: "demo".into(),
            secret: String::new(),
        })
        .unwrap();
        s.entry.pending_profile = true;
        s.entry.token = Some(CachedToken::new(
            Token {
                access_token: "test-access".into(),
                refresh_token: None,
                expires_in: 3600,
            },
            unix_time(),
        ));
        let err = s
            .finish_profile(Ok(mock_response(403, "hidden body")))
            .err()
            .unwrap();
        assert!(err.contains("/me") && err.contains("HTTP 403") && !err.contains("hidden"));
        assert!(s.pending_profile() && s.entry.token.is_some() && s.profile().is_none());
        assert!(
            s.get(&Url::parse("https://api.soundcloud.com/me/feed").unwrap())
                .is_err()
        );
        let mut limited = mock_response(429, "hidden body");
        limited.headers_mut().insert("retry-after", HeaderValue::from_static("120"));
        let error = s.finish_profile(Ok(limited)).err().unwrap();
        assert!(error.contains("429") && error.contains("120 с") && !error.contains("hidden"));
        assert!(s.complete_sign_in().err().unwrap().contains("429"));
        assert!(s.pending_profile() && s.entry.token.is_some());
        let (user, _) = s
            .finish_profile(Ok(mock_response(200, r#"{"id":42,"username":"Test"}"#)))
            .unwrap();
        assert_eq!(user.id(), Some(42));
        assert!(!s.pending_profile());
        let denied =
            decode_at::<serde_json::Value>(mock_response(403, "hidden body"), "Лента").unwrap_err();
        assert!(
            denied.contains("Лента") && denied.contains("HTTP 403") && !denied.contains("hidden")
        );
        assert_eq!(s.profile().unwrap().id(), Some(42));
        assert!(s.entry.token.is_some() && !s.remember);
    }
    #[test]
    fn token_exchange_form_and_redacted_stage() {
        let mut s = Session::new(Credentials {
            id: "demo".into(),
            secret: String::new(),
        })
        .unwrap();
        let config = bundled().unwrap();
        s.entry.credentials.id = config.client_id.clone();
        s.entry.relay = Some(config.token_url);
        let verifier = "v".repeat(43);
        let grant = crate::oauth::grant("a+b&c", &verifier);
        let request = s.exchange_request(&grant).unwrap();
        assert_eq!(request.method(), reqwest::Method::POST);
        assert!(request.headers().get("origin").is_none());
        assert_eq!(
            request.headers()["x-cloudwave-request-id"].as_bytes().len(),
            36
        );
        let form = std::str::from_utf8(request.body().unwrap().as_bytes().unwrap()).unwrap();
        let mut url = request.url().clone();
        url.set_query(Some(form));
        let fields: Vec<_> = url.query_pairs().collect();
        assert_eq!(fields.len(), 5);
        for (k, v) in grant
            .into_iter()
            .chain([("client_id", config.client_id.as_str())])
        {
            assert!(fields.iter().any(|(a, b)| a == k && b == v));
        }
        let err = decode_token(mock_response(401, "secret-body"), true, false)
            .err()
            .unwrap();
        assert!(
            err.contains("обмена токена")
                && err.contains("HTTP 401")
                && err.contains("SoundCloud")
                && !err.contains("secret")
        );
    }
    #[test]
    fn diagnostic_details_are_allowlisted_and_user_grant_is_never_replaced() {
        assert_eq!(reason_label("arbitrary server data"), None);
        assert!(reason_label("invalid_grant").is_some());
        let mut denied = mock_response(403, "hidden provider response");
        denied.headers_mut().insert(
            "x-cloudwave-error",
            HeaderValue::from_static("access_denied"),
        );
        let err = decode_token(denied, true, false).err().unwrap();
        assert!(err.contains("HTTP 403") && err.contains("отклонил") && !err.contains("hidden"));
        let error = decode_token(mock_response(401, "private info"), true, true)
            .err()
            .unwrap();
        assert!(error.contains("обновления") && !error.contains("private"));
        let mut s = Session::new(Credentials {
            id: "demo".into(),
            secret: "not-used".into(),
        })
        .unwrap();
        s.entry.pending_profile = true;
        s.entry.token = Some(CachedToken::new(
            Token {
                access_token: "test-only".into(),
                refresh_token: None,
                expires_in: 1,
            },
            0,
        ));
        assert!(s.ensure_token().unwrap_err().contains("истёк"));
        assert_eq!(s.storage_status(), "Только в памяти");
    }

    #[test]
    fn credentials_from_previous_releases_retain_rotated_tokens() {
        let mut entry: KeyringEntry =
            serde_json::from_str(r#"{"id":"demo","secret":"test"}"#).unwrap();
        assert!(entry.token.is_none());
        entry.token = Some(CachedToken::new(
            Token {
                access_token: "access".into(),
                refresh_token: Some("new-refresh".into()),
                expires_in: 3600,
            },
            10_000,
        ));
        let restored: KeyringEntry =
            serde_json::from_slice(&serde_json::to_vec(&entry).unwrap()).unwrap();
        let cached = restored.token.unwrap();
        assert!(cached.valid(10_001));
        assert!(!cached.valid(13_570));
        assert!(!cached.valid(0));
        assert_eq!(cached.token.refresh_token.as_deref(), Some("new-refresh"));
    }

    #[test]
    #[ignore = "требуется сохранённый ключ API и интернет"]
    fn saved_session_reuses_token_after_restart() {
        if Credentials::from_environment().is_some() {
            return;
        }
        let mut first = Session::load()
            .unwrap()
            .expect("Сохрани ключ в системной связке");
        first.ensure_token().unwrap();
        let token = first.entry.token.take().unwrap();
        drop(first);
        let mut reopened = Session::load().unwrap().unwrap();
        let cached = reopened.entry.token.as_ref().expect("Токен не сохранился");
        assert!(cached.valid(unix_time()));
        assert!(cached.token.access_token == token.token.access_token);
        reopened.ensure_token().unwrap();
        assert!(
            reopened.entry.token.as_ref().unwrap().token.access_token == token.token.access_token
        );
    }

    #[test]
    fn relay_login_requires_fresh_consent_after_logout() {
        let mut session = Session::new(Credentials {
            id: "test".into(),
            secret: String::new(),
        })
        .unwrap();
        session.entry.relay = Some("https://test.invalid/token".into());
        for previously_saved in [false, true] {
            session.remember = previously_saved;
            assert!(!session.should_store_login(false));
            assert!(session.should_store_login(true));
        }
    }

    #[test]
    fn repeated_search_uses_session_cache() {
        let mut api = Session::new(Credentials {
            id: "demo".into(),
            secret: "test".into(),
        })
        .unwrap();
        api.last_search = Some(("test".into(), Instant::now(), Vec::new()));
        assert!(api.search("test").unwrap().is_empty());
        assert!(api.entry.token.is_none());
        assert!(!api.remember);
    }

    #[test]
    fn short_links_resolve_through_api_without_tracking_parameters() {
        let link = Url::parse("https://on.soundcloud.com/AbC123?si=share&utm_source=copy").unwrap();
        let request = resolve_url(&link).unwrap();
        assert!(is_api_url(&request));
        assert_eq!(request.path(), "/resolve");
        assert_eq!(
            request.query_pairs().collect::<Vec<_>>(),
            vec![("url".into(), "https://on.soundcloud.com/AbC123".into())]
        );
        assert!(resolve_url(&Url::parse("https://example.org/demo/song").unwrap()).is_err());
    }

    #[test]
    fn cancelled_playback_skips_oauth_and_all_api_calls() {
        let mut api = Session::new(Credentials {
            id: "demo".into(),
            secret: "test".into(),
        })
        .unwrap();
        for urn in [None, Some("soundcloud:tracks:1".to_string())] {
            let song = Song {
                artwork: None,
                url: Url::parse("https://soundcloud.com/demo/song").unwrap(),
                title: "Test".into(),
                author: "Demo".into(),
                urn,
            };
            let result = api.stream(song, false, || false);
            assert!(matches!(result, Err(e) if e == "Запрос отменён."));
            assert!(api.entry.token.is_none());
        }
    }

    #[test]
    fn search_url_preserves_query_as_one_parameter() {
        let url = search_url("тест + &x=1");
        assert_eq!(
            url.query_pairs().collect::<Vec<_>>(),
            vec![("q".into(), "тест + &x=1".into())]
        );
    }

    #[test]
    fn only_accepts_soundcloud_public_links() {
        let url =
            public_link("https://m.soundcloud.com/artist/track/?utm_source=copy#info").unwrap();
        assert_eq!(url.as_str(), "https://soundcloud.com/artist/track");
        assert!(public_link("https://on.soundcloud.com/example").is_some());
        assert!(public_link("https://soundcloud.com.evil.example/artist/track").is_none());
        assert!(public_link("https://user@soundcloud.com/artist/track").is_none());
        assert!(public_link("file:///artist/track").is_none());
    }

    #[test]
    fn playback_accepts_soundcloud_aac_redirect_but_keeps_tokens_on_api() {
        let aac =
            "https://playback.media-streaming.soundcloud.cloud/example/playlist.m3u8?sig=test";
        let url = resolve_stream(aac, &mut |_| panic!("CDN must never get the OAuth header"))
            .expect("SoundCloud AAC delivery");
        assert!(!is_api_url(&url));
        assert!(cdn_url(aac).is_none());
        assert!(playback_url("https://cf-hls-media.sndcdn.com/test.m3u8").is_some());
        for url in [
            "https://playback.media-streaming.soundcloud.cloud.invalid/test",
            "https://other.soundcloud.cloud/test",
            "http://playback.media-streaming.soundcloud.cloud/test",
            "https://name@playback.media-streaming.soundcloud.cloud/test",
            "https://playback.media-streaming.soundcloud.cloud:444/test",
        ] {
            assert!(playback_url(url).is_none());
        }
    }

    #[test]
    fn relay_cannot_receive_developer_credentials() {
        let mut s = Session::new(Credentials {
            id: "demo".into(),
            secret: "test".into(),
        })
        .unwrap();
        s.entry.relay = Some("https://example.org/token".into());
        assert!(s.token_url().is_err());
        s.entry.credentials.secret.clear();
        assert!(s.token_url().is_err());
        let config = bundled().unwrap();
        s.entry.credentials.id = config.client_id;
        s.entry.relay = Some(config.token_url);
        assert!(s.relay_host().is_some());
        for bad in [
            "http://example.org/token",
            "https://user@example.org/token",
            "https://example.org/token?x=1",
            "https://example.org/other",
        ] {
            s.entry.relay = Some(bad.into());
            assert!(s.token_url().is_err());
        }
    }
    #[test]
    fn larger_cover_preserves_host_and_query() {
        let src = Url::parse("https://i1.sndcdn.com/artworks-123-large.jpg?x=5").unwrap();
        let dst = larger_art(&src).unwrap();
        assert_eq!(
            dst.as_str(),
            "https://i1.sndcdn.com/artworks-123-t500x500.jpg?x=5"
        );
        assert!(larger_art(&dst).is_none());
    }
    #[test]
    fn only_loads_artwork_from_soundcloud_cdn() {
        assert!(cdn_url("https://i1.sndcdn.com/artworks-example-large.jpg").is_some());
        assert!(cdn_url("https://i1.sndcdn.com.external.example/cover.jpg").is_none());
        assert!(cdn_url("http://i1.sndcdn.com/cover.jpg").is_none());
    }

    #[test]
    fn keeps_oauth_on_the_api_host() {
        assert!(is_api_url(
            &Url::parse("https://api.soundcloud.com/tracks").unwrap()
        ));
        for invalid in [
            "https://api.soundcloud.com.evil.example/tracks",
            "http://api.soundcloud.com",
            "https://api.soundcloud.com:8080",
            "https://cf-hls-media.sndcdn.com",
        ] {
            assert!(!is_api_url(&Url::parse(invalid).unwrap()));
        }
    }

    #[test]
    fn understands_paginated_track_response() {
        let payload = r#"{"collection":[{"title":"Test","permalink_url":"https://soundcloud.com/demo/test","duration":1500,"user":{"username":"Demo"}}],"next_href":null}"#;
        let response: Tracks = serde_json::from_str(payload).unwrap();
        let track = &response.collection[0];
        assert_eq!(track.title, "Test");
        assert_eq!(track.user.as_ref().unwrap().username, "Demo");
        assert_eq!(track.duration, Some(1500));
    }
    #[test]
    fn comment_pages_keep_the_track_and_api_origin() {
        let urn = "soundcloud:tracks:91";
        for url in [
            "https://api.soundcloud.com/tracks/91/comments?offset=30",
            "https://api.soundcloud.com/tracks/soundcloud%3Atracks%3A91/comments?cursor=abc",
        ] {
            assert!(valid_comments_page(&Url::parse(url).unwrap(), urn));
        }
        for url in [
            "https://api.soundcloud.com/tracks/92/comments?offset=30",
            "https://example.org/tracks/91/comments?offset=30",
            "https://api.soundcloud.com/tracks/91/streams?offset=30",
        ] {
            assert!(!valid_comments_page(&Url::parse(url).unwrap(), urn));
        }
        assert!(track_endpoint("soundcloud:tracks:../12", Some("comments")).is_err());
    }

    #[test]
    fn comments_accept_numbers_strings_and_missing_timestamps() {
        let page:Comments=serde_json::from_str(r#"{"collection":[{"body":"a","timestamp":"42750"},{"body":"b","timestamp":0},{"body":"c"},{"body":"d","timestamp":null}]}"#).unwrap();
        assert_eq!(
            page.collection
                .iter()
                .map(|c| c.timestamp)
                .collect::<Vec<_>>(),
            [Some(42750), Some(0), None, None]
        );
    }

    #[test]
    fn playlist_skips_unavailable_tracks_preserving_order() {
        let list:Playlist=serde_json::from_str(r#"{"title":"Test","tracks":[
            {"title":"First","permalink_url":"https://soundcloud.com/demo/one","user":{"username":"User","avatar_url":"https://i1.sndcdn.com/avatar.jpg"}},
            {"urn":"soundcloud:tracks:99"},{"title":"Blocked","permalink_url":"https://soundcloud.com/demo/two","access":"blocked"},
            {"title":"Preview","permalink_url":"https://soundcloud.com/demo/three","access":"preview"},
            {"title":"Offsite","permalink_url":"https://example.com/demo/four"},
            {"title":"Last","permalink_url":"https://soundcloud.com/demo/five"}]}"#).unwrap();
        let playable: Vec<_> = list.tracks.iter().filter_map(Track::song).collect();
        assert_eq!(playable.len(), 2);
        assert_eq!(playable[0].title, "First");
        assert_eq!(playable[1].title, "Last");
        assert_eq!(
            playable[0].artwork.as_ref().unwrap().host_str(),
            Some("i1.sndcdn.com")
        );
    }

    #[test]
    #[ignore = "изолированная установка из архива без ключей разработчика"]
    fn fresh_install_relay() {
        let api = Session::load().unwrap().unwrap();
        assert!(api.profile().is_none() && api.entry.credentials.secret.is_empty());
        assert!(api.entry.token.is_none());
        assert_eq!(
            api.relay_host().as_deref(),
            Some("alasca.89-125-234-128.sslip.io")
        );
        let response = api.exchange(&[("grant_type", "unsupported")]).unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
    }
}

impl Session {
    pub fn download_url(&mut self, urn: &str) -> Option<Url> {
        let r = self
            .get(&track_endpoint(urn, Some("download")).ok()?)
            .ok()?;
        let u = if r.status().is_redirection() {
            location(&r).ok()?
        } else {
            let data: serde_json::Value = decode(r).ok()?;
            Url::parse(data["redirectUri"].as_str()?).ok()?
        };
        cdn_url(u.as_str())
    }
}
