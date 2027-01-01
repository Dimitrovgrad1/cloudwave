mod preview;
pub(crate) use preview::Preview;
mod checkpoint;
mod direct;
#[cfg(target_os = "linux")]
#[path = "mpris.rs"]
pub mod mpris;
#[path = "webplayer.rs"]
mod webplayer;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gtk::{gdk, gio, glib, pango, prelude::*};
use libmpv2::{Mpv, events::Event, mpv_end_file_reason};

use crate::soundcloud::{Session, Song};
use crate::{column, format_duration, label, row};

struct RowControl {
    button: glib::WeakRef<gtk::Button>,
    url: reqwest::Url,
    title: String,
}

pub type Queue = (Rc<Vec<Song>>, usize);

fn adjacent(queue: &Queue, step: isize) -> Option<Queue> {
    let i = queue.1.checked_add_signed(step)?;
    (i < queue.0.len()).then(|| (queue.0.clone(), i))
}

pub struct Player {
    pub discord: crate::discord::Presence,
    #[cfg(test)]
    pub local_audio: RefCell<Option<reqwest::Url>>,
    #[cfg(test)]
    pub fail_first: Cell<bool>,
    pub store: Rc<crate::mixes::Store>,
    pub on_queue: RefCell<Option<Box<dyn Fn()>>>,
    queue: RefCell<Option<Queue>>,
    prev: gtk::Button,
    next: gtk::Button,
    repeat: gtk::ToggleButton,
    shuffle: gtk::ToggleButton,
    pub info: gtk::Button,
    pub list: gtk::Button,
    pub cover: gtk::Picture,
    start_at: Cell<f64>,
    pub bar: gtk::Box,
    pub toggle: gtk::Button,
    pub seek: gtk::Scale,
    pub volume: gtk::Scale,
    pub mute: gtk::Button,
    pub status: gtk::Label,
    position: gtk::Label,
    title: gtk::Label,
    duration: gtk::Label,
    current: RefCell<Option<Song>>,
    requested: RefCell<Option<reqwest::Url>>,
    rows: RefCell<Vec<RowControl>>,
    generation: Arc<AtomicU64>,
    pub(super) engine: Option<Rc<Mpv>>,
    active: RefCell<Option<Rc<Mpv>>>,
    warm: RefCell<Vec<Warm>>,
    source: RefCell<Option<Arc<direct::Source>>>,
    appended: RefCell<Option<(Song, bool, Arc<direct::Source>)>>,
    pub prefs: RefCell<crate::settings::Settings>,
    pub profile: RefCell<std::path::PathBuf>,
    pub visual: Cell<bool>,
    pub genre: RefCell<Option<String>>,
    pub expand: gtk::Button,
    pub tray_ready: Cell<bool>,

    tint: gtk::CssProvider,
    session: Arc<Mutex<Option<Session>>>,
    loaded: Cell<bool>,
    playing: Cell<bool>,
}

pub fn logo(bytes: &'static [u8]) -> gtk::Button {
    let image = gdk::Texture::from_bytes(&glib::Bytes::from_static(bytes)).expect("bundled PNG");
    let picture = gtk::Picture::for_paintable(&image);
    picture.set_can_shrink(false);
    picture.set_valign(gtk::Align::Center);
    picture.set_halign(gtk::Align::Center);
    picture.set_size_request(image.width(), image.height());
    let button = gtk::Button::new();
    button.add_css_class("attribution");
    button.set_tooltip_text(Some("На SoundCloud ↗"));
    button.set_valign(gtk::Align::Center);
    button.set_child(Some(&picture));
    button.set_halign(gtk::Align::Center);
    button
}

fn scale(max: f64) -> gtk::Scale {
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, max, 1.0);
    scale.set_draw_value(false);
    scale
}

fn engine() -> Option<Mpv> {
    let mpv = Mpv::with_initializer(|init| {
        init.set_option("video", "no")?;
        init.set_option("ytdl", "no")?;
        init.set_option("load-scripts", "no")?;
        init.set_option("network-timeout", "12")?;
        init.set_option("cache-on-disk", "no")?;
        init.set_option("volume", "75")?;
        init.set_option("tls-verify", "yes")?;
        #[cfg(target_os = "windows")]
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let bundle = dir.join("ca-bundle.crt");
            if bundle.is_file()
                && let Some(path) = bundle.to_str()
            {
                init.set_option("tls-ca-file", path)?;
            }
        }
        #[cfg(test)]
        init.set_option("ao", "null")?;
        Ok(())
    })
    .ok()?;
    direct::install(&mpv);
    Some(mpv)
}

