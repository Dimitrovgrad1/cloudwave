//! Native Wayland global shortcuts. The compositor owns the final bindings.
use super::*;
use glib::{Variant, variant::ObjectPath};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
#[cfg(not(test))]
const SERVICE: &str = "org.freedesktop.portal.Desktop";
#[cfg(test)]
const SERVICE: &str = "io.github.cloudwave.PortalTest";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SHORTCUTS: &str = "org.freedesktop.portal.GlobalShortcuts";
const REQUEST: &str = "org.freedesktop.portal.Request";
const SESSION: &str = "org.freedesktop.portal.Session";
const ACTIONS: [(&str, &str); 3] = [
    ("toggle", "Пауза / Продолжить"),
    ("previous", "Предыдущий трек"),
    ("next", "Следующий трек"),
];

fn trigger(key: &str) -> Option<String> {
    use global_hotkey::hotkey::{HotKey, Modifiers};
    let k = key.parse::<HotKey>().ok()?;
    let mut s = String::new();
    for (mask, part) in [
        (Modifiers::CONTROL, "CTRL+"),
        (Modifiers::ALT, "ALT+"),
        (Modifiers::SHIFT, "SHIFT+"),
        (Modifiers::SUPER, "LOGO+"),
    ] {
        if k.mods.contains(mask) {
            s.push_str(part)
        }
    }
    let code = k.key.to_string();
    let sym = match code.as_str() {
        "Space" => "space",
        "Enter" => "Return",
        "Backspace" => "BackSpace",
        "PageUp" => "Page_Up",
        "PageDown" => "Page_Down",
        "Minus" => "minus",
        "Equal" => "equal",
        "Comma" => "comma",
        "Period" => "period",
        "Slash" => "slash",
        "Backslash" => "backslash",
        "BracketLeft" => "bracketleft",
        "BracketRight" => "bracketright",
        "Semicolon" => "semicolon",
        "Quote" => "apostrophe",
        "Backquote" => "grave",
        "MediaPlayPause" => "XF86AudioPlay",
        "MediaTrackNext" => "XF86AudioNext",
        "MediaTrackPrevious" => "XF86AudioPrev",
        other => other
            .strip_prefix("Arrow")
            .or_else(|| other.strip_prefix("Digit"))
            .unwrap_or(other),
    };
    if let Some(letter) = sym.strip_prefix("Key") {
        s.push_str(&letter.to_ascii_lowercase())
    } else {
        s.push_str(sym)
    }
    Some(s)
}

fn bindings(keys: &[String; 3]) -> Vec<(&'static str, BTreeMap<&'static str, Variant>)> {
    ACTIONS
        .iter()
        .zip(keys)
        .map(|(&(id, name), key)| {
            let mut options = BTreeMap::from([("description", name.to_variant())]);
            if let Some(value) = trigger(key) {
                options.insert("preferred_trigger", value.to_variant());
            }
            (id, options)
        })
        .collect()
}
fn token() -> String {
    format!("cw_{}", glib::uuid_string_random().replace('-', "_"))
}

