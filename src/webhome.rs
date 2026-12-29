//! SoundCloud's horizontal carousels and listening sidebar reuse the existing
//! catalog, queue, playlist and profile actions. No separate home API requests.
use super::*;
use account::{FEED, FOLLOWING, LIKES, RECENT, SETS, STATIONS};

const SIDE: i32 = 154;

pub(super) fn art(slot: usize) -> &'static [u8] {
    match slot % 8 {
        6 => include_bytes!("art/chrome1.png"),
        7 => include_bytes!("art/photo1.jpg"),
        n => MIXES[n].art,
    }
}

fn carousel(parent: &gtk::Box, name: &str, more: Option<gtk::Button>) -> gtk::Box {
    let section = column(13);
    section.add_css_class("sc-section");
    let heading = row(8);
    let caption = single_line(name, "section-title");
    caption.set_hexpand(true);
    heading.append(&caption);
    if let Some(b) = more {
        heading.append(&b)
    }
    section.append(&heading);
    let items = row(16);
    let view = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .hexpand(true)
        .child(&items)
        .build();
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&view));
    for (forward, icon, tip) in [
        (false, "go-previous-symbolic", "Назад"),
        (true, "go-next-symbolic", "Вперёд"),
    ] {
        let b = glyph_button(icon, tip, "sc-arrow");
        b.set_halign(if forward {
            gtk::Align::End
        } else {
            gtk::Align::Start
        });
        b.set_valign(gtk::Align::Start);
        b.set_margin_top(SIDE / 2 - 16);
        let adj = view.hadjustment();
        let refresh = glib::clone!(
            #[weak]
            b,
            move |a: &gtk::Adjustment| {
                b.set_visible(if forward {
                    a.value() + a.page_size() + 0.5 < a.upper()
                } else {
                    a.value() > 0.5
                });
            }
        );
        refresh(&adj);
        adj.connect_changed(refresh.clone());
        adj.connect_value_changed(refresh);
        b.connect_clicked(move |_| {
            let stride = (SIDE + 16) as f64;
            let step = (adj.page_size() / stride).floor().max(1.) * stride;
            adj.set_value(adj.value() + if forward { step } else { -step })
        });
        overlay.add_overlay(&b);
    }
    section.append(&overlay);
    parent.append(&section);
    items
}

fn card(
    items: &gtk::Box,
    cover: &gtk::Overlay,
    title: &str,
    sub: &str,
) -> (gtk::Button, gtk::Button) {
    let b = gtk::Button::new();
    b.add_css_class("mix");
    b.set_tooltip_text(Some(&format!("{title}\n{sub}")));
    let focus = gtk::EventControllerFocus::new();
    focus.connect_enter(glib::clone!(
        #[weak]
        items,
        #[weak]
        b,
        move |_| {
            let Some(view) = items.ancestor(gtk::ScrolledWindow::static_type())
                .and_downcast::<gtk::ScrolledWindow>() else { return };
            if let Some(bounds) = b.compute_bounds(&items) {
                let left = f64::from(bounds.x());
                view.hadjustment().clamp_page(left, left + f64::from(bounds.width()));
            }
        }
    ));
    b.add_controller(focus);
    let info = column(2);
    cover.set_size_request(SIDE, SIDE);
    cover.set_margin_bottom(5);
    let play = quick_play(cover);
    play.set_tooltip_text(Some(&format!("Слушать · {title}")));
    play.set_halign(gtk::Align::Center);
    play.set_valign(gtk::Align::Center);
    info.append(cover);
    for (text, style) in [(title, "mix-title"), (sub, "subtitle")] {
        let line = single_line(text, style);
        line.set_max_width_chars(1);
        info.append(&line)
    }
    b.set_child(Some(&info));
    items.append(&b);
    (b, play)
}

pub(super) fn mixed(
    app: &Rc<App>,
    root: &gtk::Box,
    name: &str,
    entries: &Rc<Vec<mixes::Mix>>,
    offset: usize,
) {
    let items = carousel(root, name, None);
    for (i, m) in entries.iter().enumerate() {
        let frame = mix_cover(app, Some(m), i + offset, SIDE);
        let (open, play) = card(&items, &frame, &m.title, &m.subtitle);
        for (btn, autoplay) in [(open, false), (play, true)] {
            btn.connect_clicked(glib::clone!(
                #[weak]
                app,
                #[strong]
                entries,
                move |_| {
                    if !app.busy.get() {
                        app.play_mix(entries[i].clone(), autoplay)
                    }
                }
            ));
        }
    }
}

