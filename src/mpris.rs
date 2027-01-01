use super::*;
use glib::{Variant, variant::ObjectPath};
use std::collections::BTreeMap;

const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.mpris.MediaPlayer2.CloudWave";
const XML: &str = r#"<node>
<interface name="org.mpris.MediaPlayer2">
  <method name="Raise"/><method name="Quit"/>
  <property name="CanQuit" type="b" access="read"/>
  <property name="CanRaise" type="b" access="read"/>
  <property name="Identity" type="s" access="read"/>
  <property name="DesktopEntry" type="s" access="read"/>
  <property name="HasTrackList" type="b" access="read"/>
  <property name="SupportedUriSchemes" type="as" access="read"/>
  <property name="SupportedMimeTypes" type="as" access="read"/>
</interface>
<interface name="org.mpris.MediaPlayer2.Player">
  <method name="Play"/><method name="Pause"/><method name="PlayPause"/><method name="Stop"/>
  <method name="Previous"/><method name="Next"/>
  <method name="Seek"><arg type="x" direction="in"/></method>
  <method name="SetPosition"><arg type="o" direction="in"/><arg type="x" direction="in"/></method>
  <method name="OpenUri"><arg type="s" direction="in"/></method>
  <signal name="Seeked"><arg type="x"/></signal>
  <property name="PlaybackStatus" type="s" access="read"/>
  <property name="Metadata" type="a{sv}" access="read"/>
  <property name="Position" type="x" access="read"/>
  <property name="Volume" type="d" access="readwrite"/>
  <property name="Rate" type="d" access="readwrite"/>
  <property name="MinimumRate" type="d" access="read"/>
  <property name="MaximumRate" type="d" access="read"/>
  <property name="Shuffle" type="b" access="readwrite"/>
  <property name="CanGoNext" type="b" access="read"/>
  <property name="CanGoPrevious" type="b" access="read"/>
  <property name="CanSeek" type="b" access="read"/>
  <property name="CanPlay" type="b" access="read"/>
  <property name="CanPause" type="b" access="read"/>
  <property name="CanControl" type="b" access="read"/>
</interface>
</node>"#;

fn micros(s: f64) -> i64 {
    (s * 1e6) as i64
}
fn id(p: &Player) -> String {
    format!("{PATH}/Track/{}", p.generation_id())
}
fn state(p: &Player) -> &'static str {
    if !p.loaded.get() {
        "Stopped"
    } else if p.is_playing() {
        "Playing"
    } else {
        "Paused"
    }
}
fn metadata(p: &Player) -> Variant {
    let mut m = BTreeMap::new();
    if let Some(song) = p
        .song()
        .filter(|s| !p.prefs.borrow().streamer || s.url.scheme() == "https")
    {
        m.insert(
            "mpris:trackid",
            ObjectPath::try_from(id(p)).unwrap().to_variant(),
        );
        m.insert("xesam:title", song.title.to_variant());
        m.insert("xesam:artist", vec![song.author].to_variant());
        if p.loaded.get() {
            m.insert(
                "mpris:length",
                micros(p.seek.adjustment().upper()).to_variant(),
            );
        }
        // Never publish the path of a local file or a signed artwork URL.
        if let Some(mut url) = song.artwork.and_then(|u| crate::cdn_url(u.as_str())) {
            url.set_query(None);
            url.set_fragment(None);
            m.insert("mpris:artUrl", url.as_str().to_variant());
        }
    }
    m.to_variant()
}
fn property(p: &Player, name: &str) -> Variant {
    match name {
        "CanRaise" | "CanQuit" | "CanControl" => true.to_variant(),
        "Identity" => "CloudWave".to_variant(),
        "DesktopEntry" => crate::APP_ID.to_variant(),
        "SupportedUriSchemes" | "SupportedMimeTypes" => Vec::<String>::new().to_variant(),
        "PlaybackStatus" => state(p).to_variant(),
        "Metadata" => metadata(p),
        "Position" => micros(p.seek.value()).to_variant(),
        "Volume" => (p.volume.value() / 100.).to_variant(),
        "Shuffle" => p.shuffle.is_active().to_variant(),
        "Rate" => p.prefs.borrow().rate().to_variant(),
        "MinimumRate" => 0.5_f64.to_variant(),
        "MaximumRate" => 2.0_f64.to_variant(),
        "CanPlay" => p.toggle.is_sensitive().to_variant(),
        "CanPause" => p.loaded.get().to_variant(),
        "CanSeek" => p.seek.is_sensitive().to_variant(),
        "CanGoPrevious" => p.prev.is_sensitive().to_variant(),
        "CanGoNext" => p.next.is_sensitive().to_variant(),
        _ => false.to_variant(),
    }
}
fn run(p: &Rc<Player>, method: &str, args: &Variant) -> bool {
    match method {
        "Raise" | "Quit" => {
            if let Some(win) = p.bar.root().and_downcast::<gtk::Window>() {
                if method == "Raise" {
                    win.present();
                } else {
                    p.save_queue();
                    p.stop();
                    win.destroy();
                }
            }
        }
        "Next" => {
            p.advance(1);
        }
        "Previous" => {
            p.advance(-1);
        }
        "Stop" => p.stop(),
        "Play" | "Pause" | "PlayPause" => {
            if p.toggle.is_sensitive()
                && (method == "PlayPause" || (state(p) == "Playing") == (method == "Pause"))
            {
                p.toggle_playback();
            }
        }
        "Seek" | "SetPosition" => {
            if let Some(song) = p.song()
                && p.seek.is_sensitive()
            {
                let pos = if method == "Seek" {
                    micros(p.seek.value()).saturating_add(args.child_get::<i64>(0))
                } else {
                    if args.child_get::<ObjectPath>(0).as_str() != id(p) {
                        return true;
                    }
                    args.child_get::<i64>(1)
                };
                if pos > micros(p.seek.adjustment().upper()) {
                    if method == "Seek" {
                        p.advance(1);
                    }
                } else if pos >= 0 || method == "Seek" {
                    p.seek_song(&song, pos.max(0) as f64 / 1e6);
                }
            }
        }
        _ => return false,
    }
    true
}