struct Session {
    bus: gio::DBusConnection,
    player: std::rc::Weak<Player>,
    keys: [String; 3],
    path: RefCell<Option<ObjectPath>>,
    request: RefCell<Option<String>>,
    subscriptions: RefCell<Vec<gio::SignalSubscription>>,
}
impl Session {
    fn start(bus: &gio::DBusConnection, player: &Rc<Player>, keys: [String; 3]) -> Rc<Self> {
        let this = Rc::new(Self {
            bus: bus.clone(),
            player: Rc::downgrade(player),
            keys,
            path: Default::default(),
            request: Default::default(),
            subscriptions: Default::default(),
        });
        let weak = Rc::downgrade(&this);
        // Subscribe before asking for the session so an immediate response is never lost.
        let response = bus.subscribe_to_signal(
            Some(SERVICE),
            Some(REQUEST),
            Some("Response"),
            None,
            None,
            gio::DBusSignalFlags::NONE,
            move |s| {
                if let Some(session) = weak.upgrade()
                    && session.pending(s.object_path)
                {
                    session.respond(s.parameters);
                }
            },
        );
        let weak = Rc::downgrade(&this);
        let activated = bus.subscribe_to_signal(
            Some(SERVICE),
            Some(SHORTCUTS),
            Some("Activated"),
            Some(PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |s| {
                let Some(session) = weak.upgrade() else {
                    return;
                };
                if s.parameters.type_().as_str() != "(osta{sv})"
                    || session.path.borrow().as_ref()
                        != Some(&s.parameters.child_get::<ObjectPath>(0))
                {
                    return;
                }
                if let Some(p) = session.player.upgrade()
                    && p.prefs.borrow().global
                {
                    match s.parameters.child_get::<String>(1).as_str() {
                        "toggle" => p.toggle_playback(),
                        "previous" => {
                            p.advance(-1);
                        }
                        "next" => {
                            p.advance(1);
                        }
                        _ => {}
                    }
                }
            },
        );
        this.subscriptions
            .borrow_mut()
            .extend([response, activated]);
        let handle = token();
        let opts = BTreeMap::from([
            ("handle_token", handle.to_variant()),
            ("session_handle_token", token().to_variant()),
        ]);
        this.call("CreateSession", &handle, (opts,).to_variant());
        this
    }
    fn call(self: &Rc<Self>, method: &str, handle: &str, args: Variant) {
        let Some(name) = self.bus.unique_name() else {
            return;
        };
        let sender = name.trim_start_matches(':').replace('.', "_");
        let path = format!("{PATH}/request/{sender}/{handle}");
        self.request.replace(Some(path.clone()));
        let weak = Rc::downgrade(self);
        self.bus.call(
            Some(SERVICE),
            PATH,
            SHORTCUTS,
            method,
            Some(&args),
            None,
            gio::DBusCallFlags::NONE,
            15000,
            gio::Cancellable::NONE,
            move |result| {
                if let Some(session) = weak.upgrade()
                    && session.pending(&path)
                {
                    match result {
                        Ok(reply) if reply.type_().as_str() == "(o)" => {
                            session.request.replace(Some(
                                reply.child_get::<ObjectPath>(0).as_str().to_owned(),
                            ));
                        }
                        _ => {
                            session.request.take();
                            session.message(
                                "Системный портал Wayland не поддерживает глобальные клавиши.",
                            );
                        }
                    }
                }
            },
        );
    }
    fn message(&self, text: &str) {
        if let Some(p) = self.player.upgrade() {
            p.status.set_label(text)
        }
    }
    fn pending(&self, path: &str) -> bool {
        self.request.borrow().as_deref() == Some(path)
    }
    fn respond(self: &Rc<Self>, parameters: &Variant) {
        self.request.take();
        let Some((code, data)) = parameters.get::<(u32, BTreeMap<String, Variant>)>() else {
            return;
        };
        if code != 0 {
            self.message("Система не разрешила глобальные клавиши.");
            return;
        }
        if self.path.borrow().is_some() {
            if data
                .get("shortcuts")
                .is_none_or(|v| !v.is_container() || v.n_children() < 3)
            {
                self.message("Часть комбинаций не назначена. Проверь системные настройки.")
            }
            return;
        }
        // The portal's session_handle is a string in Request.Response but an object path in BindShortcuts.
        let Some(path) = data
            .get("session_handle")
            .and_then(Variant::str)
            .filter(|s| s.starts_with("/org/freedesktop/portal/desktop/session/"))
            .and_then(|s| ObjectPath::try_from(s).ok())
        else {
            return;
        };
        self.path.replace(Some(path.clone()));
        let handle = token();
        let opts = BTreeMap::from([("handle_token", handle.to_variant())]);
        self.call(
            "BindShortcuts",
            &handle,
            (path, bindings(&self.keys), "", opts).to_variant(),
        );
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.subscriptions.get_mut().clear();
        for (interface, path) in [
            (REQUEST, self.request.take()),
            (SESSION, self.path.take().map(|p| p.as_str().to_owned())),
        ] {
            if let Some(path) = path {
                self.bus.call(
                    Some(SERVICE),
                    &path,
                    interface,
                    "Close",
                    None,
                    None,
                    gio::DBusCallFlags::NONE,
                    3000,
                    gio::Cancellable::NONE,
                    |_| {},
                );
            }
        }
    }
}

pub fn watch(app: &Rc<App>) -> bool {
    if !app.player.bar.display().type_().name().contains("Wayland") {
        return false;
    }
    let weak = Rc::downgrade(app);
    let mut wanted = None;
    let mut pending = None;
    let mut session = None;
    glib::timeout_add_local(Duration::from_millis(200), move || {
        let Some(a) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let now = {
            let p = a.player.prefs.borrow();
            p.global.then(|| p.keys.clone())
        };
        if now != wanted {
            session.take();
            wanted = now;
            pending = wanted.as_ref().map(|_| Instant::now());
        }
        // Avoid opening one consent dialog per keystroke in the editor.
        if pending.is_some_and(|t: Instant| t.elapsed() >= Duration::from_millis(800))
            && let Some(keys) = wanted.clone()
        {
            pending = None;
            if let Some(bus) = a
                .window
                .upgrade()
                .and_then(|w| w.application())
                .and_then(|a| a.dbus_connection())
            {
                session = Some(Session::start(&bus, &a.player, keys));
            } else {
                a.player.status.set_label("Нет доступа к сеансу D-Bus.");
            }
        }
        glib::ControlFlow::Continue
    });
    true
}
#[test]
fn portal_key_names_and_signature() {
    let keys = ["Ctrl+Alt+Space", "Ctrl+Alt+Left", "Ctrl+Alt+Right"].map(String::from);
    assert_eq!(trigger(&keys[0]).as_deref(), Some("CTRL+ALT+space"));
    assert_eq!(trigger(&keys[1]).as_deref(), Some("CTRL+ALT+Left"));
    assert_eq!(trigger("Ctrl+Shift+K").as_deref(), Some("CTRL+SHIFT+k"));
    assert_eq!(bindings(&keys).to_variant().type_().as_str(), "a(sa{sv})");
}

#[test]
#[ignore = "GTK with dbus-run-session and CLOUDWAVE_TEST_PORTAL=1"]
fn isolated_portal_session() {
    assert_eq!(std::env::var("CLOUDWAVE_TEST_PORTAL").as_deref(), Ok("1"));
    gtk::disable_setlocale();
    gtk::test_synced(|| {
        glib::MainContext::default().block_on(async {
            let bus = gio::bus_get_future(gio::BusType::Session).await.unwrap();
            let reply = bus.call_future(Some("org.freedesktop.DBus"),"/org/freedesktop/DBus","org.freedesktop.DBus","RequestName",Some(&(SERVICE,4u32).to_variant()),None,gio::DBusCallFlags::NONE,2000).await.unwrap();
            assert_eq!(reply.child_get::<u32>(0),1);
            let xml=r#"<node><interface name="org.freedesktop.portal.GlobalShortcuts">
                <method name="CreateSession"><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
                <method name="BindShortcuts"><arg type="o" direction="in"/><arg type="a(sa{sv})" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
                </interface></node>"#;
            let info=gio::DBusNodeInfo::for_xml(xml).unwrap().interfaces()[0].clone();
            let registration=bus.register_object(PATH,&info).method_call(move |c,sender,_,_,method,args,inv|{
                let bind=method=="BindShortcuts";
                let opts=args.child_get::<BTreeMap<String,Variant>>(if bind{3}else{0});
                let handle=opts["handle_token"].str().unwrap();
                let sender_name=sender.unwrap().trim_start_matches(':').replace('.',"_");
                let path=format!("{PATH}/request/{sender_name}/{handle}");
                let result=if bind{
                    BTreeMap::from([("shortcuts",args.child_value(1))])
                }else{BTreeMap::from([("session_handle",format!("{PATH}/session/{sender_name}/test").to_variant())])};
                inv.return_value(Some(&(ObjectPath::try_from(path.as_str()).unwrap(),).to_variant()));
                c.emit_signal(sender,&path,REQUEST,"Response",Some(&(0u32,result).to_variant())).unwrap();
            }).build().unwrap();
            let p=Player::new(Default::default());
            let session=Session::start(&bus,&p,p.prefs.borrow().keys.clone());
            for _ in 0..50{
                glib::timeout_future(Duration::from_millis(20)).await;
                if session.path.borrow().is_some()&&session.request.borrow().is_none(){break}
            }
            assert!(session.path.borrow().is_some()&&session.request.borrow().is_none());
            assert_eq!(p.status.text(),"SoundCloud");
            drop(session);
            bus.unregister_object(registration).unwrap();
        });
    });
}
