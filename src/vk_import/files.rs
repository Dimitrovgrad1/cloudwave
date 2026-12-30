//! Import metadata from user-provided exports. Ignore transport URLs, IDs,
//! local file paths and credentials, even when present in the input.
use super::*;
use serde_json::Value;

pub(super) fn rows(v: &Value) -> Option<&Vec<Value>> {
    v.as_array()
        .or_else(|| {
            ["items", "tracks", "audios", "collection"]
                .iter()
                .find_map(|k| {
                    let item = v.get(k)?;
                    item.as_array().or_else(|| item.get("items")?.as_array())
                })
        })
        .or_else(|| v.get("response")?.get("items")?.as_array())
        .or_else(|| v.pointer("/result/tracks")?.as_array())
        .or_else(|| v.pointer("/playlist/tracks")?.as_array())
        .or_else(|| v.pointer("/response/audios/items")?.as_array())
}

pub(in crate::import) fn archive(text: &str) -> Vec<(String, String)> {
    let Ok(data) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
        return vec![];
    };
    let lists = data
        .get("playlists")
        .or_else(|| data.pointer("/response/playlists"))
        .or_else(|| data.pointer("/result/playlists"))
        .unwrap_or(&data);
    rows(lists)
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let title = string(v, &["name", "title"])?;
            let items = rows(v)?;
            if items.is_empty() {
                return None;
            }
            Some((title.to_owned(), Value::Array(items.clone()).to_string()))
        })
        .collect()
}

fn string<'a>(v: &'a Value, fields: &[&str]) -> Option<&'a str> {
    fields
        .iter()
        .filter_map(|f| v.get(f)?.as_str())
        .map(str::trim)
        .find(|s| !s.is_empty())
}

fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| seconds(v.as_str()?))
}

fn entry(v: &Value) -> Option<Entry> {
    let v = ["track", "item", "audio"]
        .iter()
        .filter_map(|key| v.get(*key))
        .find(|item| item.is_object() || item.is_string())
        .unwrap_or(v);
    if let Some(q) = v.as_str() {
        return (!q.contains("://")).then(|| Entry::new(q));
    }
    let title = string(
        v,
        &[
            "title",
            "name",
            "trackName",
            "track_name",
            "master_metadata_track_name",
        ],
    )?;
    let artist = string(
        v,
        &[
            "artist",
            "artistName",
            "artist_name",
            "master_metadata_album_artist_name",
        ],
    )
    .or_else(|| v["artists"][0]["name"].as_str())
    .or_else(|| v["artists"][0].as_str())
    .or_else(|| v["user"]["username"].as_str())
    .or_else(|| v["artist"]["name"].as_str())
    .unwrap_or_default();
    let mut entry = Entry::from_parts(artist, title);
    entry.genre = string(v, &["genre", "genreName"])
        .or_else(|| v["genres"][0].as_str())
        .or_else(|| v["albums"][0]["genre"].as_str())
        .map(str::to_owned);
    entry.seconds = number(&v["duration_ms"])
        .or_else(|| number(&v["durationMs"]))
        .map(|ms| ms / 1000)
        .or_else(|| {
            let n = number(&v["duration"])?;
            Some(
                if n > 86400
                    || v.get("permalink_url").is_some()
                    || v["urn"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("soundcloud:tracks:"))
                {
                    n / 1000
                } else {
                    n
                },
            )
        })
        .filter(|n| *n > 0);
    Some(entry)
}

pub(in crate::import) fn parse_json(value: &Value) -> Vec<Entry> {
    if let Some(items) = rows(value) {
        return items
            .iter()
            .filter_map(entry)
            .filter(Entry::valid)
            .collect();
    }
    if let Some(lists) = value.get("playlists").and_then(rows) {
        return lists
            .iter()
            .filter_map(rows)
            .flatten()
            .filter_map(entry)
            .filter(Entry::valid)
            .collect();
    }
    Vec::new()
}

#[test]
fn nested_playlist_exports_keep_metadata_and_order() {
    let lists = archive(
        r#"{"response":{"playlists":{"items":[{"name":"VK","audios":[{"artist":"Band","title":"Tune","duration":135,"genre":"Indie"}]},{"title":"Spotify","tracks":{"items":[{"track":{"artists":[{"name":"A"}],"name":"B","duration_ms":8000}}]}}]}}}"#,
    );
    assert_eq!(lists.len(), 2);
    let first = &parse(&lists[0].1)[0];
    assert_eq!(first.genre.as_deref(), Some("Indie"));
    assert_eq!(first.seconds, Some(135));
    assert_eq!(parse(&lists[1].1)[0].seconds, Some(8));
    let yandex = parse(
        r#"{"result":{"tracks":[{"track":{"artists":[{"name":"A"}],"title":"B","durationMs":61000,"albums":[{"genre":"rock"}]}}]}}"#,
    );
    assert_eq!(yandex[0].genre.as_deref(), Some("rock"));
    assert_eq!(yandex[0].query, "A B");
    let soundcloud = parse(
        r#"{"tracks":[{"user":{"username":"A"},"title":"B","duration":42000,"permalink_url":"https://soundcloud.com/a/b"}]}"#,
    );
    assert_eq!(soundcloud[0].seconds, Some(42));
    assert!(soundcloud[0].link.is_none());
}

#[test]
fn nested_exports_and_spotify_listening_history() {
    let history = parse(
        r#"[{"master_metadata_track_name":"One","master_metadata_album_artist_name":"Band","ms_played":7000}]"#,
    );
    assert_eq!(history[0].artist, "Band");
    assert_eq!(history[0].seconds, None);
    let vk = parse(
        r#"{"response":{"audios":{"items":[{"artist":"Band","title":"Two","duration":120}]}}}"#,
    );
    assert_eq!(vk[0].seconds, Some(120));
    let playlist =
        parse(r#"{"playlist":{"tracks":[{"track":null,"title":"Three","artist":"Band"}]}}"#);
    assert_eq!(playlist[0].title, "Three");
}
