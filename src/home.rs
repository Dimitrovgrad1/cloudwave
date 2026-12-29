use super::*;
#[path = "webhome.rs"]
mod webhome;
use gtk::{cairo, gdk_pixbuf::Pixbuf};

struct Mix {
    name: &'static str,
    genres: &'static str,
    term: &'static str,
    art: &'static [u8],
}

const MIXES: [Mix; 6] = [
    Mix {
        name: "Вне города",
        genres: "Ambient, Downtempo",
        term: "ambient downtempo",
        art: include_bytes!("art/photo3.jpg"),
    },
    Mix {
        name: "Ночной сет",
        genres: "UK Garage, House",
        term: "UK garage house",
        art: include_bytes!("art/photo2.jpg"),
    },
    Mix {
        name: "Форма звука",
        genres: "Experimental, IDM",
        term: "experimental IDM",
        art: include_bytes!("art/chrome2.png"),
    },
    Mix {
        name: "Громче",
        genres: "Indie, Alternative",
        term: "indie alternative",
        art: include_bytes!("art/photo0.jpg"),
    },
    Mix {
        name: "После дождя",
        genres: "Lo-Fi, Chillout",
        term: "lofi chillout",
        art: include_bytes!("art/photo8.jpg"),
    },
    Mix {
        name: "Дальше",
        genres: "Techno, Breakbeat",
        term: "techno breakbeat",
        art: include_bytes!("art/photo5.jpg"),
    },
];

pub fn picture(bytes: &'static [u8], size: i32) -> gtk::Picture {
    thread_local! {static ART:RefCell<std::collections::HashMap<usize,gdk::Texture>>=RefCell::default();}
    let image = ART.with(|cache| {
        cache
            .borrow_mut()
            .entry(bytes.as_ptr() as usize)
            .or_insert_with(|| {
                gdk::Texture::from_bytes(&glib::Bytes::from_static(bytes)).expect("bundled cover")
            })
            .clone()
    });
    let picture = gtk::Picture::new();
    picture.set_paintable(Some(&image));
    picture.set_can_shrink(true);
    picture.set_content_fit(gtk::ContentFit::Cover);
    picture.set_size_request(size, size);
    picture
}

pub fn fixed_art(bytes: &'static [u8], size: i32) -> gtk::Overlay {
    let frame = gtk::Overlay::new();
    frame.set_child(Some(&column(0)));
    frame.set_size_request(size, size);
    frame.set_valign(gtk::Align::Center);
    frame.set_halign(gtk::Align::Center);
    frame.add_overlay(&picture(bytes, 1));
    frame.set_overflow(gtk::Overflow::Hidden);
    frame.add_css_class("portrait");
    frame
}

pub fn quick_play(cover: &gtk::Overlay) -> gtk::Button {
    let play = glyph_button("media-playback-start-symbolic", "Слушать", "quick-play");
    play.set_halign(gtk::Align::End);
    play.set_valign(gtk::Align::End);
    cover.add_overlay(&play);
    play
}

pub fn mark() -> gtk::DrawingArea {
    let mark = gtk::DrawingArea::new();
    mark.set_size_request(38, 36);
    mark.set_draw_func(|widget, ctx, _, h| {
        ctx.set_source_color(&widget.color());
        ctx.translate(5., h as f64 / 2.);
        ctx.transform(cairo::Matrix::new(1., 0., -0.30, 1., 0., 0.));
        ctx.set_line_cap(cairo::LineCap::Round);
        ctx.set_line_width(3.6);
        for (i, len) in [10., 21., 29., 16., 25., 17., 8.].iter().enumerate() {
            let x = i as f64 * 4.6;
            ctx.move_to(x, -len / 2.);
            ctx.line_to(x, len / 2.);
        }
        let _ = ctx.stroke();
    });
    mark
}

