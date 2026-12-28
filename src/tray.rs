use super::*;

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const ITEM: &str = "/StatusNotifierItem";
const XML: &str = r#"<node><interface name="org.kde.StatusNotifierItem">
<property name="Category" type="s" access="read"/>
<property name="Id" type="s" access="read"/>
<property name="Title" type="s" access="read"/>
<property name="Status" type="s" access="read"/>
<property name="IconName" type="s" access="read"/>
<property name="ItemIsMenu" type="b" access="read"/>
<property name="Menu" type="o" access="read"/>
<method name="SecondaryActivate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
<method name="Activate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
</interface></node>"#;

pub fn register(bus: &gio::DBusConnection, window: &gtk::ApplicationWindow, p: &Rc<Player>) {
    let player = p.clone();
    let info = gio::DBusNodeInfo::for_xml(XML).unwrap().interfaces()[0].clone();
    let weak = window.downgrade();
    let Ok(id) = bus
        .register_object(ITEM, &info)
        .property(|_, _, _, _, key| match key {
            "Menu" => glib::variant::ObjectPath::try_from("/Menu")
                .unwrap()
                .to_variant(),
            "Category" => "ApplicationStatus".to_variant(),
            "Status" => "Active".to_variant(),
            "IconName" => APP_ID.to_variant(),
            "ItemIsMenu" => false.to_variant(),
            "Id" => "cloudwave".to_variant(),
            _ => "CloudWave".to_variant(),
        })
        .method_call(move |_, _, _, _, method, _, inv| {
            if method == "SecondaryActivate" {
                player.toggle_playback()
            } else if let Some(window) = weak.upgrade() {
                window.present();
            }
            inv.return_value(None);
        })
        .build()
    else {
        return;
    };
    let menu = menu(bus, window, p);
    let ready = p.clone();
    let lost = p.clone();
    let watcher = gio::bus_watch_name_on_connection(
        bus,
        WATCHER,
        gio::BusNameWatcherFlags::NONE,
        move |conn, _, _| {
            let p = ready.clone();
            conn.call(
                Some(WATCHER),
                "/StatusNotifierWatcher",
                WATCHER,
                "RegisterStatusNotifierItem",
                Some(&(ITEM,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                5000,
                gio::Cancellable::NONE,
                move |r| p.tray_ready.set(r.is_ok()),
            )
        },
        move |_, _| lost.tray_ready.set(false),
    );
    let bus = bus.clone();
    let registration = Cell::new(Some((id, watcher, menu)));
    window.connect_destroy(move |_| {
        if let Some((id, watcher, menu)) = registration.take() {
            gio::bus_unwatch_name(watcher);
            if let Some(menu) = menu {
                let _ = bus.unregister_object(menu);
            }
            let _ = bus.unregister_object(id);
        }
    });
}
fn menu(
    bus: &gio::DBusConnection,
    w: &gtk::ApplicationWindow,
    p: &Rc<Player>,
) -> Option<gio::RegistrationId> {
    const XML: &str = r#"<node><interface name="com.canonical.dbusmenu">
 <method name="GetLayout"><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="as" direction="in"/><arg type="u" direction="out"/><arg type="(ia{sv}av)" direction="out"/></method>
 <method name="AboutToShow"><arg type="i" direction="in"/><arg type="b" direction="out"/></method>
 <method name="Event"><arg type="i" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="in"/><arg type="u" direction="in"/></method>
 </interface></node>"#;
    let w = w.downgrade();
    let p = p.clone();
    let info = gio::DBusNodeInfo::for_xml(XML).ok()?.interfaces()[0].clone();
    bus.register_object("/Menu", &info)
        .method_call(move |_, _, _, _, method, args, inv| {
            use glib::Variant;
            use std::collections::BTreeMap;
            match method {
                "GetLayout" => {
                    let children: Vec<_> = [
                        "Открыть",
                        "Пауза / Продолжить",
                        "Предыдущий",
                        "Следующий",
                        "Выход",
                    ]
                    .iter()
                    .enumerate()
                    .map(|(i, name)| {
                        (
                            i as i32 + 1,
                            BTreeMap::from([("label", name.to_variant())]),
                            Vec::<Variant>::new(),
                        )
                            .to_variant()
                    })
                    .collect();
                    inv.return_value(Some(
                        &(
                            1u32,
                            (
                                0i32,
                                BTreeMap::from([("children-display", "submenu".to_variant())]),
                                children,
                            ),
                        )
                            .to_variant(),
                    ));
                }
                "AboutToShow" => inv.return_value(Some(&(false,).to_variant())),
                _ => {
                    if args.child_get::<String>(1) == "clicked"
                        && let Some(w) = w.upgrade()
                    {
                        match args.child_get::<i32>(0) {
                            1 => w.present(),
                            2 => p.toggle_playback(),
                            3 => {
                                p.advance(-1);
                            }
                            4 => {
                                p.advance(1);
                            }
                            5 => w.destroy(),
                            _ => {}
                        }
                    }
                    inv.return_value(None)
                }
            }
        })
        .build()
        .ok()
}
