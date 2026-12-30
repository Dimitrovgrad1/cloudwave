use super::*;
mod reconcile;
mod transfer;
pub(super) use transfer::Destination;
pub(super) mod spotify;

pub(super) mod matching;

pub(super) mod files;
pub(super) use files::archive;

#[test]
fn selects_lists_from_user_export() {
    let data = archive(
        r#"{"playlists":[{"name":"A","items":[{"track":{"artistName":"Artist","trackName":"Song"}}]},{"title":"B","audios":[{"artist":"Band","title":"Tune"}]}]}"#,
    );
    assert_eq!(parse(&data[0].1)[0].query, "Artist Song");
    assert_eq!(parse(&data[1].1)[0].query, "Band Tune");
}

pub(super) fn playlist_url(text: &str) -> Option<Url> {
    let text = text.trim();
    if text.chars().any(char::is_whitespace) {
        return None;
    }
    let mut url = Url::parse(text)
        .or_else(|_| Url::parse(&format!("https://{text}")))
        .ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    match url.host_str()? {
        "m.vk.ru" | "vk.ru" | "vk.com" | "m.vk.com" | "www.vk.com" | "www.vk.ru" => {
            let id = path.strip_prefix("/music/playlist/")?;
            let mut chunks = id.split('_');
            chunks.next()?.parse::<i64>().ok()?;
            chunks.next()?.parse::<u64>().ok()?;
            if let Some(key) = chunks.next()
                && (key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
            {
                return None;
            }
            if chunks.next().is_some() {
                return None;
            }
        }
        "open.spotify.com" => {
            let parts: Vec<_> = path.trim_start_matches('/').split('/').collect();
            let id = match parts.as_slice() {
                ["playlist", id] => id,
                [prefix, "playlist", id] if *prefix == "embed" || prefix.starts_with("intl-") => id,
                _ => return None,
            };
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return None;
            }
            url.set_path(&format!("/embed/playlist/{id}"));
        }
        "music.yandex.ru" | "music.yandex.com" if path.contains("/playlists/") => {}
        _ => return None,
    }
    url.set_fragment(None);
    url.set_query(None);
    Some(url)
}

fn decode(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&#34;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn structured(v: &serde_json::Value, out: &mut Vec<Entry>) {
    if let Some(items) = v.as_array() {
        for item in items {
            structured(item, out);
        }
        return;
    }
    for key in ["@graph", "track", "tracks", "itemListElement", "item"] {
        if let Some(child) = v.get(key) {
            structured(child, out);
            return;
        }
    }
    if let Some(title) = v["name"].as_str() {
        let artist = v["byArtist"]["name"]
            .as_str()
            .or_else(|| v["byArtist"][0]["name"].as_str());
        if let Some(a) = artist {
            let mut e = Entry::from_parts(a, title);
            e.seconds = v["duration"].as_str().and_then(seconds);
            out.push(e);
        }
    }
}

pub(super) fn metadata(html: &str) -> Vec<Entry> {
    let mut items = vec![];
    for segment in html.split("data-audio=").skip(1) {
        let Some(quote @ ('\'' | '"')) = segment.chars().next() else {
            continue;
        };
        let Some((raw, _)) = segment[1..].split_once(quote) else {
            continue;
        };
        let Ok(row) = serde_json::from_str::<serde_json::Value>(&decode(raw)) else {
            continue;
        };
        if let (Some(a), Some(t)) = (row[4].as_str(), row[3].as_str()) {
            let mut entry = Entry::from_parts(&decode(a), &decode(t));
            entry.seconds = row[5].as_u64();
            items.push(entry);
        }
    }
    if items.is_empty() {
        for segment in html.split("<script").skip(1) {
            let Some((attrs, body)) = segment.split_once('>') else {
                continue;
            };
            if attrs.contains("__NEXT_DATA__") {
                if let Some((data, _)) = body.split_once("</script>")
                    && let Ok(v) = serde_json::from_str::<serde_json::Value>(data)
                    && let Some(rows) = v
                        .pointer("/props/pageProps/state/data/entity/trackList")
                        .and_then(|v| v.as_array())
                {
                    for track in rows {
                        if let (Some(title), Some(artist)) =
                            (track["title"].as_str(), track["subtitle"].as_str())
                        {
                            let mut entry = Entry::from_parts(artist, title);
                            entry.seconds = track["duration"].as_u64().map(|ms| ms / 1000);
                            items.push(entry);
                        }
                    }
                    if !items.is_empty() {
                        break;
                    }
                }
                continue;
            }
            if !attrs.contains("application/ld+json") {
                continue;
            }
            if let Some((data, _)) = body.split_once("</script>")
                && let Ok(v) = serde_json::from_str(data)
            {
                structured(&v, &mut items);
            }
        }
    }
    items.retain(Entry::valid);
    items
}

