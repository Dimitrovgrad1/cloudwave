use super::*;
use std::time::Duration;

fn clean(input: &str) -> String {
    let source = input.to_lowercase().replace("[vk.com]", "");
    let mut out = String::new();
    let mut rest = source.as_str();
    while let Some(start) = rest.find(['(', '[']) {
        out.push_str(&rest[..start]);
        rest = &rest[start + 1..];
        let Some(end) = rest.find([')', ']']) else {
            break;
        };
        let tag = rest[..end].trim();
        if !["prod.", "prod by", "official audio", "feat.", "ft."]
            .iter()
            .any(|p| tag.starts_with(p))
        {
            out.push(' ');
            out.push_str(tag);
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    let normalized = finder::normal(&out);
    let mut result = Vec::new();
    let mut words = normalized.split_whitespace().peekable();
    while let Some(word) = words.next() {
        if word == "official" && matches!(words.peek(), Some(&"audio" | &"video")) {
            words.next();
            continue;
        }
        if matches!(word, "feat" | "ft" | "featuring")
            || (word == "prod" && words.peek() == Some(&"by"))
        {
            break;
        }
        result.push(word);
    }
    result.join(" ")
}

fn similarity(a: &str, b: &str) -> usize {
    let b: Vec<_> = b.chars().take(400).collect();
    let n = a.chars().count().max(b.len());
    if n == 0 {
        return 0;
    }
    let mut row: Vec<_> = (0..=b.len()).collect();
    for (i, c) in a.chars().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, d) in b.iter().enumerate() {
            let cost = (diag + usize::from(c != *d)).min(1 + row[j].min(row[j + 1]));
            diag = row[j + 1];
            row[j + 1] = cost;
        }
    }
    100 * (n - row[b.len()]) / n
}

fn score(key: &str, seconds: Option<u64>, t: &Track) -> Option<usize> {
    if let Some(s) = seconds
        && s.saturating_mul(1000).abs_diff(t.duration?) > 5000
    {
        return None;
    }
    let title = clean(&t.title);
    let artist = clean(t.user.as_ref().map_or("", |u| &u.username));
    let rank = [
        title.clone(),
        format!("{artist} {title}"),
        format!("{title} {artist}"),
    ]
    .iter()
    .map(|name| similarity(key, name.trim()))
    .max()?;
    (rank >= 80).then_some(rank)
}

// One sequential queue per import. The GTK thread only awaits JoinHandles.
pub(in crate::import) fn worker() -> Result<&'static tokio::runtime::Runtime, String> {
    static RT: std::sync::OnceLock<Result<tokio::runtime::Runtime, String>> =
        std::sync::OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .build()
            .map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(Clone::clone)
}

pub(in crate::import) async fn find(
    session: Arc<Mutex<Option<Session>>>,
    entry: Entry,
    owner: Option<u64>,
) -> Result<Option<Track>, String> {
    // Clean artist and title separately: a featured artist in a tag must
    // never discard the track title during normalization.
    let key = if !entry.title.is_empty() && entry.artist != "На устройстве" {
        format!("{} {}", clean(&entry.artist), clean(&entry.title))
            .trim()
            .to_owned()
    } else if let Some((a, t)) = entry
        .query
        .split_once(" — ")
        .or_else(|| entry.query.split_once(" - "))
    {
        format!("{} {}", clean(a), clean(t)).trim().to_owned()
    } else {
        clean(&entry.query)
    };
    if key.is_empty() || key.chars().count() > 350 {
        return Ok(None);
    }
    // One rate budget across editors. A Retry-After also holds other
    // batches back, without sleeping or holding the API lock on GTK.
    static QUEUE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _turn = QUEUE.lock().await;
    let mut delay = Duration::from_millis(250);
    for attempt in 0..4 {
        tokio::time::sleep(delay).await;
        let session = session.clone();
        let query = key.clone();
        let (tracks, retry) = tokio::task::spawn_blocking(move || {
            let mut guard = session.lock().map_err(|_| "Ошибка сеанса.")?;
            let api = guard.as_mut().ok_or("Войди через SoundCloud.")?;
            if api.profile().and_then(|u| u.id()) != owner {
                return Err("Профиль изменился.".into());
            }
            api.import_search(&query)
        })
        .await
        .map_err(|_| "Ошибка поиска.")??;
        if let Some(wait) = retry {
            if attempt == 3 || wait > 60 {
                break;
            }
            delay = Duration::from_secs(wait.max(2 << attempt));
            continue;
        }
        return Ok(tracks
            .into_iter()
            .filter(|t| t.song().is_some())
            .enumerate()
            .filter_map(|(index, t)| {
                let rank = score(&key, entry.seconds, &t)?;
                let error = entry
                    .seconds
                    .zip(t.duration)
                    .map_or(0, |(s, ms)| s.saturating_mul(1000).abs_diff(ms));
                Some((
                    (rank, std::cmp::Reverse(error), std::cmp::Reverse(index)),
                    t,
                ))
            })
            .max_by_key(|(rank, _)| *rank)
            .map(|(_, t)| t));
    }
    Err("Лимит SoundCloud. Продолжи поиск позже.".into())
}

#[test]
fn matches_cleaned_titles_and_duration() {
    assert_eq!(
        clean("Имя — Трек (Official Audio) [vk.com] (Prod. by DJ) (feat. X)"),
        "имя трек"
    );
    assert_eq!(
        clean("Artist - Song Official Audio Prod. by DJ"),
        "artist song"
    );
    assert_eq!(clean("A — Song feat. Guest"), "a song");
    assert_eq!(clean("A — Song (Remix)"), "a song remix");
    let t:Track = serde_json::from_str(r#"{"title":"Sounds","user":{"username":"Test"},"duration":60000,"permalink_url":"https://soundcloud.com/test/sounds"}"#).unwrap();
    assert!(score("test sound", Some(65), &t).is_some());
    assert!(score("test sounds", Some(66), &t).is_none());
    assert!(score("other", None, &t).is_none());
}