fn more(app: &Rc<App>, title: &'static str, key: &'static str) -> gtk::Button {
    let b = gtk::Button::with_label("Все");
    b.add_css_class("sc-more");
    b.connect_clicked(glib::clone!(
        #[weak]
        app,
        move |_| app.open_section(title, key)
    ));
    b
}

fn songs(app: &Rc<App>, parent: &gtk::Box, title: &str, v: Vec<Song>, all: Option<gtk::Button>) {
    if v.is_empty() {
        return;
    }
    let items = carousel(parent, title, all);
    let queue = Rc::new(v);
    for (i, s) in queue.iter().take(16).enumerate() {
        let frame = if s.artwork.is_some() {
            app.artwork(s.artwork.clone(), SIDE)
        } else {
            let a = fixed_art(art(i + 6), SIDE);
            a.remove_css_class("portrait");
            a.add_css_class("cover");
            a
        };
        let (b, play) = card(&items, &frame, &s.title, &s.author);
        app.player
            .bind_row(&play, s.clone(), Some((queue.clone(), i)));
        let song = s.clone();
        b.connect_clicked(glib::clone!(
            #[weak]
            app,
            move |_| app.open_item(song.clone())
        ));
    }
}

fn heading(side: &gtk::Box, icon: &str, title: &str, all: Option<gtk::Button>) {
    let header = row(7);
    header.add_css_class("sc-side-heading");
    header.append(&gtk::Image::from_icon_name(icon));
    let name = single_line(title, "sc-side-name");
    name.set_hexpand(true);
    header.append(&name);
    if let Some(b) = all {
        header.append(&b)
    }
    side.append(&header);
}

fn side_songs(
    app: &Rc<App>,
    side: &gtk::Box,
    icon: &str,
    title: &'static str,
    v: Vec<Song>,
    key: Option<&'static str>,
) {
    if v.is_empty() {
        return;
    }
    let group = column(11);
    heading(&group, icon, title, key.map(|k| more(app, title, k)));
    let q = Rc::new(v);
    for (i, s) in q.iter().take(3).enumerate() {
        let r = row(10);
        let art = if s.artwork.is_none() {
            let frame = fixed_art(self::art(i + 3), 50);
            frame.remove_css_class("portrait");
            frame.add_css_class("cover");
            frame
        } else {
            app.artwork(s.artwork.clone(), 50)
        };
        let play = quick_play(&art);
        play.set_halign(gtk::Align::Center);
        play.set_valign(gtk::Align::Center);
        app.player.bind_row(&play, s.clone(), Some((q.clone(), i)));
        r.add_css_class("sc-mini");
        r.append(&art);
        let button = gtk::Button::new();
        button.add_css_class("bare");
        let text = column(2);
        for (v, c) in [(&s.author, "subtitle"), (&s.title, "track-title")] {
            let l = single_line(v, c);
            l.set_max_width_chars(18);
            text.append(&l)
        }
        button.set_hexpand(true);
        button.set_child(Some(&text));
        let song = s.clone();
        button.connect_clicked(glib::clone!(
            #[weak]
            app,
            move |_| app.open_item(song.clone())
        ));
        r.append(&button);
        let plus = glyph_button("list-add-symbolic", "В очередь", "bare");
        let song = s.clone();
        plus.connect_clicked(glib::clone!(
            #[weak]
            app,
            move |_| app.enqueue_song(song.clone())
        ));
        r.append(&plus);
        group.append(&r);
    }
    side.append(&group);
}

// Keep browsing useful before the first login. Each tile is a live catalog
// search, so we never present fabricated tracks or play counts.
fn discover_genres(app: &Rc<App>, main: &gtk::Box) {
    let items = carousel(main, "Обзор жанров", None);
    for (i, (genre, query)) in [
        ("Hip-Hop", "hip hop"),
        ("Electronic", "electronic"),
        ("R&B / Soul", "r&b soul"),
        ("House", "house"),
        ("Pop", "pop"),
        ("Rock", "rock"),
        ("Drum & Bass", "drum and bass"),
        ("Lo-Fi", "lofi"),
    ]
    .into_iter()
    .enumerate()
    {
        let cover = fixed_art(art((i * 3 + 4) % 8), SIDE);
        cover.remove_css_class("portrait");
        cover.add_css_class("cover");
        let text = label(genre, "sc-genre");
        text.set_yalign(1.);
        text.add_css_class(&format!("sc-tint-{}", i % 4));
        cover.add_overlay(&text);
        let b = gtk::Button::new();
        b.add_css_class("mix");
        b.set_child(Some(&cover));
        b.connect_clicked(glib::clone!(
            #[weak]
            app,
            move |_| {
                if app.api_enabled.get() {
                    app.query.set_text(query);
                    app.submit();
                } else {
                    open_url(&search_url(query), &app.player.status)
                }
            }
        ));
        items.append(&b);
    }
}