pub fn backdrop(window: &gtk::ApplicationWindow, player: &Rc<Player>) -> gtk::Overlay {
    thread_local! {
        static CHROME:Option<Pixbuf>=gdk::Texture::from_bytes(&glib::Bytes::from_static(include_bytes!("chrome.png")))
           .ok().and_then(|t|gdk::pixbuf_get_from_texture(&t));
    }
    let image = CHROME.with(Clone::clone);
    let canvas = gtk::DrawingArea::new();
    canvas.set_can_target(false);
    let window = window.downgrade();
    let snow = gtk::DrawingArea::new();
    snow.set_can_target(false);
    let time = Rc::new(Cell::new(0.0));
    let clock = time.clone();
    let weak_snow = snow.downgrade();
    let player = Rc::downgrade(player);
    let active = window.clone();
    glib::timeout_add_local(std::time::Duration::from_millis(66), move || {
        let (Some(widget), Some(p), Some(window)) =
            (weak_snow.upgrade(), player.upgrade(), active.upgrade())
        else {
            return glib::ControlFlow::Break;
        };
        if p.is_playing()
            && widget.is_mapped()
            && window.is_active()
            && widget.settings().is_gtk_enable_animations()
        {
            clock.set(clock.get() + 0.066);
            widget.queue_draw();
        }
        glib::ControlFlow::Continue
    });
    canvas.set_draw_func(move |_, ctx, w, h| {
        let light = window
            .upgrade()
            .is_some_and(|win| win.has_css_class("light"));
        let base = if light { 0.965 } else { 0.047 };
        let tone = if light { 0.79 } else { 0.32 };
        let w = f64::from(w);
        let h = f64::from(h);
        let bloom =
            cairo::RadialGradient::new(w * 0.73, h * 0.28, 0., w * 0.73, h * 0.28, w * 0.64);
        bloom.add_color_stop_rgb(0., tone * 0.68, tone * 1.08, tone * 1.24);
        bloom.add_color_stop_rgb(0.75, base, base + 0.02, base + 0.04);
        let _ = ctx.set_source(&bloom);
        ctx.rectangle(0., 0., w, h);
        let _ = ctx.fill();
        let Some(image) = &image else {
            return;
        };
        let size = (w * 0.6).min(h * 1.65);
        let _ = ctx.save();
        ctx.rectangle(0., 0., w, h);
        ctx.clip();
        ctx.translate(w * 0.73 - size / 2., h * 0.56 - size / 2.);
        ctx.scale(
            size / f64::from(image.width()),
            size / f64::from(image.height()),
        );
        ctx.set_source_pixbuf(image, 0., 0.);
        let _ = ctx.paint();
        let _ = ctx.restore();
        let fade = cairo::LinearGradient::new(0., 0., 0., h);
        for (stop, alpha) in [(0., 0.2), (0.27, 0.), (0.65, 0.), (1., 0.76)] {
            fade.add_color_stop_rgba(stop, base, base, base, alpha);
        }
        let _ = ctx.set_source(&fade);
        ctx.rectangle(0., 0., w, h);
        let _ = ctx.fill();
    });
    let parent = canvas.downgrade();
    snow.set_draw_func(move |_, ctx, w, h| {
        let light = parent
            .upgrade()
            .and_then(|p| p.root())
            .and_downcast::<gtk::Window>()
            .is_some_and(|win| win.has_css_class("light"));
        let (w, h) = (w as f64, h as f64);
        let t = time.get();
        for n in 0..76 {
            let i = n as f64;
            let x = (i * 0.618034).fract() * w + 8. * (t * 0.55 + i).sin();
            let y = (i * 113.77 + t * (5. + i % 9.)).rem_euclid(h.max(1.));
            if x < w * 0.42 && y < h * 0.88 {
                continue;
            }
            if light {
                ctx.set_source_rgba(0.1, 0.36, 0.51, 0.4);
            } else {
                ctx.set_source_rgba(0.82, 0.95, 1., 0.42 + 0.2 * (t + i).sin());
            }
            let r = 0.65 + i % 3. * 0.48;
            ctx.arc(x, y, r, 0., std::f64::consts::TAU);
            let _ = ctx.fill();
            if n % 9 == 0 {
                ctx.set_line_width(1.);
                for k in 0..3 {
                    let a = k as f64 * std::f64::consts::PI / 3. + t * 0.12;
                    let (dx, dy) = (a.cos() * 5., a.sin() * 5.);
                    ctx.move_to(x - dx, y - dy);
                    ctx.line_to(x + dx, y + dy);
                }
                let _ = ctx.stroke();
            }
        }
    });
    let scene = gtk::Overlay::new();
    scene.set_child(Some(&canvas));
    scene.add_overlay(&snow);
    scene
}

