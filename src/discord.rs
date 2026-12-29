use super::*;
use serde_json::{Value, json};
use std::io::{self, Read, Write};
pub const DEFAULT_DISCORD_APP_ID: &str = "<1586492884167688345>";
fn default_id() -> String {
    DEFAULT_DISCORD_APP_ID.trim_matches(['<', '>']).to_owned()
}
enum ActivityType {
    Listening = 2,
}
#[cfg(target_os = "windows")]
use std::fs::File as UnixStream;
#[cfg(target_os = "linux")]
use std::os::unix::net::UnixStream;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn valid(id: &str) -> bool {
    (17..=20).contains(&id.len())
        && id.bytes().all(|c| c.is_ascii_digit())
        && id.parse::<u64>().is_ok_and(|v| v > 0)
}
fn config() -> PathBuf {
    settings::dir().join("discord")
}

pub struct Presence {
    id: RefCell<String>,
    status: Arc<Mutex<&'static str>>,
}

#[derive(Clone, PartialEq)]
struct Activity {
    title: String,
    artist: String,
    start: u64,
    length: u64,
    image: String,
    genre: String,
    paused: bool,
}

fn send(socket: &mut UnixStream, code: u32, value: &Value) -> io::Result<()> {
    let data = serde_json::to_vec(value)?;
    socket.write_all(&code.to_le_bytes())?;
    socket.write_all(&(data.len() as u32).to_le_bytes())?;
    socket.write_all(&data)
}
fn read(socket: &mut UnixStream) -> io::Result<(u32, Value)> {
    let mut head = [0; 8];
    socket.read_exact(&mut head)?;
    let len = u32::from_le_bytes(head[4..].try_into().unwrap()) as usize;
    if len > 65536 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut data = vec![0; len];
    socket.read_exact(&mut data)?;
    Ok((
        u32::from_le_bytes(head[..4].try_into().unwrap()),
        serde_json::from_slice(&data)?,
    ))
}
fn response(socket: &mut UnixStream, field: &str, expect: &str) -> io::Result<()> {
    for _ in 0..8 {
        let (op, data) = read(socket)?;
        match op {
            3 => send(socket, 4, &data)?,
            1 if data["evt"] == "ERROR" => break,
            1 if data[field] == expect => return Ok(()),
            1 | 4 => continue,
            _ => break,
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}
#[cfg(target_os = "windows")]
fn connect(id: &str) -> io::Result<UnixStream> {
    for i in 0..10 {
        if let Ok(mut s) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(format!(r"\\.\pipe\discord-ipc-{i}"))
        {
            send(&mut s, 0, &json!({"v":1,"client_id":id}))?;
            response(&mut s, "evt", "READY")?;
            return Ok(s);
        }
    }
    Err(io::ErrorKind::NotFound.into())
}
#[cfg(target_os = "linux")]
fn connect(id: &str) -> io::Result<UnixStream> {
    let dir = glib::user_runtime_dir();
    for root in [
        dir.clone(),
        dir.join("app/com.discordapp.Discord"),
        dir.join("snap.discord"),
    ] {
        for i in 0..10 {
            if let Ok(mut socket) = UnixStream::connect(root.join(format!("discord-ipc-{i}"))) {
                let timeout = Some(Duration::from_secs(2));
                socket.set_read_timeout(timeout)?;
                socket.set_write_timeout(timeout)?;
                send(&mut socket, 0, &json!({"v":1,"client_id":id}))?;
                response(&mut socket, "evt", "READY")?;
                return Ok(socket);
            }
        }
    }
    Err(io::ErrorKind::NotFound.into())
}
fn activity(socket: &mut UnixStream, now: Option<&Activity>) -> io::Result<()> {
    let value = now.map(|song| {
        let mut v = json!({"type":ActivityType::Listening as u8,"assets":{"large_image":song.image,"small_image":"cloudwave_logo","large_text":song.genre,"small_text":"CloudWave"},"details":song.title,"timestamps":{"start":song.start}});
        if !song.artist.is_empty() {
            v["state"] = json!(song.artist);
        }
        if song.length > 1 {
            v["timestamps"]["end"] = json!(song.start + song.length);
        }
        if song.paused{v.as_object_mut().unwrap().remove("timestamps");}
        v
    });
    let nonce = glib::uuid_string_random().to_string();
    send(
        socket,
        1,
        &json!({"cmd":"SET_ACTIVITY","args":{"pid":std::process::id(),"activity":value},"nonce":nonce}),
    )?;
    response(socket, "nonce", &nonce)
}
fn current(player: &Player) -> Option<Activity> {
    let prefs = player.prefs.borrow();
    let paused = !player.is_playing();
    if paused && (!prefs.paused || !player.seek.is_sensitive()) {
        return None;
    }
    let song = player.song()?;
    if song.url.scheme() != "https" {
        return None;
    }
    let short = |text: &str| text.chars().filter(|c| !c.is_control()).take(100).collect();
    Some(Activity {
        title: short(&song.title),
        paused,
        image: song
            .artwork
            .as_ref()
            .and_then(|u| cdn_url(u.as_str()))
            .map(|mut u| {
                u.set_query(None);
                u.set_fragment(None);
                u.to_string()
            })
            .unwrap_or_else(|| "cloudwave_logo".into()),
        genre: player
            .genre
            .borrow()
            .clone()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "CloudWave".into()),
        artist: short(&song.author),
        start: if paused {
            0
        } else {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_secs()
                .saturating_sub((player.seek.value() / prefs.rate()) as u64)
        },
        length: (player.seek.adjustment().upper() / prefs.rate()) as u64,
    })
}
impl Presence {
    pub fn new() -> Self {
        let id = std::fs::read_to_string(config()).unwrap_or_default();
        Self {
            id: RefCell::new(if valid(id.trim()) {
                id.trim().into()
            } else {
                default_id()
            }),
            status: Arc::new(Mutex::new("Отключено")),
        }
    }
    pub fn app_id(&self) -> String {
        self.id.borrow().clone()
    }
    pub fn restore(&self, id: String) -> bool {
        if !valid(&id) || !settings::save(config(), id.as_bytes()) {
            return false;
        }
        self.id.replace(id);
        true
    }
    pub fn reset(&self) {
        self.id.replace(default_id());
        let _ = std::fs::remove_file(config());
    }
    pub fn watch(&self, player: &Rc<Player>) {
        let status = self.status.clone();
        let (tx, rx) = std::sync::mpsc::channel::<(String, Option<Activity>)>();
        std::thread::spawn(move || {
            let mut socket = None;
            let mut id = String::new();
            let mut now = None;
            loop {
                let timeout = if now.is_some() {
                    Duration::from_secs(20)
                } else {
                    Duration::from_secs(3600)
                };
                match rx.recv_timeout(timeout) {
                    Ok((next, item)) => {
                        if next != id || item.is_none() {
                            if let Some(mut old) = socket.take() {
                                let _ = activity(&mut old, None);
                            }
                            id = next;
                        }
                        now = item;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(_) => {}
                }
                let message = if !valid(&id) {
                    "Отключено"
                } else if let Some(item) = &now {
                    if socket.is_none() {
                        socket = connect(&id).ok();
                    }
                    if socket
                        .as_mut()
                        .is_some_and(|s| activity(s, Some(item)).is_ok())
                    {
                        "Discord подтвердил статус"
                    } else {
                        socket = None;
                        "Проверь Application ID и запусти Discord"
                    }
                } else {
                    "Включено · жду трек SoundCloud"
                };
                *status.lock().unwrap() = message;
            }
        });
        let mut last = None::<(String, Option<Activity>)>;
        let player = Rc::downgrade(player);
        glib::timeout_add_seconds_local(1, move || {
            let Some(p) = player.upgrade() else {
                return glib::ControlFlow::Break;
            };
            // Clearing the client ID also clears any existing presence and
            // stops the background reconnect loop until privacy mode ends.
            let prefs = p.prefs.borrow();
            let id = if prefs.discord && !prefs.streamer {
                p.discord.id.borrow().clone()
            } else {
                String::new()
            };
            let mut item = if valid(&id) { current(&p) } else { None };
            if let (Some((_, Some(old))), Some(new)) = (&last, &mut item)
                && old.start.abs_diff(new.start) <= 2
            {
                new.start = old.start;
            }
            let next = (id, item);
            if last.as_ref() != Some(&next) {
                if tx.send(next.clone()).is_err() {
                    return glib::ControlFlow::Break;
                }
                last = Some(next);
            }
            glib::ControlFlow::Continue
        });
    }
}
pub fn settings(content: &gtk::Box, player: &Rc<Player>) {
    content.append(&label("Discord", "section-title"));
    let note = label(
        "Показывать название и исполнителя трека SoundCloud. В режиме стримера статус скрыт. Пустое поле возвращает ID CloudWave.",
        "subtitle",
    );
    note.set_max_width_chars(50);
    content.append(&note);
    let line = row(8);
    let portal = gtk::LinkButton::with_label(
        "https://discord.com/developers/applications",
        "Открыть Discord Developer Portal",
    );
    portal.set_halign(gtk::Align::Start);
    content.append(&portal);
    let entry = gtk::Entry::builder()
        .placeholder_text("Application ID для CloudWave")
        .hexpand(true)
        .build();
    entry.set_text(&player.discord.id.borrow());
    let apply = gtk::Button::with_label("Сохранить");
    line.append(&entry);
    line.append(&apply);
    content.append(&line);
    let status = label(*player.discord.status.lock().unwrap(), "subtitle");
    content.append(&status);
    let shared = player.discord.status.clone();
    glib::timeout_add_seconds_local(
        1,
        glib::clone!(
            #[weak]
            status,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move || {
                status.set_label(*shared.lock().unwrap());
                glib::ControlFlow::Continue
            }
        ),
    );
    apply.connect_clicked(glib::clone!(
        #[weak]
        player,
        move |_| {
            let text = entry.text();
            let id = text.trim();
            let path = config();
            let message = if !id.is_empty() && !valid(id) {
                "Нужен числовой Application ID"
            } else if std::fs::create_dir_all(path.parent().unwrap())
                .and_then(|_| std::fs::write(path, id))
                .is_err()
            {
                "Ошибка записи настроек"
            } else {
                player.discord.id.replace(if id.is_empty() {
                    default_id()
                } else {
                    id.into()
                });
                if id.is_empty() {
                    "CloudWave"
                } else {
                    "Сохранено"
                }
            };
            *player.discord.status.lock().unwrap() = message;
            status.set_label(message);
        }
    ));
}
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn track_and_pause() {
        assert!(!valid("bot token"));
        assert!(valid("123456789012345678"));
        let (mut client, mut fake) = UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            for i in 0..2 {
                let (op, v) = read(&mut fake).unwrap();
                assert_eq!(op, 1);
                assert_eq!(v["cmd"], "SET_ACTIVITY");
                let a = &v["args"]["activity"];
                if i == 0 {
                    assert_eq!(a["type"], 2);
                    assert_eq!(a["assets"]["large_text"], "Rock");
                    assert_eq!(a["details"], "Метель");
                    assert_eq!(a["state"], "Север");
                    assert_eq!(a["timestamps"]["end"], 160);
                } else {
                    assert!(a.is_null());
                }
                send(&mut fake, 3, &json!({})).unwrap();
                assert_eq!(read(&mut fake).unwrap().0, 4);
                send(&mut fake, 1, &json!({"nonce":v["nonce"]})).unwrap();
            }
        });
        activity(
            &mut client,
            Some(&Activity {
                title: "Метель".into(),
                artist: "Север".into(),
                start: 100,
                length: 60,
                image: "cloudwave_logo".into(),
                genre: "Rock".into(),
                paused: false,
            }),
        )
        .unwrap();
        activity(&mut client, None).unwrap();
        server.join().unwrap();
    }
}
