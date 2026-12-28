use super::*;
mod transfer;

pub(super) mod matching;

pub(super) fn archive(text: &str) -> Vec<(String, String)> {
    let Ok(data) = serde_json::from_str::<serde_json::Value>(text) else {
        return vec![];
    };
    let lists = data
        .get("playlists")
        .or_else(|| data.pointer("/response/playlists"));
    lists
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let title = v.get("name").or_else(|| v.get("title"))?.as_str()?;
            let rows = v
                .get("items")
                .or_else(|| v.get("tracks"))
                .or_else(|| v.get("audios"))?;
            if rows.as_array()?.is_empty() {
                return None;
            }
            Some((title.into(), rows.to_string()))
        })
        .collect()
}

#[test]
fn selects_lists_from_user_export() {
    let data = archive(
        r#"{"playlists":[{"name":"A","items":[{"track":{"artistName":"Artist","trackName":"Song"}}]},{"title":"B","audios":[{"artist":"Band","title":"Tune"}]}]}"#,
    );
    assert_eq!(parse(&data[0].1)[0].query, "Artist Song");
    assert_eq!(parse(&data[1].1)[0].query, "Band Tune");
}

fn playlist_url(text: &str) -> Option<Url> {
    let mut url = Url::parse(text.trim()).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    match url.host_str()? {
        "m.vk.ru" | "vk.ru" | "vk.com" | "m.vk.com" => {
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
        "open.spotify.com" if path.starts_with("/playlist/") => {}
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
            let mut e = Entry::new(&format!("{a} {title}"));
            e.seconds = v["duration"].as_str().and_then(seconds);
            out.push(e);
        }
    }
}

fn metadata(html: &str) -> Vec<Entry> {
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
            let mut entry = Entry::new(&decode(&format!("{a} {t}")));
            entry.seconds = row[5].as_u64();
            items.push(entry);
        }
    }
    if items.is_empty() {
        for segment in html.split("<script").skip(1) {
            let Some((attrs, body)) = segment.split_once('>') else {
                continue;
            };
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
    items.retain(|e| !e.query.is_empty() && e.query.chars().count() <= 350);
    items
}

pub(super) fn load(text: &str) -> Result<Vec<Entry>, String> {
    let url = playlist_url(text)
        .ok_or("Нужна HTTPS-ссылка на плейлист ВК, Spotify или Яндекс Музыки.")?;
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Не удалось открыть ссылку.")?;
    let resp = client
        .get(url)
        .header("Accept", "text/html")
        .send()
        .map_err(|_| "Не удалось получить страницу.")?;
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
    Ok(items)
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