fn links(app: &Rc<App>, side: &gtk::Box) {
    let links = column(4);
    links.add_css_class("sc-links");
    for pairs in [
        &[
            ("Условия", "/terms-of-use"),
            ("Конфиденциальность", "/pages/privacy"),
        ][..],
        &[
            ("Об авторах", "/you/insights"),
            ("Чарты", "/charts/top"),
            ("О сервисе", "/pages/contact"),
        ][..],
    ] {
        let r = row(6);
        for (name, path) in pairs {
            if r.first_child().is_some() {
                r.append(&label("·", "subtitle"))
            }
            let b = gtk::Button::with_label(name);
            b.add_css_class("bare");
            let u = Url::parse(&format!("https://soundcloud.com{path}")).unwrap();
            b.connect_clicked(glib::clone!(
                #[weak]
                app,
                move |_| open_url(&u, &app.player.status)
            ));
            r.append(&b);
        }
        links.append(&r);
    }
    side.append(&links);
}

pub(super) fn stations(app: &Rc<App>, main: &gtk::Box) {
    let entries = Rc::new(app.suggested_stations());
    if !entries.is_empty() {
        mixed(app, main, "Станции по твоим трекам", &entries, 0)
    }
}

pub(super) fn public_mixes(app: &Rc<App>, main: &gtk::Box, offset: usize) {
    let genres = MIXES
        .iter()
        .map(|m| {
            let mut mix = mixes::Mix::genre(m.name, m.term);
            mix.subtitle = m.genres.into();
            mix
        })
        .collect::<Vec<_>>();
    mixed(app, main, "Миксы по жанрам", &Rc::new(genres), offset);
}

