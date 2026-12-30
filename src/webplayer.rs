//! Compact SoundCloud layout. Keep the same transport, queue and seek controls
//! across theme changes, including while a stream is playing.
use super::*;

impl Player {
    fn volume_popup(&self) -> gtk::MenuButton {
        let button = gtk::MenuButton::builder()
            .tooltip_text("Громкость")
            .valign(gtk::Align::Center)
            .direction(gtk::ArrowType::Up)
            .build();
        let popup = gtk::Popover::new();
        button.set_popover(Some(&popup));
        let body = column(4);
        popup.set_child(Some(&body));
        let scale = gtk::Scale::new(gtk::Orientation::Vertical, Some(&self.volume.adjustment()));
        scale.set_draw_value(false);
        scale.set_inverted(true);
        scale.set_height_request(108);
        scale.set_tooltip_text(Some("Громкость"));
        body.append(&scale);
        let mute = gtk::Button::new();
        self.mute
            .bind_property("icon-name", &button, "icon-name")
            .sync_create()
            .build();
        self.mute
            .bind_property("icon-name", &mute, "icon-name")
            .sync_create()
            .build();
        self.mute
            .bind_property("tooltip-text", &mute, "tooltip-text")
            .sync_create()
            .build();
        let original = self.mute.downgrade();
        mute.connect_clicked(move |_| {
            if let Some(b) = original.upgrade() {
                b.emit_clicked()
            }
        });
        body.append(&mute);
        button
    }

    pub(crate) fn bind_web_bar(
        self: &Rc<Self>,
        window: &gtk::ApplicationWindow,
        feedback: &gtk::Box,
        less: &gtk::Button,
        like: &gtk::Button,
        menu: &gtk::MenuButton,
        eq_slot: &gtk::Box,
    ) {
        let frame = self.cover.parent().unwrap();
        let info = self.info.child().and_downcast::<gtk::Box>().unwrap();
        let eq = self.expand.prev_sibling().unwrap();
        let eq_slot = eq_slot.clone();
        let feedback = feedback.clone();
        let volume = self.volume_popup();
        self.bar.insert_child_after(&volume, Some(&self.mute));
        self.position.add_css_class("elapsed");
        self.info.add_css_class("player-info");
        like.add_css_class("player-like");
        volume.add_css_class("player-volume");

        let mut native = Vec::new();
        let mut child = self.bar.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            native.push(widget);
        }
        let browser: Vec<gtk::Widget> = vec![
            self.prev.clone().upcast(),
            self.toggle.clone().upcast(),
            self.next.clone().upcast(),
            self.shuffle.clone().upcast(),
            self.repeat.clone().upcast(),
            self.position.clone().upcast(),
            self.seek.clone().upcast(),
            self.duration.clone().upcast(),
            volume.clone().upcast(),
            frame.clone(),
            self.info.clone().upcast(),
            feedback.clone().upcast(),
            menu.clone().upcast(),
            self.list.clone().upcast(),
        ];
        let weak = Rc::downgrade(self);
        let less = less.clone();
        let last = Cell::new(None);
        let update = move |w: &gtk::ApplicationWindow| {
            let web = w.has_css_class("soundcloud");
            feedback
                .set_visible(web || (!w.has_css_class("compact") && !w.has_css_class("minimal")));
            if last.replace(Some(web)) == Some(web) {
                return;
            }
            let Some(p) = weak.upgrade() else { return };
            // The EQ controls remember unsaved slider positions. Move the existing
            // widget between the strip and the overflow menu rather than cloning it.
            if web {
                p.bar.remove(&eq);
                eq_slot.append(&eq);
            } else if eq_slot.first_child().is_some() {
                eq_slot.remove(&eq);
                p.bar.append(&eq);
            }
            eq_slot.set_visible(web);
            let mut previous = None;
            for child in if web { &browser } else { &native } {
                p.bar.reorder_child_after(child, previous);
                previous = Some(child);
            }
            p.bar.set_spacing(if web { 4 } else { 7 });
            info.set_spacing(if web { 0 } else { 2 });
            info.reorder_child_after(if web { &p.status } else { &p.title }, None::<&gtk::Widget>);
            let size = if web { 30 } else { 50 };
            frame.set_size_request(size, size);
            p.cover.set_size_request(size, size);
            volume.set_visible(web);
            less.set_visible(!web);
            p.mute.set_visible(!web);
            p.volume.set_visible(!web);
            p.expand.set_visible(!web);
        };
        update(window);
        window.connect_css_classes_notify(update);
    }
}

#[test]
#[ignore = "требуется графическая сессия, без сети"]
fn browser_player_switches_layout() {
    gtk::disable_setlocale();
    gtk::test_synced(|| {
        let application = gtk::Application::builder()
            .application_id(crate::APP_ID)
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        application.register(gio::Cancellable::NONE).unwrap();
        let app = crate::build_window(&application, false);
        let window = app.window.upgrade().unwrap();
        let p = &app.player;
        window.set_default_size(850, 600);
        let equalizer = p.expand.prev_sibling().unwrap();
        let volume = p.volume.adjustment();
        p.volume.set_value(37.);
        glib::MainContext::default().block_on(async {
            for theme in ["classic", "minimal", "sc-dark", "modern"] {
                crate::design::apply(&window, theme);
                glib::timeout_future(Duration::from_millis(350)).await;
                let web = window.has_css_class("soundcloud");
                assert_eq!(p.volume.is_visible(), !web);
                assert_eq!(p.volume.value(), 37.);
                assert_eq!(volume, p.volume.adjustment());
                assert_eq!(p.cover.width_request(), if web { 30 } else { 50 });
                assert_eq!(
                    p.bar.first_child(),
                    if web {
                        Some(p.prev.clone().upcast())
                    } else {
                        p.cover.parent()
                    }
                );
                if web {
                    assert_eq!(p.cover.parent().unwrap().width(), 30);
                    assert!(p.seek.width() > 80);
                    assert!(p.bar.height() <= 48);
                    assert_ne!(equalizer.parent(), Some(p.bar.clone().upcast()));
                    for widget in [p.duration.next_sibling(), p.list.prev_sibling()] {
                        let menu = widget.and_downcast::<gtk::MenuButton>().unwrap();
                        // Wait for GTK to finish closing one menu before opening the next.
                        let popup = menu.popover().unwrap();
                        for mapped in [true, false] {
                            if mapped {
                                menu.popup();
                            } else {
                                menu.popdown();
                            }
                            for _ in 0..60 {
                                glib::timeout_future(Duration::from_millis(20)).await;
                                if popup.is_mapped() == mapped {
                                    break;
                                }
                            }
                            assert_eq!(popup.is_mapped(), mapped, "{theme} {:?}", menu.tooltip_text());
                        }
                    }
                } else {
                    assert_eq!(p.expand.prev_sibling().as_ref(), Some(&equalizer));
                }
            }
        });
        window.destroy();
    });
}