pub(super) fn load(text: &str, title: String) -> Result<List, String> {
    let url = playlist_url(text)
        .ok_or("Нужна HTTPS-ссылка на плейлист ВК, Spotify или Яндекс Музыки.")?;
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Не удалось открыть ссылку.")?;
    let source = match url.host_str() {
        Some("open.spotify.com") => "Spotify",
        Some("music.yandex.ru" | "music.yandex.com") => "Яндекс Музыка",
        _ => "ВК",
    };
    let mut page = url;
    let mut redirects = 0;
    let resp = loop {
        let resp = client
            .get(page.clone())
            .header("Accept", "text/html")
            .send()
            .map_err(|_| "Не удалось получить страницу.")?;
        if !resp.status().is_redirection() {
            break resp;
        }
        redirects += 1;
        let next = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| page.join(s).ok())
            .and_then(|url| playlist_url(url.as_str()));
        if redirects > 3 || next.is_none() {
            return Err("Плейлист требует входа. Открой файл экспорта.".into());
        }
        page = next.unwrap();
    };
    let error =
        "Список недоступен без входа или JavaScript. Вставь названия из браузера или выбери файл.";
    if !resp.status().is_success()
        || !resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.starts_with("text/html"))
    {
        return Err(error.into());
    }
    let mut html = String::new();
    resp.take(5_000_001)
        .read_to_string(&mut html)
        .map_err(|_| error)?;
    if html.len() > 5_000_000 {
        return Err("Слишком большая страница.".into());
    }
    let items = metadata(&html);
    if items.is_empty() {
        return Err(error.into());
    }
    let name = if title.is_empty() {
        format!("Из {source}")
    } else {
        title
    };
    Ok(List { name, items })
}

#[test]
fn public_metadata_only() {
    assert!(playlist_url("https://m.vk.ru/music/playlist/123_45").is_some());
    assert!(playlist_url("https://vk.com/music/playlist/-1_2").is_some());
    assert!(playlist_url("https://vk.com.evil.example/music/playlist/1_2").is_none());
    assert!(playlist_url("https://vk.com@evil.example/music/playlist/1_2").is_none());
    let items =
        metadata(r#"<div data-audio="[1,2,null,&quot;Title&quot;,&quot;Singer&quot;,120]"></div>"#);
    assert_eq!(items[0].query, "Singer Title");
    assert_eq!(items[0].seconds, Some(120));
    let items = metadata(
        r#"<script type="application/ld+json">{"track":[{"name":"Song","byArtist":{"name":"Artist"}}]}</script>"#,
    );
    assert_eq!(items[0].query, "Artist Song");
}

#[test]
fn shared_playlist_links_and_embed_metadata() {
    assert_eq!(
        playlist_url("open.spotify.com/intl-ru/playlist/AB12?si=x")
            .unwrap()
            .as_str(),
        "https://open.spotify.com/embed/playlist/AB12"
    );
    assert!(playlist_url("m.vk.ru/music/playlist/-12_345").is_some());
    assert!(playlist_url("music.yandex.ru/playlists/abc").is_some());
    assert!(playlist_url("http://vk.com/music/playlist/1_2").is_none());
    assert!(playlist_url("https://open.spotify.com/playlist/a/b").is_none());
    let rows = metadata(
        r#"<script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"state":{"data":{"entity":{"trackList":[{"title":"Test","subtitle":"Artist","duration":125000},{"title":"Another","subtitle":"Second"}]}}}}}}</script>"#,
    );
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].seconds, Some(125));
    assert_eq!(rows[1].query, "Second Another");
}
