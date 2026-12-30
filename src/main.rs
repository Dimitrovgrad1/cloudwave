#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
mod account;
mod actions;
mod authlog;
mod browse;
mod browser;
mod catalog;
mod design;
mod discord;
mod effects;
mod finder;
mod home;
mod import;
#[cfg(target_os = "windows")]
mod instance;
mod layout;
mod migration;
mod mixes;
mod navigation;
mod network;
mod oauth;
mod offline;
mod original;
mod player;
#[cfg(target_os = "linux")]
mod portal;
mod settings;
mod soundcloud;
mod stage;
mod stats;
mod system;
#[cfg(target_os = "linux")]
mod tray;
mod updater;
mod wave;
mod webframe;
use player::Player;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gtk::{gdk, gio, glib, pango, prelude::*};
use reqwest::Url;
use soundcloud::{
    CatalogItem, Session, Song, Track, cdn_url, fetch_artwork, public_link, search_url,
};

const APP_ID: &str = "io.github.cloudwave";

struct Library {
    path: PathBuf,
    links: Result<Vec<String>, String>,
}

impl Library {
    fn new() -> Self {
        Self::open(glib::user_data_dir().join("cloudwave/bookmarks.json"))
    }

    fn open(path: PathBuf) -> Self {
        let links = match std::fs::read(&path) {
            Ok(data) => serde_json::from_slice::<Vec<String>>(&data)
                .map_err(|_| "Не удалось прочитать файл закладок.".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(format!("Не удалось открыть закладки: {error}")),
        };
        Self { path, links }
    }

    fn set_bookmark(&mut self, url: &Url, saved: bool) -> Result<(), String> {
        let mut links = self.links.as_ref().map_err(Clone::clone)?.clone();
        if saved && !links.iter().any(|link| link == url.as_str()) {
            links.insert(0, url.to_string());
        }
        if !saved {
            links.retain(|link| link != url.as_str());
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let bytes = serde_json::to_vec_pretty(&links).map_err(|error| error.to_string())?;
        gio::File::for_path(&self.path)
            .replace_contents(
                &bytes,
                None,
                false,
                gio::FileCreateFlags::PRIVATE,
                gio::Cancellable::NONE,
            )
            .map_err(|error| error.to_string())?;
        self.links = Ok(links);
        Ok(())
    }
}

struct App {
    updater: updater::State,
    local_songs: RefCell<Vec<Song>>,
    imports: gtk::Box,
    nav: navigation::Navigation,
    back_button: gtk::Button,
    forward_button: gtk::Button,
    feed: gtk::Box,
    guest: Cell<bool>,
    relay_host: RefCell<Option<String>>,
    account: RefCell<account::Account>,
    cloud_epoch: Cell<u64>,
    cloud_menu: gtk::Box,
    window: glib::WeakRef<gtk::ApplicationWindow>,
    layout: Rc<layout::Layout>,
    stack: gtk::Stack,
    query: gtk::Entry,
    find: gtk::Button,
    settings: gtk::Button,
    source: gtk::Label,
    search_status: gtk::Label,
    search_modes: [gtk::ToggleButton; 3],
    landing: gtk::Box,
    filters: gtk::Box,
    results: gtk::Box,
    details: gtk::Box,
    origin: RefCell<String>,
    covers: Rc<Covers>,
    bookmark_status: gtk::Label,
    bookmark_rows: gtk::Box,
    library: RefCell<Library>,
    up: RefCell<glib::WeakRef<gtk::Box>>,
    store: Rc<mixes::Store>,
    history: RefCell<mixes::History>,
    player: Rc<Player>,
    session: Arc<Mutex<Option<Session>>>,
    api_enabled: Cell<bool>,
    busy: Cell<bool>,
}

#[derive(Default)]
struct Covers {
    ready: RefCell<VecDeque<(Url, gdk::Texture)>>,
    pending: RefCell<VecDeque<(Url, glib::WeakRef<gtk::Picture>)>>,
    active: RefCell<std::collections::HashMap<Url, Vec<glib::WeakRef<gtk::Picture>>>>,
}

impl Covers {
    fn start(self: &Rc<Self>) {
        while self.active.borrow().len() < 4 {
            let Some((url, picture)) = self.pending.borrow_mut().pop_front() else {
                break;
            };
            let Some(view) = picture.upgrade() else {
                continue;
            };
            if let Some((_, texture)) = self.ready.borrow().iter().find(|(u, _)| u == &url) {
                view.set_paintable(Some(texture));
                continue;
            }
            if let Some(waiting) = self.active.borrow_mut().get_mut(&url) {
                waiting.push(picture);
                continue;
            }
            self.active.borrow_mut().insert(url.clone(), vec![picture]);
            let covers = self.clone();
            glib::spawn_future_local(async move {
                let key = url.clone();
                let decoded = gio::spawn_blocking(move || {
                    let bytes = fetch_artwork(url)?;
                    gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok()
                })
                .await;
                let waiting = covers.active.borrow_mut().remove(&key).unwrap_or_default();
                if let Ok(Some(texture)) = decoded {
                    let mut visible = false;
                    for picture in waiting.iter().filter_map(|w| w.upgrade()) {
                        picture.set_paintable(Some(&texture));
                        visible = true;
                    }
                    if visible && texture.width() <= 512 && texture.height() <= 512 {
                        let mut cache = covers.ready.borrow_mut();
                        cache.push_front((key, texture));
                        cache.truncate(56);
                    }
                }
                covers.start();
            });
        }
    }
}

fn protocol(raw: &str) -> Option<Url> {
    let u = Url::parse(raw).ok()?;
    if u.scheme() != "cloudwave"
        || u.password().is_some()
        || !u.username().is_empty()
        || u.port().is_some()
    {
        return None;
    }
    match u.host_str()? {
        "open" => {
            let mut items = u.query_pairs().filter(|(k, _)| k == "url");
            let url = public_link(&items.next()?.1)?;
            items.next().is_none().then_some(url)
        }
        "soundcloud.com" | "on.soundcloud.com" => {
            public_link(&format!("https://{}{}", u.host_str()?, u.path()))
        }
        _ => None,
    }
}
#[test]
fn public_protocol() {
    assert_eq!(
        protocol("cloudwave://open?url=https%3A%2F%2Fsoundcloud.com%2Fband%2Fsong")
            .unwrap()
            .as_str(),
        "https://soundcloud.com/band/song"
    );
    assert!(protocol("cloudwave://soundcloud.com/band/song").is_some());
    for s in [
        "cloudwave://open?url=file:///etc/hosts",
        "cloudwave://open?url=https://soundcloud.com.evil/a/b",
        "cloudwave://open?url=https://soundcloud.com/a/b&url=http://localhost/",
    ] {
        assert!(protocol(s).is_none())
    }
}

fn main() -> glib::ExitCode {
    // libmpv requires the C numeric locale.
    gtk::disable_setlocale();
    glib::set_application_name("CloudWave");
    let application = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    application.connect_open(|application, files, _| {
        application.activate();
        let Some(file) = files.first() else { return };
        if let Some(link) = protocol(&file.uri()) {
            application.activate_action("open-link", Some(&link.as_str().to_variant()));
        }
    });
    application.connect_activate(|application| {
        if let Some(window) = application.active_window() {
            window.present();
            return;
        }
        build(application);
    });
    #[cfg(target_os = "windows")]
    let Some(_instance) = instance::register(&application) else {
        return glib::ExitCode::SUCCESS;
    };
    application.run()
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .build();
    label.add_css_class(class);
    label.set_visible(!text.is_empty());
    label.connect_label_notify(|label| label.set_visible(!label.label().is_empty()));
    label
}

fn column(gap: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, gap)
}

fn row(gap: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, gap)
}

fn glyph_button(icon: &str, tip: &str, class: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.set_tooltip_text(Some(tip));
    b.set_valign(gtk::Align::Center);
    b.add_css_class(class);
    b
}

fn icon_button(icon: &str, title: &str, class: &str) -> gtk::Button {
    let button = gtk::Button::new();
    button.add_css_class(class);
    button.set_tooltip_text(Some(title));
    let content = row(9);
    content.append(&gtk::Image::from_icon_name(icon));
    let title = label(title, "button-label");
    title.set_wrap(false);
    content.append(&title);
    button.set_child(Some(&content));
    button
}

fn round_button(icon: &str, tip: &str) -> gtk::Button {
    glyph_button(icon, tip, "round")
}