impl Player {
    pub fn new(session: Arc<Mutex<Option<Session>>>) -> Rc<Self> {
        let bar = row(7);
        bar.add_css_class("player-bar");
        let toggle = gtk::Button::from_icon_name("media-playback-start-symbolic");
        toggle.add_css_class("play");
        toggle.set_valign(gtk::Align::Center);
        toggle.set_sensitive(false);
        toggle.set_tooltip_text(Some("Воспроизвести"));
        let cover = crate::home::picture(include_bytes!("art/chrome1.png"), 50);
        let frame = gtk::Overlay::new();
        frame.set_size_request(50, 50);
        frame.set_valign(gtk::Align::Center);
        frame.set_child(Some(&column(0)));
        frame.add_css_class("cover");
        frame.set_overflow(gtk::Overflow::Hidden);
        frame.add_overlay(&cover);
        bar.append(&frame);
        let info = column(2);
        info.set_valign(gtk::Align::Center);
        let title = label("Выбери трек", "track-title");
        let status = label("SoundCloud", "subtitle");
        for text in [&title, &status] {
            text.set_width_chars(11);
            text.set_max_width_chars(19);
            text.set_ellipsize(pango::EllipsizeMode::End);
            text.set_wrap(false);
            info.append(text);
        }
        let info_button = gtk::Button::new();
        info_button.set_child(Some(&info));
        info_button.add_css_class("bare");
        info_button.set_sensitive(false);
        info_button.set_tooltip_text(Some("Открыть трек"));
        bar.append(&info_button);
        let control = |icon: &str, tip: &str| {
            let b = crate::round_button(icon, tip);
            b.add_css_class("transport");
            b.set_sensitive(false);
            b
        };
        let mode = |icon: &str, tip: &str| {
            let b = gtk::ToggleButton::new();
            b.set_icon_name(icon);
            b.set_tooltip_text(Some(tip));
            b.add_css_class("transport");
            b.set_valign(gtk::Align::Center);
            b
        };
        let prev = control("media-skip-backward-symbolic", "Предыдущий трек");
        let next = control("media-skip-forward-symbolic", "Следующий трек");
        let shuffle = mode("media-playlist-shuffle-symbolic", "Перемешать очередь");
        let repeat = mode("media-playlist-repeat-symbolic", "Повторять трек");
        shuffle.set_sensitive(false);
        bar.append(&shuffle);
        bar.append(&prev);
        bar.append(&toggle);
        bar.append(&next);
        bar.append(&repeat);
        let position = label("0:00", "time");
        let duration = label("0:00", "time");
        let seek = scale(1.0);
        seek.set_sensitive(false);
        seek.set_hexpand(true);
        seek.set_tooltip_text(Some("Перемотка"));
        bar.append(&position);
        bar.append(&seek);
        bar.append(&duration);
        let list = control("view-list-symbolic", "Очередь");
        bar.append(&list);
        let volume = scale(100.0);
        volume.set_width_request(80);
        let path = glib::user_config_dir().join("cloudwave/volume");
        let initial = if cfg!(test) {
            75.
        } else {
            std::fs::read_to_string(&path)
                .ok()
                .and_then(|s| s.trim().parse::<u8>().ok())
                .unwrap_or(75)
                .min(100) as f64
        };
        volume.set_tooltip_text(Some("Громкость"));
        let mute = crate::round_button("audio-volume-high-symbolic", "Выключить звук");
        mute.add_css_class("transport");
        bar.append(&mute);
        bar.append(&volume);

        let expand = crate::round_button("view-fullscreen-symbolic", "На весь экран");
        expand.add_css_class("transport");
        let tint = gtk::CssProvider::new();
        gtk::style_context_add_provider_for_display(
            &bar.display(),
            &tint,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );

        let player = Rc::new(Self {
            discord: crate::discord::Presence::new(),
            #[cfg(test)]
            local_audio: RefCell::default(),
            #[cfg(test)]
            fail_first: Cell::new(false),
            bar,
            store: Default::default(),
            on_queue: RefCell::default(),
            queue: RefCell::default(),
            prev,
            next,
            shuffle,
            repeat,
            info: info_button,
            list,
            cover,
            start_at: Cell::new(0.),
            toggle,
            seek,
            volume: volume.clone(),
            mute,
            status,
            position,
            title,
            duration,
            current: RefCell::new(None),
            requested: RefCell::default(),
            rows: RefCell::default(),
            generation: Arc::default(),
            session,
            loaded: Cell::new(false),
            playing: Cell::new(false),
            engine: engine().map(Rc::new),
            active: Default::default(),
            warm: Default::default(),
            appended: Default::default(),
            source: Default::default(),
            prefs: RefCell::new(crate::settings::Settings::read()),
            profile: RefCell::new(glib::user_data_dir().join("cloudwave")),
            visual: Cell::new(false),
            genre: Default::default(),
            expand: expand.clone(),
            tray_ready: Cell::new(false),
            tint,
        });
        if let Some(m) = player.audio() {
            if let Err(error) = crate::effects::apply(&m, &player.prefs.borrow(), false) {
                player.status.set_label(error);
            }
        }
        let equalizer = crate::effects::equalizer(&player);
        player.bar.append(&equalizer);
        player.bar.append(&expand);
        for (button, step) in [(&player.prev, -1), (&player.next, 1)] {
            button.connect_clicked(glib::clone!(
                #[weak]
                player,
                move |_| {
                    player.advance(step);
                }
            ));
        }
        player.shuffle.connect_toggled(glib::clone!(
            #[weak]
            player,
            move |_| player.update_controls()
        ));
        player.toggle.connect_clicked(glib::clone!(
            #[weak]
            player,
            move |_| player.toggle_playback()
        ));
        player.seek.connect_change_value(glib::clone!(
            #[weak]
            player,
            #[upgrade_or]
            glib::Propagation::Stop,
            move |_, _, seconds| {
                if let Some(engine) = player.audio() {
                    let _ = engine.command("seek", &[&seconds.to_string(), "absolute+exact"]);
                }
                glib::Propagation::Proceed
            }
        ));
        let last = Cell::new(75.);
        player.mute.connect_clicked(glib::clone!(
            #[weak]
            player,
            move |_| {
                let v = player.volume.value();
                if v > 0. {
                    last.set(v);
                    player.volume.set_value(0.);
                } else {
                    player.volume.set_value(last.get());
                }
            }
        ));
        let debounce = Rc::new(RefCell::new(None::<glib::SourceId>));
        volume.connect_value_changed(glib::clone!(
            #[weak]
            player,
            move |volume| {
                let v = volume.value();
                player.mute.set_icon_name(if v == 0. {
                    "audio-volume-muted-symbolic"
                } else if v < 45. {
                    "audio-volume-low-symbolic"
                } else {
                    "audio-volume-high-symbolic"
                });
                player.mute.set_tooltip_text(Some(if v == 0. {
                    "Включить звук"
                } else {
                    "Выключить звук"
                }));
                if !cfg!(test) {
                    if let Some(old) = debounce.take() {
                        old.remove();
                    }
                    let path = path.clone();
                    let pending = debounce.clone();
                    debounce.replace(Some(glib::timeout_add_local_once(
                        Duration::from_millis(300),
                        move || {
                            pending.take();
                            let _ = std::fs::create_dir_all(path.parent().unwrap())
                                .and_then(|_| std::fs::write(path, v.round().to_string()));
                        },
                    )));
                }
                if let Some(engine) = player.audio() {
                    let _ = engine.set_property("volume", volume.value());
                }
            }
        ));
        volume.set_value(initial);
        if initial == 0. {
            volume.emit_by_name::<()>("value-changed", &[]);
        }
        player
    }

