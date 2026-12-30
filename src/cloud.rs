use super::*;
use serde_json::Value;

#[derive(Clone, Deserialize)]
pub struct Collection {
    pub playlist_type: Option<String>,
    pub is_album: Option<bool>,
    pub title: String,
    pub permalink_url: Option<String>,
    pub artwork_url: Option<String>,
    pub urn: Option<String>,
    pub track_count: Option<u64>,
    #[serde(default, deserialize_with = "playlist_tracks")]
    pub tracks: Vec<Track>,
}

impl Collection {
    pub fn album(&self) -> bool {
        self.is_album == Some(true) || matches!(self.playlist_type.as_deref(), Some("album" | "ep" | "compilation"))
    }
}

#[derive(Default, Clone)]
pub struct Page {
    pub tracks: Vec<Track>,
    pub lists: Vec<Collection>,
    pub users: Vec<User>,
    pub next: Option<Url>,
}

fn parse_page(mut data: Value, source: &Url) -> Result<Page, String> {
    let next = data
        .get("next_href")
        .and_then(Value::as_str)
        .and_then(|s| Url::parse(s).ok())
        .filter(|url| is_api_url(url) && url.path() == source.path() && url != source);
    let mut out = Page {
        next,
        ..Page::default()
    };
    let values = if data.is_array() {
        data.take()
    } else {
        data.get_mut("collection")
            .map(Value::take)
            .unwrap_or_default()
    };
    let Value::Array(values) = values else {
        return Err("SoundCloud не вернул список.".into());
    };
    for mut item in values {
        if item.get("origin").is_some() {
            item = item["origin"].take();
        }
        if item.get("username").is_some() {
            if let Ok(user) = serde_json::from_value::<User>(item) {
                out.users.push(user);
            }
        } else if matches!(
            item["kind"].as_str(),
            Some("playlist" | "system-playlist" | "system_playlist")
        ) || item.get("tracks").is_some()
            || item.get("track_count").is_some()
        {
            if let Ok(list) = serde_json::from_value(item) {
                out.lists.push(list);
            }
        } else if let Ok(t) = serde_json::from_value::<Track>(item)
            && t.song().is_some()
        {
            out.tracks.push(t);
        }
    }
    Ok(out)
}

fn system_url(urn: &str) -> Result<Url, String> {
    let id = urn
        .strip_prefix("soundcloud:system-playlists:")
        .ok_or("Неизвестный тип микса.")?;
    if id.is_empty()
        || id.len() > 255
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b':' | b'-' | b'_'))
    {
        return Err("Некорректный адрес микса.".into());
    }
    Url::parse(&format!(
        "https://api.soundcloud.com/system-playlists/{urn}"
    ))
    .map_err(|_| INVALID_STREAM.into())
}

impl Session {
    pub fn system_playlist(&mut self, urn: &str) -> Result<Playlist, String> {
        let url = system_url(urn)?;
        let response = self.get(&url)?;
        if matches!(
            response.status(),
            StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST
        ) && let Some(short) =
            urn.strip_prefix("soundcloud:system-playlists:personalized-tracks::")
        {
            let mut url = url;
            url.set_path(&format!("/system-playlists/personalized-tracks::{short}"));
            return decode(self.get(&url)?);
        }
        decode(response)
    }
    pub fn all_stations(&mut self) -> Result<Page, String> {
        let mut page = self.page(crate::account::STATIONS, None)?;
        let mut seen = std::collections::HashSet::new();
        // Keep the remaining cursor for manual paging on large libraries.
        while let Some(next) = page.next.clone() {
            if !seen.insert(next.clone()) {
                page.next = None;
                break;
            }
            if seen.len() > 20 {
                break;
            }
            let Ok(more) = self.page(crate::account::STATIONS, Some(next)) else {
                break;
            };
            page.lists.extend(more.lists);
            page.next = more.next;
        }
        let mut ids = std::collections::HashSet::new();
        page.lists
            .retain(|l| l.urn.as_ref().is_none_or(|u| ids.insert(u.clone())));
        Ok(page)
    }

