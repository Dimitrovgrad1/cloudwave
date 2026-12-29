//! The official site runs in a separate web engine. No JS bridge, cookies,
//! API tokens or OAuth callbacks are shared with the native player.
use super::*;
mod navigation;

const SITE: &str = "https://soundcloud.com/discover";

fn allowed(uri: &str) -> bool {
    navigation::destination(uri, false) == navigation::Destination::InApp
}

pub fn bind(app: &Rc<App>) {
    if std::fs::read(settings::dir().join("original")).is_ok_and(|v| v == b"1") {
        open(app);
    }
}

pub fn open(app: &Rc<App>) {
    open_page(app, SITE);
}

// Charts are official SoundCloud pages. A temporary visit must not opt the
// native player into starting in the website on subsequent launches.
pub fn charts(app: &Rc<App>) -> gtk::Box {
    let buttons = row(8);
    for (name, url) in [
        ("Топ 50", "https://soundcloud.com/charts/top"),
        ("New & Hot", "https://soundcloud.com/charts/new"),
    ] {
        let button = gtk::Button::with_label(name);
        button.set_tooltip_text(Some("Открыть чарт в окне SoundCloud"));
        button.connect_clicked(glib::clone!(
            #[weak]
            app,
            move |_| open_page(&app, url)
        ));
        buttons.append(&button);
    }
    buttons
}

// Temporary web visits never change the selected startup mode.
pub fn web_button(app: &Rc<App>, title: &str, url: Url) -> gtk::Button {
    let button = gtk::Button::with_label(title);
    button.set_halign(gtk::Align::Start);
    button.set_tooltip_text(Some(
        "Открыть официальный сайт в CloudWave. У сайта отдельный сеанс.",
    ));
    button.connect_clicked(glib::clone!(
        #[weak]
        app,
        move |_| open_page(&app, url.as_str())
    ));
    button
}

pub fn visit(app: &Rc<App>) {
    open_page(app, "https://soundcloud.com/");
}

fn open_page(app: &Rc<App>, url: &str) {
    if !allowed(url) {
        return;
    }
    let Some(window) = app.window.upgrade() else {
        return;
    };
    if window.has_css_class("site-open") {
        return;
    }
    let Some(overlay) = window.child().and_downcast::<gtk::Overlay>() else {
        return;
    };
    let Some(native) = overlay.child().and_then(|bg| bg.next_sibling()) else {
        return;
    };
    if app.player.is_playing() {
        app.player.toggle_playback();
    }
    native.set_visible(false);
    window.add_css_class("site-open");
    let page = column(0);
    page.add_css_class("opaque-root");
    let handle = gtk::WindowHandle::new();
    let bar = row(6);
    let back = gtk::Button::with_label("←  CloudWave");
    back.set_tooltip_text(Some("Вернуться к плееру и настройкам CloudWave"));
    back.add_css_class("flat");
    bar.append(&back);
    let reload = gtk::Button::from_icon_name("view-refresh-symbolic");
    reload.set_tooltip_text(Some("Обновить"));
    reload.add_css_class("flat");
    bar.append(&reload);
    let play = gtk::Button::from_icon_name("edit-paste-symbolic");
    play.set_tooltip_text(Some("Скопируй ссылку трека или плейлиста на сайте, затем нажми, чтобы слушать в CloudWave"));
    play.add_css_class("flat");
    bar.append(&play);
    let name = gtk::Label::new(Some("soundcloud.com"));
    name.set_hexpand(true);
    name.set_ellipsize(pango::EllipsizeMode::Middle);
    bar.append(&name);
    play.connect_clicked(glib::clone!(
        #[weak] app, #[weak] back, #[weak] name,
        move |button| {
            button.clipboard().read_text_async(gio::Cancellable::NONE, glib::clone!(
                #[weak] app, #[weak] back, #[weak] name,
                move |result| {
                    let text = result.ok().flatten().unwrap_or_default();
                    if back.is_mapped() && public_link(text.trim()).is_some() && app.link(text.trim()) {
                        back.emit_clicked();
                    } else {
                        name.set_label("Скопируй публичную ссылку SoundCloud");
                    }
                }
            ));
        }
    ));
    let sender = navigation::controls(&bar, &name);
    let login = gtk::Button::with_label(if app.signed_in() {
        "Профиль CloudWave"
    } else {
        "Вход в CloudWave"
    });
    login.set_tooltip_text(Some(
        "Вернуться к плееру и войти через системный браузер. Сеанс сайта остаётся отдельным.",
    ));
    login.connect_clicked(glib::clone!(
        #[weak]
        app,
        #[weak]
        back,
        move |_| {
            back.emit_clicked();
            app.show_settings(2);
        }
    ));
    bar.append(&login);
    bar.append(&gtk::WindowControls::new(gtk::PackType::End));
    handle.set_child(Some(&bar));
    page.append(&handle);
    overlay.add_overlay(&page);
    let remember_site = url == SITE;
    back.connect_clicked(glib::clone!(
        #[weak]
        overlay,
        #[weak]
        page,
        #[weak]
        native,
        #[weak]
        window,
        move |_| {
            if remember_site {
                settings::save(settings::dir().join("original"), b"0");
            }
            overlay.remove_overlay(&page);
            window.remove_css_class("site-open");
            native.set_visible(true);
        }
    ));
    let direct = crate::network::direct();
    if let Err(message) = embed(&window, &page, &reload, direct, url, sender) {
        reload.set_sensitive(false);
        #[cfg(target_os = "linux")]
        if !cfg!(test) && legacy_webkit(&window, &back, &login, direct, url) {
            return;
        }
        let info = gtk::Label::new(Some(message));
        info.set_wrap(true);
        info.set_vexpand(true);
        page.append(&info);
    } else if url == SITE {
        settings::save(settings::dir().join("original"), b"1");
    }
}