pub fn register(p: &Rc<Player>, bus: &gio::DBusConnection) -> Result<(), glib::Error> {
    let node = gio::DBusNodeInfo::for_xml(XML)?;
    let mut ids = vec![];
    for interface in [ROOT, PLAYER] {
        let info = node.lookup_interface(interface).unwrap();
        let method = p.clone();
        let get = p.clone();
        let set = p.clone();
        let registration = bus
            .register_object(PATH, &info)
            .method_call(move |_, _, _, _, name, args, inv| {
                if run(&method, name, &args) {
                    inv.return_value(None);
                } else {
                    inv.return_dbus_error(
                        "org.freedesktop.DBus.Error.NotSupported",
                        "Unsupported operation",
                    );
                }
            })
            .property(move |_, _, _, _, name| property(&get, name))
            .set_property(move |_, _, _, _, name, v| match name {
                "Volume" => v.get::<f64>().filter(|v| v.is_finite()).is_some_and(|v| {
                    set.volume.set_value(v.clamp(0., 1.) * 100.);
                    true
                }),
                "Shuffle" => v.get::<bool>().is_some_and(|v| {
                    set.shuffle.set_active(v);
                    true
                }),
                "Rate" => v
                    .get::<f64>()
                    .filter(|v| (0.5..=2.).contains(v))
                    .is_some_and(|rate| {
                        set.configure(|s| {
                            let base = rate / s.effect_rate();
                            if (0.5..=2.).contains(&base) {
                                s.speed = base
                            } else {
                                s.effect = 0;
                                s.speed = rate
                            }
                        });
                        true
                    }),
                _ => false,
            })
            .build()?;
        ids.push(registration);
    }
    let owner = gio::bus_own_name_on_connection(
        bus,
        BUS,
        gio::BusNameOwnerFlags::DO_NOT_QUEUE,
        |_, _| {},
        |_, _| {},
    );
    let bus = bus.clone();
    let mut previous = BTreeMap::<&'static str, Variant>::new();
    let mut last_position = 0_i64;
    let mut generation = 0;
    let mut cleanup = Some((owner, ids));
    let player = Rc::downgrade(p);
    glib::timeout_add_local(Duration::from_millis(400), move || {
        let Some(p) = player.upgrade().filter(|p| p.bar.root().is_some()) else {
            if let Some((owner, ids)) = cleanup.take() {
                gio::bus_unown_name(owner);
                for id in ids {
                    let _ = bus.unregister_object(id);
                }
            }
            return glib::ControlFlow::Break;
        };
        let pos = micros(p.seek.value());
        if generation == p.generation_id() && pos.abs_diff(last_position) > 1_500_000 {
            let _ = bus.emit_signal(None, PATH, PLAYER, "Seeked", Some(&(pos,).to_variant()));
        }
        last_position = pos;
        generation = p.generation_id();
        let mut changes = BTreeMap::new();
        for key in [
            "PlaybackStatus",
            "Metadata",
            "Volume",
            "Shuffle",
            "Rate",
            "CanGoNext",
            "CanGoPrevious",
            "CanPlay",
            "CanPause",
            "CanSeek",
        ] {
            let value = property(&p, key);
            if previous.get(key) != Some(&value) {
                previous.insert(key, value.clone());
                changes.insert(key, value);
            }
        }
        if !changes.is_empty() {
            let args = (PLAYER, changes, Vec::<String>::new()).to_variant();
            let _ = bus.emit_signal(None, PATH, PROPERTIES, "PropertiesChanged", Some(&args));
        }
        glib::ControlFlow::Continue
    });
    Ok(())
}

