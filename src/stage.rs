use super::*;
use std::time::Duration;
type Lines = Vec<(u64, String)>;
fn parse(raw: &str) -> Lines {
    let mut v = vec![];
    for line in raw.lines() {
        let mut rest = line;
        let mut times = vec![];
        while let Some((stamp, tail)) = rest.strip_prefix('[').and_then(|s| s.split_once(']')) {
            rest = tail;
            if let Some((m, s)) = stamp.split_once(':')
                && let (Ok(m), Ok(s)) = (m.parse::<u32>(), s.parse::<f64>())
                && (0.0..60.).contains(&s)
            {
                times.push(m as u64 * 60000 + (s * 1000.).round() as u64)
            }
        }
        for t in times {
            v.push((t, rest.trim().to_owned()))
        }
    }
    v.sort_by_key(|x| x.0);
    v
}
fn lyrics(song: &Song, duration: u64) -> Option<Lines> {
    use std::io::Read;
    let c = reqwest::blocking::Client::builder()
        .user_agent(concat!("CloudWave/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?;
    let (artist, title) = song
        .title
        .split_once(" - ")
        .unwrap_or((&song.author, &song.title));
    let r = c
        .get("https://lrclib.net/api/get")
        .query(&[
            ("track_name", title),
            ("artist_name", artist),
            ("duration", &duration.to_string()),
        ])
        .send()
        .ok()?
        .error_for_status()
        .ok()?;
    let data: serde_json::Value = serde_json::from_reader(r.take(512 * 1024)).ok()?;
    let v = parse(data["syncedLyrics"].as_str()?);
    (!v.is_empty()).then_some(v)
}
fn fetch(a: &Rc<App>, s: Song, lines: Rc<RefCell<Lines>>, fallback: gtk::Label) {
    let p = &a.player;
    let id = p.generation_id();
    let weak = Rc::downgrade(p);

    let use_lrc = p.prefs.borrow().lyrics && !p.prefs.borrow().streamer;
    let session = a.session.clone();
    glib::spawn_future_local(async move {
        // Metadata may arrive after the queue generation changes. Do not query
        // LRCLIB with the preceding track's duration or the initial 1 s range.
        let mut duration = 0;
        for _ in 0..50 {
            let Some(p) = weak.upgrade().filter(|p| p.generation_id() == id) else {
                return;
            };
            if p.seek.is_sensitive() && p.seek.adjustment().upper() > 1. {
                duration = p.seek.adjustment().upper().round() as u64;
                break;
            }
            if !use_lrc {
                break;
            }
            glib::timeout_future(Duration::from_millis(100)).await;
        }
        let data = gio::spawn_blocking(move || {
            if use_lrc
                && duration > 1
                && let Some(text) = lyrics(&s, duration)
            {
                return Some(text);
            }
            if s.url.scheme() == "https" {
                let t = session.lock().ok()?.as_mut()?.track(&s).ok()?;
                return Some(vec![(
                    0,
                    t.description.clone().filter(|s| !s.trim().is_empty())?,
                )]);
            }
            None
        })
        .await;
        if weak.upgrade().is_some_and(|p| p.generation_id() == id) {
            if let Ok(Some(v)) = data {
                lines.replace(v);
            } else {
                fallback.set_label("Текст недоступен")
            }
        }
    });
}
fn spectrum(p: &Rc<Player>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_height(135)
        .hexpand(true)
        .build();
    let weak = Rc::downgrade(p);
    area.set_draw_func(move |_, cr, w, h| {
        let Some(p) = weak.upgrade() else { return };
        let Some(m) = p.audio() else { return };
        let width = w as f64 / 17.;
        for i in 0i32..17 {
            let n = 3 + (8 - i).unsigned_abs();
            let v = m
                .get_property::<String>(&format!(
                    "af-metadata/fft/by-key/lavfi.aspectralstats.{n}.mean"
                ))
                .ok()
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or_default();
            let height = (h as f64 - 10.) * ((v.max(1e-8).log10() + 7.2) / 4.3).clamp(0.03, 1.);
            cr.set_source_rgba(1., 0.38 + height / 390., 0.22, 0.9);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            cr.set_line_width((width * 0.64).min(12.));
            let x = width * (i as f64 + 0.5);
            cr.move_to(x, (h as f64 - height) / 2. + 4.);
            cr.line_to(x, (h as f64 + height) / 2. - 4.);
            let _ = cr.stroke();
        }
    });
    area
}
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Full,
    Mini,
    Text,
    Hud,
}
pub fn menu(a: &Rc<App>, body: &gtk::Box, pop: &gtk::Popover) {
    for (name, mode) in [
        ("Сейчас играет", Mode::Full),
        ("Мини-плеер", Mode::Mini),
        ("Lyrics · поверх окон", Mode::Text),
    ] {
        let b = gtk::Button::with_label(name);
        body.append(&b);
        let a = Rc::downgrade(a);
        let pop = pop.downgrade();
        b.connect_clicked(move |_| {
            if let Some(pop) = pop.upgrade() {
                pop.popdown()
            }
            if let Some(a) = a.upgrade() {
                open(&a, mode, None)
            }
        });
    }
}
fn visual(p: &Player, on: bool) {
    if p.visual.replace(on) != on
        && let Some(m) = p.audio()
    {
        if m.set_property("af", effects::chain(&p.prefs.borrow(), on).as_str())
            .is_err()
        {
            p.visual.set(!on);
            p.status.set_label("Не удалось переключить спектр");
        }
    }
}
fn open(a: &Rc<App>, mode: Mode, like: Option<gtk::Button>) {
    let Some(parent) = a.window.upgrade() else {
        return;
    };
    let full = mode == Mode::Full;
    let hud = mode == Mode::Hud;
    let text = mode == Mode::Text;
    let p = &a.player;
    let win = gtk::Window::builder()
        .title(if full {
            "CloudWave · Сейчас играет"
        } else {
            "CloudWave"
        })
        .transient_for(&parent)
        .destroy_with_parent(true)
        .decorated(!hud && !full)
        .focusable(!hud)
        .default_width(if full { 950 } else { 430 })
        .default_height(if full { 650 } else { 90 })
        .build();
    win.add_css_class("cloudwave");
    win.add_css_class("stage");
    let overlay = gtk::Overlay::new();
    let content = column(12);
    for set in [
        gtk::Box::set_margin_top,
        gtk::Box::set_margin_bottom,
        gtk::Box::set_margin_start,
        gtk::Box::set_margin_end,
    ] {
        set(&content, if full { 40 } else { 12 })
    }
    let bg = gtk::Picture::new();
    bg.set_content_fit(gtk::ContentFit::Cover);
    bg.set_opacity(0.25);
    if full {
        overlay.set_child(Some(&bg));
        overlay.add_overlay(&content);
        win.set_child(Some(&overlay));
        win.fullscreen();
    } else {
        win.set_child(Some(&content))
    }
    let top = row(12);
    content.append(&top);
    let art = gtk::Picture::new();
    let size = if full { 232 } else { 58 };
    art.set_size_request(size, size);
    art.set_content_fit(gtk::ContentFit::Cover);
    let frame = gtk::Overlay::new();
    frame.set_size_request(size, size);
    frame.set_child(Some(&column(0)));
    frame.add_overlay(&art);
    frame.set_valign(gtk::Align::Center);
    if !text {
        top.append(&frame)
    }
    let labels = column(6);
    labels.set_hexpand(true);
    labels.set_valign(gtk::Align::Center);
    let title = single_line("CloudWave", if full { "heading" } else { "track-title" });
    title.set_max_width_chars(if full { 46 } else { 25 });
    let author = single_line("", "subtitle");
    author.set_max_width_chars(32);
    if !text {
        top.append(&labels);
        labels.append(&title);
        labels.append(&author)
    }
    let area = spectrum(p);
    if full {
        labels.append(&area)
    }
    if let Some(like) = like {
        let b = gtk::Button::with_label("♥");
        b.connect_clicked(move |_| like.emit_clicked());
        top.append(&b)
    }
    let controls = if full { row(10) } else { top.clone() };
    if full {
        controls.set_halign(gtk::Align::Center);
        content.append(&controls)
    }
    let play = round_button("media-playback-start-symbolic", "Пауза / Продолжить");
    if !text {
        for (i, b) in [
            round_button("media-skip-backward-symbolic", "Назад"),
            play.clone(),
            round_button("media-skip-forward-symbolic", "Вперёд"),
        ]
        .into_iter()
        .enumerate()
        {
            if hud && i != 1 {
                continue;
            }
            let player = p.clone();
            b.connect_clicked(move |_| match i {
                1 => player.toggle_playback(),
                _ => {
                    player.advance(if i == 0 { -1 } else { 1 });
                }
            });
            controls.append(&b)
        }
    }
    if full {
        let close = round_button("window-close-symbolic", "Закрыть");
        let weak = win.downgrade();
        close.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.close()
            }
        });
        top.append(&close);
        let key = gtk::EventControllerKey::new();
        let weak = win.downgrade();
        let pp = p.clone();
        key.connect_key_pressed(move |_, k, _, _| {
            if k == gdk::Key::Escape {
                if let Some(w) = weak.upgrade() {
                    w.close()
                }
            } else if k == gdk::Key::space {
                pp.toggle_playback()
            } else {
                return glib::Propagation::Proceed;
            }
            glib::Propagation::Stop
        });
        win.add_controller(key)
    }
    let before = label("", "subtitle");
    let current = label("", "section-title");
    current.add_css_class("current-line");
    let after = label("", "subtitle");
    let bottom = row(28);
    let words = column(12);
    let comments = column(6);
    if full || text {
        content.append(&bottom);
        let scroll = scroller(&words);
        words.set_margin_bottom(0);
        scroll.set_hexpand(true);
        bottom.append(&scroll);
        for l in [&before, &current, &after] {
            l.set_max_width_chars(42);
            words.append(l)
        }
        if full {
            let scroll = scroller(&comments);
            scroll.set_hexpand(true);
            bottom.append(&scroll);
            bottom.set_homogeneous(true)
        }
    }
    let lines = Rc::new(RefCell::new(Lines::new()));
    let mut id = None;
    let mut image = None;
    let mut index = None;
    let weak = win.downgrade();
    let app = Rc::downgrade(a);
    if full {
        let pp = p.clone();
        win.connect_hide(move |_| visual(&pp, false));
    }
    glib::timeout_add_local(
        Duration::from_millis(if full { 50 } else { 150 }),
        move || {
            let (Some(a), Some(w)) = (app.upgrade(), weak.upgrade()) else {
                return glib::ControlFlow::Break;
            };
            let p = &a.player;
            if !w.is_visible() {
                return glib::ControlFlow::Break;
            }
            if full {
                visual(p, w.is_active() && p.is_playing());
                if p.visual.get() {
                    area.queue_draw()
                }
            }
            let Some(s) = p.song() else {
                w.close();
                return glib::ControlFlow::Break;
            };
            if p.prefs.borrow().streamer && s.url.scheme() == "file" {
                w.close();
                return glib::ControlFlow::Break;
            }
            play.set_icon_name(if p.is_playing() {
                "media-playback-pause-symbolic"
            } else {
                "media-playback-start-symbolic"
            });
            if image != p.cover.paintable() {
                image = p.cover.paintable();
                art.set_paintable(image.as_ref());
                if full
                    && let Some(t) = image.clone().and_downcast::<gdk::Texture>()
                    && let Some(b) = gdk::pixbuf_get_from_texture(&t)
                        .and_then(|b| b.scale_simple(14, 14, gtk::gdk_pixbuf::InterpType::Bilinear))
                        .and_then(|b| {
                            b.scale_simple(512, 512, gtk::gdk_pixbuf::InterpType::Bilinear)
                        })
                {
                    bg.set_paintable(Some(&gdk::Texture::for_pixbuf(&b)))
                }
            }
            if id != Some(p.generation_id()) {
                if hud && id.is_some() {
                    w.close();
                    return glib::ControlFlow::Break;
                }
                id = Some(p.generation_id());
                title.set_label(&s.title);
                author.set_label(&s.author);
                if text || full {
                    lines.take();
                    index = None;
                    before.set_label("");
                    after.set_label("");
                    current.set_label("Загрузка текста…");
                    fetch(&a, s.clone(), lines.clone(), current.clone())
                }
                if full {
                    clear(&comments);
                    if !p.prefs.borrow().streamer && s.urn.is_some() {
                        comments.append(&label("Комментарии", "section-title"));
                        a.load_comments(&comments, s, None, None)
                    }
                }
            }
            let v = lines.borrow();
            let n = v.partition_point(|(ms, _)| *ms <= (p.seek.value() * 1000.) as u64);
            if !v.is_empty() && index != Some(n) {
                index = Some(n);
                let line = |i: usize| v.get(i).map_or("", |x| x.1.as_str());
                before.set_label(line(n.wrapping_sub(2)));
                current.set_label(line(n.wrapping_sub(1)));
                after.set_label(line(n));
            }
            glib::ControlFlow::Continue
        },
    );
    if hud {
        win.set_visible(true);
        let w = win.clone();
        glib::timeout_add_local_once(Duration::from_secs(3), move || w.close());
    } else {
        win.present()
    }
    if !full {
        glib::idle_add_local_once(move || system::above(&win, hud));
    }
}
pub fn bind(a: &Rc<App>, like: &gtk::Button) {
    let weak = Rc::downgrade(a);
    a.player.expand.connect_clicked(move |_| {
        if let Some(a) = weak.upgrade() {
            open(&a, Mode::Full, None)
        }
    });
    if cfg!(test) {
        return;
    }
    let app = Rc::downgrade(a);
    let mut id = 0;
    let like = like.clone();
    glib::timeout_add_local(Duration::from_millis(300), move || {
        let Some(a) = app.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let p = &a.player;
        if p.is_playing()
            && id != p.generation_id()
            && let Some(s) = p.song()
        {
            id = p.generation_id();
            let prefs = p.prefs.borrow().clone();
            if !prefs.streamer {
                if prefs.hud {
                    open(&a, Mode::Hud, Some(like.clone()))
                }
                if prefs.notify
                    && let Some(app) = a.window.upgrade().and_then(|w| w.application())
                {
                    let n = gio::Notification::new(&s.title);
                    n.set_body(Some(&s.author));
                    app.send_notification(Some("track"), &n)
                }
            }
            if s.url.scheme() == "https" {
                let session = a.session.clone();
                let weak = Rc::downgrade(p);
                let gen_id = id;
                glib::spawn_future_local(async move {
                    let genre = gio::spawn_blocking(move || {
                        session.lock().ok()?.as_mut()?.track(&s).ok()?.genre
                    })
                    .await;
                    if let Some(p) = weak.upgrade().filter(|p| p.generation_id() == gen_id)
                        && let Ok(g) = genre
                    {
                        p.genre.replace(g);
                    }
                });
            }
        }
        glib::ControlFlow::Continue
    });
}
#[test]
fn timestamps() {
    assert_eq!(
        parse("[00:05.9][00:13.12]Hi\n[00:02.321]Ok\n[ar:test]"),
        vec![
            (2321, "Ok".into()),
            (5900, "Hi".into()),
            (13120, "Hi".into())
        ]
    );
}
