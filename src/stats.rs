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
pub(crate) fn resume(p: &Player, s: &Song) -> PathBuf {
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
mod lastfm;
pub(crate) use lastfm::login::controls as lastfm_controls;
pub use lastfm::status as lastfm_status;
pub(crate) use lastfm::reset as reset_lastfm;
pub fn watch(app: &Rc<App>) {
    let pending = Rc::new(RefCell::new(None::<(PathBuf, Play)>));
    if let Some(win) = app.window.upgrade() {
        let cache = pending.clone();
        win.connect_destroy(move |_| flush(cache.take()));
    }
    let weak = Rc::downgrade(app);
    let mut id = 0;
    let mut elapsed = 0;
    let mut attempted = false;
    let mut public_seconds = 0;
    let mut last = 0.;
    let mut started = 0;
    glib::timeout_add_seconds_local(1, move || {
        let Some(a) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let p = &a.player;
        lastfm::tick(p);
        if id != p.generation_id() || !p.is_playing() {
            flush(pending.take())
        }
        if id != p.generation_id() {
            id = p.generation_id();
            elapsed = 0;
            attempted = false;
            public_seconds = 0;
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
                if prefs.lastfm && !prefs.streamer {
                    public_seconds += 1;
                } else {
                    public_seconds = 0;
                }
                if !attempted
                    && prefs.lastfm
                    && !prefs.streamer
                    && duration > 30.
                    && public_seconds as f64 >= (duration / 2.).min(240.)
                {
                    lastfm::enqueue(item.clone());
                    attempted = true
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
#[derive(Default)]
struct Listening {
    groups: [BTreeMap<String, u64>; 3],
    hours: [u64; 24],
    days: std::collections::BTreeSet<(i32, i32)>,
}
impl Listening {
    fn add(&mut self, play: &Play, date: &glib::DateTime) {
        self.days.insert((date.year(), date.day_of_year()));
        self.hours[date.hour() as usize] += play.seconds;
        for (group, key) in self.groups.iter_mut().zip([
            play.artist.clone(),
            format!("{} · {}", play.title, play.artist),
            play.genre.clone(),
        ]) {
            *group.entry(key).or_default() += play.seconds;
        }
    }
    fn top(&self, group: usize) -> Vec<(&String, &u64)> {
        let mut top: Vec<_> = self.groups[group].iter().collect();
        top.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
        top.truncate(10);
        top
    }
    fn total(&self) -> String {
        let seconds: u64 = self.hours.iter().sum();
        match seconds {
            0..=59 => format!("{seconds} с"),
            60..=3599 => format!("{} мин", seconds / 60),
            _ if seconds % 3600 < 60 => format!("{} ч", seconds / 3600),
            _ => format!("{} ч {} мин", seconds / 3600, seconds % 3600 / 60),
        }
    }
    fn lines(&self, days: u64) -> Vec<String> {
        let mut lines = vec![format!("{} за {days} дн.", self.total())];
        for (i, title) in GROUPS.iter().enumerate() {
            lines.push(title.to_string());
            for (j, (k, n)) in self.top(i).into_iter().take(3).enumerate() {
                lines.push(format!("{}. {}  ·  {} мин", j + 1, k, n.div_ceil(60)));
            }
        }
        lines
    }
    fn summary(&self) -> String {
        let Some((hour, _)) = self
            .hours
            .iter()
            .enumerate()
            .filter(|(_, n)| **n > 0)
            .max_by_key(|(_, n)| **n)
        else {
            return "Пока нет прослушиваний за этот период".into();
        };
        format!(
            "Дней с музыкой · {}    Артистов · {}    Треков · {}
Чаще всего слушаешь с {hour:02}:00 до {:02}:00",
            self.days.len(),
            self.groups[0].len(),
            self.groups[1].len(),
            (hour + 1) % 24
        )
    }
}
const GROUPS: [&str; 3] = ["Артисты", "Треки", "Жанры"];
const PERIODS: [u64; 3] = [7, 30, 365];
fn reports(input: impl std::io::BufRead, end: u64) -> [Listening; 3] {
    let mut periods = PERIODS.map(|_| Listening::default());
    for line in input.lines().map_while(Result::ok) {
        let Ok(play) = serde_json::from_str::<Play>(&line) else {
            continue;
        };
        if play.at > end || end - play.at > 365 * 86400 || play.seconds == 0 || play.seconds > 15 {
            continue;
        }
        let Ok(date) = glib::DateTime::from_unix_local(play.at as i64) else {
            continue;
        };
        for (report, days) in periods.iter_mut().zip(PERIODS) {
            if end - play.at <= days * 86400 {
                report.add(&play, &date);
            }
        }
    }
    periods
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
        if GROUPS.contains(&text) || i == 0 {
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
        .destroy_with_parent(true)
        .default_width(580)
        .default_height(650)
        .child(&scroller(&body))
        .build();
    design::inherit(&w, &win);
    win.add_css_class("cloudwave");
    let loading = label("Собираем статистику…", "subtitle");
    body.append(&loading);
    win.present();
    let weak = Rc::downgrade(app);
    glib::spawn_future_local(async move {
        let log = dir.join("listens.jsonl");
        let result = gio::spawn_blocking(move || match fs::File::open(log) {
            Ok(file) => Some(reports(std::io::BufReader::new(file), now())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Default::default()),
            _ => None,
        })
        .await;
        let Ok(Some(stats)) = result else {
            loading.set_label("Не удалось прочитать историю");
            return;
        };
        if weak
            .upgrade()
            .is_none_or(|a| *a.player.profile.borrow() != dir || a.player.prefs.borrow().streamer)
        {
            win.close();
            return;
        }
        body.remove(&loading);
        let stats = Rc::new(stats);
        let period = gtk::DropDown::from_strings(&["7 дней", "30 дней", "365 дней"]);
        period.set_tooltip_text(Some("Период статистики"));
        body.append(&period);
        let title = label("", "heading");
        body.append(&title);
        let summary = label("", "subtitle");
        body.append(&summary);
        let chart = gtk::DrawingArea::builder()
            .content_height(96)
            .hexpand(true)
            .build();
        let selected = Rc::new(Cell::new(0usize));
        let current = selected.clone();
        let data = stats.clone();
        chart.set_draw_func(move |area, cr, width, height| {
            let hours = &data[current.get()].hours;
            let peak = hours.iter().max().copied().unwrap_or(0).max(1) as f64;
            let dx = width as f64 / 24.;
            #[allow(deprecated)]
            let color = area.style_context().color();
            for (i, n) in hours.iter().enumerate() {
                let bar = (*n as f64 / peak * height as f64).max(2.);
                cr.set_source_rgba(
                    color.red() as f64,
                    color.green() as f64,
                    color.blue() as f64,
                    if *n == 0 { 0.14 } else { 0.8 },
                );
                cr.rectangle(i as f64 * dx, height as f64 - bar, (dx - 3.).max(1.), bar);
                let _ = cr.fill();
            }
        });
        chart.set_has_tooltip(true);
        let data = stats.clone();
        let current = selected.clone();
        chart.connect_query_tooltip(move |area, x, _, keyboard, tooltip| {
            if keyboard || area.width() <= 0 {
                return false;
            }
            let h = ((x.max(0) * 24 / area.width()) as usize).min(23);
            let seconds = data[current.get()].hours[h];
            tooltip.set_text(Some(&format!(
                "{h:02}:00 – {:02}:00 · {} мин",
                (h + 1) % 24,
                seconds.div_ceil(60)
            )));
            true
        });
        body.append(&chart);
        let times = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        times.set_homogeneous(true);
        for h in ["00:00", "06:00", "12:00", "18:00"] {
            times.append(&label(h, "subtitle"));
        }
        body.append(&times);
        let stack = gtk::Stack::new();
        let panels = GROUPS.map(|name| {
            let list = column(10);
            stack.add_titled(&list, Some(name), name);
            list
        });
        let tabs = gtk::StackSwitcher::builder().stack(&stack).build();
        tabs.add_css_class("wrapped-tabs");
        body.append(&tabs);
        body.append(&stack);
        let button = gtk::Button::with_label("Сохранить PNG…");
        body.append(&button);
        let data = stats.clone();
        let save = button.clone();
        let render = move |w: &gtk::DropDown| {
            let i = w.selected() as usize;
            selected.set(i);
            let report = &data[i];
            let has = !report.days.is_empty();
            title.set_label(&report.total());
            summary.set_label(&report.summary());
            for (group, panel) in panels.iter().enumerate() {
                clear(panel);
                for (rank, (key, n)) in report.top(group).into_iter().enumerate() {
                    let r = row(12);
                    let number = label(&(rank + 1).to_string(), "subtitle");
                    number.set_width_chars(2);
                    r.append(&number);
                    let title = single_line(key, "track-title");
                    title.set_hexpand(true);
                    r.append(&title);
                    r.append(&label(&format!("{} мин", n.div_ceil(60)), "subtitle"));
                    panel.append(&r);
                }
            }
            stack.set_visible(has);
            tabs.set_visible(has);
            times.set_visible(has);
            chart.set_visible(has);
            chart.queue_draw();
            save.set_sensitive(has);
            save.set_label("Сохранить PNG…");
        };
        render(&period);
        period.connect_selected_notify(render);
        let parent = win.downgrade();
        let picker = period.downgrade();
        button.connect_clicked(move |b| {
            let (Some(win), Some(period)) = (parent.upgrade(), picker.upgrade()) else {
                return;
            };
            let i = period.selected() as usize;
            let days = PERIODS[i];
            let lines = stats[i].lines(days);
            let b = b.clone();
            glib::spawn_future_local(async move {
                let chooser = gtk::FileDialog::builder()
                    .initial_name(format!("CloudWave-Wrapped-{days}.png"))
                    .build();
                let Ok(file) = chooser.save_future(Some(&win)).await else {
                    return;
                };
                let Some(path) = file.path() else {
                    b.set_label("Выбери папку на компьютере");
                    return;
                };
                b.set_label(if png(&lines, &path).is_some() {
                    "PNG сохранён"
                } else {
                    "Ошибка записи PNG"
                });
            });
        });
        let parent = win.downgrade();
        glib::timeout_add_local(std::time::Duration::from_millis(150), move || {
            let Some(win) = parent.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if weak.upgrade().is_none_or(|a| {
                *a.player.profile.borrow() != dir || a.player.prefs.borrow().streamer
            }) {
                win.close();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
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
    let mut log = "broken row\n".to_string();
    for mut item in [fresh, old] {
        item.seconds = 15;
        log.push_str(&format!("{}\n", serde_json::to_string(&item).unwrap()).repeat(240));
    }
    let data = reports(log.as_bytes(), now());
    assert_eq!(data[0].days.len(), 1);
    assert_eq!(data[1].days.len(), 2);
    assert_eq!(data[1].hours.iter().sum::<u64>(), 7200);
    assert!(data[0].lines(7)[0].starts_with("1 ч"));
    let lines = data[1].lines(30);
    assert!(lines[0].starts_with("2 ч"));
    let file = std::env::temp_dir().join(format!("{}.png", glib::uuid_string_random()));
    png(&lines, &file).unwrap();
    assert!(fs::read(&file).unwrap().starts_with(b"\x89PNG"));
    fs::remove_file(file).unwrap()
}
