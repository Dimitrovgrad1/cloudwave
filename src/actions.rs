use super::*;
use soundcloud::Comments;

fn moved_index(current: usize, from: usize, to: usize) -> usize {
    if current == from {
        to
    } else if from < current && current <= to {
        current - 1
    } else if to <= current && current < from {
        current + 1
    } else {
        current
    }
}
impl App {
    pub fn output_picker(self: &Rc<Self>) -> gtk::MenuButton {
        let out = gtk::MenuButton::builder().label("Audio Output").build();
        let outputs = gtk::Popover::new();
        let devices = column(4);
        let scroll = gtk::ScrolledWindow::builder()
            .max_content_height(320)
            .propagate_natural_height(true)
            .min_content_width(300)
            .child(&devices)
            .build();
        outputs.set_child(Some(&scroll));
        out.set_popover(Some(&outputs));
        let weak = Rc::downgrade(self);
        let picker = out.downgrade();
        outputs.connect_show(move |_| {
            let Some(app) = weak.upgrade() else {
                return;
            };
            clear(&devices);
            let audio = app.player.audio();
            let engine = audio.as_ref();
            let n = engine
                .and_then(|m| m.get_property::<i64>("audio-device-list/count").ok())
                .unwrap_or_default();
            let mut options = vec![("auto".to_string(), "Системный выход".to_string())];
            for i in 0..n.min(60) {
                if let Some(m) = engine
                    && let Ok(name) =
                        m.get_property::<String>(&format!("audio-device-list/{i}/name"))
                    && name != "auto"
                {
                    let desc = m
                        .get_property::<String>(&format!("audio-device-list/{i}/description"))
                        .unwrap_or_else(|_| name.clone());
                    options.push((name, desc));
                }
            }
            for (name, desc) in options {
                let b = gtk::Button::with_label(&desc);
                if app.player.prefs.borrow().device == name {
                    b.add_css_class("accent");
                }
                devices.append(&b);
                let picker = picker.clone();
                b.connect_clicked(glib::clone!(
                    #[weak]
                    app,
                    move |b| {
                        if app.player.audio().is_some() {
                            app.player.configure(|s| s.device = name.clone());
                            if app.player.prefs.borrow().device != name {
                                b.set_label("Выход недоступен");
                                return;
                            }
                            if let Some(out) = picker.upgrade() {
                                out.set_label(&desc.chars().take(24).collect::<String>());
                                out.set_tooltip_text(Some(&desc));
                            }
                            if let Some(pop) = b
                                .ancestor(gtk::Popover::static_type())
                                .and_downcast::<gtk::Popover>()
                            {
                                pop.popdown();
                            }
                        } else {
                            b.set_label("Выход недоступен")
                        }
                    }
                ));
            }
        });
        out
    }