    pub fn shortcut(self: &Rc<Self>, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        use gdk::Key;
        if mods.intersects(
            gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SHIFT_MASK
                | gdk::ModifierType::SUPER_MASK,
        ) {
            return false;
        }
        match (mods.contains(gdk::ModifierType::CONTROL_MASK), key) {
            (false, Key::space) if self.toggle.is_sensitive() => self.toggle_playback(),
            (true, Key::Left | Key::Right) => {
                return self.advance(if key == Key::Left { -1 } else { 1 });
            }
            (true, Key::Up | Key::Down) => self
                .volume
                .set_value(self.volume.value() + if key == Key::Up { 5. } else { -5. }),
            (false, Key::Left | Key::Right) if self.seek.is_sensitive() => {
                if let Some(song) = self.song() {
                    let new = self.seek.value() + if key == Key::Left { -10. } else { 10. };
                    self.seek_song(&song, new.clamp(0., self.seek.adjustment().upper()));
                }
            }
            _ => return false,
        }
        true
    }

    pub fn enqueue(self: &Rc<Self>, song: Song) {
        let Some(now) = self.song() else {
            self.start_queue((Rc::new(vec![song]), 0));
            return;
        };
        let (mut songs, index) = self.queue().unwrap_or_else(|| (Rc::new(vec![now]), 0));
        let previous = songs.clone();
        Rc::make_mut(&mut songs).push(song);
        self.store.inherit(&previous, &songs);
        self.replace_queue((songs, index));
    }

    pub fn generation_id(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }
    pub fn song(&self) -> Option<Song> {
        self.current.borrow().clone()
    }
    pub fn queue(&self) -> Option<Queue> {
        self.queue.borrow().clone()
    }
    pub fn replace_queue(self: &Rc<Self>, q: Queue) {
        self.queue.replace(Some(q));
        self.update_controls();
        if self.loaded.get() {
            let stale = self
                .appended
                .borrow()
                .as_ref()
                .is_some_and(|(s, _, _)| !self.next_is(s));
            if stale {
                if let Some(engine) = self.audio() {
                    let _ = engine.command("playlist-clear", &[]);
                }
                self.appended.take();
            }
            self.prepare();
        }
    }
    fn update_controls(&self) {
        let q = self.queue();
        let multiple = q.as_ref().is_some_and(|(v, _)| v.len() > 1);
        self.prev
            .set_sensitive(q.as_ref().is_some_and(|(_, i)| *i > 0));
        self.next.set_sensitive(
            q.as_ref().is_some_and(|(v, i)| *i + 1 < v.len())
                || (multiple && self.shuffle.is_active()),
        );
        self.list.set_sensitive(q.is_some());
        self.shuffle.set_sensitive(multiple);
        self.info.set_sensitive(self.current.borrow().is_some());
    }

    pub fn advance(self: &Rc<Self>, step: isize) -> bool {
        let Some(q) = self.queue() else { return false };
        let next = if step == 1 && q.0.len() > 1 && self.shuffle.is_active() {
            let offset = glib::random_int_range(1, q.0.len() as i32) as usize;
            Some((q.0.clone(), (q.1 + offset) % q.0.len()))
        } else {
            adjacent(&q, step)
        };
        if let Some(q) = next {
            self.start_queue(q);
            true
        } else {
            false
        }
    }

    pub fn start_queue(self: &Rc<Self>, q: Queue) {
        let song = q.0[q.1].clone();
        self.queue.replace(Some(q));
        self.play(song);
    }
    pub fn seek_song(self: &Rc<Self>, song: &Song, seconds: f64) {
        if self.is_selected(&song.url) && self.loaded.get() {
            if let Some(engine) = self.audio() {
                let _ = engine.command("seek", &[&seconds.to_string(), "absolute+exact"]);
            }
        } else {
            if !self.is_selected(&song.url) {
                self.queue.replace(None);
            }
            self.play(song.clone());
            self.start_at.set(seconds);
        }
    }

    pub fn position_for(&self, url: &reqwest::Url) -> f64 {
        if self.is_selected(url) {
            self.seek.value()
        } else {
            0.
        }
    }

    fn set_status(&self, message: &str) {
        self.status.set_label(message);
        self.status.set_tooltip_text(Some(message));
    }