fn single_line(text: &str, class: &str) -> gtk::Label {
    let l = label(text, class);
    l.set_wrap(false);
    l.set_ellipsize(pango::EllipsizeMode::End);
    l.set_tooltip_text(Some(text));
    l
}

fn page() -> gtk::Box {
    let page = column(16);
    page.add_css_class("page");
    page
}

fn scroller(child: &gtk::Box) -> gtk::ScrolledWindow {
    child.set_margin_bottom(112);
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(child)
        .build()
}

fn build(application: &gtk::Application) -> Rc<App> {
    migration::run();
    gtk::Window::set_default_icon_name(APP_ID);
    let app = build_window(application, true);
    original::bind(&app);
    let action = gio::SimpleAction::new("open-link", Some(glib::VariantTy::STRING));
    action.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, param| {
            let Some(url) = param.and_then(|v| v.str()).and_then(public_link) else {
                return;
            };
            glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
                if app.busy.get() {
                    return glib::ControlFlow::Continue;
                }
                app.query.set_text(url.as_str());
                app.submit();
                glib::ControlFlow::Break
            });
        }
    ));
    application.add_action(&action);
    app
}

fn build_window(application: &gtk::Application, connect: bool) -> Rc<App> {
    let layout = Rc::new(layout::Layout::new(connect));
    let (width, height) = layout::initial_size();
    let window = gtk::ApplicationWindow::builder()
        .application(application)
        .title("CloudWave")
        .default_width(width)
        .default_height(height)
        .build();
    window.add_css_class("cloudwave");
    window.set_icon_name(Some(APP_ID));
    window.set_overflow(gtk::Overflow::Hidden);
    window.set_size_request(850, 460);
    let hidden = column(0);
    hidden.set_visible(false);
    window.set_titlebar(Some(&hidden));
    let overlay = gtk::Overlay::new();
    let background = gtk::DrawingArea::new();
    overlay.add_css_class("opaque-root");
    overlay.set_child(Some(&background));
    let root = column(0);
    overlay.add_overlay(&root);
    overlay.set_measure_overlay(&root, true);
    window.set_child(Some(&overlay));
    let handle = gtk::WindowHandle::new();
    let header = row(6);
    header.add_css_class("toolbar");
    handle.add_css_class("web-ribbon");
    handle.set_child(Some(&webframe::center(&window, &header, false)));
    root.append(&handle);
    let back_button = gtk::Button::from_icon_name("go-previous-symbolic");
    back_button.set_tooltip_text(Some("Назад · Alt+←"));
    back_button.add_css_class("bare");
    back_button.set_sensitive(false);
    header.append(&back_button);
    let forward_button = glyph_button("go-next-symbolic", "Вперёд · Alt+→", "bare");
    forward_button.set_sensitive(false);
    header.append(&forward_button);
    let brand = row(6);
    brand.set_valign(gtk::Align::Center);
    let cw_mark = home::mark();
    brand.append(&cw_mark);
    let sc_mark = webframe::logo();
    brand.append(&sc_mark);
    let brand_name = label("CloudWave", "brand");
    brand.append(&brand_name);
    window.connect_css_classes_notify(glib::clone!(
        #[weak]
        brand_name,
        #[weak]
        cw_mark,
        #[weak]
        sc_mark,
        move |w| {
            let web = w.has_css_class("soundcloud");
            brand_name.set_visible(!web && !w.has_css_class("small-window"));
            cw_mark.set_visible(!web);
            sc_mark.set_visible(web);
        }
    ));
    let home_button = gtk::Button::new();
    home_button.set_child(Some(&brand));
    home_button.add_css_class("web-home");
    home_button.add_css_class("bare");
    home_button.set_tooltip_text(Some("На главную"));
    header.append(&home_button);
    let stack = gtk::Stack::builder()
        .hexpand(true)
        .vexpand(true)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .build();
    stack.connect_visible_child_name_notify(glib::clone!(
        #[weak]
        background,
        move |s| {
            background.set_visible(s.visible_child_name().as_deref() == Some("home"));
        }
    ));
    stack.set_transition_type(gtk::StackTransitionType::None);
    root.append(&webframe::center(&window, &stack, true));
    let tabs = row(0);
    tabs.add_css_class("tabs");
    tabs.set_valign(gtk::Align::Center);
    header.append(&tabs);
    for (name, title) in [
        ("home", "Главная"),
        ("feed", "Лента"),
        ("bookmarks", "Медиатека"),
    ] {
        let nav = gtk::Button::with_label(title);
        nav.add_css_class("nav-button");
        nav.connect_clicked(glib::clone!(
            #[weak]
            stack,
            move |_| stack.set_visible_child_name(name)
        ));
        stack.connect_visible_child_name_notify(glib::clone!(
            #[weak]
            nav,
            move |s| {
                if s.visible_child_name().as_deref() == Some(name) {
                    nav.add_css_class("current")
                } else {
                    nav.remove_css_class("current")
                }
            }
        ));
        tabs.append(&nav);
    }
    let space = row(0);
    space.set_hexpand(true);
    header.append(&space);
    let query = gtk::Entry::builder()
        .placeholder_text("Поиск в SoundCloud")
        .primary_icon_name("system-search-symbolic")
        .max_length(600)
        .width_chars(6)
        .build();
    query.set_tooltip_text(Some("Трек, исполнитель или ссылка SoundCloud  ·  Ctrl K"));
    query.connect_icon_release(|q, pos| match pos {
        _ if q.has_css_class("web-query") => q.emit_activate(),
        gtk::EntryIconPosition::Secondary => {
            q.set_text("");
            q.grab_focus();
        }
        _ => q.emit_activate(),
    });
    let search = gtk::Overlay::new();
    query.set_hexpand(true);
    query.set_valign(gtk::Align::Center);
    query.add_css_class("search-entry");
    search.set_child(Some(&query));
    let hint = label("Ctrl K", "shortcut");
    hint.set_wrap(false);
    hint.set_margin_end(18);
    hint.set_can_target(false);
    hint.set_halign(gtk::Align::End);
    query.connect_changed(glib::clone!(
        #[weak]
        hint,
        move |q| {
            if q.has_css_class("web-query") {
                return;
            }
            let empty = q.text().is_empty();
            hint.set_visible(empty && q.width() > 210);
            q.set_secondary_icon_name(if empty {
                None
            } else {
                Some("edit-clear-symbolic")
            });
        }
    ));
    search.add_overlay(&hint);
    window.connect_css_classes_notify(glib::clone!(
        #[weak]
        query,
        #[weak]
        header,
        #[weak]
        space,
        #[weak]
        hint,
        move |w| {
            let web = w.has_css_class("soundcloud");
            space.set_visible(!web);
            header.set_spacing(if web {
                0
            } else if w.has_css_class("small-window") {
                6
            } else if w.has_css_class("compact") {
                10
            } else {
                18
            });
            if web {
                query.add_css_class("web-query");
                query.set_primary_icon_name(None);
                query.set_secondary_icon_name(Some("system-search-symbolic"));
                query.set_placeholder_text(Some("Поиск"));
            } else {
                query.remove_css_class("web-query");
                query.set_primary_icon_name(Some("system-search-symbolic"));
                query.set_secondary_icon_name(
                    (!query.text().is_empty()).then_some("edit-clear-symbolic"),
                );
            }
            hint.set_visible(
                !web && !w.has_css_class("compact")
                    && query.text().is_empty()
                    && query.width() > 220,
            );
        }
    ));

    let search_slot = row(0);
    search_slot.set_hexpand(true);
    search_slot.append(&search);
    header.append(&search_slot);
    window.add_css_class("compact");
    window.add_css_class("small-window");
    let resize = gtk::DrawingArea::new();
    resize.set_can_target(false);
    overlay.add_overlay(&resize);
    resize.connect_resize(glib::clone!(
        #[weak]
        window,
        #[weak]
        header,
        #[weak]
        query,
        #[weak]
        hint,
        move |_, w, h| {
            let compact = w < 1240;
            glib::idle_add_local_once(move || {
                if compact {
                    window.add_css_class("compact")
                } else {
                    window.remove_css_class("compact")
                }
                if w < 1000 || h < 660 {
                    window.add_css_class("small-window");
                } else {
                    window.remove_css_class("small-window");
                }
                if h < 770 || h * 10 < w * 6 {
                    window.add_css_class("short")
                } else {
                    window.remove_css_class("short")
                }
                if w >= 1330 && h >= 860 {
                    window.add_css_class("wide")
                } else {
                    window.remove_css_class("wide")
                }
                if window.has_css_class("soundcloud") {
                    return;
                }
                header.set_spacing(if w < 1000 {
                    6
                } else if compact {
                    10
                } else {
                    18
                });
                query.set_placeholder_text(Some(if compact {
                    "Поиск"
                } else {
                    "Поиск в SoundCloud"
                }));
                hint.set_visible(!compact && query.text().is_empty() && query.width() > 220);
            });
        }
    ));
    let find = gtk::Button::with_label("Найти");
    let theme = round_button("weather-clear-symbolic", "Сменить тему");
    theme.set_label("☼");
    theme.add_css_class("small");
    theme.add_css_class("theme");
    header.append(&theme);
    design::init(&window, &theme, connect);
    let settings = gtk::Button::new();
    settings.set_valign(gtk::Align::Center);
    settings.add_css_class("avatar");
    settings.set_overflow(gtk::Overflow::Hidden);
    settings.set_child(Some(&home::fixed_art(include_bytes!("art/photo1.jpg"), 40)));
    settings.set_tooltip_text(Some("Мой профиль"));
    let preferences = gtk::Button::from_icon_name("emblem-system-symbolic");
    preferences.set_tooltip_text(Some("Настройки"));
    preferences.add_css_class("bare");
    header.append(&preferences);
    let avatar_slot = row(0);
    avatar_slot.append(&settings);
    header.append(&avatar_slot);
    for (symbol, tip) in [
        ("—", "Свернуть"),
        ("□", "Развернуть или восстановить"),
        ("×", "Закрыть"),
    ] {
        let button = gtk::Button::with_label(symbol);
        button.add_css_class("bare");
        button.add_css_class("caption");
        button.set_tooltip_text(Some(tip));
        button.connect_clicked(glib::clone!(
            #[weak]
            window,
            move |_| match symbol {
                "—" => window.minimize(),
                "□" if window.is_maximized() => window.unmaximize(),
                "□" => window.maximize(),
                _ => window.close(),
            }
        ));
        header.append(&button);
    }
    let landing = column(14);
    landing.add_css_class("landing");
    stack.add_named(&scroller(&landing), Some("home"));
    let feed_page = page();
    let feed_body = column(5);
    feed_page.append(&feed_body);
    stack.add_named(&scroller(&feed_page), Some("feed"));
    let search_page = page();
    let feed = row(12);
    let heading = label("Поиск", "heading");
    heading.set_hexpand(true);
    feed.append(&heading);
    let source = label("Подключение…", "connection-status");
    feed.append(&source);
    let credit = player::logo(include_bytes!("powered-by.png"));
    feed.append(&credit);
    search_page.append(&feed);
    let modes = row(8);
    modes.add_css_class("artist-tabs");
    let search_modes = ["Треки", "Исполнители", "Плейлисты"].map(gtk::ToggleButton::with_label);
    for button in &search_modes {
        modes.append(button);
    }
    search_modes[1].set_group(Some(&search_modes[0]));
    search_modes[2].set_group(Some(&search_modes[0]));
    search_modes[0].set_active(true);
    search_page.append(&modes);
    let search_status = label("Найди трек или выбери жанр", "results-heading");
    search_page.append(&search_status);
    let quick = row(8);
    for (title, term) in [
        ("Эмбиент", "ambient"),
        ("Хаус", "house"),
        ("Драм-н-бейс", "drum and bass"),
        ("Хип-хоп", "hip hop"),
    ] {
        let button = gtk::Button::with_label(title);
        button.connect_clicked(glib::clone!(
            #[weak]
            query,
            #[weak]
            find,
            move |_| {
                if find.is_sensitive() {
                    query.set_text(term);
                    find.emit_clicked();
                }
            }
        ));
        quick.append(&button);
    }
    search_page.append(&quick);
    let results = column(0);
    let search_body = row(14);
    let filters = column(4);
    filters.set_visible(false);
    results.set_hexpand(true);
    search_body.append(&filters);
    search_body.append(&results);
    search_page.append(&search_body);
    stack.add_named(&scroller(&search_page), Some("search"));
    let details = page();
    stack.add_named(&scroller(&details), Some("details"));
    let bookmark_page = page();

    let actions = row(10);
    let heading = label("Медиатека", "heading");
    heading.set_hexpand(true);
    actions.append(&heading);
    let vk = gtk::Button::with_label("Перенести плейлист");
    vk.set_tooltip_text(Some("ВК, Spotify, Яндекс Музыка, SoundCloud или файл"));
    let local = glyph_button("folder-music-symbolic", "Добавить аудиофайлы", "bare");
    actions.append(&vk);
    actions.append(&local);
    bookmark_page.append(&actions);
    let imports = column(8);
    bookmark_page.append(&imports);
    let cloud_menu = column(12);
    bookmark_page.append(&cloud_menu);
    let bookmark_status = label("", "subtitle");
    let bookmark_rows = column(0);
    bookmark_rows.add_css_class("track-list");
    bookmark_page.append(&bookmark_status);
    bookmark_page.append(&bookmark_rows);
    stack.add_titled(&scroller(&bookmark_page), Some("bookmarks"), "Закладки");

    let session = Arc::new(Mutex::new(None));
    let player = Player::new(session.clone());
    let strip = webframe::center(&window, &player.bar, false);
    strip.add_css_class("web-player-strip");
    root.append(&strip);

    let app = Rc::new(App {
        updater: Default::default(),
        local_songs: Default::default(),
        imports,
        guest: Cell::new(false),
        relay_host: RefCell::default(),
        nav: Default::default(),
        back_button,
        forward_button,
        feed: feed_body,
        account: RefCell::default(),
        cloud_epoch: Cell::new(0),
        cloud_menu,
        window: window.downgrade(),
        layout,
        stack,
        query,
        find,
        settings,
        source,
        search_status,
        search_modes,
        landing,
        filters,
        results,
        details,
        origin: RefCell::new("home".into()),
        covers: Rc::new(Covers::default()),
        bookmark_status,
        bookmark_rows,
        library: RefCell::new(if connect {
            Library::new()
        } else {
            Library {
                path: PathBuf::new(),
                links: Ok(vec![
                    "https://soundcloud.com/test/after-dark".into(),
                    "https://soundcloud.com/test/morning-glow".into(),
                    "https://soundcloud.com/test/night-drive".into(),
                ]),
            }
        }),
        up: Default::default(),
        store: player.store.clone(),
        history: RefCell::new(if connect {
            mixes::History::open(glib::user_data_dir().join("cloudwave/history.json"))
        } else {
            mixes::History::default()
        }),
        player,
        session,
        api_enabled: Cell::new(false),
        busy: Cell::new(false),
    });

    vk.connect_clicked(glib::clone!(
        #[weak]
        app,
        move |_| app.import_vk()
    ));
    local.connect_clicked(glib::clone!(
        #[weak]
        app,
        move |_| app.pick_local()
    ));
    for (index, button) in app.search_modes.iter().enumerate() {
        button.connect_clicked(glib::clone!(#[weak] app, move |_| {
            match index {
                0 => app.search(None, false),
                _ => app.search_more(index == 2),
            }
        }));
    }
    app.search_modes[0].bind_property("active", &quick, "visible").sync_create().build();
    webframe::links(
        &header,
        &app,
        &theme,
        &preferences,
        &search_slot,
        &avatar_slot,
    );
    app.bind_navigation(&home_button);
    app.search_hints();
    preferences.connect_clicked(glib::clone!(
        #[weak]
        app,
        move |_| app.show_settings(0)
    ));
    credit.connect_clicked(glib::clone!(
        #[weak]
        app,
        move |_| {
            open_url(
                &Url::parse("https://soundcloud.com").unwrap(),
                &app.search_status,
            );
        }
    ));
    app.find.connect_clicked(glib::clone!(
        #[weak]
        app,
        move |_| app.submit()
    ));
    app.query.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_| app.submit()
    ));
    app.settings.connect_clicked(glib::clone!(
        #[weak]
        app,
        move |_| app.my_profile()
    ));
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        app,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, modifiers| {
            if app
                .window
                .upgrade()
                .is_some_and(|w| w.has_css_class("site-open"))
            {
                return glib::Propagation::Proceed;
            }
            if key == gdk::Key::Right && modifiers.contains(gdk::ModifierType::ALT_MASK) {
                app.travel(true);
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::Left && modifiers.contains(gdk::ModifierType::ALT_MASK) {
                app.back();
                return glib::Propagation::Stop;
            }
            if modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
                let zoom = match key {
                    gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => {
                        Some(app.layout.percent() + 10)
                    }
                    gdk::Key::minus | gdk::Key::KP_Subtract => Some(app.layout.percent() - 10),
                    gdk::Key::_0 | gdk::Key::KP_0 => Some(100),
                    _ => None,
                };
                if let Some(zoom) = zoom {
                    app.layout.set(zoom);
                    return glib::Propagation::Stop;
                }
            }
            if key == gdk::Key::Escape && app.window.upgrade().is_some_and(|w| w.is_fullscreen()) {
                if let Some(window) = app.window.upgrade() {
                    window.unfullscreen();
                }
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::Escape
                && app.stack.visible_child_name().as_deref() == Some("details")
            {
                app.back();
                return glib::Propagation::Stop;
            }
            if matches!(key, gdk::Key::l | gdk::Key::k)
                && modifiers.contains(gdk::ModifierType::CONTROL_MASK)
            {
                app.query.grab_focus();
                app.query.select_region(0, -1);
                return glib::Propagation::Stop;
            }
            let typing = app
                .window
                .upgrade()
                .and_then(|w| gtk::prelude::GtkWindowExt::focus(&w))
                .is_some_and(|w| w.is::<gtk::Editable>() || w.is::<gtk::TextView>());
            if !typing && app.player.shortcut(key, modifiers) {
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    ));
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    window.add_controller(keys);
    window.connect_destroy(glib::clone!(
        #[strong]
        app,
        move |_| {
            app.player.save_queue();
            app.player.stop();
        }
    ));

    if !connect {
        app.render_bookmarks();
        home::populate(&app);
    }
    if connect {
        let weak = Rc::downgrade(&app);
        app.player.on_queue.replace(Some(Box::new(move || {
            if let Some(app) = weak.upgrade() {
                app.mix_step();
                app.update_up();
                app.refresh_queue_view()
            }
        })));
        let generation = Cell::new(0);
        let played = Cell::new(0.0_f64);
        let previous = Cell::new(0.0_f64);
        app.player.seek.connect_value_changed(glib::clone!(
            #[weak]
            app,
            move |seek| {
                let current = app.player.generation_id();
                if generation.replace(current) != current {
                    played.set(0.);
                    previous.set(0.);
                }
                let step = seek.value() - previous.replace(seek.value());
                if step > 0. && step < 1. && played.get() < 8. {
                    played.set(played.get() + step);
                    if played.get() >= 8.
                        && let Some(song) = app.player.song()
                    {
                        app.history.borrow_mut().record(&song);
                        app.nav.history_changed.set(true);
                    }
                }
            }
        ));
    }
    app.bind_player();
    app.player_actions();
    if connect {
        system::watch(&app, &window);
        updater::watch(&app);
        stats::watch(&app);
        #[cfg(target_os = "linux")]
        if let Some(bus) = application.dbus_connection() {
            tray::register(&bus, &window, &app.player);
            let _ = player::mpris::register(&app.player, &bus);
        }
        app.player.discord.watch(&app.player);
        app.store
            .open(glib::user_data_dir().join("cloudwave/mixes.json"));
        app.load_credentials();
    } else {
        app.set_api_ready(false);
    }
    window.present();
    app
}