    pub fn page(&mut self, path: &str, next: Option<Url>) -> Result<Page, String> {
        let mut url = Url::parse("https://api.soundcloud.com/").unwrap();
        url.set_path(path);
        if path.starts_with("/me/") && self.profile().is_none() {
            return Err("Войди через SoundCloud.".into());
        }
        if let Some(next) = next {
            if !is_api_url(&next) || next.path() != url.path() {
                return Err("Ошибка адреса следующей страницы.".into());
            }
            url = next;
        } else if path != "/me/recently-played/tracks" {
            url.query_pairs_mut().append_pair("limit", "30");
            if !matches!(
                path,
                "/me/feed"
                    | "/me/feed/tracks"
                    | "/me/followings"
                    | "/me/followers"
                    | "/me/followings/tracks"
            ) {
                url.query_pairs_mut()
                    .append_pair("linked_partitioning", "true");
            }
            if path.ends_with("/playlists") {
                url.query_pairs_mut().append_pair("show_tracks", "true");
            }
        }
        let title = crate::account::SECTIONS
            .iter()
            .find(|(p, _)| *p == path)
            .map_or("SoundCloud", |(_, t)| *t);
        let data: Value = decode_at(
            self.get(&url)?,
            &format!("Ошибка загрузки раздела «{title}»"),
        )?;
        parse_page(data, &url)
    }