pub(super) fn populate(
    app: &Rc<App>,
    web: &gtk::Box,
    side: &gtk::Box,
    personal: &Rc<Vec<mixes::Mix>>,
    recommendations: &impl Fn(&gtk::Box),
) {
    let main = column(0);
    main.set_hexpand(true);
    main.add_css_class("sc-main");
    web.append(&main);
    side.set_hexpand(false);
    side.set_width_request(316);
    side.set_valign(gtk::Align::Start);
    web.append(side);
    let account = app.account.borrow();
    let page = |key: &str| account.pages.get(key);
    let tracks = |key: &str| {
        page(key)
            .map(|p| p.tracks.iter().filter_map(Track::song).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    let mut recent = tracks(RECENT);
    if recent.is_empty() {
        recent = app.history.borrow().recent()
    }
    let local = app.local_songs.borrow();
    recommendations(&main);
    if !personal.is_empty() {
        mixed(app, &main, "Для тебя", personal, 0)
    }
    stations(app, &main);
    if !recent.is_empty() {
        songs(
            app,
            &main,
            "Недавно слушали",
            recent.clone(),
            page(RECENT).map(|_| more(app, "История", RECENT)),
        );
    }
    if !local.is_empty() {
        songs(app, &main, "На устройстве", local.clone(), None);
    }
    if account.user.is_none() {
        let group = column(12);
        heading(&group, "avatar-default-symbolic", "SoundCloud", None);
        let l = label(
            "Войди, чтобы видеть свои лайки, подписки и историю прослушиваний.",
            "subtitle",
        );
        l.set_max_width_chars(32);
        group.append(&l);
        let login = gtk::Button::with_label("Войти в SoundCloud");
        login.add_css_class("accent");
        login.set_halign(gtk::Align::Start);
        login.connect_clicked(glib::clone!(
            #[weak]
            app,
            move |_| app.edit_settings()
        ));
        group.append(&login);
        side.append(&group);
    }
    if !account.notice.is_empty() {
        let msg = label(&account.notice, "subtitle");
        msg.set_max_width_chars(31);
        side.append(&msg);
    }
    if let Some(p) = page(FOLLOWING).filter(|p| !p.users.is_empty()) {
        let group = column(10);
        heading(
            &group,
            "system-users-symbolic",
            "Подписки",
            Some(more(app, "Подписки", FOLLOWING)),
        );
        for user in p.users.iter().take(3) {
            group.append(&app.person(user))
        }
        side.append(&group);
    }
    let liked = tracks(LIKES);
    side_songs(
        app,
        side,
        "emblem-favorite-symbolic",
        "Лайки",
        liked.clone(),
        Some(LIKES),
    );
    side_songs(
        app,
        side,
        "document-open-recent-symbolic",
        "История",
        recent,
        page(RECENT).map(|_| RECENT),
    );
    if let Some(feed) = page(FEED) {
        let fresh = app.unheard(feed, page(RECENT));
        songs(
            app,
            &main,
            "Unheard Drops",
            fresh.tracks.iter().filter_map(Track::song).collect(),
            Some(more(app, "Лента", FEED)),
        );
    }
    songs(
        app,
        &main,
        "Любимые треки",
        liked,
        Some(more(app, "Лайки", LIKES)),
    );
    if account.user.is_none() {
        let saved = app
            .library
            .borrow()
            .links
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter_map(|s| public_link(s))
            .map(|url| Song {
                title: link_title(&url),
                author: "SoundCloud".into(),
                url,
                artwork: None,
                urn: None,
            })
            .collect();
        side_songs(
            app,
            side,
            "user-bookmarks-symbolic",
            "Закладки",
            saved,
            None,
        )
    }
    public_mixes(app, &main, if personal.is_empty() { 0 } else { 3 });
    for (key, title) in [
        (STATIONS, "Миксы и станции SoundCloud"),
        (SETS, "Мои плейлисты"),
        ("/me/likes/playlists", "Любимые плейлисты"),
    ] {
        if let Some(p) = page(key) {
            let root = column(12);
            root.add_css_class("sc-section");
            app.shelf(&root, title, Some(key), p);
            if root.first_child().is_some() {
                main.append(&root)
            }
        }
    }
    discover_genres(app, &main);
    let charts = column(8);
    heading(&charts, "view-list-symbolic", "Чарты", None);
    let buttons = original::charts(app);
    buttons.set_orientation(gtk::Orientation::Vertical);
    buttons.set_halign(gtk::Align::Start);
    charts.append(&buttons);
    side.append(&charts);
    links(app, side);
    app.mix_inputs(&main);
}

#[test]
#[ignore = "requires a GTK display"]
fn discover_window() {
    gtk::disable_setlocale();
    gtk::test_synced(|| {
        let application = gtk::Application::builder()
            .application_id(APP_ID)
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        application.register(gio::Cancellable::NONE).unwrap();
        let app = build_window(&application, false);
        let win = app.window.upgrade().unwrap();
        // Exercise both layouts with cached covers only, without contacting the CDN.
        let mut page = soundcloud::cloud::Page::default();
        for (i, title) in [
            "Северный ветер",
            "Ритм города",
            "Очень длинное название трека для проверки обрезки",
            "Вечерний свет",
            "Тихий океан",
            "Дорога",
        ]
        .iter()
        .enumerate()
        {
            let url = Url::parse(&format!("https://i1.sndcdn.com/test-{i}.jpg")).unwrap();
            let texture = gdk::Texture::from_bytes(&glib::Bytes::from_static(art(i))).unwrap();
            app.covers
                .ready
                .borrow_mut()
                .push_back((url.clone(), texture));
            page.tracks.push(serde_json::from_value(serde_json::json!({
                "title":title, "genre":(["Ambient","House","Rock"][i%3]), "permalink_url":format!("https://soundcloud.com/test/{i}"),
                "urn":format!("soundcloud:tracks:{i}"), "artwork_url":url.as_str(), "user":{"username": format!("Артист {}", i+1)}
            })).unwrap());
        }
        app.account.borrow_mut().user =
            Some(serde_json::from_value(serde_json::json!({"username":"Alex"})).unwrap());
        app.account.borrow_mut().pages.insert(LIKES.into(), page);
        super::populate(&app);
        win.set_visible(false);
        win.set_default_size(1180, 740);
        win.present();
        let native = app.landing.first_child().unwrap();
        let web = app.landing.last_child().unwrap();
        fn headings(widget: &gtk::Widget, output: &mut Vec<String>) {
            if let Some(label) = widget.downcast_ref::<gtk::Label>()
                && label.has_css_class("section-title")
            {
                output.push(label.text().to_string());
            }
            for child in std::iter::successors(widget.first_child(), |c| c.next_sibling()) {
                headings(&child, output);
            }
        }
        fn last_card(w: &gtk::Widget) -> Option<gtk::Widget> {
            if w.has_css_class("mix") && w.is_mapped() {
                return Some(w.clone());
            }
            std::iter::successors(w.last_child(), |c| c.prev_sibling())
                .find_map(|child| last_card(&child))
        }
        let generation = app.player.generation_id();
        glib::MainContext::default().block_on(async {
            let pause = || glib::timeout_future(std::time::Duration::from_millis(330));
            let mut first = None;
            for style in [
                "classic",
                "sc-dark",
                "minimal",
                "oled",
                "catppuccin",
                "dracula",
                "nord",
                "modern",
                "classic-narrow",
                "sc-dark-narrow",
            ] {
                let name = style;
                let style = name.strip_suffix("-narrow").unwrap_or(name);
                design::apply(&win, style);
                pause().await;
                if name.ends_with("-narrow") {
                    // GTK can clamp the first request to the previous toolbar's minimum.
                    // Let the shorter height trigger the compact toolbar before resizing.
                    if !win.has_css_class("small-window") {
                        win.set_visible(false);
                        win.set_default_size(1180, 600);
                        win.present();
                        for _ in 0..100 {
                            if win.has_css_class("small-window") { break; }
                            glib::timeout_future(std::time::Duration::from_millis(50)).await;
                        }
                        assert!(win.has_css_class("small-window"));
                    }
                    win.set_visible(false);
                    win.set_default_size(900, 600);
                    win.present();
                    // X11 may subtract client-side decorations; Win32 initially reports zero.
                    let fits = || (880..=900).contains(&win.width())
                        && (580..=600).contains(&win.height());
                    for _ in 0..100 {
                        if fits() { break; }
                        glib::timeout_future(std::time::Duration::from_millis(50)).await;
                    }
                    assert!(fits(), "unexpected narrow window content size: {}x{}",
                        win.width(), win.height());
                    pause().await;
                }
                let is_web = matches!(style, "classic" | "sc-dark");
                assert_eq!(web.is_mapped(), is_web);
                let mut titles = vec![];
                let columns = native.next_sibling().unwrap();
                headings(if is_web { &web } else { &columns }, &mut titles);
                for name in ["More of what you like", "Mixed for Alex"] {
                    assert_eq!(
                        titles.iter().filter(|title| title.as_str() == name).count(),
                        1
                    );
                }
                assert_eq!(native.is_mapped(), !is_web && style != "minimal");
                assert_eq!(app.player.generation_id(), generation);
                let current = web.first_child().unwrap();
                assert_eq!(first.get_or_insert(current.clone()), &current);
                // Mirror system::watch, which toggles the avatar on privacy changes.
                app.player.prefs.borrow_mut().streamer = true;
                app.settings.set_visible(false);
                assert!(!web.is_visible() && !native.is_visible());
                assert!(web.prev_sibling().unwrap().is_visible());
                assert!(!columns.is_visible());
                let mut public = vec![];
                headings(&web.prev_sibling().unwrap(), &mut public);
                assert!(!public.iter().any(|name| name.contains("Alex")));
                app.player.prefs.borrow_mut().streamer = false;
                app.settings.set_visible(true);
                assert_eq!(web.is_visible(), is_web);
                assert!(!web.prev_sibling().unwrap().is_visible());
                if let Some(dir) = std::env::var_os("CW_THEME_PREVIEWS") {
                    let paintable = gtk::WidgetPaintable::new(Some(&win));
                    // On Wayland a resize can briefly leave the paintable without a frame.
                    let mut rendered = None;
                    for _ in 0..30 {
                        let snapshot = gtk::Snapshot::new();
                        paintable.snapshot(&snapshot, win.width().into(), win.height().into());
                        rendered = snapshot.to_node();
                        if rendered.is_some() {
                            break;
                        }
                        glib::timeout_future(std::time::Duration::from_millis(50)).await;
                    }
                    let node = rendered.expect("no frame after resizing the preview");
                    win.renderer()
                        .unwrap()
                        .render_texture(&node, None)
                        .save_to_png(PathBuf::from(dir).join(format!("{name}.png")))
                        .unwrap();
                }
            }
        });
        let row = web.first_child().unwrap().first_child().unwrap();
        let card = last_card(&row).expect("recommendations must contain cards");
        let view = card.ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>().unwrap();
        let adj = view.hadjustment();
        assert!(adj.upper() > adj.page_size());
        assert!(card.grab_focus());
        glib::MainContext::default().block_on(glib::timeout_future(std::time::Duration::from_millis(450)));
        let bounds = card.compute_bounds(&card.parent().unwrap()).unwrap();
        let right = f64::from(bounds.x() + bounds.width());
        assert!(right <= adj.value() + adj.page_size() + 1.,
            "right={right}, scroll={}, visible={}, total={}", adj.value(), adj.page_size(), adj.upper());
        win.close();
    });
}