impl App {
    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        for button in &self.search_modes { button.set_sensitive(!busy); }
        self.find.set_sensitive(!busy);
        self.settings.set_sensitive(!busy);
    }

    fn set_api_ready(&self, enabled: bool) {
        self.api_enabled.set(enabled);
        if enabled {
            self.source.add_css_class("connected");
        } else {
            self.source.remove_css_class("connected");
        }
        self.source.set_label(if self.guest.get() {
            "Войти через SoundCloud"
        } else if enabled {
            "Подключён"
        } else {
            "Поиск в браузере"
        });
    }

    fn load_credentials(self: &Rc<Self>) {
        self.set_busy(true);
        let app = self.clone();
        glib::spawn_future_local(async move {
            let session = app.session.clone();
            let result = gio::spawn_blocking(move || {
                let mut api = Session::load()?;
                let retry_notice = api
                    .as_mut()
                    .filter(|s| s.pending_profile())
                    .and_then(|s| s.complete_sign_in().err());
                let ready = (
                    api.is_some(),
                    api.as_ref().and_then(Session::profile),
                    api.as_ref().and_then(Session::relay_host),
                    retry_notice,
                );
                *session.lock().map_err(|_| "Ошибка подключения к API.")? = api;
                Ok::<_, String>(ready)
            })
            .await;
            app.set_busy(false);
            match result {
                Ok(Ok((enabled, user, relay, retry_notice))) => {
                    if let Some(reason) = retry_notice {
                        app.account.borrow_mut().notice = reason;
                    }
                    app.guest.set(relay.is_some() && user.is_none());
                    app.relay_host.replace(relay);
                    app.set_api_ready(enabled);
                    if user.is_some() {
                        app.profile_changed(user);
                        return;
                    }
                }
                Ok(Err(message)) => {
                    app.account.borrow_mut().notice = message;
                    app.set_api_ready(false);
                }
                _ => app.set_api_ready(false),
            }
            app.player.restore_queue();
            app.render_bookmarks();
            home::populate(&app);
        });
    }

    fn submit(self: &Rc<Self>) {
        let text = self.query.text();
        let query = text.trim();
        if query.starts_with('@') {
            self.search_modes[1].set_active(true);
        }
        if !query.contains("://") && !query.starts_with("soundcloud.com/") {
            if self.search_modes[1].is_active() || self.search_modes[2].is_active() {
                self.search_more(self.search_modes[2].is_active());
                return;
            }
        }
        self.search(None, false);
    }
    fn search(self: &Rc<Self>, mix: Option<&'static str>, autoplay: bool) {
        if self.busy.get() {
            return;
        }
        let entry = self.query.text();
        let query = entry.trim();
        if mix.is_none() && self.link(query) {
            return;
        }
        if query.is_empty() {
            self.query.grab_focus();
            return;
        }
        if self.pin_mix(query) {
            return;
        }
        self.search_modes[0].set_active(true);
        let local = if mix.is_none() && !query.contains("://") {
            self.local_matches(query)
        } else {
            vec![]
        };
        if self.guest.get() && (mix.is_some() || query.contains("://")) {
            self.edit_settings();
            return;
        }
        self.reset_results();
        self.stack.set_visible_child_name("search");
        self.scroll_top();
        if !local.is_empty() {
            let songs = Rc::new(local);
            self.results
                .append(&label("На устройстве", "section-title"));
            for (i, song) in songs.iter().enumerate() {
                self.results.append(&self.track_row(
                    song.clone(),
                    None,
                    Some((songs.clone(), i)),
                    None,
                    false,
                ));
            }
            self.search_status.set_label(&format!("Найдено на устройстве · {}", songs.len()));
            self.results.append(&label("SoundCloud", "section-title"));
        }
        if self.guest.get() || !self.api_enabled.get() {
            if self.results.first_child().is_none() {
                self.search_status.set_label("Поиск по сайту SoundCloud доступен без входа в CloudWave.");
            }
            self.results.append(&original::web_button(self, "Искать в веб-плеере CloudWave", search_url(query)));
            let login = gtk::Button::with_label("Войти через SoundCloud");
            login.set_halign(gtk::Align::Start);
            login.connect_clicked(glib::clone!(#[weak(rename_to=app)] self, move |_| app.edit_settings()));
            self.results.append(&login);
            return;
        }
        if self.api_enabled.get()
            && let Some(url) = browse::artist_url(query).or_else(|| browse::artist_url(&format!("https://{query}")))
        {
            let body = column(6);
            self.results.append(&body);
            self.request(
                &body,
                move |api| api.user_link(&url),
                |app, body, user| {
                    if body.root().is_some()
                        && app.stack.visible_child_name().as_deref() == Some("search")
                    {
                        app.artist(user);
                    } else {
                        body.append(&app.person(&user));
                    }
                },
            );
            return;
        }
        if let Some(url) = public_link(query) {
            if self.api_enabled.get() {
                self.open_item(Song {
                    artwork: None,
                    title: link_title(&url),
                    author: String::new(),
                    url,
                    urn: None,
                });
                return;
            }
            self.search_status.set_label("Ссылка SoundCloud");
            self.results.append(&self.track_row(
                Song {
                    artwork: None,
                    title: link_title(&url),
                    author: "SoundCloud".into(),
                    url,
                    urn: None,
                },
                None,
                None,
                None,
                false,
            ));
            return;
        }
        if query.contains("://") {
            self.search_status
                .set_label("Вставь HTTPS-ссылку на трек или плейлист SoundCloud.");
            return;
        }
        self.set_busy(true);
        self.search_status.set_label("Ищу в каталоге SoundCloud…");
        let app = self.clone();
        let query = query.to_owned();
        let local = if mix.is_none() {
            app.known_tracks()
        } else {
            vec![]
        };
        glib::spawn_future_local(async move {
            let session = app.session.clone();
            let request = query.clone();
            let result = gio::spawn_blocking(move || {
                session
                    .lock()
                    .map_err(|_| "Ошибка подключения к API.")?
                    .as_mut()
                    .ok_or("Войди через SoundCloud.")?
                    .search(&request)
            })
            .await;
            app.set_busy(false);
            match result {
                Ok(Ok(tracks)) => {
                    let tracks = finder::combine(&query, local, tracks);
                    let count = if mix.is_none() && !autoplay {
                        app.artist_suggestion(&query, &tracks);
                        app.filtered(tracks)
                    } else {
                        app.tracks(&app.results, &tracks, true, autoplay)
                    };
                    app.search_status.set_label(&if count == 0 {
                        "Треки не найдены.".into()
                    } else if let Some(name) = mix {
                        format!("{name}  ·  {count}")
                    } else {
                        format!("Найдено: {count}  ·  {query}")
                    });
                }
                other => {
                    let error = other
                        .ok()
                        .and_then(Result::err)
                        .unwrap_or_else(|| "Ошибка поиска.".into());
                    app.search_status.set_label(&error);
                    app.results.append(&original::web_button(
                        &app,
                        "Искать в веб-плеере CloudWave",
                        search_url(&query),
                    ));
                    let fallback = gtk::Button::with_label("Искать в браузере");
                    fallback.set_halign(gtk::Align::Start);
                    let status = app.search_status.clone();
                    let link = search_url(&query);
                    fallback.connect_clicked(move |_| open_url(&link, &status));
                    app.results.append(&fallback);
                    let known = finder::combine(&query, local, vec![]);
                    if !known.is_empty() {
                        app.results.append(&label("Из медиатеки", "section-title"));
                        app.filtered(known);
                    }
                }
            }
        });
    }

    fn render_bookmarks(self: &Rc<Self>) {
        self.render_lists();
        clear(&self.bookmark_rows);
        let bookmarks = self.library.borrow().links.clone();
        match bookmarks {
            Ok(links) => {
                self.bookmark_status.set_label(if links.is_empty() {
                    ""
                } else {
                    "Закладки на устройстве"
                });
                for url in links.iter().filter_map(|link| public_link(link)) {
                    self.bookmark_rows.append(&self.track_row(
                        Song {
                            artwork: None,
                            title: link_title(&url),
                            author: "SoundCloud".into(),
                            url,
                            urn: None,
                        },
                        None,
                        None,
                        None,
                        true,
                    ));
                }
            }
            Err(error) => self.bookmark_status.set_label(&error),
        }
    }

    fn edit_settings(self: &Rc<Self>) {
        self.show_settings(2)
    }
    fn show_settings(self: &Rc<Self>, category: u32) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let dialog = gtk::Window::builder()
            .transient_for(&window)
            .modal(true)
            .title("Настройки CloudWave")
            .default_width((window.width() - 54).clamp(600, 960))
            .default_height((window.height() - 80).clamp(420, 720))
            .destroy_with_parent(true)
            .build();
        dialog.add_css_class("cloudwave");
        design::inherit(&window, &dialog);

        let content = page();
        let zoom = row(8);
        let title = label("Масштаб", "track-title");
        title.set_hexpand(true);
        zoom.append(&title);
        let smaller = gtk::Button::with_label("−");
        let larger = gtk::Button::with_label("+");
        smaller.set_tooltip_text(Some("Уменьшить масштаб"));
        larger.set_tooltip_text(Some("Увеличить масштаб"));
        let reset = gtk::Button::with_label(&format!("{} %", self.layout.percent()));
        reset.set_tooltip_text(Some("Сбросить до 100 %"));
        for (button, delta) in [(&smaller, -10), (&reset, 0), (&larger, 10)] {
            zoom.append(button);
            let layout = self.layout.clone();
            button.connect_clicked(glib::clone!(
                #[weak]
                reset,
                move |_| {
                    layout.set(if delta == 0 {
                        100
                    } else {
                        layout.percent() + delta
                    });
                    reset.set_label(&format!("{} %", layout.percent()));
                }
            ));
        }
        content.append(&zoom);
        design::cards(&window, &dialog, &content);
        settings::build(self, &dialog, content, category);
        dialog.present();
    }
}