    pub fn find_people(&mut self, query: &str, lists: bool) -> Result<Page, String> {
        let url = Url::parse_with_params(
            if lists {
                "https://api.soundcloud.com/playlists"
            } else {
                "https://api.soundcloud.com/users"
            },
            [
                ("q", query),
                ("limit", "30"),
                ("linked_partitioning", "true"),
            ],
        )
        .unwrap();
        parse_page(decode(self.get(&url)?)?, &url)
    }
    pub fn artist_profile(&mut self, id: u64) -> Result<(User, String, Option<Url>), String> {
        let url = Url::parse(&format!("https://api.soundcloud.com/users/soundcloud:users:{id}")).unwrap();
        let data: Value = decode_at(self.get(&url)?, "Ошибка загрузки профиля исполнителя")?;
        let description = data["description"].as_str().unwrap_or_default().trim().to_owned();
        let banner = data.pointer("/visuals/visuals/0/visual_url").and_then(Value::as_str).and_then(cdn_url);
        let user: User = serde_json::from_value(data).map_err(|_| "Не удалось прочитать профиль.")?;
        if user.id() != Some(id) { return Err("Профиль изменился.".into()); }
        Ok((user, description, banner))
    }
    pub fn user_link(&mut self, url: &Url) -> Result<User, String> {
        let request = Url::parse_with_params(
            "https://api.soundcloud.com/resolve",
            [("url", url.as_str())],
        )
        .unwrap();
        let mut response = self.get(&request)?;
        if response.status().is_redirection() {
            let target = location(&response)?;
            if !target.path().starts_with("/users/") {
                return Err("Ссылка не ведёт на страницу исполнителя.".into());
            }
            response = self.get(&target)?;
        }
        decode(response)
    }
    pub fn set_like(&mut self, urn: &str, like: bool) -> Result<(), String> {
        track_id(urn)?;
        self.ensure_token()?;
        if self.profile().is_none() {
            return Err("Войди в SoundCloud.".into());
        }
        let mut auth = HeaderValue::from_str(&format!(
            "OAuth {}",
            self.entry.token.as_ref().unwrap().token.access_token
        ))
        .map_err(|_| "Ошибка сеанса.")?;
        auth.set_sensitive(true);
        let url = format!("https://api.soundcloud.com/likes/tracks/{urn}");
        let req = if like {
            self.http.post(url)
        } else {
            self.http.delete(url)
        };
        let res = req
            .header(AUTHORIZATION, auth)
            .transmit()
            .map_err(network_error)?;
        if res.status().is_success() {
            Ok(())
        } else {
            Err(format!("SoundCloud не изменил лайк ({}).", res.status()))
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn station_id_is_one_api_segment() {
        assert_eq!(
            system_url("soundcloud:system-playlists:track-stations:42")
                .unwrap()
                .path(),
            "/system-playlists/soundcloud:system-playlists:track-stations:42"
        );
        for bad in [
            "soundcloud:system-playlists:../me",
            "soundcloud:system-playlists:?x",
            "https://evil.invalid",
            "soundcloud:system-playlists:",
        ] {
            assert!(system_url(bad).is_err());
        }
    }
    #[test]
    #[ignore = "метаданные миксов SoundCloud, без потоков"]
    fn saved_stations_metadata() {
        let mut api = Session::load().unwrap().unwrap();
        let p = api.all_stations().unwrap();
        eprintln!(
            "Станции · {} · продолжение {}",
            p.lists.len(),
            p.next.is_some()
        );
        for list in p.lists.iter().take(3) {
            let playlist = api.system_playlist(list.urn.as_deref().unwrap()).unwrap();
            assert!(!playlist.title.is_empty());
            let n = playlist.tracks.iter().filter_map(|t| t.song()).count();
            eprintln!(
                "Метаданные · треков {} · доступно {n}",
                playlist.tracks.len()
            );
        }
    }
    #[test]
    fn feed_parses_origins_and_rejects_external_cursor() {
        let src = Url::parse("https://api.soundcloud.com/me/feed").unwrap();
        let p=parse_page(serde_json::json!({"next_href":"https://other.invalid/me/feed","collection":[{"origin":{"title":"First","permalink_url":"https://soundcloud.com/test/one"}},{"origin":{"kind":"playlist","title":"Set","tracks":[]}},{"username":"Example","urn":"soundcloud:users:34"}]}),&src).unwrap();
        assert_eq!((p.tracks.len(), p.lists.len(), p.users.len()), (1, 1, 1));
        assert!(p.next.is_none());
        let p=parse_page(serde_json::json!({"next_href":"https://api.soundcloud.com/me/feed?cursor=abc","collection":[]}),&src).unwrap();
        assert!(p.next.is_some());
    }

    #[test]
    #[ignore = "нужен подключённый ключ API и интернет, только метаданные"]
    fn public_catalog_metadata() {
        let mut api = Session::load().unwrap().unwrap();
        let users = api.find_people("ambient", false).unwrap();
        let user = users
            .users
            .iter()
            .find(|u| u.id().is_some() && u.permalink_url.is_some())
            .expect("Нет профиля в выдаче");
        let u = api
            .user_link(&Url::parse(user.permalink_url.as_deref().unwrap()).unwrap())
            .unwrap();
        assert_eq!(u.id(), user.id());
        let tracks = api
            .page(&format!("/users/{}/tracks", u.urn.unwrap()), None)
            .unwrap();
        let sets = api.find_people("ambient", true).unwrap();
        assert!(!sets.lists.is_empty());
        let t = api
            .search("ambient")
            .unwrap()
            .into_iter()
            .find(|t| t.artwork().is_some())
            .unwrap();
        assert!(fetch_artwork(t.artwork().unwrap()).is_some());
        eprintln!(
            "Метаданные · профили {}, треки {}, плейлисты {}",
            users.users.len(),
            tracks.tracks.len(),
            sets.lists.len()
        );
    }

    #[test]
    #[ignore = "нужен подключённый личный профиль SoundCloud, только метаданные"]
    fn account_sections() {
        let mut api = Session::load().unwrap().unwrap();
        assert!(api.profile().and_then(|u| u.id()).is_some());
        let mut failures = 0;
        for (path, title) in crate::account::SECTIONS {
            match api.page(path, None) {
                Ok(page) => {
                    eprintln!(
                        "{title} · OK · есть данные {} · ещё {}",
                        !page.tracks.is_empty() || !page.lists.is_empty() || !page.users.is_empty(),
                        page.next.is_some()
                    );
                }
                Err(e) => {
                    eprintln!("{title} · {e}");
                    failures += 1;
                }
            }
        }
        assert_eq!(failures, 0);
    }
}

impl Session {
    fn change(
        &mut self,
        method: reqwest::Method,
        url: Url,
        body: Option<Value>,
    ) -> Result<Response, String> {
        if self.profile().is_none() || !is_api_url(&url) {
            return Err("Нужен вход в SoundCloud".into());
        }
        self.ensure_token()?;
        let token = &self.entry.token.as_ref().ok_or("Нет сеанса")?.token;
        let mut auth = HeaderValue::from_str(&format!("OAuth {}", token.access_token))
            .map_err(|_| "Ошибка сеанса")?;
        auth.set_sensitive(true);
        let mut req = self.http.request(method, url).header(AUTHORIZATION, auth);
        if let Some(data) = body {
            req = req.json(&data)
        }
        let response = req.transmit().map_err(network_error)?;
        if !response.status().is_success() {
            return Err(format!("SoundCloud · {}", response.status()));
        }
        Ok(response)
    }
    pub fn follow(&mut self, uid: u64, yes: bool) -> Result<(), String> {
        let url = Url::parse(&format!(
            "https://api.soundcloud.com/me/followings/soundcloud:users:{uid}"
        ))
        .unwrap();
        self.change(
            if yes {
                reqwest::Method::PUT
            } else {
                reqwest::Method::DELETE
            },
            url,
            None,
        )
        .map(drop)
    }
    pub fn repost(&mut self, urn: &str, yes: bool) -> Result<(), String> {
        track_id(urn)?;
        let url = Url::parse(&format!("https://api.soundcloud.com/reposts/tracks/{urn}")).unwrap();
        self.change(
            if yes {
                reqwest::Method::POST
            } else {
                reqwest::Method::DELETE
            },
            url,
            None,
        )
        .map(drop)
    }
    pub fn post_comment(&mut self, urn: &str, text: &str, ms: u64) -> Result<Comment, String> {
        let url = track_endpoint(urn, Some("comments"))?;
        let body = serde_json::json!({"comment":{"body":text,"timestamp":ms}});
        decode(self.change(reqwest::Method::POST, url, Some(body))?)
    }
}

fn playlist_update(data: &Value, track: &str) -> Result<Value, String> {
    let id = track_id(track)?;
    let items = data["tracks"]
        .as_array()
        .ok_or("Недоступен список треков")?;
    if data["track_count"].as_u64() != Some(items.len() as u64) {
        return Err("Плейлист получен не полностью. Изменения не отправлены.".into());
    }
    let mut tracks = Vec::new();
    for item in items {
        let n = track_id(
            item["urn"]
                .as_str()
                .ok_or("В списке есть недоступный трек")?,
        )?;
        if n == id {
            return Err("Трек уже в плейлисте".into());
        }
        tracks.push(serde_json::json!({"urn":format!("soundcloud:tracks:{n}")}))
    }
    tracks.push(serde_json::json!({"urn":format!("soundcloud:tracks:{id}")}));
    Ok(serde_json::json!({"playlist":{"tracks":tracks}}))
}
impl Session {
    pub fn add_track(&mut self, playlist: &str, track: &str) -> Result<(), String> {
        let id = playlist
            .strip_prefix("soundcloud:playlists:")
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or("Некорректный плейлист")?;
        let owner = self.profile().and_then(|u| u.id()).ok_or("Нужен вход")?;
        let url = Url::parse(&format!(
            "https://api.soundcloud.com/playlists/soundcloud:playlists:{id}"
        ))
        .unwrap();
        let data: Value = decode(self.get(&url)?)?;
        if data["user"]["urn"].as_str() != Some(&format!("soundcloud:users:{owner}")) {
            return Err("Плейлист другого пользователя".into());
        }
        let update = playlist_update(&data, track)?;
        self.change(reqwest::Method::PUT, url, Some(update))
            .map(drop)
    }
    pub fn sync_user(&mut self) -> Result<User, String> {
        let current = self.profile().and_then(|u| u.id()).ok_or("Нужен вход")?;
        let me = decode_profile(self.get(&Url::parse("https://api.soundcloud.com/me").unwrap())?)?;
        if me.id() != Some(current) {
            return Err("Профиль изменился".into());
        }
        self.entry.profile = Some(me.clone());
        Ok(me)
    }
}
#[cfg(test)]
#[test]
fn playlist_append_rejects_partial_or_missing_tracks() {
    let mut data = serde_json::json!({"track_count":2,"tracks":[{"urn":"soundcloud:tracks:1"}]});
    assert!(playlist_update(&data, "2").is_err());
    data["track_count"] = 1.into();
    assert!(playlist_update(&data, "1").is_err());
    assert_eq!(
        playlist_update(&data, "2").unwrap()["playlist"]["tracks"][1]["urn"],
        "soundcloud:tracks:2"
    );
    data["tracks"][0] = Value::Null;
    assert!(playlist_update(&data, "2").is_err())
}

#[test]
#[ignore = "Explicit consent and an existing SoundCloud login required. Read-only."]
fn signed_in_artist_search() -> Result<(), String> {
    let mut api = Session::load()?.ok_or("Нет сессии")?;
    let me = api.profile().and_then(|u| u.id()).ok_or("Нет сохранённого профиля")?;
    let following = api.page(crate::account::FOLLOWING, None)?;
    let artist = following.users.first().ok_or("Список подписок пуст")?;
    let id = artist.id().ok_or("Нет ID исполнителя")?;
    let results = api.find_people(&artist.username, false)?;
    assert!(results.users.iter().any(|u| u.id() == Some(id)), "Нет совпадения на первой странице поиска");
    api.artist_profile(id)?;
    let path = format!("/users/soundcloud:users:{id}/tracks");
    let page = api.page(&path, None)?;
    if let Some(next) = page.next {
        api.page(&path, Some(next))?;
    }
    assert!(api.profile().and_then(|u| u.id()) == Some(me));
    Ok(())
}