    fn is_selected(&self, url: &reqwest::Url) -> bool {
        self.requested.borrow().as_ref() == Some(url)
            || self
                .current
                .borrow()
                .as_ref()
                .is_some_and(|song| &song.url == url)
    }

    pub fn bind_row(self: &Rc<Self>, button: &gtk::Button, song: Song, queue: Option<Queue>) {
        let control = RowControl {
            button: button.downgrade(),
            url: song.url.clone(),
            title: song.title.clone(),
        };
        let mut rows = self.rows.borrow_mut();
        if rows.len() >= 256 && rows.len().is_multiple_of(128) {
            rows.retain(|row| row.button.upgrade().is_some());
        }
        self.update_row(&control, button);
        rows.push(control);
        button.connect_clicked(glib::clone!(
            #[weak(rename_to = player)]
            self,
            move |_| {
                if player.is_selected(&song.url) {
                    if player.toggle.is_sensitive() {
                        player.toggle_playback();
                    }
                } else {
                    // A row rendered before an append or reorder must not restore its stale snapshot.
                    let order = queue.clone().map(|(old, i)| {
                        if let Some((current, _)) = player.queue()
                            && player.store.linked(&old, &current)
                            && let Some(index) = current.iter().position(|s| s.url == song.url)
                        {
                            return (current, index);
                        }
                        (old, i)
                    });
                    player.queue.replace(order);
                    player.play(song.clone());
                }
            }
        ));
    }

    fn update_row(&self, row: &RowControl, button: &gtk::Button) {
        let playing = self.is_selected(&row.url) && self.is_playing();
        if let Some(parent) = button.parent().filter(|w| w.has_css_class("track")) {
            if playing {
                parent.add_css_class("playing-row");
            } else {
                parent.remove_css_class("playing-row");
            }
        }
        let (icon, action) = if playing {
            ("media-playback-pause-symbolic", "Приостановить")
        } else {
            ("media-playback-start-symbolic", "Слушать")
        };
        button.set_icon_name(icon);
        button.set_tooltip_text(Some(&format!("{action} «{}»", row.title)));
    }

    pub fn playback_pending(&self) -> bool {
        self.is_playing() || (!self.toggle.is_sensitive() && self.requested.borrow().is_some())
    }
    pub fn reset_profile(&self) {
        self.save_queue();
        self.stop();
        self.repeat.set_active(false);
        self.shuffle.set_active(false);
        self.update_controls();
    }
    pub fn is_playing(&self) -> bool {
        self.loaded.get() && self.playing.get()
    }
    fn show_playing(&self, playing: bool) {
        self.playing.set(playing);
        if playing && self.bar.settings().is_gtk_enable_animations() {
            self.bar.add_css_class("playing");
        } else {
            self.bar.remove_css_class("playing");
        }
        let (icon, tooltip) = if playing {
            ("media-playback-pause-symbolic", "Пауза")
        } else {
            ("media-playback-start-symbolic", "Воспроизвести")
        };
        self.toggle.set_icon_name(icon);
        self.toggle.set_tooltip_text(Some(tooltip));
        self.rows.borrow_mut().retain(|row| {
            let Some(button) = row.button.upgrade() else {
                return false;
            };
            self.update_row(row, &button);
            true
        });
    }

    pub fn toggle_playback(self: &Rc<Self>) {
        if !self.loaded.get() {
            let current = self.current.borrow().clone();
            if let Some(song) = current {
                let restored = self
                    .requested
                    .borrow()
                    .is_none()
                    .then(|| self.start_at.get());
                self.play(song);
                if let Some(pos) = restored {
                    self.start_at.set(pos);
                }
            }
        } else if let Some(engine) = self.audio() {
            let paused = engine
                .get_property::<String>("pause")
                .is_ok_and(|flag| flag == "yes");
            if engine.set_property("pause", !paused).is_ok() {
                self.show_playing(paused);
            }
        }
    }

    pub fn stop(&self) {
        self.warm.borrow_mut().clear();
        self.appended.take();
        self.genre.take();
        self.queue.replace(None);
        self.start_at.set(0.);
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.current.replace(None);
        self.update_controls();
        self.requested.replace(None);
        if let Some(engine) = self.audio() {
            let _ = engine.command("stop", &[]);
        }
        self.source.take();
        self.show_playing(false);
        self.loaded.set(false);
        self.toggle.set_sensitive(false);
        self.seek.set_sensitive(false);
        self.seek.set_range(0.0, 1.0);
        self.seek.set_value(0.0);
        self.position.set_label("0:00");
        self.duration.set_label("0:00");
        self.title.set_label("Выбери трек");
        self.title.set_tooltip_text(None);
        self.cover.set_paintable(
            crate::home::picture(include_bytes!("art/chrome1.png"), 50)
                .paintable()
                .as_ref(),
        );
        self.tint.load_from_data("");
        self.set_status("SoundCloud");
    }