fn clear(list: &gtk::Box) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

fn link_title(url: &Url) -> String {
    let slug = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .filter(|segment| !segment.is_empty())
        .unwrap_or("SoundCloud");
    glib::uri_unescape_string(slug, None::<&str>)
        .as_deref()
        .unwrap_or(slug)
        .replace(['-', '_'], " ")
}

fn format_duration(milliseconds: u64) -> String {
    let seconds = milliseconds / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn open_url(url: &Url, status: &gtk::Label) {
    let url = url.clone();
    let status = status.clone();
    glib::spawn_future_local(async move {
        if !gio::spawn_blocking(move || browser::open(&url))
            .await
            .unwrap_or(false)
        {
            status.set_label("Не удалось открыть ссылку. Проверь браузер по умолчанию для HTTPS.");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find_play(widget: &gtk::Widget) -> Option<gtk::Button> {
        if widget.has_css_class("play") {
            return widget.clone().downcast::<gtk::Button>().ok();
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            if let Some(b) = find_play(&c) {
                return Some(b);
            }
            child = c.next_sibling();
        }
        None
    }

    #[test]
    #[ignore = "требуется графическая сессия Linux, работает без сети"]
    fn offline_window() {
        gtk::disable_setlocale();
        gtk::test_synced(|| {
            let application = gtk::Application::builder()
                .application_id(APP_ID)
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            application.register(gio::Cancellable::NONE).unwrap();
            let app = build_window(&application, false);
            let window = app.window.upgrade().unwrap();
            if let Some(width) = std::env::var("VOLNA_TEST_WIDTH")
                .ok()
                .and_then(|s| s.parse::<i32>().ok())
            {
                window.set_visible(false);
                window.set_default_size(
                    width,
                    std::env::var("VOLNA_TEST_HEIGHT")
                        .ok()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(width * 940 / 1440),
                );
                window.present();
            }
            if let Some(z) = std::env::var("VOLNA_TEST_ZOOM")
                .ok()
                .and_then(|v| v.parse().ok())
            {
                app.layout.set(z);
            }
            let pause = || glib::timeout_future(std::time::Duration::from_millis(400));
            glib::MainContext::default().block_on(async {
                pause().await;
                assert_eq!(app.stack.visible_child_name().as_deref(),Some("home"));
                let scroll=app.stack.visible_child().and_downcast::<gtk::ScrolledWindow>().unwrap();
                eprintln!("Window {}x{}, home overflow {:.0}",window.width(),window.height(),scroll.vadjustment().upper()-scroll.vadjustment().page_size());
                for _ in 0..10{
                    if window.has_css_class("small-window")== (window.width()<1000||window.height()<660)
                        && window.has_css_class("compact")==(window.width()<1240){break;}
                    glib::timeout_future(std::time::Duration::from_millis(100)).await;
                }
                assert_eq!(window.has_css_class("compact"),window.width()<1240);
                assert_eq!(window.has_css_class("small-window"),window.width()<1000||window.height()<660);
                pause().await;
                save_preview(&window,"VOLNA_TEST_HOME");
                let t:Track=serde_json::from_str(r#"{"title":"Phase Shift","waveform_url":"https://wave.sndcdn.com/offline-test.json","urn":"soundcloud:tracks:1","permalink_url":"https://soundcloud.com/demo/phase-shift","duration":227000,"user":{"username":"Haze Theory"},"genre":"Electronic","comment_count":2,"playback_count":1284}"#).unwrap();
                let song=t.song().unwrap();
                app.stack.set_visible_child_name("search");
                assert_eq!(app.tracks(&app.results,std::slice::from_ref(&t),false,false),1);
                let line=app.results.first_child().unwrap();
                let info=line.first_child().unwrap().next_sibling().unwrap().next_sibling().unwrap().downcast::<gtk::Button>().unwrap();
                info.emit_clicked();
                assert_eq!(app.stack.visible_child_name().as_deref(),Some("details"));
                assert!(find_play(&app.details.clone().upcast()).is_some());
                pause().await;
                let panels=app.details.last_child().unwrap().last_child().unwrap();
                let comments=panels.first_child().unwrap().downcast::<gtk::Box>().unwrap();
                let station=panels.last_child().unwrap().downcast::<gtk::Box>().unwrap();
                for pane in [&comments,&station]{
                    while pane.last_child()!=pane.first_child(){pane.remove(&pane.last_child().unwrap())}
                }
                app.comments(&comments,song,serde_json::from_str(r#"{"collection":[{"timestamp":"38000","body":"Дождался полной версии. Как красиво вступает бас!","user":{"username":"mira"}},{"timestamp":81000,"body":"Этот момент хочется слушать по кругу.","user":{"username":"niko"}}]}"#).unwrap());
                let tracks:Vec<_>=["Inner Space","Halftone","Still Life"].iter().enumerate().map(|(i,name)|{
                    let mut other=t.clone();other.title=name.to_string();other.permalink_url=format!("https://soundcloud.com/demo/{i}");other
                }).collect();
                assert_eq!(app.tracks(&station,&tracks,true,false),3);
                pause().await;save_preview(&window,"VOLNA_TEST_DETAIL");
                window.add_css_class("light");pause().await;save_preview(&window,"VOLNA_TEST_LIGHT");
                // A short PCM fixture drives the same libmpv event loop as streamed tracks.
                let path=std::env::temp_dir().join(format!("cloudwave-{}.wav",glib::uuid_string_random()));
                let mut pcm=Vec::new();
                pcm.extend(b"RIFF");pcm.extend(32036_u32.to_le_bytes());pcm.extend(b"WAVEfmt ");
                pcm.extend(16_u32.to_le_bytes());pcm.extend([1,0,1,0]);
                pcm.extend(8000_u32.to_le_bytes());pcm.extend(16000_u32.to_le_bytes());
                pcm.extend([2,0,16,0]);pcm.extend(b"data");pcm.extend(32000_u32.to_le_bytes());
                pcm.resize(32044,0);
                std::fs::write(&path,pcm).unwrap();
                app.player.local_audio.replace(Some(Url::from_file_path(&path).unwrap()));
                app.player.fail_first.set(true);
                let before=app.player.generation_id();
                let play=find_play(&station.clone().upcast()).unwrap();
                play.emit_clicked();
                wait_for_playback(&app.player).await;
                assert_eq!(app.player.generation_id(),before+2,"failed stream must retry once");
                assert_eq!(app.player.queue().unwrap().1,0);
                assert!(app.player.shortcut(gdk::Key::space,gdk::ModifierType::empty()));
                let vol=app.player.volume.value();
                app.player.mute.emit_clicked();assert_eq!(app.player.volume.value(),0.);
                app.player.mute.emit_clicked();assert_eq!(app.player.volume.value(),vol);
                let menu=app.player.bar.last_child().unwrap().prev_sibling().unwrap().downcast::<gtk::MenuButton>().unwrap();
                menu.popup();
                let panel=menu.popover().unwrap().child().unwrap();
                let presets=panel.last_child().unwrap();
                let flat=presets.first_child().unwrap().downcast::<gtk::Button>().unwrap();
                let bass=flat.next_sibling().unwrap().downcast::<gtk::Button>().unwrap();
                bass.emit_clicked();
                let status=panel.first_child().unwrap().downcast::<gtk::Label>().unwrap();
                assert_eq!(status.text(),"Эквалайзер");
                flat.emit_clicked();assert_eq!(status.text(),"Эквалайзер");menu.popdown();
                let paused=app.player.seek.value();
                let generation=app.player.generation_id();
                for style in ["classic","sc-dark","minimal","oled","catppuccin","dracula","nord","modern"]{
                    design::apply(&window,style);
                    assert!(window.has_css_class(style));
                    assert_eq!(app.player.generation_id(),generation);
                    assert_eq!(app.player.queue().unwrap().1,0);
                }
                pause().await;
                assert!((paused-app.player.seek.value()).abs()<0.35);
                let song=app.player.song().unwrap();
                app.player.seek_song(&song,1.45);pause().await;
                assert!((app.player.seek.value()-1.45).abs()<0.25);
                app.player.toggle.emit_clicked();
                for _ in 0..30{
                    if app.player.queue().is_some_and(|q|q.1==1){break;}
                    glib::timeout_future(std::time::Duration::from_millis(100)).await;
                }
                assert_eq!(app.player.song().unwrap().title,"Halftone");
                wait_for_playback(&app.player).await;
                app.player.enqueue(t.song().unwrap());
                assert_eq!(app.player.queue().unwrap().0.len(),4);
                app.player.list.emit_clicked();
                assert!(find_play(&app.details.clone().upcast()).is_some());
                app.back();
                app.player.stop();
                app.player.local_audio.take();
                let mut local=t.song().unwrap();
                local.url=Url::from_file_path(&path).unwrap();
                app.player.start_queue((Rc::new(vec![local]),0));
                wait_for_playback(&app.player).await;
                app.player.stop();std::fs::remove_file(path).unwrap();
                app.back();assert_eq!(app.stack.visible_child_name().as_deref(),Some("search"));
                app.stack.set_visible_child_name("bookmarks");pause().await;
                app.stack.set_visible_child_name("home");pause().await;
                let fake:soundcloud::User=serde_json::from_str(r#"{"username":"Example","urn":"soundcloud:users:42","followers_count":4}"#).unwrap();
                app.account.borrow_mut().user=Some(fake.clone());
                let page=soundcloud::cloud::Page{tracks:tracks.clone(),..Default::default()};
                app.account.borrow_mut().pages.insert(account::LIKES.into(),page.clone());
                app.account.borrow_mut().pages.insert(account::RECENT.into(),page);
                home::populate(&app);pause().await;
                assert!(scroll.vadjustment().upper()>scroll.vadjustment().page_size());
                assert!(app.signed_in());
                app.settings.emit_clicked();
                assert_eq!(app.stack.visible_child_name().as_deref(),Some("details"));
                app.artist(fake);
                app.back_button.emit_clicked();
                assert_eq!(app.stack.visible_child_name().as_deref(),Some("details"));
                assert!(app.forward_button.is_sensitive());
                app.forward_button.emit_clicked();
                assert_eq!(app.stack.visible_child_name().as_deref(),Some("details"));
                app.back_button.emit_clicked();
                let home=app.forward_button.next_sibling().unwrap().downcast::<gtk::Button>().unwrap();
                home.emit_clicked();
                assert!(!app.forward_button.is_sensitive());
                assert_eq!(app.stack.visible_child_name().as_deref(),Some("home"));
                app.back_button.emit_clicked();
                assert_eq!(app.stack.visible_child_name().as_deref(),Some("details"));
                app.back();
                app.account.replace(account::Account::default());
                app.stack.set_visible_child_name("feed");
                assert!(app.feed.first_child().is_some());
                app.stack.set_visible_child_name("bookmarks");
                app.import_vk();
                assert_eq!(app.stack.visible_child_name().as_deref(),Some("details"));
                app.back();
                app.guest.set(true);
                app.query.set_text("unmatched guest query");
                app.submit();
                assert_eq!(app.stack.visible_child_name().as_deref(),Some("search"));
                assert_eq!(app.results.first_child().and_downcast::<gtk::Button>().unwrap().label().as_deref(),Some("Искать в веб-плеере CloudWave"));
                let mut local=t.song().unwrap();
                local.url=Url::parse("file:///tmp/fixture.wav").unwrap();
                app.local_songs.borrow_mut().push(local);
                app.query.set_text("phas shi");
                app.submit();
                assert_eq!(app.stack.visible_child_name().as_deref(),Some("search"));
                assert!(find_play(&app.results.clone().upcast()).is_some());
                app.edit_settings();
                pause().await;
                let settings=gtk::Window::list_toplevels().into_iter()
                    .filter_map(|w|w.downcast::<gtk::Window>().ok())
                    .find(|w|w.transient_for().as_ref()==Some(window.upcast_ref()) && w.is_visible()).unwrap();
                assert_eq!(settings.title().as_deref(),Some("Настройки CloudWave"));
                let root=settings.child().unwrap().downcast::<gtk::Box>().unwrap();
                let nav=root.first_child().unwrap().first_child().unwrap().downcast::<gtk::DropDown>().unwrap();
                let panes=root.last_child().unwrap();
                let scroll=panes.last_child().unwrap().downcast::<gtk::ScrolledWindow>().unwrap();
                let search=root.first_child().unwrap().last_child().unwrap().downcast::<gtk::SearchEntry>().unwrap();
                nav.set_selected(1);
                pause().await;
                save_preview(&settings,"CW_AUDIO");
                let content = scroll.child().unwrap().first_child().unwrap();
                let empty = content.first_child().unwrap();
                search.set_text("zz-no-setting");
                assert!(empty.is_visible());
                search.set_text("LUFS");
                assert!(!empty.is_visible());
                let audio = empty.next_sibling().unwrap().next_sibling().unwrap();
                assert!(audio.is_visible());
                assert_eq!(std::iter::successors(audio.first_child(), |w| w.next_sibling()).filter(|w| w.is_visible()).count(), 3);
                pause().await;
                save_preview(&settings,"CW_RESULTS");
                search.grab_focus();
                search.emit_activate();
                assert!(gtk::prelude::GtkWindowExt::focus(&settings)
                    .is_some_and(|widget| widget.is_ancestor(&audio)));
                search.set_text("");
                nav.set_selected(2);
                assert_eq!(nav.model().unwrap().n_items(),9);
                assert_eq!(nav.selected(),2);
                settings.set_default_size(620,430);
                for (i,key) in [(0,"CW_THEMES"),(5,"CW_INTEGRATIONS"),(7,"CW_UPDATES")] {
                    nav.set_selected(i);pause().await;
                    assert!(scroll.vadjustment().value()<1.);
                    save_preview(&settings,key);
                    if i==5 {
                        let adj=scroll.vadjustment();adj.set_value(adj.upper());pause().await;
                        assert!(adj.value()>0.);
                        save_preview(&settings,"CW_BOTTOM");
                    }
                }
                settings.close();
            });
            window.close();
        });
    }

    async fn wait_for_playback(player: &Player) {
        for _ in 0..250 {
            if player.seek.value() > 0.4 {
                return;
            }
            glib::timeout_future(std::time::Duration::from_millis(100)).await;
        }
        panic!("Не началось воспроизведение: {}", player.status.text());
    }

    #[test]
    #[ignore = "GTK, temporary profile only"]
    fn queue_and_wrapped_window() {
        gtk::disable_setlocale();
        gtk::test_synced(|| {
            let application = gtk::Application::builder()
                .application_id(APP_ID)
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            application.register(gio::Cancellable::NONE).unwrap();
            let app = build_window(&application, false);
            let win = app.window.upgrade().unwrap();
            let dir = std::env::temp_dir().join(glib::uuid_string_random().as_str());
            std::fs::create_dir_all(&dir).unwrap();
            app.player.profile.replace(dir.clone());
            let mut rows = String::new();
            let t = glib::DateTime::now_local().unwrap().to_unix() as u64;
            for i in 0..1800u64 {
                let j = i as usize % 3;
                let entry = serde_json::json!({
                    "at": t - (i%24)*3600 - (i%5)*86400,
                    "seconds": ((i%24)*13/24)+1,
                    "title": (["Туман", "Огни", "Берег"][j]),
                    "artist": (["Север", "Небо", "Заря"][j]),
                    "genre": (["House", "Ambient", "Pop"][j])
                });
                rows.push_str(&format!("{entry}\n"));
            }
            std::fs::write(dir.join("listens.jsonl"), rows).unwrap();
            let songs = Rc::new(
                [1, 2, 1, 3]
                    .map(|i| Song {
                        url: Url::parse(&format!("https://soundcloud.com/test/t{i}")).unwrap(),
                        title: format!("Трек {i}"),
                        author: "Тест".into(),
                        artwork: None,
                        urn: None,
                    })
                    .to_vec(),
            );
            app.player.replace_queue((songs.clone(), 2));
            app.player.list.emit_clicked();
            let view = app.details.last_child().unwrap();
            let unique = view
                .first_child()
                .unwrap()
                .next_sibling()
                .unwrap()
                .last_child()
                .unwrap()
                .downcast::<gtk::Button>()
                .unwrap();
            unique.emit_clicked();
            assert_eq!(app.player.queue().unwrap().1, 1);
            let undo = view
                .first_child()
                .unwrap()
                .downcast::<gtk::Button>()
                .unwrap();
            undo.emit_clicked();
            assert_eq!(app.player.queue().unwrap().1, 2);
            assert!(Rc::ptr_eq(&app.player.queue().unwrap().0, &songs));
            stats::show(&app);
            glib::MainContext::default().block_on(async {
                glib::timeout_future(std::time::Duration::from_millis(650)).await;
                let wrapped = gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Window>().ok())
                    .find(|w| w.title().as_deref() == Some("Мой Wrapped"))
                    .unwrap();
                assert!(wrapped.is_visible());
                let page = wrapped
                    .child()
                    .unwrap()
                    .first_child()
                    .unwrap()
                    .first_child()
                    .unwrap();
                let period = page
                    .first_child()
                    .unwrap()
                    .downcast::<gtk::DropDown>()
                    .unwrap();
                period.set_selected(2);
                glib::timeout_future(std::time::Duration::from_millis(200)).await;
                assert!(page.last_child().unwrap().is_sensitive());
                save_preview(&wrapped, "CW_WRAPPED_SCREEN");
                app.player.prefs.borrow_mut().streamer = true;
                glib::timeout_future(std::time::Duration::from_millis(350)).await;
                assert!(!wrapped.is_visible());
            });
            win.destroy();
            std::fs::remove_dir_all(dir).unwrap();
        });
    }

    pub(crate) fn save_preview(window: &impl IsA<gtk::Window>, variable: &str) {
        let window: &gtk::Window = window.as_ref();
        if let Some(path) = std::env::var_os(variable) {
            let paintable = gtk::WidgetPaintable::new(Some(window));
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(&snapshot, window.width().into(), window.height().into());
            let node = snapshot.to_node().unwrap();
            window
                .renderer()
                .unwrap()
                .render_texture(&node, None)
                .save_to_png(path)
                .unwrap();
        }
    }

    #[test]
    fn bookmarks_survive_restart_and_remove_duplicates() {
        let directory =
            std::env::temp_dir().join(format!("cloudwave-test-{}", glib::uuid_string_random()));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("bookmarks.json");
        let url = public_link("https://soundcloud.com/demo/test").unwrap();
        let mut library = Library::open(path.clone());
        library.set_bookmark(&url, true).unwrap();
        library.set_bookmark(&url, true).unwrap();
        let mut reopened = Library::open(path.clone());
        assert_eq!(reopened.links.as_ref().unwrap(), &[url.as_str()]);
        reopened.set_bookmark(&url, false).unwrap();
        assert!(Library::open(path).links.unwrap().is_empty());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    #[ignore = "требуется графическая сессия Linux, ключ API и интернет"]
    fn search_and_playback_in_window() {
        gtk::disable_setlocale();
        gtk::test_synced(|| {
            let application = gtk::Application::builder()
                .application_id(APP_ID)
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            application.register(gio::Cancellable::NONE).unwrap();
            let app = build_window(&application, false);
            app.load_credentials();
            let window = app.window.upgrade().unwrap();
            let context = glib::MainContext::default();
            context.block_on(async {
                for _ in 0..300 {
                    if !app.busy.get() {
                        break;
                    }
                    glib::timeout_future(std::time::Duration::from_millis(100)).await;
                }
                assert!(app.api_enabled.get());
                glib::timeout_future(std::time::Duration::from_millis(150)).await;
                save_preview(&window, "VOLNA_TEST_HOME");
                app.query.set_text("NASA Apollo 11 Liftoff");
                app.find.emit_clicked();
                for _ in 0..300 {
                    if !app.busy.get() {
                        break;
                    }
                    glib::timeout_future(std::time::Duration::from_millis(100)).await;
                }
                assert!(
                    app.search_status.text().starts_with("Найдено:"),
                    "{}",
                    app.search_status.text()
                );
                let mut row = app.results.first_child().unwrap();
                if !row.has_css_class("track") {
                    row = row.next_sibling().unwrap().first_child().unwrap();
                }
                loop {
                    let info = row
                        .first_child()
                        .unwrap()
                        .next_sibling()
                        .unwrap()
                        .next_sibling()
                        .unwrap();
                    let info = info.downcast::<gtk::Button>().unwrap().child().unwrap();
                    let title = info
                        .first_child()
                        .unwrap()
                        .downcast::<gtk::Label>()
                        .unwrap();
                    let uploader = info.last_child().unwrap().downcast::<gtk::Label>().unwrap();
                    if title.text() == "Apollo 11: We Have a Lift-Off"
                        && uploader.text().starts_with("NASA  ·")
                    {
                        break;
                    }
                    row = row.next_sibling().expect("Не найдена архивная запись NASA");
                }
                let play = row
                    .first_child()
                    .unwrap()
                    .downcast::<gtk::Button>()
                    .unwrap();
                play.emit_clicked();
                play.emit_clicked(); // Ignore duplicate requests while the stream loads.
                wait_for_playback(&app.player).await;
                assert_eq!(
                    play.icon_name().as_deref(),
                    Some("media-playback-pause-symbolic")
                );
                play.emit_clicked();
                assert_eq!(play.icon_name(), app.player.toggle.icon_name());
                assert_eq!(
                    play.icon_name().as_deref(),
                    Some("media-playback-start-symbolic")
                );
                let paused = app.player.seek.value();
                glib::timeout_future(std::time::Duration::from_millis(550)).await;
                assert!((paused - app.player.seek.value()).abs() < 0.4);
                assert!(app.player.seek.is_sensitive());
                app.player
                    .seek
                    .emit_by_name::<bool>("change-value", &[&gtk::ScrollType::Jump, &10.0_f64]);
                for _ in 0..50 {
                    glib::timeout_future(std::time::Duration::from_millis(100)).await;
                    if (app.player.seek.value() - 10.0).abs() < 0.75 {
                        break;
                    }
                }
                glib::timeout_future(std::time::Duration::from_millis(450)).await;
                assert!(
                    (app.player.seek.value() - 10.0).abs() < 0.75,
                    "Позиция после перемотки: {}",
                    app.player.seek.value()
                );
                save_preview(&window, "VOLNA_TEST_SCREENSHOT");
                app.player.toggle.emit_clicked();
                glib::timeout_future(std::time::Duration::from_millis(900)).await;
                assert!(app.player.seek.value() > 10.0);
                assert_eq!(play.icon_name(), app.player.toggle.icon_name());
                app.player.stop();
                app.query
                    .set_text("https://soundcloud.com/nasa/apollo-11-we-have-a-lift-off");
                app.find.emit_clicked();
                for _ in 0..200 {
                    if let Some(button) = app
                        .details
                        .first_child()
                        .and_then(|_| find_play(&app.details.clone().upcast()))
                    {
                        button.emit_clicked();
                        break;
                    }
                    glib::timeout_future(std::time::Duration::from_millis(100)).await;
                }
                wait_for_playback(&app.player).await;
            });
            window.close();
            drop(window);
            assert!(!app.player.toggle.is_sensitive());
            assert_eq!(app.player.seek.value(), 0.0);
        });
    }
    #[test]
    #[ignore = "GTK, текущий профиль SoundCloud, только метаданные и обложки"]
    fn signed_home_metadata() {
        gtk::disable_setlocale();
        gtk::test_synced(|| {
            let application = gtk::Application::builder()
                .application_id(APP_ID)
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            application.register(gio::Cancellable::NONE).unwrap();
            let app = build_window(&application, false);
            let win = app.window.upgrade().unwrap();
            app.load_credentials();
            glib::MainContext::default().block_on(async {
                for _ in 0..400 {
                    if app.signed_in()
                        && app.account.borrow().pages.len() == 7
                        && !app.covers.ready.borrow().is_empty()
                    {
                        break;
                    }
                    glib::timeout_future(std::time::Duration::from_millis(100)).await;
                }
                assert!(app.signed_in());
                assert_eq!(app.account.borrow().pages.len(), 7);
                assert!(!app.covers.ready.borrow().is_empty());
                assert!(app.player.song().is_none());
                app.stack.set_visible_child_name("feed");
                let feed = app.feed.first_child().unwrap();
                for _ in 0..6 {
                    for name in ["bookmarks", "home", "feed"] {
                        app.stack.set_visible_child_name(name);
                        glib::timeout_future(std::time::Duration::from_millis(100)).await;
                    }
                    assert_eq!(app.feed.first_child(), Some(feed.clone()));
                }
                app.settings.emit_clicked();
                assert_eq!(app.stack.visible_child_name().as_deref(), Some("details"));
                app.back_button.emit_clicked();
                assert_eq!(app.stack.visible_child_name().as_deref(), Some("feed"));
                assert!(app.player.song().is_none());
            });
            win.close();
        });
    }
    #[test]
    #[ignore = "GTK, локальная проверка вкладок"]
    fn switching_cost() {
        gtk::disable_setlocale();
        gtk::test_synced(|| {
            let application = gtk::Application::builder()
                .application_id(APP_ID)
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            application.register(gio::Cancellable::NONE).unwrap();
            let app = build_window(&application, false);
            let win = app.window.upgrade().unwrap();
            let tracks:Vec<Track>=(0..16).map(|i|serde_json::from_value(serde_json::json!({"title":format!("Fixture {i}"),"permalink_url":format!("https://soundcloud.com/demo/{i}"),"user":{"username":"Test"}})).unwrap()).collect();
            for key in [account::LIKES, account::RECENT, account::FEED] {
                app.account.borrow_mut().pages.insert(
                    key.into(),
                    soundcloud::cloud::Page {
                        tracks: tracks.clone(),
                        ..Default::default()
                    },
                );
            }
            home::populate(&app);
            let mut timings = vec![];
            glib::MainContext::default().block_on(async {
                glib::timeout_future(std::time::Duration::from_millis(330)).await;
                for _ in 0..6 {
                    app.stack.set_visible_child_name("bookmarks");
                    glib::timeout_future(std::time::Duration::from_millis(230)).await;
                    let now = std::time::Instant::now();
                    app.stack.set_visible_child_name("home");
                    // Mirror the production-only handler when measuring the old release.
                    if std::env::var_os("BENCH_REBUILD").is_some() {
                        home::populate(&app);
                    }
                    timings.push(now.elapsed().as_micros());
                    glib::timeout_future(std::time::Duration::from_millis(230)).await;
                }
            });
            timings.sort();
            eprintln!("Home synchronous μs {timings:?} · median {}", timings[3]);
            win.close();
        });
    }
    #[test]
    #[ignore = "GTK, длинный список без сети"]
    fn long_playlist() {
        gtk::disable_setlocale();
        gtk::test_synced(|| {
            let application = gtk::Application::builder()
                .application_id(APP_ID)
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            application.register(gio::Cancellable::NONE).unwrap();
            let app = build_window(&application, false);
            let win = app.window.upgrade().unwrap();
            let tracks:Vec<Track>=(0..1000).map(|i|serde_json::from_value(serde_json::json!({"title":format!("Fixture {i}"),"permalink_url":format!("https://soundcloud.com/demo/{i}"),"user":{"username":"Test"}})).unwrap()).collect();
            glib::MainContext::default().block_on(async {
                glib::timeout_future(std::time::Duration::from_millis(260)).await;
                app.detail_page("Длинный список");
                let body = column(2);
                app.details.append(&body);
                let start = std::time::Instant::now();
                assert_eq!(app.tracks(&body, &tracks, true, false), 1000);
                eprintln!(
                    "1000 songs initial render code: {} μs",
                    start.elapsed().as_micros()
                );
                glib::timeout_future(std::time::Duration::from_millis(400)).await;
                let top = body.first_child().unwrap();
                let rows = top.next_sibling().unwrap();
                let page = top
                    .first_child()
                    .unwrap()
                    .next_sibling()
                    .unwrap()
                    .downcast::<gtk::SpinButton>()
                    .unwrap();
                let next = top.last_child().unwrap().downcast::<gtk::Button>().unwrap();
                assert_eq!(rows.observe_children().n_items(), 40);
                next.emit_clicked();
                assert_eq!(page.value_as_int(), 2);
                page.set_value(25.);
                assert!(!next.is_sensitive());
                let play = find_play(&rows).unwrap();
                assert!(play.tooltip_text().unwrap().contains("Fixture 960"));
                play.emit_clicked();
                let (q, index) = app.player.queue().unwrap();
                assert_eq!((q.len(), index), (1000, 960));
                app.player.stop();
                app.stack.set_visible_child_name("bookmarks");
                app.back();
                assert!(body.root().is_some());
            });
            win.close();
        });
    }
}
