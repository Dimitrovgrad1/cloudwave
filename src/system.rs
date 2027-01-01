use super::*;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use std::time::Duration;
#[cfg(target_os = "linux")]
pub fn startup(enabled: bool) -> bool {
    let path = glib::user_config_dir().join("autostart/io.github.cloudwave.desktop");
    if !enabled {
        return !path.exists() || std::fs::remove_file(path).is_ok();
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    settings::save(
        path,
        format!(
            "[Desktop Entry]\nType=Application\nName=CloudWave\nExec=\"{}\"\n",
            exe.display()
        )
        .as_bytes(),
    )
}
#[cfg(target_os = "windows")]
fn reg(args: &[&str]) -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("reg.exe")
        .creation_flags(0x08000000)
        .args(args)
        .output()
        .is_ok_and(|o| o.status.success())
}
#[cfg(target_os = "windows")]
pub fn startup(enabled: bool) -> bool {
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    if !enabled {
        return reg(&["delete", key, "/v", "CloudWave", "/f"]);
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    reg(&[
        "add",
        key,
        "/v",
        "CloudWave",
        "/d",
        &format!("\"{}\"", exe.display()),
        "/f",
    ])
}
fn dispatch(p: &Rc<Player>, i: usize) {
    match i {
        0 => p.toggle_playback(),
        1 => {
            p.advance(-1);
        }
        2 => {
            p.advance(1);
        }
        _ => {}
    }
}
pub fn watch(app: &Rc<App>, w: &gtk::ApplicationWindow) {
    #[cfg(target_os = "windows")]
    windows(app, w);
    event("Запуск CloudWave");
    #[cfg(target_os = "linux")]
    let portal = crate::portal::watch(app);
    #[cfg(target_os = "windows")]
    let portal = false;
    let p = app.player.clone();
    w.connect_close_request(move |w| {
        if p.prefs.borrow().tray && p.tray_ready.get() {
            w.set_visible(false);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    let weak = Rc::downgrade(app);
    let mut manager = None;
    let mut keys = vec![];
    let mut prev = None;
    let mut output = None;
    let obs = settings::dir().join("now-playing.txt");
    let cleanup = obs.clone();
    w.connect_destroy(move |_| {
        let _ = std::fs::remove_file(&cleanup);
    });
    glib::timeout_add_local(Duration::from_millis(150), move || {
        let Some(a) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let p = &a.player;
        let prefs = p.prefs.borrow().clone();
        let next = (
            prefs.global,
            prefs.keys.clone(),
            prefs.streamer,
            a.cloud_epoch.get(),
        );
        if prev.as_ref() != Some(&next) {
            a.settings.set_visible(!prefs.streamer);
            a.cloud_menu.set_visible(!prefs.streamer && a.signed_in());
            if let Some(m) = manager.take() {
                let _: Result<_, _> = GlobalHotKeyManager::unregister_all(&m, &keys);
            }
            keys.clear();
            if prefs.global
                && !portal
                && let Ok(m) = GlobalHotKeyManager::new()
            {
                keys = prefs
                    .keys
                    .iter()
                    .filter_map(|s| s.parse::<HotKey>().ok())
                    .collect();
                if keys.len() == 3 && m.register_all(&keys).is_ok() {
                    manager = Some(m)
                } else {
                    let _ = m.unregister_all(&keys);
                    keys.clear();
                    p.status.set_label("Комбинация занята или недоступна");
                }
            }
            prev = Some(next);
        }
        while let Ok(e) = GlobalHotKeyEvent::receiver().try_recv() {
            if e.state == HotKeyState::Pressed
                && let Some(i) = keys.iter().position(|k| k.id() == e.id)
            {
                dispatch(p, i)
            }
        }
        let text = if prefs.obs && p.is_playing() {
            p.song()
                .filter(|s| !prefs.streamer || s.url.scheme() == "https")
                .map(|s| format!("{} — {}", s.author, s.title).replace(['\r', '\n'], " "))
        } else {
            None
        };
        if output.as_ref() != Some(&text) {
            if let Some(v) = &text {
                settings::save(obs.clone(), v.as_bytes());
            } else {
                let _ = std::fs::remove_file(&obs);
            }
            output = Some(text)
        }
        glib::ControlFlow::Continue
    });
}
#[cfg(target_os = "linux")]
pub fn above(win: &gtk::Window, corner: bool) {
    use glib::object::ObjectType;
    use x11rb::{connection::Connection, protocol::xproto::*};
    let Some(surface) = win.surface() else { return };
    if !surface.type_().name().contains("X11") {
        return;
    }
    unsafe extern "C" {
        fn gdk_x11_surface_get_xid(s: *mut gdk::ffi::GdkSurface) -> std::ffi::c_ulong;
    }
    // GTK owns this live X11 surface for the duration of the call.
    let xid = unsafe { gdk_x11_surface_get_xid(surface.as_ptr()) } as u32;
    let Ok((conn, i)) = x11rb::connect(None) else {
        return;
    };
    let screen = &conn.setup().roots[i];
    let atom = |s: &[u8]| {
        conn.intern_atom(false, s)
            .ok()?
            .reply()
            .ok()
            .map(|r| r.atom)
    };
    if let (Some(state), Some(above)) = (atom(b"_NET_WM_STATE"), atom(b"_NET_WM_STATE_ABOVE")) {
        let event = ClientMessageEvent::new(32, xid, state, [1, above, 0, 1, 0]);
        let _ = conn.send_event(
            false,
            screen.root,
            EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT,
            event,
        );
        if corner {
            let _ = conn.configure_window(
                xid,
                &ConfigureWindowAux::new()
                    .x((screen.width_in_pixels as i32 - win.width().max(430) - 26).max(0))
                    .y(45),
            );
        }
        let _ = conn.flush();
    }
}
#[cfg(target_os = "windows")]
pub(super) fn handle(w: &impl IsA<gtk::Window>) -> Option<*mut std::ffi::c_void> {
    use glib::object::ObjectType;
    unsafe extern "C" {
        fn gdk_win32_surface_get_handle(s: *mut gdk::ffi::GdkSurface) -> *mut std::ffi::c_void;
    }
    let s = w.as_ref().surface()?;
    Some(unsafe { gdk_win32_surface_get_handle(s.as_ptr()) })
}
#[cfg(target_os = "windows")]
pub fn above(win: &gtk::Window, corner: bool) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWindowPos(
            hwnd: *mut std::ffi::c_void,
            after: isize,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            flags: u32,
        ) -> i32;
        fn GetSystemMetrics(i: i32) -> i32;
    }
    if let Some(h) = handle(win) {
        unsafe {
            SetWindowPos(
                h,
                -1,
                GetSystemMetrics(0) - win.width().max(430) - 24,
                40,
                0,
                0,
                if corner { 17 } else { 19 },
            );
        }
    }
}
#[cfg(target_os = "windows")]
fn windows(a: &Rc<App>, w: &gtk::ApplicationWindow) {
    use souvlaki::{
        MediaControlEvent as E, MediaControls, MediaMetadata, MediaPlayback as P, MediaPosition,
        PlatformConfig,
    };
    use tray_icon::{
        Icon, TrayIconBuilder,
        menu::{Menu, MenuEvent, MenuItem},
    };
    if let Ok(exe) = std::env::current_exe() {
        let key = r"HKCU\Software\Classes\cloudwave";
        reg(&["add", key, "/ve", "/d", "URL:CloudWave", "/f"]);
        reg(&["add", key, "/v", "URL Protocol", "/d", "", "/f"]);
        reg(&[
            "add",
            &format!(r"{key}\shell\open\command"),
            "/ve",
            "/d",
            &format!("\"{}\" \"%1\"", exe.display()),
            "/f",
        ]);
    }
    let p = a.player.clone();
    w.connect_realize(move |w| {
        let menu = Menu::new();
        for (i, name) in ["Пауза / Продолжить", "Назад", "Вперёд", "Открыть", "Выйти"]
            .into_iter()
            .enumerate()
        {
            let _ = menu.append(&MenuItem::with_id(i.to_string(), name, true, None));
        }
        let icon = gdk::Texture::from_bytes(&glib::Bytes::from_static(include_bytes!(
            "../assets/icons/cloudwave-32.png"
        )))
        .ok()
        .and_then(|t| gdk::pixbuf_get_from_texture(&t))
        .and_then(|b| Icon::from_rgba(b.read_pixel_bytes().to_vec(), 32, 32).ok());
        let tray = icon.and_then(|i| {
            TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_icon(i)
                .with_tooltip("CloudWave")
                .build()
                .ok()
        });
        p.tray_ready.set(tray.is_some());
        let (mut controls, (tx, rx)) = (
            MediaControls::new(PlatformConfig {
                display_name: "CloudWave",
                dbus_name: "CloudWave",
                hwnd: handle(w),
            })
            .ok(),
            std::sync::mpsc::channel(),
        );
        if let Some(c) = controls.as_mut() {
            let _ = c.attach(move |e| {
                let _ = tx.send(e);
            });
        }
        let w = w.downgrade();
        let p = p.clone();
        let mut last = None;
        glib::timeout_add_local(Duration::from_millis(200), move || {
            let Some(w) = w.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let _keep = &tray;
            while let Ok(e) = MenuEvent::receiver().try_recv() {
                match e.id.0.as_str() {
                    "3" => w.present(),
                    "4" => w.destroy(),
                    n => dispatch(&p, n.parse().unwrap_or(99)),
                }
            }
            for e in rx.try_iter() {
                match e {
                    E::Play if !p.is_playing() => dispatch(&p, 0),
                    E::Pause if p.is_playing() => dispatch(&p, 0),
                    E::Toggle => dispatch(&p, 0),
                    E::Previous => dispatch(&p, 1),
                    E::Next => dispatch(&p, 2),
                    E::Stop => p.stop(),
                    E::SetPosition(MediaPosition(pos)) if p.seek.is_sensitive() => {
                        if let Some(song) = p.song() {
                            p.seek_song(&song, pos.as_secs_f64().min(p.seek.adjustment().upper()));
                        }
                    }
                    E::SeekBy(dir, delta) if p.seek.is_sensitive() => {
                        if let Some(song) = p.song() {
                            let sign = if matches!(dir, souvlaki::SeekDirection::Forward) { 1. } else { -1. };
                            p.seek_song(&song, (p.seek.value() + sign * delta.as_secs_f64()).clamp(0., p.seek.adjustment().upper()));
                        }
                    }
                    _ => {}
                }
            }
            if let Some(c) = controls.as_mut() {
                let state = (
                    p.generation_id(),
                    p.is_playing(),
                    p.seek.value() as u64,
                    p.prefs.borrow().streamer,
                    p.seek.adjustment().upper().to_bits(),
                );
                if last != Some(state) {
                    let progress = Some(MediaPosition(Duration::from_secs(state.2)));
                    if let Some(s) = p.song().filter(|s| !state.3 || s.url.scheme() == "https") {
                        if last.is_none_or(|v: (u64, bool, u64, bool, u64)| {
                            v.0 != state.0 || v.3 != state.3 || v.4 != state.4
                        }) {
                            let _ = c.set_metadata(MediaMetadata {
                                title: Some(&s.title),
                                artist: Some(&s.author),
                                cover_url: s.artwork.as_ref().map(Url::as_str),
                                duration: Some(Duration::from_secs_f64(
                                    p.seek.adjustment().upper(),
                                )),
                                ..Default::default()
                            });
                        }
                        let _ = c.set_playback(if state.1 {
                            P::Playing { progress }
                        } else {
                            P::Paused { progress }
                        });
                    } else {
                        let _ = c.set_playback(P::Stopped);
                    }
                    last = Some(state);
                }
            }
            glib::ControlFlow::Continue
        });
    });
}

// Callers only provide constant labels. Never write URLs, profile names or response bodies.
pub fn event(name: &str) {
    if cfg!(test) {
        return;
    }
    let path = settings::dir().join("events.log");
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let stamp = glib::DateTime::now_local()
        .and_then(|v| v.format("%F %T"))
        .map(|v| v.to_string())
        .unwrap_or_default();
    let lines = old.lines().take(24).collect::<Vec<_>>().join("\n");
    settings::save(path, format!("{stamp}   {name}\n{lines}").as_bytes());
}