    pub fn queue_row(self: &Rc<Self>, songs: Rc<Vec<Song>>, i: usize) -> gtk::Box {
        let line = self.track_row(
            songs[i].clone(),
            None,
            Some((songs.clone(), i)),
            None,
            false,
        );
        let remove = glyph_button("list-remove-symbolic", "Убрать из очереди", "bare");
        remove.set_sensitive(self.player.queue().is_some_and(|(_, index)| index != i));
        line.append(&remove);
        remove.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[strong]
            songs,
            move |_| {
                let Some((old, index)) = app.player.queue() else {
                    return;
                };
                if !Rc::ptr_eq(&old, &songs) || i == index {
                    return;
                }
                let mut list = (*old).clone();
                list.remove(i);
                app.edit_queue(old, index, Rc::new(list), index - usize::from(i < index));
            }
        ));
        let drag = gtk::DragSource::new();
        drag.set_actions(gdk::DragAction::MOVE);
        drag.set_content(Some(&gdk::ContentProvider::for_value(
            &(i as u64).to_value(),
        )));
        line.add_controller(drag);
        let target = gtk::DropTarget::new(u64::static_type(), gdk::DragAction::MOVE);
        target.connect_drop(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[upgrade_or]
            false,
            move |_, value, _, _| {
                let Some((q, index)) = app.player.queue() else {
                    return false;
                };
                let Ok(from) = value.get::<u64>() else {
                    return false;
                };
                let from = from as usize;
                if !Rc::ptr_eq(&q, &songs) || from >= q.len() || from == i {
                    return false;
                }
                let mut list = (*q).clone();
                let item = list.remove(from);
                list.insert(i, item);
                let next = Rc::new(list);
                app.store.inherit(&q, &next);
                app.player
                    .replace_queue((next, moved_index(index, from, i)));
                app.mix_step();
                app.update_up();
                app.refresh_queue_view();
                true
            }
        ));
        line.add_controller(target);
        line
    }
    pub fn context_radio(self: &Rc<Self>, line: &gtk::Box, song: &Song) {
        let right = gtk::GestureClick::new();
        right.set_button(3);
        right.set_propagation_phase(gtk::PropagationPhase::Capture);
        right.connect_pressed(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[weak]
            line,
            #[strong]
            song,
            move |_, _, x, y| {
                let pop = gtk::Popover::new();
                pop.set_parent(&line);
                pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
                let actions = column(4);
                pop.set_child(Some(&actions));
                for (feedback, title) in
                    [(false, "Радио по треку"), (true, app.feedback_label(&song))]
                {
                    let b = gtk::Button::with_label(title);
                    actions.append(&b);
                    b.connect_clicked(glib::clone!(
                        #[weak]
                        app,
                        #[weak]
                        pop,
                        #[strong]
                        song,
                        move |_| {
                            pop.popdown();
                            if feedback {
                                app.less(&song)
                            } else {
                                app.radio(&song)
                            }
                        }
                    ));
                }
                pop.connect_closed(|p| p.unparent());
                pop.popup()
            }
        ));
        line.add_controller(right)
    }
    pub fn composer(self: &Rc<Self>, pane: &gtk::Box, song: &Song, markers: wave::Markers) {
        if !self.signed_in() {
            return;
        }
        let Some(urn) = song.urn.clone() else { return };
        let edit = row(4);
        let field = gtk::Entry::new();
        field.set_hexpand(true);
        field.set_placeholder_text(Some("Комментарий на текущей позиции"));
        let send = glyph_button("mail-send-symbolic", "Опубликовать в SoundCloud", "bare");
        edit.append(&field);
        edit.append(&send);
        pane.append(&edit);
        let result = column(3);
        pane.append(&result);
        send.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[weak]
            field,
            #[weak]
            result,
            #[strong]
            song,
            move |_| {
                let text = field.text().trim().to_string();
                if text.is_empty() {
                    return;
                }
                let ms = (app.player.position_for(&song.url) * 1000.) as u64;
                let urn = urn.clone();
                let song = song.clone();
                let markers = markers.clone();
                let original = text.clone();
                app.request(
                    &result,
                    move |api| api.post_comment(&urn, &text, ms),
                    glib::clone!(
                        #[weak]
                        field,
                        move |app, pane, c| {
                            if field.text().trim() == original {
                                field.set_text("")
                            }
                            app.comment_page(
                                pane,
                                song,
                                Comments {
                                    collection: vec![c],
                                    next_href: None,
                                },
                                Some(markers),
                            )
                        }
                    ),
                );
            }
        ));
    }
    pub fn player_actions(self: &Rc<Self>) {
        let p = &self.player;
        p.list
            .set_tooltip_text(Some("Next Up · перетащи треки для изменения порядка"));
        let click = gtk::GestureClick::new();
        click.connect_released(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_, _, _, _| app.player.info.emit_clicked()
        ));
        p.cover.parent().unwrap().add_controller(click);
        let author = gtk::GestureClick::new();
        author.set_propagation_phase(gtk::PropagationPhase::Capture);
        author.connect_pressed(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |g, _, _, _| {
                if let Some(s) = app.player.song().filter(|s| s.url.scheme() == "https") {
                    g.set_state(gtk::EventSequenceState::Claimed);
                    app.detail_page(&s.author);
                    let body = column(4);
                    app.details.append(&body);
                    app.request(
                        &body,
                        move |api| api.track(&s),
                        |app, body, t| {
                            if let Some(u) = t.user {
                                app.artist(u)
                            } else {
                                body.append(&label("Нет профиля", "subtitle"))
                            }
                        },
                    );
                }
            }
        ));
        p.status.set_cursor_from_name(Some("pointer"));
        p.status.add_controller(author);
        let feedback = row(2);
        let less = glyph_button("go-down-symbolic", "👎 Меньше такого", "bare");
        less.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| if let Some(s) = app.player.song() {
                app.less(&s)
            }
        ));
        let like = gtk::Button::with_label("♥");
        like.add_css_class("bare");
        like.set_tooltip_text(Some("Лайк в SoundCloud"));
        like.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| {
                if !app.signed_in() {
                    app.edit_settings();
                    return;
                }
                let Some(song) = app.player.song() else {
                    return;
                };
                let Some(urn) = song.urn else { return };
                let Some(liked) = app.account.borrow().member(account::LIKES, &urn) else {
                    app.player.status.set_label("Лайки ещё не загружены. Повтори позже или обнови профиль.");
                    return;
                };
                let key = urn.clone();
                let epoch = app.cloud_epoch.get();
                let profile = app
                    .account
                    .borrow()
                    .user
                    .as_ref()
                    .and_then(soundcloud::User::id);
                let session = app.session.clone();
                glib::spawn_future_local(async move {
                    let ok = gio::spawn_blocking(move || {
                        session
                            .lock()
                            .ok()?
                            .as_mut()
                            .filter(|api| api.profile().and_then(|u| u.id()) == profile)?
                            .set_like(&urn, !liked)
                            .ok()
                    })
                    .await;
                    if epoch != app.cloud_epoch.get() {
                        return;
                    }
                    if matches!(ok, Ok(Some(()))) {
                        app.account.borrow_mut().mark(account::LIKES, key, !liked);
                        app.refresh_cloud()
                    } else {
                        app.player.status.set_label("Лайк не сохранён")
                    }
                });
            }
        ));
        crate::stage::bind(self, &like);
        feedback.append(&like);
        feedback.append(&less);
        p.bar.insert_child_after(&feedback, Some(&p.info));
        let menu = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text("Действия с треком · Audio Output")
            .valign(gtk::Align::Center)
            .build();
        let pop = gtk::Popover::new();
        menu.set_popover(Some(&pop));
        p.bar.insert_child_after(&menu, Some(&p.list));
        let actions = column(5);
        let eq_slot = column(0);
        actions.append(&eq_slot);
        if let Some(window) = self.window.upgrade() {
            p.bind_web_bar(&window, &feedback, &less, &like, &menu, &eq_slot);
        }
        let body = column(5);
        actions.append(&body);
        let scroll = gtk::ScrolledWindow::builder()
            .child(&actions)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .build();
        pop.set_child(Some(&scroll));
        pop.connect_show(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[weak]
            body,
            #[weak]
            scroll,
            move |pop| {
                while let Some(child) = body.first_child() {
                    body.remove(&child);
                }
                scroll.set_max_content_height(
                    app.window
                        .upgrade()
                        .map_or(440, |w| (w.height() - 150).clamp(280, 620)),
                );
                body.append(&app.output_picker());
                crate::stage::menu(&app, &body, pop);
                let Some(song) = app.player.song() else {
                    return;
                };
                if !app.player.prefs.borrow().streamer
                    && let Some(reason) = app.mix_reason()
                {
                    let source = label(&format!("Источник · {reason}"), "subtitle");
                    source.set_max_width_chars(34);
                    source.set_wrap(true);
                    source.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                    body.append(&source);
                }
                let less = gtk::Button::with_label(app.feedback_label(&song));
                body.append(&less);
                less.connect_clicked(glib::clone!(
                    #[weak]
                    app,
                    #[strong]
                    song,
                    move |b| {
                        app.less(&song);
                        b.set_label(app.feedback_label(&song));
                    }
                ));
                if song.url.scheme() == "file" {
                    return;
                }
                let artist = gtk::Button::with_label(&format!("Автор · {}", song.author));
                body.append(&artist);
                artist.connect_clicked(glib::clone!(
                    #[weak]
                    app,
                    #[weak]
                    pop,
                    #[strong]
                    song,
                    move |_| {
                        pop.popdown();
                        app.detail_page(&song.author);
                        let body = column(4);
                        app.details.append(&body);
                        let s = song.clone();
                        app.request(
                            &body,
                            move |api| api.track(&s),
                            |app, body, t| {
                                if let Some(u) = t.user {
                                    app.artist(u)
                                } else {
                                    body.append(&label("Нет профиля", "subtitle"))
                                }
                            },
                        );
                    }
                ));
                body.append(&app.download(vec![song.clone()]));
                let web = app.external(&song.url);
                web.set_label("Скачать на сайте, если разрешено");
                body.append(&web);
                if !app.signed_in() {
                    return;
                }
                let Some(urn) = song.urn.clone() else { return };
                let result = column(3);
                for (title, action) in [
                    ("♥ Лайк", 0),
                    ("Репост", 1),
                    ("Отменить репост", 2),
                    ("В новый приватный плейлист", 3),
                ] {
                    let b = gtk::Button::with_label(title);
                    if action == 0 {
                        app.account.borrow_mut().bind_member(account::LIKES, urn.clone(), &b, "♥ Убрать лайк", "♥ Лайк");
                    }
                    body.append(&b);
                    b.connect_clicked(glib::clone!(
                        #[weak]
                        app,
                        #[weak]
                        result,
                        #[strong]
                        song,
                        #[strong]
                        urn,
                        move |_| {
                            let title = song.title.clone();
                            let liked = app.account.borrow().member(account::LIKES, &urn);
                            if action == 0 && liked.is_none() { return; }
                            let liked = liked.unwrap_or(false);
                            let key = urn.clone();
                            let urn = urn.clone();
                            clear(&result);
                            app.request(
                                &result,
                                move |api| match action {
                                    0 => api.set_like(&urn, !liked),
                                    1 | 2 => api.repost(&urn, action == 1),
                                    _ => api.create_private_playlist(&title, vec![urn]),
                                },
                                move |app, pane, _| {
                                    if action == 0 {
                                        app.account.borrow_mut().mark(account::LIKES, key, !liked);
                                    }
                                    pane.append(&label("Сохранено в SoundCloud", "subtitle"));
                                    app.refresh_cloud()
                                },
                            );
                        }
                    ));
                }
                let existing = gtk::MenuButton::builder().label("В плейлист").build();
                let sets = gtk::Popover::new();
                let options = column(4);
                let scroll = scroller(&options);
                scroll.set_size_request(260, 240);
                sets.set_child(Some(&scroll));
                existing.set_popover(Some(&sets));
                if let Some(page) = app.account.borrow().pages.get(account::SETS) {
                    for list in &page.lists {
                        let Some(key) = list.urn.clone() else {
                            continue;
                        };
                        let b = gtk::Button::new();
                        let l = single_line(&list.title, "track-title");
                        l.set_max_width_chars(24);
                        b.set_child(Some(&l));
                        options.append(&b);
                        b.connect_clicked(glib::clone!(
                            #[weak]
                            app,
                            #[weak]
                            result,
                            #[strong]
                            urn,
                            #[weak]
                            sets,
                            move |_| {
                                let key = key.clone();
                                let urn = urn.clone();
                                sets.popdown();
                                clear(&result);
                                app.request(
                                    &result,
                                    move |api| api.add_track(&key, &urn),
                                    |app, pane, _| {
                                        pane.append(&label("Трек добавлен", "subtitle"));
                                        app.refresh_cloud()
                                    },
                                );
                            }
                        ));
                    }
                }
                if options.first_child().is_some() {
                    body.append(&existing)
                }
                body.append(&result);
            }
        ));
    }
}
#[cfg(test)]
#[test]
fn drag_keeps_current_song() {
    for current in 0..5 {
        for from in 0..5 {
            for to in 0..5 {
                let mut v = vec![0, 1, 2, 3, 4];
                let x = v.remove(from);
                v.insert(to, x);
                assert_eq!(v[moved_index(current, from, to)], current)
            }
        }
    }
}