    fn load_cover(self: &Rc<Self>, url: reqwest::Url, generation: u64) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(Some((texture, css))) = gio::spawn_blocking(move || {
                let bytes = glib::Bytes::from_owned(crate::fetch_artwork(url)?);
                let texture = gdk::Texture::from_bytes(&bytes).ok()?;
                let css = crate::effects::tint(&texture);
                Some((texture, css))
            })
            .await
            else {
                return;
            };
            let Some(p) = weak.upgrade() else { return };
            if p.generation_id() != generation {
                return;
            }
            p.cover.set_paintable(Some(&texture));
            if let Some(css) = css {
                p.tint.load_from_data(&css);
            }
        });
    }
    fn play(self: &Rc<Self>, song: Song) {
        if !self.transition(&song, 0.) {
            self.load(song, false);
        }
    }
    fn load(self: &Rc<Self>, song: Song, mp3_only: bool) {
        let q = self.queue.take();
        self.stop();
        self.queue.replace(q);
        let active = self.generation.clone();
        let generation = active.load(Ordering::Relaxed);
        self.title.set_label(&song.title);
        self.set_status("Загрузка…");
        self.requested.replace(Some(song.url.clone()));
        self.current.replace(Some(song.clone()));
        if !mp3_only && self.prefs.borrow().resume {
            self.start_at.set(crate::stats::position(self, &song));
        }
        let cache = crate::offline::path(&self.profile.borrow(), &song.url);

        self.update_controls();
        let needs_art = song.artwork.is_none();
        if let Some(url) = song.artwork.clone() {
            self.load_cover(url, generation);
        }
        let weak = Rc::downgrade(self);
        let session = self.session.clone();
        #[cfg(test)]
        let local_audio = self.local_audio.borrow().clone();
        #[cfg(test)]
        let fail_first = self.fail_first.take();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                #[cfg(test)]
                if let Some(local) = local_audio {
                    if fail_first && !mp3_only {
                        return Ok((
                            song,
                            local.join("missing-cloudwave-sample.wav").unwrap(),
                            true,
                        ));
                    }
                    return Ok((song, local, false));
                }
                if !mp3_only
                    && cache.is_file()
                    && let Ok(url) = reqwest::Url::from_file_path(cache)
                {
                    return Ok((song, url, true));
                }
                if song.url.scheme() == "file" {
                    let path = song
                        .url
                        .to_file_path()
                        .map_err(|_| "Не удалось открыть путь к файлу.")?;
                    if !path.is_file() {
                        return Err("Аудиофайл перемещён или удалён.".into());
                    }
                    let url = song.url.clone();
                    return Ok((song, url, false));
                }
                #[cfg(test)]
                if song.url.as_str() != "https://soundcloud.com/nasa/apollo-11-we-have-a-lift-off"
                    || song.title != "Apollo 11: We Have a Lift-Off"
                    || song.author != "NASA"
                {
                    return Err(
                        "Для сетевого теста разрешена только архивная запись запуска NASA.".into(),
                    );
                }
                session
                    .lock()
                    .map_err(|_| "Ошибка подключения к API.")?
                    .as_mut()
                    .ok_or("Войди через SoundCloud.")?
                    .stream(song, mp3_only, || {
                        active.load(Ordering::Relaxed) == generation
                    })
            })
            .await;
            let Some(player) = weak.upgrade() else { return };
            if player.generation.load(Ordering::Relaxed) != generation {
                return;
            }
            player.toggle.set_sensitive(true);
            let (song, url, can_retry) = match result {
                Ok(Ok(stream)) => stream,
                Ok(Err(message)) => return player.set_status(&message),
                Err(_) => return player.set_status("Не удалось получить поток."),
            };
            let source = if url.scheme() == "https" && crate::network::direct() {
                let ready = gio::spawn_blocking(move || direct::Source::prepare(url)).await;
                if player.generation_id() != generation {
                    return;
                }
                match ready {
                    Ok(Ok(source)) => source,
                    _ if can_retry && player.retry_mp3() => return,
                    Ok(Err(message)) => return player.set_status(message),
                    Err(_) => return player.set_status("Не удалось открыть аудио."),
                }
            } else {
                direct::Source::native(url)
            };
            let Some(engine) = player.audio() else {
                crate::system::event("Ошибка запуска libmpv");
                return player.set_status("Не удалось запустить libmpv.");
            };
            if needs_art && let Some(url) = song.artwork.clone() {
                player.load_cover(url, generation);
            }
            player.title.set_label(&song.title);
            player.title.set_tooltip_text(Some(&song.title));
            player.current.replace(Some(song));
            while engine.wait_event(0.0).is_some() {}
            let _ = engine.set_property("volume", player.volume.value());
            if engine.set_property("pause", false).is_err()
                || engine
                    .command("loadfile", &[source.path(), "replace"])
                    .is_err()
            {
                if can_retry && player.retry_mp3() {
                    return;
                }
                return player.set_status("Не удалось запустить поток.");
            }
            player.source.replace(Some(source));
            player.toggle.set_sensitive(false);
            glib::timeout_add_local(Duration::from_millis(80), move || {
                let Some(player) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if player.generation.load(Ordering::Relaxed) != generation {
                    return glib::ControlFlow::Break;
                }
                player.tick(can_retry)
            });
        });
    }

    fn retry_mp3(self: &Rc<Self>) -> bool {
        let Some(song) = self.song() else {
            return false;
        };
        let position = self.start_at.get().max(self.seek.value());
        self.load(song, true);
        self.start_at.set(position);
        self.set_status("Пробую MP3…");
        true
    }

    fn tick(self: &Rc<Self>, can_retry: bool) -> glib::ControlFlow {
        let Some(engine) = self.audio() else {
            return glib::ControlFlow::Break;
        };
        while let Some(event) = engine.wait_event(0.0) {
            match event {
                Ok(Event::FileLoaded) => {
                    self.loaded.set(true);
                    self.prepare();
                    if let Some(f) = self.on_queue.borrow().as_ref() {
                        f()
                    }
                    let pos = self.start_at.take();
                    if pos > 0. {
                        let _ = engine.command("seek", &[&pos.to_string(), "absolute+exact"]);
                    }
                    self.toggle.set_sensitive(true);
                    self.show_playing(true);
                    if let Some(song) = self.current.borrow().as_ref() {
                        self.set_status(&song.author);
                    }
                }
                Ok(Event::EndFile(mpv_end_file_reason::Eof | mpv_end_file_reason::Error))
                | Err(_) => {
                    // A read error can surface as EOF from a custom mpv stream.
                    let eof = matches!(event, Ok(Event::EndFile(mpv_end_file_reason::Eof)))
                        && !self.source.borrow().as_ref().is_some_and(|s| s.failed());
                    if can_retry && !eof && self.retry_mp3() {
                        return glib::ControlFlow::Break;
                    }
                    if eof {
                        if let Some((song, retry, source)) = self.appended.take()
                            && self.next_is(&song)
                        {
                            self.source.replace(Some(source));
                            self.adopt(song, retry, false);
                            return glib::ControlFlow::Break;
                        }
                        if self.repeat.is_active() {
                            if let Some(song) = self.song() {
                                self.play(song);
                                return glib::ControlFlow::Break;
                            }
                        } else if self.advance(1) || self.auto_wave() {
                            return glib::ControlFlow::Break;
                        }
                    }
                    self.source.take();
                    self.show_playing(false);
                    self.loaded.set(false);
                    self.toggle.set_sensitive(true);
                    self.seek.set_sensitive(false);
                    self.set_status(if eof {
                        "Трек завершён"
                    } else {
                        "Ошибка потока. Нажми ▶ для повтора."
                    });
                    return glib::ControlFlow::Break;
                }
                _ => {}
            }
        }
        if self.loaded.get() {
            let manifest_duration = self.source.borrow().as_ref().and_then(|s| s.duration);
            if let Some(duration) =
                manifest_duration.or_else(|| engine.get_property::<f64>("duration").ok())
                && duration > 0.0
                && (duration != self.seek.adjustment().upper() || !self.seek.is_sensitive())
            {
                self.seek.set_range(0.0, duration);
                self.duration
                    .set_label(&format_duration((duration * 1000.0) as u64));
                self.seek.set_sensitive(
                    engine
                        .get_property::<String>("seekable")
                        .is_ok_and(|flag| flag == "yes"),
                );
            }
            if let Ok(seconds) = engine.get_property::<f64>("time-pos") {
                self.seek.set_value(seconds);
                if self.boundary(&engine, seconds) {
                    return glib::ControlFlow::Break;
                }
                self.position
                    .set_label(&format_duration((seconds * 1000.0) as u64));
            }
        }
        glib::ControlFlow::Continue
    }
}

