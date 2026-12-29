//! Short, independent audition for manual playlist matching.
use super::*;

#[derive(Default)]
pub(crate) struct Preview {
    serial: Arc<AtomicU64>,
    button: glib::WeakRef<gtk::Button>,
    audio: RefCell<Option<(Mpv, Arc<direct::Source>)>>,
    paused: Cell<Option<u64>>,
}

impl Preview {
    fn stop(&self, player: &Rc<Player>) {
        self.serial.fetch_add(1, Ordering::Relaxed);
        if let Some(b) = self.button.upgrade() {
            b.set_icon_name("media-playback-start-symbolic");
            b.set_tooltip_text(Some("Послушать 15 секунд"));
        }
        self.button.set(None);
        if let Some((mpv, _source)) = self.audio.take() {
            let _ = mpv.command("stop", &[]);
        }
        if self.paused.take() == Some(player.generation_id()) && !player.is_playing() {
            player.toggle_playback();
        }
    }

    pub(crate) fn button(
        self: &Rc<Self>,
        player: &Rc<Player>,
        song: Song,
        status: &gtk::Label,
    ) -> gtk::Button {
        let button = gtk::Button::from_icon_name("media-playback-start-symbolic");
        button.set_tooltip_text(Some("Послушать 15 секунд"));
        let preview = self.clone();
        let player = player.clone();
        let status = status.downgrade();
        let close = preview.clone();
        let owner = player.clone();
        button.connect_unmap(move |b| {
            if close.button.upgrade().as_ref() == Some(b) {
                close.stop(&owner);
            }
        });
        button.connect_clicked(move |b| {
            let Some(status) = status.upgrade() else {
                return;
            };
            let same = preview.button.upgrade().as_ref() == Some(b);
            preview.stop(&player);
            if same {
                status.set_label("Предпрослушивание остановлено");
                return;
            }
            preview.button.set(Some(b));
            b.set_icon_name("media-playback-stop-symbolic");
            b.set_tooltip_text(Some("Остановить предпрослушивание"));
            status.set_label("Подготовка фрагмента…");
            let player = player.clone();
            let preview = preview.clone();
            let serial = preview.serial.clone();
            let request = serial.load(Ordering::Relaxed);
            let generation = player.generation_id();
            let session = player.session.clone();
            let song = song.clone();
            let cache = crate::offline::path(&player.profile.borrow(), &song.url);
            glib::spawn_future_local(async move {
                let ready = gio::spawn_blocking(move || {
                    let current = || serial.load(Ordering::Relaxed) == request;
                    let url = if song.url.scheme() == "file" {
                        song.url
                    } else if cache.is_file() {
                        reqwest::Url::from_file_path(cache).ok()?
                    } else {
                        if cfg!(test) {
                            return None;
                        }
                        session
                            .lock()
                            .ok()?
                            .as_mut()?
                            .stream(song, false, current)
                            .ok()?
                            .1
                    };
                    if !current() {
                        return None;
                    }
                    let mpv = engine()?;
                    let source = direct::Source::prepare(url).ok()?;
                    Some((mpv, source))
                })
                .await;
                if preview.serial.load(Ordering::Relaxed) != request {
                    return;
                }
                if player.generation_id() != generation {
                    preview.stop(&player);
                    return;
                }
                let Ok(Some((mpv, source))) = ready else {
                    status.set_label("Фрагмент недоступен. Выбери другую версию.");
                    preview.stop(&player);
                    return;
                };
                if player.is_playing() {
                    player.toggle_playback();
                    if !player.is_playing() {
                        preview.paused.set(Some(generation));
                    }
                }
                if player.playback_pending()
                    || mpv.set_property("volume", player.volume.value()).is_err()
                    || mpv
                        .set_property("audio-device", player.prefs.borrow().device.as_str())
                        .is_err()
                    || mpv
                        .command("loadfile", &[source.path(), "replace"])
                        .is_err()
                {
                    status.set_label("Не удалось запустить фрагмент");
                    preview.stop(&player);
                    return;
                }
                preview.audio.replace(Some((mpv, source)));
                status.set_label("Предпрослушивание · 15 секунд");
                let started = std::time::Instant::now();
                glib::timeout_add_local(Duration::from_millis(100), move || {
                    if preview.serial.load(Ordering::Relaxed) != request {
                        return glib::ControlFlow::Break;
                    }
                    let mut done = started.elapsed() >= Duration::from_secs(30)
                        || player.generation_id() != generation
                        || player.is_playing();
                    let mut error = false;
                    if let Some((mpv, _)) = preview.audio.borrow().as_ref() {
                        done |= mpv.get_property::<f64>("time-pos").is_ok_and(|t| t >= 15.);
                        while let Some(event) = mpv.wait_event(0.) {
                            match event {
                                Ok(Event::EndFile(mpv_end_file_reason::Error)) | Err(_) => {
                                    error = true
                                }
                                Ok(Event::EndFile(_)) => done = true,
                                _ => {}
                            }
                        }
                    }
                    if done || error {
                        preview.stop(&player);
                        status.set_label(if error {
                            "Не удалось воспроизвести фрагмент"
                        } else {
                            "Выбери запись для этого плейлиста"
                        });
                        glib::ControlFlow::Break
                    } else {
                        glib::ControlFlow::Continue
                    }
                });
            });
        });
        button
    }
}
