//! The official site runs in a separate web engine. No JS bridge, cookies,
//! API tokens or OAuth callbacks are shared with the native player.
use super::*;

const SITE: &str = "https://soundcloud.com/discover";

fn allowed(uri: &str) -> bool {
    Url::parse(uri).is_ok_and(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url
                .domain()
                .is_some_and(|host| host == "soundcloud.com" || host.ends_with(".soundcloud.com"))
    })
}

pub fn bind(app: &Rc<App>) {
    if std::fs::read(settings::dir().join("original")).is_ok_and(|v| v == b"1") {
        open(app);
    }
}

pub fn open(app: &Rc<App>) {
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
    let name = gtk::Label::new(Some("soundcloud.com"));
    name.set_hexpand(true);
    bar.append(&name);
    bar.append(&gtk::WindowControls::new(gtk::PackType::End));
    handle.set_child(Some(&bar));
    page.append(&handle);
    overlay.add_overlay(&page);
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
            settings::save(settings::dir().join("original"), b"0");
            overlay.remove_overlay(&page);
            window.remove_css_class("site-open");
            native.set_visible(true);
        }
    ));
    if let Err(message) = embed(&window, &page, &reload) {
        reload.set_sensitive(false);
        #[cfg(target_os = "linux")]
        if !cfg!(test) && legacy_webkit(&window, &back) {
            return;
        }
        let info = gtk::Label::new(Some(message));
        info.set_wrap(true);
        info.set_vexpand(true);
        page.append(&info);
    } else {
        settings::save(settings::dir().join("original"), b"1");
    }
}

// GTK 3 and GTK 4 must not coexist in one process. Keep the system
// WebKitGTK 4.1 helper tied to the lifetime of the parent window.
#[cfg(target_os = "linux")]
fn legacy_webkit(window: &gtk::ApplicationWindow, back: &gtk::Button) -> bool {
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
        "site",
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
            #[strong]
            child,
            move |child_result| {
                window.disconnect(id);
                if child_result.is_ok() && child.is_successful() {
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
) -> Result<(), &'static str> {
    use glib::translate::from_glib_none;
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
        let ignore = *lib
            .get::<Action>(b"webkit_policy_decision_ignore")
            .map_err(|_| ERROR)?;
        let ptr = create();
        if ptr.is_null() {
            return Err(ERROR);
        }
        let view: gtk::Widget = from_glib_none(ptr);
        view.set_vexpand(true);
        view.set_hexpand(true);
        view.connect_local("decide-policy", false, move |args| {
            let decision = args[1].get::<glib::Object>().ok()?;
            if !decision
                .type_()
                .is_a(glib::Type::from_name("WebKitNavigationPolicyDecision")?)
            {
                return Some(false.to_value());
            }
            let ptr = decision.as_ptr().cast();
            let url = uri(request(action(ptr)));
            let blocked = url.is_null() || !CStr::from_ptr(url).to_str().is_ok_and(allowed);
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
            let url = std::ffi::CString::new(SITE).unwrap();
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
) -> Result<(), &'static str> {
    use raw_window_handle::{HandleError, HasWindowHandle, Win32WindowHandle, WindowHandle};
    use wry::{
        Rect, WebContext, WebViewBuilder,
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
    let view = Rc::new(
        WebViewBuilder::new_with_web_context(&mut context)
            .with_visible(false)
            .with_url(if cfg!(test) { "about:blank" } else { SITE })
            .with_navigation_handler(|s| allowed(&s))
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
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
                let _ = view.set_bounds(Rect {
                    position: LogicalPosition::new(bounds.x() as f64, bounds.y() as f64).into(),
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
    assert!(allowed(SITE) && allowed("https://secure.soundcloud.com/sign-in"));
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
            for _ in 0..2 {
                open(&app);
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