struct Warm {
    song: Song,
    source: Arc<direct::Source>,
    retry: bool,
    mpv: Rc<Mpv>,
}
impl Player {
    pub fn audio(&self) -> Option<Rc<Mpv>> {
        self.active.borrow().clone().or_else(|| self.engine.clone())
    }
    fn next_is(&self, s: &Song) -> bool {
        !self.repeat.is_active()
            && !self.shuffle.is_active()
            && self
                .queue()
                .is_some_and(|(v, i)| v.get(i + 1).is_some_and(|x| x.url == s.url))
    }
    fn prepare(self: &Rc<Self>) {
        let Some((v, i)) = self.queue() else { return };
        self.warm
            .borrow_mut()
            .retain(|w| v.iter().skip(i + 1).take(3).any(|s| s.url == w.song.url));
        let weak = Rc::downgrade(self);
        let generation = self.generation_id();
        let active = self.generation.clone();
        glib::spawn_future_local(async move {
            let current = |p: &Player| {
                p.generation_id() == generation
                    && p.queue()
                        .is_some_and(|(q, index)| index == i && Rc::ptr_eq(&v, &q))
            };
            for song in v.iter().skip(i + 1).take(3).cloned() {
                if cfg!(test) && song.url.scheme() != "file" {
                    continue;
                }
                let Some(p) = weak.upgrade().filter(|p| current(p)) else {
                    return;
                };
                if p.warm.borrow().iter().any(|w| w.song.url == song.url) {
                    continue;
                }
                let cache = crate::offline::path(&p.profile.borrow(), &song.url);
                let session = p.session.clone();
                let guard = active.clone();
                let Ok(Some((song, source, retry, m))) = gio::spawn_blocking(move || {
                    let (song, url, retry) = if song.url.scheme() == "file" {
                        (song.clone(), song.url, false)
                    } else if cache.is_file() {
                        (song, reqwest::Url::from_file_path(cache).ok()?, true)
                    } else {
                        session
                            .lock()
                            .ok()?
                            .as_mut()?
                            .stream(song, false, || guard.load(Ordering::Relaxed) == generation)
                            .ok()?
                    };
                    if guard.load(Ordering::Relaxed) != generation {
                        return None;
                    }
                    let m = engine()?;
                    let source = direct::Source::prepare(url).ok()?;
                    if guard.load(Ordering::Relaxed) != generation {
                        return None;
                    }
                    m.set_property("pause", true).ok()?;
                    m.set_property("demuxer-max-bytes", "4MiB").ok()?;
                    m.command("loadfile", &[source.path(), "replace"]).ok()?;
                    Some((song, source, retry, m))
                })
                .await
                else {
                    continue;
                };
                if !current(&p) {
                    return;
                }
                p.warm.borrow_mut().push(Warm {
                    song,
                    source,
                    retry,
                    mpv: Rc::new(m),
                });
            }
        });
    }
    fn adopt(self: &Rc<Self>, song: Song, retry: bool, already_selected: bool) {
        if !already_selected && let Some((v, i)) = self.queue() {
            self.queue.replace(Some((v, i + 1)));
        }
        let id = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        self.genre.take();
        self.requested.replace(Some(song.url.clone()));
        self.title.set_label(&song.title);
        self.title.set_tooltip_text(Some(&song.title));
        self.seek.set_value(0.);
        self.seek.set_sensitive(false);
        self.loaded.set(false);
        self.start_at
            .set(if self.prefs.borrow().resume && already_selected {
                crate::stats::position(self, &song)
            } else {
                0.
            });
        self.cover.set_paintable(
            crate::home::picture(include_bytes!("art/chrome1.png"), 50)
                .paintable()
                .as_ref(),
        );
        if let Some(u) = song.artwork.clone() {
            self.load_cover(u, id)
        }
        self.current.replace(Some(song));
        self.update_controls();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(60), move || {
            let Some(p) = weak.upgrade().filter(|p| p.generation_id() == id) else {
                return glib::ControlFlow::Break;
            };
            p.tick(retry)
        });
    }
    fn transition(self: &Rc<Self>, s: &Song, fade: f64) -> bool {
        let Some(idx) = self.warm.borrow().iter().position(|w| w.song.url == s.url) else {
            return false;
        };
        let w = self.warm.borrow_mut().remove(idx);
        let Some(old) = self.audio() else {
            return false;
        };
        self.appended.take();
        let m = w.mpv;
        if let Err(error) = crate::effects::apply(&m, &self.prefs.borrow(), self.visual.get()) {
            self.status.set_label(error);
            return false;
        }
        let _ = m.set_property("volume", if fade > 0. { 0. } else { self.volume.value() });
        if m.set_property("pause", false).is_err() {
            return false;
        }
        self.toggle.set_sensitive(false);
        self.active.replace(Some(m.clone()));
        let previous = self.source.replace(Some(w.source));
        if fade > 0. && self.prefs.borrow().resume && let Some(previous_song) = self.song() {
            crate::settings::save(crate::stats::resume(self, &previous_song), b"0");
        }
        self.adopt(w.song, w.retry, fade == 0.);
        if fade == 0. {
            let _ = old.command("stop", &[]);
            return true;
        }
        let weak = Rc::downgrade(self);
        let gen_id = self.generation_id();
        glib::timeout_add_local(Duration::from_millis(30), move || {
            let _keep_alive = &previous;
            if let Some(p) = weak.upgrade().filter(|p| p.generation_id() == gen_id) {
                let _ = old.set_property("pause", p.loaded.get() && !p.playing.get());
                let t = (m.get_property::<f64>("time-pos").unwrap_or(0.) / fade).clamp(0., 1.);
                let _ = old.set_property("volume", p.volume.value() * (1. - t));
                let _ = m.set_property("volume", p.volume.value() * t);
                if t < 1. && (!p.toggle.is_sensitive() || p.loaded.get()) {
                    return glib::ControlFlow::Continue;
                }
                let _ = m.set_property("volume", p.volume.value());
            }
            let _ = old.command("stop", &[]);
            glib::ControlFlow::Break
        });
        true
    }
    fn boundary(self: &Rc<Self>, m: &Mpv, pos: f64) -> bool {
        let prefs = self.prefs.borrow().clone();
        if let Some((s, _, _)) = self.appended.borrow().as_ref()
            && (!self.next_is(s) || prefs.fade > 0 || !prefs.gapless)
        {
            let _ = m.command("playlist-clear", &[]);
        } else if self.appended.borrow().is_some() {
            return false;
        }
        if self.appended.borrow().is_some() {
            self.appended.take();
        }
        let left = self.seek.adjustment().upper() - pos;
        if !self.seek.is_sensitive()
            || left <= 0.
            || left > 5f64.max(prefs.fade as f64) * prefs.rate()
        {
            return false;
        }
        let Some((v, i)) = self.queue() else {
            return false;
        };
        let Some(song) = v.get(i + 1).filter(|s| self.next_is(s)) else {
            return false;
        };
        if prefs.fade > 0 {
            return self.is_playing() && left <= prefs.fade as f64 * prefs.rate() && self.transition(song, left);
        }
        if prefs.gapless
            && let Some(w) = self.warm.borrow().iter().find(|w| w.song.url == song.url)
            && m.command("loadfile", &[w.source.path(), "append"]).is_ok()
        {
            self.appended
                .replace(Some((w.song.clone(), w.retry, w.source.clone())));
        }
        false
    }
    fn auto_wave(self: &Rc<Self>) -> bool {
        if !self.prefs.borrow().radio {
            return false;
        }
        let Some(urn) = self.song().and_then(|s| s.urn) else {
            return false;
        };
        let session = self.session.clone();
        let weak = Rc::downgrade(self);
        let id = self.generation_id();
        self.show_playing(false);
        self.loaded.set(false);
        self.set_status("Автоволна…");
        glib::spawn_future_local(async move {
            let list =
                gio::spawn_blocking(move || session.lock().ok()?.as_mut()?.station(&urn).ok())
                    .await;
            let Some(p) = weak.upgrade().filter(|p| p.generation_id() == id) else {
                return;
            };
            if let Ok(Some(list)) = list {
                let (mut v, i) = p
                    .queue()
                    .unwrap_or_else(|| (Rc::new(vec![p.song().unwrap()]), 0));
                for s in list.tracks.iter().filter_map(|t| t.song()) {
                    if !v.iter().any(|x| x.url == s.url) {
                        Rc::make_mut(&mut v).push(s)
                    }
                }
                if v.len() > i + 1 {
                    p.start_queue((v, i + 1));
                    return;
                }
            }
            p.set_status("Автоволна недоступна");
        });
        true
    }
}
#[cfg(test)]
#[test]
#[ignore = "GTK and local null output"]
fn stage3_queue() {
    gtk::disable_setlocale();
    gtk::test_synced(|| {
        let p = Player::new(Default::default());
        let dir = std::env::temp_dir().join(glib::uuid_string_random().as_str());
        std::fs::create_dir_all(&dir).unwrap();
        let mut wav = vec![];
        wav.extend(b"RIFF");
        wav.extend(192036_u32.to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend([1, 0, 1, 0]);
        wav.extend(48000_u32.to_le_bytes());
        wav.extend(96000_u32.to_le_bytes());
        wav.extend([2, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend(192000_u32.to_le_bytes());
        for n in 0..96000 {
            wav.extend(
                ((((n as f64 * std::f64::consts::TAU / 400.).sin()) * 3000.) as i16).to_le_bytes(),
            )
        }
        let v = Rc::new(
            (0..4)
                .map(|i| {
                    let path = dir.join(format!("{i}.wav"));
                    std::fs::write(&path, &wav).unwrap();
                    Song {
                        url: reqwest::Url::from_file_path(path).unwrap(),
                        title: i.to_string(),
                        author: "Test".into(),
                        artwork: None,
                        urn: None,
                    }
                })
                .collect::<Vec<_>>(),
        );
        glib::MainContext::default().block_on(async {
            let preview = Rc::new(Preview::default());
            let status = gtk::Label::new(None);
            let sample = preview.button(&p, v[2].clone(), &status);
            let generation = p.generation_id();
            sample.emit_clicked();
            for _ in 0..50 {
                glib::timeout_future(Duration::from_millis(40)).await;
                if status.text().starts_with("Предпрослушивание") { break; }
            }
            assert!(status.text().starts_with("Предпрослушивание"), "{}", status.text());
            sample.emit_clicked();
            assert!(p.queue().is_none());
            assert_eq!(p.generation_id(), generation);
            p.visual.set(true);
            p.configure(|s| {
                s.fade = 1;
                s.effect = 4;
                s.eq[1] = 3;
            });
            p.start_queue((Rc::new(v[..2].to_vec()), 0));
            for _ in 0..15 {
                glib::timeout_future(Duration::from_millis(30)).await;
                if p.loaded.get() {
                    break;
                }
            }
            assert!(p.loaded.get());
            p.enqueue(v[2].clone());
            p.enqueue(v[3].clone());
            for _ in 0..15 {
                glib::timeout_future(Duration::from_millis(50)).await;
                if p.warm.borrow().len() == 3 {
                    break;
                }
            }
            assert_eq!(p.warm.borrow().len(), 3);
            for s in &v[1..] {
                assert!(p.warm.borrow().iter().any(|w| w.song.url == s.url));
            }
            p.toggle_playback();
            assert!(!p.is_playing());
            p.seek_song(&v[0], 1.35);
            glib::timeout_future(Duration::from_millis(350)).await;
            assert_eq!(p.queue().unwrap().1, 0);
            assert!(!p.is_playing());
            p.toggle_playback();
            for _ in 0..25 {
                glib::timeout_future(Duration::from_millis(70)).await;
                if p.queue().unwrap().1 == 1 && p.is_playing() {
                    break;
                }
            }
            assert_eq!(p.queue().unwrap().1, 1);
            assert!(p.is_playing());
            assert!(p.active.borrow().is_some());
            let m = p.audio().unwrap();
            glib::timeout_future(Duration::from_millis(320)).await;
            let level = |n| {
                m.get_property::<String>(&format!(
                    "af-metadata/fft/by-key/lavfi.aspectralstats.{n}.mean"
                ))
                .unwrap()
                .parse::<f64>()
                .unwrap()
            };
            assert!(level(4) > level(9));
            p.configure(|s| {
                s.fade = 0;
                s.effect = 0;
                s.eq = [0; 10]
            });
            for _ in 0..40 {
                glib::timeout_future(Duration::from_millis(80)).await;
                if p.queue().unwrap().1 == 2 && p.is_playing() {
                    break;
                }
            }
            assert_eq!(p.queue().unwrap().1, 2);
            assert!(p.is_playing());
            assert!(Rc::ptr_eq(&m, &p.audio().unwrap()));
            assert_eq!(p.queue().unwrap().0.len(), 4);
            // Optional soak run using only the generated local fixtures.
            if let Some(count) = std::env::var("CW_SOAK_TRACKS").ok()
                .and_then(|v| v.parse::<usize>().ok()).filter(|n| (4..=10000).contains(n))
            {
                let songs = (0..count).map(|i| v[i % v.len()].clone()).collect();
                p.start_queue((Rc::new(songs), 0));
                let mut last = 0;
                let mut stall = 0;
                while last < count - 1 {
                    glib::timeout_future(Duration::from_millis(250)).await;
                    let (queue, index) = p.queue().unwrap();
                    assert_eq!(queue.len(), count);
                    assert!(index >= last);
                    if index == last {
                        stall += 1;
                        assert!(stall < 40, "playback stalled at {index}");
                    } else {
                        stall = 0;
                        last = index;
                        if index % 10 == 0 || index == count - 1 {
                            let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
                            let rss = status.lines().find(|line| line.starts_with("VmRSS:")).unwrap_or("");
                            eprintln!("queue {}/{count} {rss}", index + 1);
                        }
                    }
                }
            }
            p.stop();
        });
        std::fs::remove_dir_all(dir).unwrap();
    });
}
