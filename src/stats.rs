use super::*;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io::Write};
#[derive(Serialize, Deserialize, Clone)]
struct Play {
    at: u64,
    title: String,
    artist: String,
    genre: String,
    seconds: u64,
}
fn now() -> u64 {
    std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs()
}
fn resume(p: &Player, s: &Song) -> PathBuf {
    p.profile
        .borrow()
        .join("positions")
        .join(offline::key(&s.url))
}
pub fn position(p: &Player, s: &Song) -> f64 {
    fs::read_to_string(resume(p, s))
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.)
        .unwrap_or(0.)
}
fn scrobble(item: Play) {
    let Ok(api) = std::env::var("LASTFM_API_KEY") else {
        return;
    };
    let Ok(secret) = std::env::var("LASTFM_SECRET") else {
        return;
    };
    let Ok(sk) = std::env::var("LASTFM_SESSION") else {
        return;
    };
    std::thread::spawn(move || {
        let mut params = BTreeMap::from([
            ("api_key", api),
            ("artist", item.artist),
            ("method", "track.scrobble".into()),
            ("sk", sk),
            ("timestamp", item.at.to_string()),
            ("track", item.title),
        ]);
        let mut sig = String::new();
        for (k, v) in &params {
            sig.push_str(k);
            sig.push_str(v)
        }
        sig.push_str(&secret);
        let Some(hash) = glib::compute_checksum_for_string(glib::ChecksumType::Md5, &sig) else {
            return;
        };
        params.insert("api_sig", hash.into());
        params.insert("format", "json".into());
        if let Ok(c) = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(10))
            .build()
        {
            let _ = c
                .post("https://ws.audioscrobbler.com/2.0/")
                .form(&params)
                .send();
        }
    });
}
pub fn watch(app: &Rc<App>) {
    let pending = Rc::new(RefCell::new(None::<(PathBuf, Play)>));
    if let Some(win) = app.window.upgrade() {
        let cache = pending.clone();
        win.connect_destroy(move |_| flush(cache.take()));
    }
    let weak = Rc::downgrade(app);
    let mut id = 0;
    let mut elapsed = 0;
    let mut sent = false;
    let mut last = 0.;
    let mut started = 0;
    glib::timeout_add_seconds_local(1, move || {
        let Some(a) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let p = &a.player;
        if id != p.generation_id() || !p.is_playing() {
            flush(pending.take())
        }
        if id != p.generation_id() {
            id = p.generation_id();
            elapsed = 0;
            sent = false;
            last = 0.;
            started = now()
        }
        if p.is_playing()
            && let Some(s) = p.song()
        {
            let pos = p.seek.value();
            let step = pos - last;
            last = pos;
            if step > 0. && step < 3. {
                elapsed += 1;
                let duration = p.seek.adjustment().upper();
                let prefs = p.prefs.borrow();
                let item = Play {
                    at: started,
                    title: s.title.clone(),
                    artist: s.author.clone(),
                    genre: p
                        .genre
                        .borrow()
                        .clone()
                        .unwrap_or_else(|| "Без жанра".into()),
                    seconds: 1,
                };
                if !sent
                    && prefs.lastfm
                    && !prefs.streamer
                    && duration > 30.
                    && elapsed as f64 >= (duration / 2.).min(240.)
                {
                    scrobble(item.clone());
                    sent = true
                }
                if prefs.resume && (elapsed % 5 == 1 || duration - pos < 4.) {
                    settings::save(
                        resume(p, &s),
                        if duration - pos > 4. {
                            pos.to_string()
                        } else {
                            "0".into()
                        }
                        .as_bytes(),
                    );
                }
                let mut pending = pending.borrow_mut();
                let (_, entry) = pending.get_or_insert_with(|| {
                    (
                        p.profile.borrow().join("listens.jsonl"),
                        Play {
                            at: now(),
                            seconds: 0,
                            ..item.clone()
                        },
                    )
                });
                entry.genre = item.genre;
                entry.seconds += 1;
                if entry.seconds >= 15 {
                    flush(pending.take())
                }
            }
        }
        glib::ControlFlow::Continue
    });
}
fn flush(item: Option<(PathBuf, Play)>) {
    if let Some((path, item)) = item {
        let _ = fs::create_dir_all(path.parent().unwrap());
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{}", serde_json::to_string(&item).unwrap());
        }
    }
}
fn report(data: &[Play], days: u64) -> Vec<String> {
    let since = now().saturating_sub(days * 86400);
    let mut groups = [BTreeMap::new(), BTreeMap::new(), BTreeMap::new()];
    let mut seconds = 0;
    for v in data.iter().filter(|v| v.at >= since) {
        seconds += v.seconds;
        for (g, k) in groups.iter_mut().zip([
            v.artist.clone(),
            format!("{} · {}", v.title, v.artist),
            v.genre.clone(),
        ]) {
            *g.entry(k).or_insert(0u64) += v.seconds
        }
    }
    let mut lines = vec![format!("{:.2} ч за {} дн.", seconds as f64 / 3600., days)];
    for (g, title) in groups.into_iter().zip(["Артисты", "Треки", "Жанры"]) {
        lines.push(title.to_string());
        let mut top: Vec<_> = g.into_iter().collect();
        top.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        for (i, (k, n)) in top.into_iter().take(3).enumerate() {
            lines.push(format!("{}. {}  ·  {} мин", i + 1, k, n.div_ceil(60)))
        }
    }
    lines
}
fn png(lines: &[String], file: &std::path::Path) -> Option<()> {
    let surface = gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, 1080, 1350).ok()?;
    let cr = gtk::cairo::Context::new(&surface).ok()?;
    let g = gtk::cairo::LinearGradient::new(0., 0., 1080., 1350.);
    g.add_color_stop_rgb(0., 0.17, 0.12, 0.36);
    g.add_color_stop_rgb(1., 0.03, 0.05, 0.1);
    cr.set_source(&g).ok()?;
    cr.paint().ok()?;
    cr.select_font_face(
        "Sans",
        gtk::cairo::FontSlant::Normal,
        gtk::cairo::FontWeight::Bold,
    );
    for (i, text) in std::iter::once("CloudWave   /   Мой Wrapped")
        .chain(lines.iter().map(String::as_str))
        .enumerate()
    {
        if i % 4 == 2 || i == 0 {
            cr.set_source_rgb(0.55, 0.92, 0.84)
        } else {
            cr.set_source_rgb(1., 1., 1.)
        }
        cr.set_font_size(if i <= 1 { 57. } else { 38. });
        let mut t = text
            .chars()
            .take(90)
            .filter(|c| !c.is_control())
            .collect::<String>();
        while cr.text_extents(&t).ok()?.width() > 910. {
            t.pop()?;
        }
        cr.move_to(72., 100. + i as f64 * 89.);
        cr.show_text(&t).ok()?;
    }
    gdk::pixbuf_get_from_surface(&surface, 0, 0, 1080, 1350)?
        .savev(file, "png", &[])
        .ok()
}
pub fn show(app: &Rc<App>) {
    let Some(w) = app.window.upgrade() else {
        return;
    };
    let dir = app.player.profile.borrow().clone();
    let body = page();
    let win = gtk::Window::builder()
        .title("Мой Wrapped")
        .transient_for(&w)
        .default_width(580)
        .default_height(610)
        .child(&scroller(&body))
        .build();
    win.present();
    glib::spawn_future_local(async move {
        let log = dir.join("listens.jsonl");
        let Ok(reports) = gio::spawn_blocking(move || {
            let data: Vec<Play> = fs::read_to_string(log)
                .unwrap_or_default()
                .lines()
                .filter_map(|s| serde_json::from_str(s).ok())
                .collect();
            [7, 30, 365].map(|d| report(&data, d))
        })
        .await
        else {
            return;
        };
        let period = gtk::DropDown::from_strings(&["Неделя", "Месяц", "Год"]);
        body.append(&period);
        let text = label(&reports[0].join("\n"), "track-title");
        body.append(&text);
        let button = gtk::Button::with_label("Сохранить PNG");
        body.append(&button);
        let options = reports.clone();
        period.connect_selected_notify(move |w| {
            text.set_label(&options[w.selected() as usize].join("\n"))
        });
        button.connect_clicked(move |b| {
            let i = period.selected() as usize;
            let path = dir.join(format!("Wrapped-{}.png", [7, 30, 365][i]));
            if png(&reports[i], &path).is_some() {
                b.set_label(&path.display().to_string())
            } else {
                b.set_label("Ошибка сохранения")
            }
        });
    });
}

#[test]
fn wrapped_window_and_image() {
    let fresh = Play {
        at: now() - 80,
        title: "Test".into(),
        artist: "А".into(),
        genre: "Jazz".into(),
        seconds: 3600,
    };
    let old = Play {
        at: now() - 86400 * 12,
        ..fresh.clone()
    };
    let data = [fresh, old];
    assert!(report(&data, 7)[0].starts_with("1.00"));
    let lines = report(&data, 30);
    assert!(lines[0].starts_with("2.00"));
    let file = std::env::temp_dir().join(format!("{}.png", glib::uuid_string_random()));
    png(&lines, &file).unwrap();
    assert!(fs::read(&file).unwrap().starts_with(b"\x89PNG"));
    fs::remove_file(file).unwrap()
}
