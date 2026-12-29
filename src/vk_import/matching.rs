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

pub(in crate::import) enum Selection {
    Matched(Track),
    Review,
    Missing,
}

fn select_version(key: &str, seconds: Option<u64>, tracks: Vec<Track>) -> Selection {
    let mut seen = std::collections::HashSet::new();
    let mut options = tracks
        .into_iter()
        .filter_map(|t| {
            let rank = score(key, seconds, &t)?;
            if !seen.insert(t.song()?.url) {
                return None;
            }
            let error = seconds
                .zip(t.duration)
                .map_or(0, |(s, ms)| s.saturating_mul(1000).abs_diff(ms));
            Some((rank, error, t))
        })
        .collect::<Vec<_>>();
    options.sort_by_key(|(rank, error, _)| (std::cmp::Reverse(*rank), *error));
    let mut options = options.into_iter();
    let Some((rank, error, t)) = options.next() else {
        return Selection::Missing;
    };
    let tied = options
        .next()
        .is_some_and(|(other, diff, _)| rank - other <= 3 && diff <= error + 1000);
    let title = clean(&t.title);
    let different_version = [
        "remix",
        "live",
        "sped up",
        "slowed",
        "instrumental",
        "acoustic",
        "cover",
        "ремикс",
    ]
    .iter()
    .any(|tag| {
        format!(" {title} ").contains(&format!(" {tag} "))
            != format!(" {key} ").contains(&format!(" {tag} "))
    });
    if tied || different_version || rank < 85 {
        Selection::Review
    } else {
        Selection::Matched(t)
    }
}

#[test]
fn ambiguous_versions_require_review() {
    let track = |id: u8, title: &str| {
        serde_json::from_value::<Track>(serde_json::json!({"title":title,"permalink_url":format!("https://soundcloud.com/test/t{id}"),"user":{"username":"Test"},"duration":60000})).unwrap()
    };
    let t = track(1, "Sounds");
    assert!(matches!(
        select_version("test sounds", Some(60), vec![t.clone(), t.clone()]),
        Selection::Matched(_)
    ));
    assert!(matches!(
        select_version("test sounds", Some(60), vec![t, track(2, "Sounds")]),
        Selection::Review
    ));
    assert!(matches!(
        select_version("test sounds", Some(77), vec![track(3, "Sounds")]),
        Selection::Missing
    ));
    assert!(matches!(
        select_version(
            "test this is a very long song name",
            Some(60),
            vec![track(4, "This is a very long song name (Live)")]
        ),
        Selection::Review
    ));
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
) -> Result<Selection, String> {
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
        return Ok(Selection::Missing);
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
        return Ok(select_version(&key, entry.seconds, tracks));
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