#[test]
#[ignore = "Отдельная сессия dbus-run-session, GTK и тестовый WAV"]
fn desktop_controls() {
    gtk::disable_setlocale();
    gtk::test_synced(|| {
        let application = gtk::Application::builder()
            .application_id(crate::APP_ID)
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        application.register(gio::Cancellable::NONE).unwrap();
        let app = crate::build_window(&application, false);
        let win = app.window.upgrade().unwrap();
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
        let dest = bus.unique_name().unwrap();
        register(&app.player, &bus).unwrap();
        let path = std::env::temp_dir().join(format!("{}.wav", glib::uuid_string_random()));
        let mut wav = vec![];
        wav.extend(b"RIFF");
        wav.extend(160036_u32.to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend([1, 0, 1, 0]);
        wav.extend(8000_u32.to_le_bytes());
        wav.extend(16000_u32.to_le_bytes());
        wav.extend([2, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend(160000_u32.to_le_bytes());
        wav.resize(160044, 0);
        std::fs::write(&path, wav).unwrap();
        let songs: Rc<Vec<Song>> = Rc::new(
            ["First", "Second"]
                .iter()
                .map(|title| Song {
                    title: title.to_string(),
                    author: "Test".into(),
                    url: reqwest::Url::from_file_path(&path).unwrap(),
                    artwork: None,
                    urn: None,
                })
                .collect(),
        );
        let call = |interface: &str, method: &str, params: Option<&Variant>| {
            bus.call_future(
                Some(&dest),
                PATH,
                interface,
                method,
                params,
                None,
                gio::DBusCallFlags::NONE,
                3000,
            )
        };
        let get = |key: &str| call(PROPERTIES, "Get", Some(&(PLAYER, key).to_variant()));
        glib::MainContext::default().block_on(async {
            let pause = || glib::timeout_future(Duration::from_millis(150));
            pause().await;
            let name = bus
                .call_future(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                    "GetNameOwner",
                    Some(&(BUS,).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    2000,
                )
                .await
                .unwrap();
            assert_eq!(name.child_get::<String>(0), dest);
            assert_eq!(
                get("PlaybackStatus").await.unwrap().child_get::<Variant>(0),
                "Stopped".to_variant()
            );
            app.player.start_queue((songs.clone(), 0));
            for _ in 0..30 {
                if app.player.seek.value() > 0.1 {
                    break;
                }
                pause().await;
            }
            assert_eq!(
                get("PlaybackStatus").await.unwrap().child_get::<Variant>(0),
                "Playing".to_variant()
            );
            assert_eq!(
                app.player
                    .engine
                    .as_ref()
                    .unwrap()
                    .get_property::<String>("pause")
                    .unwrap(),
                "no"
            );
            let data = get("Metadata").await.unwrap().child_get::<Variant>(0);
            assert_eq!(data.type_().as_str(), "a{sv}");
            assert!(data.to_string().contains("First"));
            assert!(!data.to_string().contains("/tmp/"));
            call(PLAYER, "Pause", None).await.unwrap();
            assert_eq!(
                get("PlaybackStatus").await.unwrap().child_get::<Variant>(0),
                "Paused".to_variant()
            );
            call(PLAYER, "Seek", Some(&(2_000_000_i64,).to_variant()))
                .await
                .unwrap();
            pause().await;
            pause().await;
            assert!(app.player.seek.value() >= 2.);
            call(
                PROPERTIES,
                "Set",
                Some(&(PLAYER, "Volume", 0.35_f64.to_variant()).to_variant()),
            )
            .await
            .unwrap();
            assert_eq!(app.player.volume.value(), 35.);
            call(PLAYER, "PlayPause", None).await.unwrap();
            assert_eq!(state(&app.player), "Playing");
            call(PLAYER, "Next", None).await.unwrap();
            assert_eq!(app.player.song().unwrap().title, "Second");
            call(PLAYER, "Previous", None).await.unwrap();
            assert_eq!(app.player.song().unwrap().title, "First");
            call(PLAYER, "Stop", None).await.unwrap();
            assert!(app.player.song().is_none());
            app.player.start_queue((songs.clone(), 0));
            pause().await;
            pause().await;
            assert!(app.player.is_playing());
            crate::system::watch(&app, &win);
            app.player.prefs.borrow_mut().tray = true;
            app.player.tray_ready.set(true);
            call(ROOT, "Quit", None).await.unwrap();
            pause().await;
            assert!(!app.player.is_playing());
            assert!(application.windows().is_empty());
            drop(win);
            pause().await;
            pause().await;
            pause().await;
        });
        std::fs::remove_file(path).unwrap();
    });
}
