use super::*;
pub(crate) mod login;
use std::collections::VecDeque;

const LIMIT: usize = 50;
#[derive(Default)]
struct Queue {
    profile: PathBuf,
    items: VecDeque<Play>,
    busy: bool,
    retries: usize,
    due: u64,
    message: &'static str,
    confirmed: Option<String>,
    epoch: u64,
}

enum Outcome {
    Accepted,
    Retry(&'static str),
    Failed(&'static str),
}

impl Queue {
    fn clear(&mut self) {
        *self = Self {
            epoch: self.epoch.wrapping_add(1),
            ..Self::default()
        };
    }
    fn sync(&mut self, profile: &std::path::Path, enabled: bool, streamer: bool) {
        if !enabled || streamer || self.profile != profile {
            if !self.profile.as_os_str().is_empty() || !self.items.is_empty() {
                self.clear();
            }
            if enabled && !streamer {
                self.profile = profile.to_owned();
            }
        }
    }
    fn push(&mut self, play: Play) {
        if self
            .items
            .iter()
            .any(|p| p.at == play.at && p.artist == play.artist && p.title == play.title)
        {
            return;
        }
        if self.items.len() >= LIMIT {
            self.message = "Last.fm · очередь заполнена, запись пропущена";
            return;
        }
        self.items.push_back(play);
    }
    fn start(&mut self, time: u64) -> Option<(Play, u64)> {
        if self.busy || time < self.due {
            return None;
        }
        let item = self.items.front()?.clone();
        self.busy = true;
        self.message = "Last.fm · отправка…";
        Some((item, self.epoch))
    }
    fn finish(&mut self, epoch: u64, result: Outcome, time: u64) {
        if epoch != self.epoch || !self.busy {
            return;
        }
        self.busy = false;
        let delays = [30, 120, 600];
        self.message = match result {
            Outcome::Accepted => {
                self.confirmed = glib::DateTime::now_local()
                    .and_then(|d| d.format("%H:%M:%S"))
                    .ok()
                    .map(|d| d.to_string());
                "Last.fm · прослушивание принято"
            }
            Outcome::Retry(reason) if self.retries < delays.len() => {
                self.due = time + delays[self.retries];
                self.retries += 1;
                self.message = reason;
                return;
            }
            Outcome::Retry(_) => "Last.fm · попытки исчерпаны, запись пропущена",
            Outcome::Failed(reason) => reason,
        };
        self.items.pop_front();
        self.retries = 0;
        self.due = 0;
    }
}

thread_local! {
    static QUEUE: RefCell<Queue> = RefCell::default();
}

pub(crate) fn reset() {
    QUEUE.with_borrow_mut(Queue::clear);
}

pub(super) fn enqueue(item: Play) {
    if credentials().is_some() {
        QUEUE.with_borrow_mut(|q| q.push(item));
    }
}

pub(super) fn tick(player: &Player) {
    let prefs = player.prefs.borrow();
    let profile = player.profile.borrow();
    let job = QUEUE.with_borrow_mut(|q| {
        q.sync(&profile, prefs.lastfm, prefs.streamer);
        q.start(now())
    });
    let Some((play, epoch)) = job else { return };
    let Some([api, secret, sk]) = credentials() else {
        reset();
        return;
    };
    let work = gio::spawn_blocking(move || send_scrobble(play, api, secret, sk));
    glib::spawn_future_local(async move {
        let outcome = work
            .await
            .unwrap_or(Outcome::Failed("Last.fm · ошибка отправки"));
        QUEUE.with_borrow_mut(|q| {
            if q.epoch == epoch {
                q.finish(epoch, outcome, now());
                system::event(q.message);
            }
        });
    });
}

pub fn status(prefs: &settings::Settings) -> String {
    if !prefs.lastfm {
        return "Last.fm · отключено".into();
    }
    if prefs.streamer {
        return "Last.fm · остановлено в режиме стримера".into();
    }
    if credentials().is_none() {
        return "Last.fm · подключи аккаунт через браузер".into();
    }
    QUEUE.with_borrow(|q| {
        let mut text = if q.message.is_empty() {
            "Last.fm · ожидаем прослушивание".to_owned()
        } else {
            q.message.to_owned()
        };
        if !q.items.is_empty() {
            text.push_str(&format!(" · в очереди {}", q.items.len()));
        }
        if let Some(time) = &q.confirmed {
            text.push_str(&format!(" · подтверждено в {time}"));
        }
        text
    })
}
fn credentials() -> Option<[String; 3]> {
    if let Some(session) = login::SESSION.with_borrow(Clone::clone) {
        return Some(session);
    }
    let get = |key| std::env::var(key).ok().filter(|v| !v.trim().is_empty());
    Some([
        get("LASTFM_API_KEY")?,
        get("LASTFM_SECRET")?,
        get("LASTFM_SESSION")?,
    ])
}
fn accepted(body: impl std::io::Read) -> bool {
    let Ok(data) = serde_json::from_reader::<_, serde_json::Value>(body.take(65536)) else {
        return false;
    };
    let n = &data["scrobbles"]["@attr"]["accepted"];
    data.get("error").is_none() && (n == "1" || n == 1)
}
#[test]
fn scrobble_needs_confirmation() {
    assert!(accepted(
        br#"{"scrobbles":{"@attr":{"accepted":"1"}}}"#.as_slice()
    ));
    assert!(!accepted(
        br#"{"scrobbles":{"@attr":{"accepted":0}}}"#.as_slice()
    ));
    assert!(!accepted(br#"{"error":9}"#.as_slice()));
    assert!(!accepted(b"invalid".as_slice()));
}
fn post(
    mut params: BTreeMap<&str, String>,
    secret: &str,
) -> Result<reqwest::blocking::Response, reqwest::Error> {
    let mut sig = String::new();
    for (k, v) in &params {
        sig.push_str(k);
        sig.push_str(v)
    }
    sig.push_str(secret);
    let hash = glib::compute_checksum_for_bytes(
        glib::ChecksumType::Md5,
        &glib::Bytes::from_owned(sig.into_bytes()),
    )
    .expect("GLib MD5");
    params.insert("api_sig", hash.into());
    params.insert("format", "json".into());
    reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .and_then(|c| {
            c.post("https://ws.audioscrobbler.com/2.0/")
                .form(&params)
                .send()
        })
}

fn send_scrobble(item: Play, api: String, secret: String, sk: String) -> Outcome {
    let params = BTreeMap::from([
        ("api_key", api),
        ("artist", item.artist),
        ("method", "track.scrobble".into()),
        ("sk", sk),
        ("timestamp", item.at.to_string()),
        ("track", item.title),
    ]);
    let response = post(params, &secret);
    match response {
        Err(e) if e.is_connect() => Outcome::Retry("Last.fm · нет подключения, повторим позже"),
        Err(_) => Outcome::Failed("Last.fm · нет подтверждения отправки"),
        Ok(r) if r.status().as_u16() == 429 => {
            Outcome::Retry("Last.fm · лимит запросов, повторим позже")
        }
        Ok(r) if r.status().is_server_error() => {
            Outcome::Retry("Last.fm · сервис недоступен, повторим позже")
        }
        Ok(r) if !r.status().is_success() => Outcome::Failed("Last.fm · запрос отклонён"),
        Ok(r) => {
            if accepted(r) {
                Outcome::Accepted
            } else {
                Outcome::Failed("Last.fm · запись не принята, проверь подключение")
            }
        }
    }
}

#[test]
fn retry_queue_limits_and_cancellation() {
    let play = |at| Play {
        at,
        artist: "A".into(),
        title: "T".into(),
        genre: String::new(),
        seconds: 1,
    };
    let mut q = Queue::default();
    q.push(play(1));
    q.push(play(1));
    assert_eq!(q.items.len(), 1);
    let (_, epoch) = q.start(0).unwrap();
    assert!(q.start(1).is_none());
    q.finish(epoch, Outcome::Retry("offline"), 1);
    assert!(q.start(30).is_none());
    for at in [31, 151, 751] {
        assert_eq!(q.start(at).unwrap().0.at, 1);
        q.finish(epoch, Outcome::Retry("offline"), at);
    }
    assert!(q.items.is_empty());
    for at in 1..=60 {
        q.push(play(at));
    }
    assert_eq!(q.items.len(), LIMIT);
    q.start(800).unwrap();
    q.clear();
    q.push(play(90));
    q.start(900).unwrap();
    q.finish(epoch, Outcome::Accepted, 901);
    assert!(q.busy && q.confirmed.is_none());
    q.finish(q.epoch, Outcome::Accepted, 902);
    assert!(q.confirmed.is_some() && q.items.is_empty());
}

#[test]
fn privacy_and_profile_changes_discard_pending_scrobbles() {
    for (profile, enabled, streamer) in [
        ("one", false, false),
        ("one", true, true),
        ("two", true, false),
    ] {
        let mut q = Queue::default();
        q.sync("one".as_ref(), true, false);
        q.push(Play {
            at: 1,
            title: "title".into(),
            artist: "artist".into(),
            genre: String::new(),
            seconds: 1,
        });
        let (_, epoch) = q.start(1).unwrap();
        q.finish(epoch, Outcome::Retry("offline"), 1);
        q.sync(profile.as_ref(), enabled, streamer);
        q.sync(profile.as_ref(), true, false);
        assert!(q.start(1000).is_none());
        assert_ne!(q.epoch, epoch);
    }
}