fn mix_cover(app: &App, mix: Option<&mixes::Mix>, slot: usize, size: i32) -> gtk::Overlay {
    let genre = || {
        mixes::Mix::genre(
            MIXES[slot % MIXES.len()].name,
            MIXES[slot % MIXES.len()].term,
        )
    };
    if !app.player.prefs.borrow().streamer {
        let url = match mix {
            Some(m) => m.artwork(&app.store),
            None => genre().artwork(&app.store),
        };
        if let Some(url) = url {
            return app.artwork(Some(url), size);
        }
    }
    let frame = fixed_art(webhome::art(mix.map_or(slot, |m| m.cover_slot(slot))), size);
    frame.remove_css_class("portrait");
    frame.add_css_class("cover");
    frame
}

pub fn populate(app: &Rc<App>) {
    clear(&app.landing);
    let username = app
        .account
        .borrow()
        .user
        .as_ref()
        .map(|u| u.username.trim().to_owned())
        .filter(|s| !s.is_empty());
    let (mut tailored, personal): (Vec<_>, Vec<_>) = app
        .personal_mixes()
        .into_iter()
        .partition(|m| username.is_some() && m.for_profile());
    let similar = Rc::new(app.more_like_yours());
    mixes::Mix::diversify_covers(&mut tailored, &similar, &app.store);
    let tailored = Rc::new(tailored);
    let personal = Rc::new(personal);
    let offline = personal.first().is_some_and(|m| m.is_local());
    let card_count = if personal.is_empty() {
        6
    } else {
        personal.len()
    };
    let titles = Rc::new(
        (0..card_count)
            .map(|i| {
                if let Some(m) = personal.get(i) {
                    (m.title.clone(), m.subtitle.clone())
                } else {
                    (MIXES[i].name.to_string(), MIXES[i].genres.to_string())
                }
            })
            .collect::<Vec<_>>(),
    );
    let hero = column(12);
    hero.add_css_class("hero");
    hero.set_vexpand(false);
    let copy = column(8);
    copy.set_valign(gtk::Align::Center);
    copy.set_vexpand(false);
    copy.append(&label("CLOUDWAVE   /   МИКСЫ", "eyebrow"));
    let heading = single_line(&titles[0].0, "hero-heading");
    heading.set_max_width_chars(20);
    copy.append(&heading);
    let meta = row(12);
    let portraits = gtk::Stack::new();
    for i in 0..4.min(card_count) {
        let cover = mix_cover(app, personal.get(i), i, 34);
        cover.add_css_class("portrait");
        portraits.add_named(&cover, Some(&i.to_string()));
    }
    meta.append(&portraits);
    meta.append(&label("CloudWave", "byline"));
    meta.append(&label("·", "genre"));
    let subtitle = single_line(&titles[0].1, "genre");
    subtitle.set_max_width_chars(32);
    subtitle.set_wrap(false);
    meta.append(&subtitle);
    copy.append(&meta);
    let actions = row(12);
    actions.add_css_class("hero-actions");
    let listen = icon_button("media-playback-start-symbolic", "Слушать", "listen");
    let list = round_button("view-list-symbolic", "Показать треки микса");
    let share = round_button(
        "edit-copy-symbolic",
        "Скопировать ссылку на поиск SoundCloud",
    );
    actions.append(&listen);
    actions.append(&list);
    actions.append(&share);
    copy.append(&actions);
    hero.append(&copy);
    let dots = row(2);
    let selected = Rc::new(Cell::new(0));
    let buttons: Vec<_> = (0..4.min(card_count))
        .map(|i| {
            let dot = gtk::Button::new();
            dot.add_css_class("dot");
            dot.set_tooltip_text(Some(&titles[i].0));
            dots.append(&dot);
            dot
        })
        .collect();
    buttons[0].add_css_class("chosen");
    for (i, button) in buttons.iter().enumerate() {
        let peers: Vec<_> = buttons.iter().map(|b| b.downgrade()).collect();
        let portraits = portraits.clone();
        let index = selected.clone();
        let heading = heading.clone();
        let subtitle = subtitle.clone();
        let titles = titles.clone();
        button.connect_clicked(move |b| {
            for peer in peers.iter().filter_map(|p| p.upgrade()) {
                peer.remove_css_class("chosen");
            }
            b.add_css_class("chosen");
            index.set(i);
            portraits.set_visible_child_name(&i.to_string());
            heading.set_label(&titles[i].0);
            heading.set_tooltip_text(Some(&titles[i].0));
            subtitle.set_label(&titles[i].1);
            subtitle.set_tooltip_text(Some(&titles[i].1));
        });
    }
    for (button, play) in [(listen, true), (list, false)] {
        let selected = selected.clone();
        button.connect_clicked(glib::clone!(
            #[weak]
            app,
            #[strong]
            personal,
            move |_| app.mix(selected.get(), play, &personal)
        ));
    }
    if !personal.is_empty() {
        share.set_icon_name("user-bookmarks-symbolic");
        share.set_tooltip_text(Some("Открыть медиатеку"));
        share.connect_clicked(glib::clone!(
            #[weak]
            app,
            move |_| app.stack.set_visible_child_name("bookmarks")
        ));
    } else {
        share.connect_clicked(move |b| {
            b.clipboard()
                .set_text(search_url(MIXES[selected.get()].term).as_str());
            b.set_icon_name("object-select-symbolic");
            let weak = b.downgrade();
            glib::timeout_add_local_once(std::time::Duration::from_secs(2), move || {
                if let Some(b) = weak.upgrade() {
                    b.set_icon_name("edit-copy-symbolic");
                }
            });
        });
    }
    actions.append(&dots);
    dots.set_valign(gtk::Align::Center);
    dots.set_margin_start(10);
    let Some(window) = app.window.upgrade() else {
        return;
    };
    let banner = gtk::Overlay::new();
    banner.set_child(Some(&backdrop(&window, &app.player)));
    banner.add_overlay(&hero);
    banner.set_measure_overlay(&hero, true);
    banner.set_overflow(gtk::Overflow::Hidden);
    banner.add_css_class("winter");
    app.landing.append(&banner);
    let columns = row(24);
    let main = column(14);
    main.set_hexpand(true);
    let side = column(14);
    side.set_hexpand(false);
    side.set_size_request(238, -1);
    side.add_css_class("rail");
    columns.append(&main);
    let rail = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .child(&side)
        .build();
    rail.set_size_request(252, -1);
    columns.append(&rail);
    app.landing.append(&columns);
    let recommendations = glib::clone!(
        #[weak]
        app,
        move |main: &gtk::Box| {
            if !similar.is_empty() {
                webhome::mixed(&app, main, "More of what you like", &similar, 0);
            }
            if let Some(name) = &username
                && !tailored.is_empty()
            {
                webhome::mixed(&app, main, &format!("Mixed for {name}"), &tailored, 0);
            }
        }
    );
    recommendations(&main);
    let heading = row(10);
    let title = label(
        if offline {
            "На устройстве"
        } else if personal.is_empty() {
            "Миксы по жанрам"
        } else {
            "Мои миксы"
        },
        "section-title",
    );
    title.set_hexpand(true);
    heading.append(&title);
    let cards = row(16);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .hexpand(true)
        .child(&cards)
        .build();
    for (icon, tip, forward) in [
        ("go-previous-symbolic", "Сдвинуть влево", false),
        ("go-next-symbolic", "Сдвинуть вправо", true),
    ] {
        let arrow = round_button(icon, tip);
        arrow.add_css_class("small");
        let adj = scroll.hadjustment();
        let update = glib::clone!(
            #[weak]
            arrow,
            move |a: &gtk::Adjustment| {
                arrow.set_sensitive(if forward {
                    a.value() + a.page_size() + 0.5 < a.upper()
                } else {
                    a.value() > 0.5
                });
            }
        );
        adj.connect_changed(update.clone());
        adj.connect_value_changed(update);
        arrow.connect_clicked(move |_| {
            adj.set_value(adj.value() + if forward { 340. } else { -340. })
        });
        heading.append(&arrow);
    }
    main.append(&heading);
    main.append(&scroll);
    for i in 0..card_count {
        let card = gtk::Button::new();
        card.add_css_class("mix");
        let info = column(4);
        let frame = mix_cover(app, personal.get(i), i, 154);
        frame.set_margin_bottom(6);
        let play = quick_play(&frame);
        play.set_tooltip_text(Some(&format!("Слушать · {}", titles[i].0)));
        play.connect_clicked(glib::clone!(
            #[weak]
            app,
            #[strong]
            personal,
            move |_| app.mix(i, true, &personal)
        ));
        info.append(&frame);
        for (s, class) in [(&titles[i].0, "mix-title"), (&titles[i].1, "subtitle")] {
            let text = single_line(s, class);
            text.set_max_width_chars(1);
            info.append(&text);
        }
        card.set_child(Some(&info));
        card.set_hexpand(false);
        card.connect_clicked(glib::clone!(
            #[weak]
            app,
            #[strong]
            personal,
            move |_| app.mix(i, false, &personal)
        ));
        cards.append(&card);
    }
    webhome::stations(app, &main);
    app.mix_inputs(&main);
    app.dashboard(&main, &side);
    // Keep the existing home tree alive. Only build the web view the first time
    // it becomes visible, sharing the exact same mixes and the cover cache.
    // Streamer mode uses only built-in genres, with no account, history,
    // personalized mixes, local file names, or queue titles on the home page.
    let public = column(0);
    public.add_css_class("sc-discover");
    app.landing.append(&public);
    let web = row(0);
    web.add_css_class("sc-discover");
    let webside = column(18);
    webside.add_css_class("sc-sidebar");
    app.landing.append(&web);
    let update = glib::clone!(
        #[weak]
        app,
        #[weak]
        banner,
        #[weak]
        columns,
        #[weak]
        rail,
        #[weak]
        web,
        #[weak]
        public,
        #[strong]
        webside,
        move |w: &gtk::ApplicationWindow| {
            let private = app.player.prefs.borrow().streamer;
            if private && public.first_child().is_none() {
                webhome::public_mixes(&app, &public, 0);
            }
            public.set_visible(private);
            let soundcloud = w.has_css_class("soundcloud");
            let compact = w.has_css_class("small-window");
            banner.set_visible(!private && !soundcloud && !w.has_css_class("minimal"));
            columns.set_visible(!private && !soundcloud);
            rail.set_visible(!w.has_css_class("minimal") && !compact);
            if !private && soundcloud && web.first_child().is_none() {
                webhome::populate(&app, &web, &webside, &personal, &recommendations);
            }
            webside.set_visible(!compact);
            web.set_visible(!private && soundcloud);
        }
    );
    update(&window);
    let handler = window.connect_css_classes_notify(update.clone());
    // system::watch updates avatar visibility on toggles, reset and restore.
    let privacy = app.settings.connect_visible_notify(glib::clone!(
        #[weak]
        window,
        move |_| update(&window)
    ));
    let weak = window.downgrade();
    let avatar = app.settings.downgrade();
    let handlers = Cell::new(Some((handler, privacy)));
    banner.connect_destroy(move |_| {
        if let Some((theme, privacy)) = handlers.take() {
            if let Some(w) = weak.upgrade() {
                w.disconnect(theme)
            }
            if let Some(b) = avatar.upgrade() {
                b.disconnect(privacy)
            }
        }
    });
}
impl App {
    fn mix(self: &Rc<Self>, i: usize, play: bool, personal: &[mixes::Mix]) {
        if let Some(m) = personal.get(i) {
            self.play_mix(m.clone(), play);
            return;
        }
        if self.busy.get() {
            return;
        }
        self.play_mix(mixes::Mix::genre(MIXES[i].name, MIXES[i].term), play);
    }
}