// GTK 3 and GTK 4 must not coexist in one process. Keep the system
// WebKitGTK 4.1 helper tied to the lifetime of the parent window.
#[cfg(target_os = "linux")]
fn legacy_webkit(
    window: &gtk::ApplicationWindow,
    back: &gtk::Button,
    login: &gtk::Button,
    direct: bool,
    url: &str,
) -> bool {
    use std::ffi::OsStr;
    let width = window.width().max(960).to_string();
    let height = window.height().max(620).to_string();
    let args = [
        "python3",
        "-I",
        "-c",
        include_str!("site.py"),
        &width,
        &height,
        url,
        if direct { "direct" } else { "system" },
    ];
    let argv: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let Ok(child) = gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDERR_SILENCE) else {
        return false;
    };
    window.set_visible(false);
    let id = window.connect_destroy(glib::clone!(
        #[strong]
        child,
        move |_| child.force_exit()
    ));
    child.wait_async(
        gio::Cancellable::NONE,
        glib::clone!(
            #[weak]
            window,
            #[weak]
            back,
            #[weak]
            login,
            #[strong]
            child,
            move |child_result| {
                window.disconnect(id);
                if child_result.is_ok() && child.has_exited() && child.exit_status() == 32 {
                    window.present();
                    login.emit_clicked();
                    return;
                } else if child_result.is_ok() && child.is_successful() {
                    back.emit_clicked();
                } else if let Some(page) = back
                    .parent()
                    .and_then(|b| b.parent())
                    .and_then(|h| h.parent())
                    .and_downcast::<gtk::Box>()
                {
                    page.append(&gtk::Label::new(Some(
                        "Установите WebKitGTK 6.0 для режима SoundCloud.",
                    )));
                }
                window.present();
            }
        ),
    );
    true
}

#[cfg(target_os = "linux")]
fn embed(
    _: &gtk::ApplicationWindow,
    page: &gtk::Box,
    reload: &gtk::Button,
    direct: bool,
    url: &str,
    sender: navigation::Sender,
) -> Result<(), &'static str> {
    use glib::translate::{ToGlibPtr, from_glib_none};
    use libloading::Library;
    use std::{
        ffi::{CStr, c_char, c_void},
        sync::OnceLock,
    };
    const ERROR: &str = "Для режима SoundCloud установите WebKitGTK 6.0 (libwebkitgtk-6.0-4 или webkitgtk-6.0) и перезапустите CloudWave.";
    // Keep GTypes, signal handlers and their implementation loaded for the
    // process lifetime. GTK3's WebKit2 cannot be used in a GTK4 process.
    static LIB: OnceLock<Option<Library>> = OnceLock::new();
    type Ptr = *mut c_void;
    type GetPtr = unsafe extern "C" fn(Ptr) -> Ptr;
    type Action = unsafe extern "C" fn(Ptr);
    unsafe {
        let lib = LIB
            .get_or_init(|| Library::new("libwebkitgtk-6.0.so.4").ok())
            .as_ref()
            .ok_or(ERROR)?;
        let create = lib
            .get::<unsafe extern "C" fn() -> *mut gtk::ffi::GtkWidget>(b"webkit_web_view_new")
            .map_err(|_| ERROR)?;
        let load = lib
            .get::<unsafe extern "C" fn(Ptr, *const c_char)>(b"webkit_web_view_load_uri")
            .map_err(|_| ERROR)?;
        let refresh = *lib
            .get::<Action>(b"webkit_web_view_reload")
            .map_err(|_| ERROR)?;
        let action = *lib
            .get::<GetPtr>(b"webkit_navigation_policy_decision_get_navigation_action")
            .map_err(|_| ERROR)?;
        let request = *lib
            .get::<GetPtr>(b"webkit_navigation_action_get_request")
            .map_err(|_| ERROR)?;
        let uri = *lib
            .get::<unsafe extern "C" fn(Ptr) -> *const c_char>(b"webkit_uri_request_get_uri")
            .map_err(|_| ERROR)?;
        let gesture = *lib
            .get::<unsafe extern "C" fn(Ptr) -> i32>(b"webkit_navigation_action_is_user_gesture")
            .map_err(|_| ERROR)?;
        let ignore = *lib
            .get::<Action>(b"webkit_policy_decision_ignore")
            .map_err(|_| ERROR)?;
        let ptr = create();
        if ptr.is_null() {
            return Err(ERROR);
        }
        let view: gtk::Widget = from_glib_none(ptr);
        if direct {
            // WebKitGTK 6 uses a WebKitNetworkSession, distinct from the
            // WebsiteDataManager API of WebKit2GTK 4.1 in the helper.
            const NO_PROXY: i32 = 1; // WEBKIT_NETWORK_PROXY_MODE_NO_PROXY
            const PROXY_ERROR: &str = "Не удалось настроить сеть встроенного окна SoundCloud.";
            let session = lib
                .get::<GetPtr>(b"webkit_web_view_get_network_session")
                .map_err(|_| PROXY_ERROR)?;
            let set_proxy = lib
                .get::<unsafe extern "C" fn(Ptr, i32, Ptr)>(
                    b"webkit_network_session_set_proxy_settings",
                )
                .map_err(|_| PROXY_ERROR)?;
            let session = session(ptr.cast());
            if session.is_null() {
                return Err(PROXY_ERROR);
            }
            set_proxy(session, NO_PROXY, std::ptr::null_mut());
        }
        view.set_vexpand(true);
        view.set_hexpand(true);
        let consider = move |nav: Ptr, popup: bool| {
            if nav.is_null() {
                return false;
            }
            let req = request(nav);
            if req.is_null() {
                return false;
            }
            let url = uri(req);
            !url.is_null()
                && CStr::from_ptr(url)
                    .to_str()
                    .is_ok_and(|s| navigation::navigate(&sender, s, popup, gesture(nav) != 0))
        };
        // window.open and target=_blank can follow separate WebKit signal paths.
        let popup = consider.clone();
        view.connect_local("create", false, move |args| {
            let nav = glib::gobject_ffi::g_value_get_boxed(args[1].to_glib_none().0);
            popup(nav, true);
            Some(gtk::Widget::NONE.to_value())
        });
        view.connect_local("decide-policy", false, move |args| {
            let decision = args[1].get::<glib::Object>().ok()?;
            if !decision
                .type_()
                .is_a(glib::Type::from_name("WebKitNavigationPolicyDecision")?)
            {
                return Some(false.to_value());
            }
            let ptr = decision.as_ptr().cast();
            let kind = glib::gobject_ffi::g_value_get_enum(args[2].to_glib_none().0);
            let blocked = !consider(action(ptr), kind == 1);
            if blocked {
                ignore(ptr);
            }
            Some(blocked.to_value())
        });
        reload.connect_clicked(glib::clone!(
            #[weak]
            view,
            move |_| refresh(view.as_ptr().cast())
        ));
        page.append(&view);
        if !cfg!(test) {
            let url = std::ffi::CString::new(url).unwrap();
            load(ptr.cast(), url.as_ptr());
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn embed(
    window: &gtk::ApplicationWindow,
    page: &gtk::Box,
    reload: &gtk::Button,
    direct: bool,
    url: &str,
    sender: navigation::Sender,
) -> Result<(), &'static str> {
    use raw_window_handle::{HandleError, HasWindowHandle, Win32WindowHandle, WindowHandle};
    use wry::{
        Rect, WebContext, WebViewBuilder, WebViewBuilderExtWindows,
        dpi::{LogicalPosition, LogicalSize},
    };
    struct Host(std::num::NonZeroIsize);
    impl HasWindowHandle for Host {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            Ok(unsafe { WindowHandle::borrow_raw(Win32WindowHandle::new(self.0).into()) })
        }
    }
    const ERROR: &str = "Для режима SoundCloud установите Microsoft Edge WebView2 Runtime и перезапустите CloudWave.";
    let host = Host(
        system::handle(window)
            .and_then(|p| std::num::NonZeroIsize::new(p as isize))
            .ok_or(ERROR)?,
    );
    let area = gtk::DrawingArea::new();
    area.set_vexpand(true);
    page.append(&area);
    let mut context = WebContext::new(Some(glib::user_data_dir().join("cloudwave/site")));
    let mut builder = WebViewBuilder::new_with_web_context(&mut context);
    if direct {
        builder = builder.with_additional_browser_args("--no-proxy-server");
    }
    let navigation = sender.clone();
    let view = Rc::new(
        builder
            .with_visible(false)
            .with_url(if cfg!(test) { "about:blank" } else { url })
            .with_navigation_handler(move |s| navigation::navigate(&navigation, &s, false, true))
            .with_new_window_req_handler(move |s, _| {
                navigation::navigate(&sender, &s, true, true);
                wry::NewWindowResponse::Deny
            })
            .build_as_child(&host)
            .map_err(|_| ERROR)?,
    );
    reload.connect_clicked(glib::clone!(
        #[weak]
        view,
        move |_| {
            let _ = view.reload();
        }
    ));
    area.connect_resize(glib::clone!(
        #[weak]
        window,
        move |area, w, h| {
            if let Some(bounds) = area.compute_bounds(&window) {
                // WebView2 is a child HWND. Include the GTK client-side frame
                // between the window widget and its native surface.
                let (dx, dy) = window.surface_transform();
                let _ = view.set_bounds(Rect {
                    position: LogicalPosition::new(f64::from(bounds.x()) + dx, f64::from(bounds.y()) + dy).into(),
                    size: LogicalSize::new(w as f64, h as f64).into(),
                });
                let _ = view.set_visible(true);
            }
        }
    ));
    Ok(())
}

#[test]
fn web_origin_is_restricted() {
    assert!(allowed(SITE));
    assert!(!allowed("https://secure.soundcloud.com/sign-in"));
    for uri in [
        "http://soundcloud.com",
        "https://evilsoundcloud.com",
        "https://soundcloud.com.evil.example",
        "file:///tmp/test",
        "https://other.example@soundcloud.com/",
        "cloudwave://callback",
    ] {
        assert!(!allowed(uri));
    }
}

#[test]
#[ignore = "графическая сессия, дополнительная проверка WebKitGTK через CW_WEBKIT"]
fn embedded_window() {
    gtk::disable_setlocale();
    gtk::test_synced(|| {
        let application = gtk::Application::builder()
            .application_id(APP_ID)
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        application.register(gio::Cancellable::NONE).unwrap();
        let app = build_window(&application, false);
        let win = app.window.upgrade().unwrap();
        let overlay = win.child().and_downcast::<gtk::Overlay>().unwrap();
        let root = overlay.child().unwrap().next_sibling().unwrap();
        let generation = app.player.generation_id();
        glib::MainContext::default().block_on(async {
            let charts = charts(&app);
            let search = web_button(&app, "Поиск", search_url("a & b"));
            for button in [
                None,
                charts.first_child(),
                charts.last_child(),
                Some(search.upcast()),
            ] {
                if let Some(b) = button {
                    b.downcast::<gtk::Button>().unwrap().emit_clicked();
                } else {
                    open(&app);
                }
                glib::timeout_future(std::time::Duration::from_millis(250)).await;
                assert!(!root.is_visible());
                let page = overlay.last_child().unwrap();
                if std::env::var_os("CW_WEBKIT").is_some() {
                    assert_eq!(page.last_child().unwrap().type_().name(), "WebKitWebView");
                }
                let back = page
                    .first_child()
                    .unwrap()
                    .first_child()
                    .unwrap()
                    .first_child()
                    .and_downcast::<gtk::Button>()
                    .unwrap();
                back.emit_clicked();
                assert!(root.is_visible());
                assert_eq!(app.player.generation_id(), generation);
            }
        });
        win.close();
    });
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "GTK 3, PyGObject, WebKit2GTK 4.1 и графическая сессия"]
fn legacy_site_helper() {
    let status = std::process::Command::new("python3")
        .args([
            "-I",
            "-c",
            include_str!("site.py"),
            "960",
            "620",
            "test",
            "direct",
        ])
        .status()
        .unwrap();
    assert!(status.success());
}
