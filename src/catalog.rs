use super::*;
use player::Queue;
use soundcloud::{Comments, Playlist};

// Keep the playing row even if it is a repeated track. Earlier duplicates
// must not shift selection to a different recording.
fn unique_queue(songs: &[Song], index: usize) -> Queue {
    let mut ids = std::collections::HashSet::new();
    let mut urls = std::collections::HashSet::new();
    let mut next = Vec::new();
    let mut selected = 0;
    for (i, s) in songs.iter().enumerate() {
        if i != index
            && (s.url == songs[index].url
                || s.urn.is_some() && s.urn == songs[index].urn
                || urls.contains(&s.url)
                || s.urn.as_ref().is_some_and(|id| ids.contains(id)))
        {
            continue;
        }
        if i == index {
            selected = next.len();
        }
        urls.insert(s.url.clone());
        if let Some(id) = &s.urn {
            ids.insert(id.clone());
        }
        next.push(s.clone());
    }
    (Rc::new(next), selected)
}
#[test]
fn duplicates_keep_current_track_and_order() {
    let song = |n| Song {
        url: Url::parse(&format!("https://soundcloud.com/test/t{n}")).unwrap(),
        title: format!("song{n}"),
        author: "test".into(),
        artwork: None,
        urn: Some(format!("soundcloud:tracks:{n}")),
    };
    let mut list = [1, 2, 2, 1, 3, 4, 1].map(song);
    list[5].urn = list[4].urn.clone();
    let (result, index) = unique_queue(&list, 3);
    assert_eq!(index, 1);
    assert_eq!(
        result.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(),
        ["song2", "song1", "song3"]
    );
}
impl App {
    pub fn enqueue_song(self: &Rc<Self>, song: Song) {
        let old = self.player.queue();
        self.player.enqueue(song);
        if let (Some((a, _)), Some((b, _))) = (old, self.player.queue()) {
            self.store.inherit(&a, &b)
        }
        self.update_up();
        self.refresh_queue_view();
    }
    pub fn bind_player(self: &Rc<Self>) {
        self.player.info.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| {
                if let Some(song) = app.player.song() {
                    app.open_item(song);
                }
            }
        ));
        self.player.list.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| {
                if app.player.queue().is_some() {
                    app.detail_page("Очередь");
                    let view = column(4);
                    view.add_css_class("queue-view");
                    app.details.append(&view);
                    app.render_queue(&view);
                }
            }
        ));
    }

    pub fn refresh_queue_view(self: &Rc<Self>) {
        if let Some(view) = self
            .details
            .last_child()
            .filter(|w| w.has_css_class("queue-view"))
            .and_downcast::<gtk::Box>()
        {
            self.render_queue(&view)
        }
    }
    fn render_queue(self: &Rc<Self>, view: &gtk::Box) {
        let Some((songs, index)) = self.player.queue() else {
            return;
        };
        clear(view);
        view.append(&label(
            &format!("Next Up  ·  {} из {}", index + 1, songs.len()),
            "heading",
        ));
        let actions = row(6);
        if !self.player.prefs.borrow().streamer
            && let Some(reason) = self.mix_reason()
        {
            let source = label(&format!("Источник · {reason}"), "subtitle");
            source.set_wrap(true);
            source.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            view.append(&source);
        }
        let save = gtk::Button::with_label("Сохранить как плейлист");
        save.set_tooltip_text(Some("Сохранить всю очередь в медиатеку на этом устройстве"));
        let unique = gtk::Button::with_label("Убрать повторы");
        unique.set_tooltip_text(Some(
            "Оставить текущую запись и по одной копии остальных треков",
        ));
        actions.append(&save);
        actions.append(&unique);
        view.append(&actions);
        save.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| {
                let Some((q, _)) = app.player.queue() else {
                    return;
                };
                let title = glib::DateTime::now_local()
                    .and_then(|d| d.format("Очередь · %d.%m.%Y %H:%M"))
                    .map_or("Очередь".to_owned(), |d| d.to_string());
                app.local_playlist(title, &q);
            }
        ));
        unique.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |b| {
                let Some((q, i)) = app.player.queue() else {
                    return;
                };
                let (next, j) = unique_queue(&q, i);
                if q.len() == next.len() {
                    b.set_label("Повторов нет");
                    b.set_sensitive(false);
                    return;
                }
                app.edit_queue(q, i, next, j);
            }
        ));
        self.rows(view, songs.len(), index, move |app, i| {
            app.queue_row(songs.clone(), i)
        })
    }
    pub fn edit_queue(
        self: &Rc<Self>,
        old: Rc<Vec<Song>>,
        index: usize,
        next: Rc<Vec<Song>>,
        selected: usize,
    ) {
        self.store.inherit(&old, &next);
        self.player.replace_queue((next.clone(), selected));
        self.update_up();
        self.refresh_queue_view();
        let Some(view) = self
            .details
            .last_child()
            .filter(|w| w.has_css_class("queue-view"))
            .and_downcast::<gtk::Box>()
        else {
            return;
        };
        let undo =
            gtk::Button::with_label(&format!("Удалено · {}   Отменить", old.len() - next.len()));
        view.prepend(&undo);
        undo.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |button| {
                if !app
                    .player
                    .queue()
                    .is_some_and(|(q, i)| Rc::ptr_eq(&q, &next) && i == selected)
                {
                    button.set_label("Очередь уже изменилась");
                    button.set_sensitive(false);
                    return;
                }
                app.player.replace_queue((old.clone(), index));
                app.update_up();
                app.refresh_queue_view();
            }
        ));
    }
    pub fn scroll_top(&self) {
        if let Some(s) = self
            .stack
            .visible_child()
            .and_downcast::<gtk::ScrolledWindow>()
        {
            s.vadjustment().set_value(0.);
        }
    }
    pub fn detail_page(self: &Rc<Self>, title: &str) {
        if let Some(name) = self.stack.visible_child_name()
            && name != "details"
        {
            self.origin.replace(name.to_string());
        }
        if self.stack.visible_child_name().as_deref() == Some("details") {
            self.save_visit("details");
        }
        clear(&self.details);
        let crumbs = row(12);
        let from = match self.origin.borrow().as_str() {
            "search" => "Поиск",
            "feed" => "Лента",
            "bookmarks" => "Медиатека",
            _ => "Главная",
        };
        let back = gtk::Button::with_label(
            if self.stack.visible_child_name().as_deref() == Some("details") {
                "Назад"
            } else {
                from
            },
        );
        back.add_css_class("bare");
        back.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| app.back()
        ));
        crumbs.append(&back);
        crumbs.append(&gtk::Image::from_icon_name("go-next-symbolic"));
        crumbs.append(&single_line(title, "track-title"));
        self.details.append(&crumbs);
        self.stack.set_visible_child_name("details");
        self.scroll_top();
    }
    // History retains detached pages. Only update the original request placeholder.
    pub fn request<T: Send + 'static>(
        self: &Rc<Self>,
        target: &gtk::Box,
        fetch: impl FnOnce(&mut Session) -> Result<T, String> + Send + 'static,
        render: impl FnOnce(&Rc<App>, &gtk::Box, T) + 'static,
    ) {
        let pending = label("Загрузка…", "subtitle");
        target.append(&pending);
        let weak = Rc::downgrade(self);
        let target = target.downgrade();
        let session = self.session.clone();
        let profile = self
            .account
            .borrow()
            .user
            .as_ref()
            .and_then(soundcloud::User::id);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                let mut guard = session.lock().map_err(|_| "Ошибка подключения к API.")?;
                let api = guard.as_mut().ok_or("Войди через SoundCloud.")?;
                if api.profile().and_then(|u| u.id()) != profile {
                    return Err("Профиль изменился.".into());
                }
                fetch(api)
            })
            .await;
            let (Some(app), Some(target)) = (weak.upgrade(), target.upgrade()) else {
                return;
            };
            if pending.parent().is_none()
                || app
                    .account
                    .borrow()
                    .user
                    .as_ref()
                    .and_then(soundcloud::User::id)
                    != profile
            {
                return;
            }
            match result {
                Ok(Ok(value)) => {
                    target.remove(&pending);
                    render(&app, &target, value);
                }
                Ok(Err(message)) => pending.set_label(&message),
                Err(_) => pending.set_label("Не удалось загрузить данные."),
            }
        });
    }
    pub fn open_item(self: &Rc<Self>, song: Song) {
        if song.url.scheme() == "file" {
            self.detail_page(&song.title);
            self.details.append(&single_line(&song.title, "heading"));
            self.details
                .append(&self.track_row(song, None, self.player.queue(), None, false));
            return;
        }
        if !self.api_enabled.get() {
            open_url(&song.url, &self.player.status);
            return;
        }
        self.detail_page(&song.title);
        let url = song.url.clone();
        let body = column(16);
        self.details.append(&body);
        let link = public_link(url.as_str());
        self.request(
            &body,
            move |api| {
                if song.urn.is_some() {
                    api.track(&song).map(CatalogItem::Track)
                } else {
                    api.resolve(&song.url)
                }
            },
            move |app, body, item| match item {
                CatalogItem::Track(track) => app.show_track(body, *track),
                CatalogItem::Playlist(list) => app.show_playlist(body, list, &url),
            },
        );
        if let Some(link) = link
            && let Some(pending) = body.last_child().and_downcast::<gtk::Label>()
        {
            let web = original::web_button(self, "Открыть в веб-плеере SoundCloud", link);
            web.set_visible(false);
            pending.connect_label_notify(glib::clone!(
                #[weak]
                web,
                move |_| web.set_visible(true)
            ));
            body.append(&web);
        }
    }
    fn show_playlist(self: &Rc<Self>, body: &gtk::Box, list: Playlist, url: &Url) {
        let heading = row(14);
        let title = single_line(&list.title, "heading");
        title.set_hexpand(true);
        heading.append(&title);
        heading.append(&self.bookmark(url, false));
        heading.append(&self.download_set(
            list.tracks.iter().filter_map(Track::song).collect(),
            None,
            Some(url.clone()),
        ));
        heading.append(&self.external(url));
        body.append(&heading);
        if self.tracks(body, &list.tracks, true, false) == 0 {
            body.append(&label("Нет доступных треков.", "subtitle"));
        }
    }

    // Keep GTK work bounded. Each button still addresses the full playback order.
    pub fn rows(
        self: &Rc<Self>,
        body: &gtk::Box,
        count: usize,
        focus: usize,
        make: impl Fn(&Rc<App>, usize) -> gtk::Box + 'static,
    ) {
        const SIZE: usize = 40;
        if count <= SIZE {
            for i in 0..count {
                body.append(&make(self, i));
            }
            return;
        }
        let pages = count.div_ceil(SIZE);
        let adjustment = gtk::Adjustment::new(
            (focus / SIZE + 1).min(pages) as f64,
            1.,
            pages as f64,
            1.,
            1.,
            0.,
        );
        let rows = column(2);
        let bar = || {
            let bar = row(12);
            let prev = gtk::Button::from_icon_name("go-previous-symbolic");
            let next = gtk::Button::from_icon_name("go-next-symbolic");
            prev.set_tooltip_text(Some("Предыдущая страница"));
            next.set_tooltip_text(Some("Следующая страница"));
            let spin = gtk::SpinButton::new(Some(&adjustment), 1., 0);
            spin.set_numeric(true);
            spin.set_tooltip_text(Some("Номер страницы"));
            let range = label("", "subtitle");
            range.set_hexpand(true);
            bar.append(&prev);
            bar.append(&spin);
            bar.append(&label(&format!("из {pages}"), "subtitle"));
            bar.append(&range);
            bar.append(&next);
            for (button, delta) in [(&prev, -1.), (&next, 1.)] {
                button.connect_clicked(glib::clone!(
                    #[weak]
                    adjustment,
                    move |_| adjustment.set_value(adjustment.value() + delta)
                ));
            }
            adjustment.connect_value_changed(glib::clone!(
                #[weak]
                prev,
                #[weak]
                next,
                #[weak]
                range,
                move |a| {
                    let p = a.value() as usize;
                    prev.set_sensitive(p > 1);
                    next.set_sensitive(p < pages);
                    range.set_label(&format!(
                        "{}–{} из {count}",
                        (p - 1) * SIZE + 1,
                        (p * SIZE).min(count)
                    ));
                }
            ));
            bar
        };
        let top = bar();
        body.append(&top);
        body.append(&rows);
        body.append(&bar());
        let initial = Cell::new(true);
        adjustment.connect_value_changed(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[weak]
            rows,
            move |a| {
                clear(&rows);
                let start = (a.value() as usize - 1) * SIZE;
                for i in start..(start + SIZE).min(count) {
                    rows.append(&make(&app, i));
                }
                if !initial.replace(false) {
                    app.scroll_top();
                }
            }
        ));
        adjustment.emit_by_name::<()>("value-changed", &[]);
    }

    pub fn tracks(
        self: &Rc<Self>,
        body: &gtk::Box,
        tracks: &[Track],
        queued: bool,
        autoplay: bool,
    ) -> usize {
        let (songs, metadata): (Vec<_>, Vec<_>) = tracks
            .iter()
            .filter_map(|t| Some((t.song()?, t.clone())))
            .unzip();
        let songs = Rc::new(songs);
        let order = songs.clone();
        self.rows(body, songs.len(), 0, move |app, i| {
            let queue = queued.then(|| (order.clone(), i));
            let t = &metadata[i];
            app.track_row(order[i].clone(), t.duration, queue, Some(t), false)
        });
        if autoplay && !songs.is_empty() {
            self.player.start_queue((songs.clone(), 0));
        }
        songs.len()
    }
    pub fn artwork(&self, url: Option<Url>, size: i32) -> gtk::Overlay {
        let thumb = gtk::Overlay::new();
        thumb.set_size_request(size, size);
        thumb.set_valign(gtk::Align::Center);
        thumb.set_overflow(gtk::Overflow::Hidden);
        thumb.add_css_class("cover");
        thumb.set_child(Some(&column(0)));
        let picture = home::picture(include_bytes!("art/chrome1.png"), 1);
        thumb.add_overlay(&picture);
        if let Some(url) = url {
            self.covers
                .pending
                .borrow_mut()
                .push_back((url, picture.downgrade()));
            self.covers.start();
        }
        thumb
    }
    pub fn external(&self, url: &Url) -> gtk::Button {
        let open = round_button("external-link-symbolic", "Открыть на SoundCloud");
        open.add_css_class("bare");
        let url = url.clone();
        let status = self.player.status.clone();
        open.connect_clicked(move |_| open_url(&url, &status));
        open
    }
    fn bookmark(self: &Rc<Self>, url: &Url, remove: bool) -> gtk::Button {
        let b = gtk::Button::new();
        b.add_css_class("bare");
        b.set_valign(gtk::Align::Center);
        let url = url.clone();
        let update = glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[strong]
            url,
            move |b: &gtk::Button| {
                let saved = app
                    .library
                    .borrow()
                    .links
                    .as_ref()
                    .is_ok_and(|v| v.contains(&url.to_string()));
                b.set_label(if saved { "♥" } else { "♡" });
                b.set_tooltip_text(Some(if saved {
                    "Убрать из локальных закладок"
                } else {
                    "Сохранить на устройстве"
                }));
            }
        );
        b.add_css_class("heart");
        update(&b);
        b.connect_map(update.clone());
        b.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |b| {
                let save = !remove && b.label().as_deref() != Some("♥");
                let result = app.library.borrow_mut().set_bookmark(&url, save);
                match result {
                    Ok(()) => {
                        update(b);
                        app.render_bookmarks();
                        app.schedule_home();
                    }
                    Err(e) => app.player.status.set_label(&e),
                }
            }
        ));
        b
    }

    pub fn track_row(
        self: &Rc<Self>,
        song: Song,
        duration: Option<u64>,
        queue: Option<Queue>,
        track: Option<&Track>,
        saved: bool,
    ) -> gtk::Box {
        let line = row(10);
        line.add_css_class("track");
        let play = gtk::Button::from_icon_name("media-playback-start-symbolic");
        play.add_css_class("play");
        play.set_valign(gtk::Align::Center);
        line.append(&play);
        let is_set = song.url.scheme() == "https" && song.url.path().contains("/sets/");
        if is_set {
            play.set_icon_name("view-list-symbolic");
            play.set_tooltip_text(Some("Открыть плейлист"));
            play.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                #[strong]
                song,
                move |_| app.open_item(song.clone())
            ));
        } else {
            self.player.bind_row(&play, song.clone(), queue);
        }
        line.append(&self.artwork(song.artwork.clone(), 48));
        let info = column(3);
        info.set_valign(gtk::Align::Center);
        info.append(&single_line(&song.title, "track-title"));
        let desc = duration
            .map(|d| format!("{}  ·  {}", song.author, format_duration(d)))
            .unwrap_or_else(|| song.author.clone());
        info.append(&single_line(&desc, "subtitle"));
        let open = gtk::Button::new();
        open.set_hexpand(true);
        open.add_css_class("bare");
        open.set_child(Some(&info));
        let metadata = track.cloned();
        open.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[strong]
            song,
            move |_| {
                if let Some(track) = metadata.clone() {
                    app.detail_page(&track.title);
                    let body = column(16);
                    app.details.append(&body);
                    app.show_track(&body, track);
                } else {
                    app.open_item(song.clone())
                }
            }
        ));
        line.append(&open);
        if let Some(u) = track.and_then(|t| t.user.clone()) {
            let by = gtk::Button::from_icon_name("avatar-default-symbolic");
            by.add_css_class("bare");
            self.bind_artist(&by, u);
            line.append(&by);
        }
        if !is_set {
            let add = gtk::Button::from_icon_name("list-add-symbolic");
            add.add_css_class("bare");
            add.set_tooltip_text(Some("Добавить в очередь"));
            add.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                #[strong]
                song,
                move |button| {
                    app.enqueue_song(song.clone());
                    button.set_icon_name("emblem-ok-symbolic");
                    button.set_tooltip_text(Some("Добавлено в очередь"));
                }
            ));
            line.append(&add);
        }
        if song.url.scheme() == "file" {
            return line;
        }
        if !is_set {
            self.context_radio(&line, &song)
        }
        line.append(&self.bookmark(&song.url, saved));
        line.append(&self.external(&song.url));
        line
    }
    pub fn show_track(self: &Rc<Self>, body: &gtk::Box, track: Track) {
        let Some(song) = track.song() else {
            body.append(&label(
                "Трек недоступен для полного воспроизведения.",
                "subtitle",
            ));
            return;
        };
        let top = row(34);
        top.add_css_class("track-top");
        let size = match self.window.upgrade().map(|w| w.width()).unwrap_or_default() {
            1330.. => 306,
            0..=1000 => 185,
            _ => 246,
        };
        let art = self.artwork(song.artwork.clone(), size);
        top.append(&art);
        let info = column(9);
        info.set_valign(gtk::Align::Center);
        info.set_hexpand(true);
        let meta = row(10);
        let artist = single_line(&song.author, "artist");
        artist.set_hexpand(true);
        if let Some(u) = track.user.clone() {
            let by = gtk::Button::new();
            by.set_child(Some(&artist));
            by.add_css_class("bare");
            by.set_hexpand(true);
            self.bind_artist(&by, u);
            meta.append(&by);
        } else {
            meta.append(&artist);
        }
        meta.append(&single_line(
            track.genre.as_deref().unwrap_or_default(),
            "subtitle",
        ));
        info.append(&meta);
        info.append(&single_line(&song.title, "song-heading"));
        let (wave, markers) = self.waveform(&track, &song);
        info.append(&wave);
        let actions = row(10);
        let play = gtk::Button::new();
        play.add_css_class("play");
        play.set_valign(gtk::Align::Center);
        self.player.bind_row(&play, song.clone(), None);
        actions.append(&play);
        if let Some(like) = self.like_action(&track) {
            actions.append(&like);
        }
        actions.append(&self.bookmark(&song.url, false));
        let stats = track
            .playback_count
            .map(|n| format!("▶  {n}"))
            .unwrap_or_default();
        actions.append(&single_line(&stats, "subtitle"));
        let copy = if self.signed_in() {
            let b = gtk::Button::from_icon_name("edit-copy-symbolic");
            b.add_css_class("bare");
            b.set_tooltip_text(Some("Поделиться"));
            b
        } else {
            icon_button("edit-copy-symbolic", "Поделиться", "bare")
        };
        copy.connect_clicked(glib::clone!(
            #[strong]
            song,
            move |b| {
                b.clipboard().set_text(song.url.as_str());
                b.set_tooltip_text(Some("Ссылка скопирована"));
            }
        ));
        actions.append(&copy);
        let space = row(0);
        space.set_hexpand(true);
        actions.append(&space);
        let logo = player::logo(include_bytes!("soundcloud-white.png"));
        let status = self.player.status.clone();
        let url = song.url.clone();
        logo.connect_clicked(move |_| open_url(&url, &status));
        actions.append(&logo);
        actions.append(&self.external(&song.url));
        info.append(&actions);
        top.append(&info);
        if let Some(window) = self.window.upgrade() {
            let switch = glib::clone!(
                #[weak]
                top,
                #[weak]
                art,
                #[weak]
                info,
                move |window: &gtk::ApplicationWindow| {
                    if window.has_css_class("soundcloud") {
                        top.reorder_child_after(&art, Some(&info));
                    } else {
                        top.reorder_child_after(&art, gtk::Widget::NONE);
                    }
                }
            );
            switch(&window);
            let id = window.connect_css_classes_notify(switch);
            top.add_weak_ref_notify_local(glib::clone!(
                #[weak]
                window,
                move || window.disconnect(id)
            ));
        }
        body.append(&design::track_banner(&top, &art));
        if let Some(text) = track
            .description
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let exp = gtk::Expander::new(Some("Описание и текст автора"));
            let l = label(text, "body");
            l.set_selectable(true);
            l.set_wrap_mode(pango::WrapMode::WordChar);
            exp.set_child(Some(&l));
            body.append(&exp);
        }
        if track.urn.is_none() {
            return;
        }
        let panels = row(26);
        panels.set_homogeneous(true);
        let comments = column(14);
        let station = column(12);
        station.add_css_class("station");
        comments.append(&label(
            &format!(
                "Комментарии  {}",
                track
                    .comment_count
                    .map(|n| n.to_string())
                    .unwrap_or_default()
            ),
            "section-title",
        ));
        let heading = label("Станция трека", "section-title");
        heading.set_hexpand(true);
        let station_head = row(10);
        station_head.append(&heading);
        station.append(&station_head);
        panels.append(&comments);
        panels.append(&station);
        body.append(&panels);
        let seed = song.clone();
        self.composer(&comments, &song, markers.clone());
        if track.comment_count == Some(0) {
            comments.append(&label("Комментариев пока нет.", "subtitle"));
        } else {
            self.load_comments(&comments, song, None, Some(markers));
        }
        self.station_preview(&station, &station_head, seed);
    }

    pub fn load_comments(
        self: &Rc<Self>,
        pane: &gtk::Box,
        song: Song,
        next: Option<String>,
        markers: Option<wave::Markers>,
    ) {
        let Some(urn) = song.urn.clone() else { return };
        self.request(
            pane,
            move |api| api.comments(&urn, next.as_deref()),
            move |app, pane, page| app.comment_page(pane, song, page, markers),
        );
    }
    #[cfg(test)]
    pub fn comments(self: &Rc<Self>, pane: &gtk::Box, song: Song, page: Comments) {
        self.comment_page(pane, song, page, None)
    }
    pub fn comment_page(
        self: &Rc<Self>,
        pane: &gtk::Box,
        song: Song,
        page: Comments,
        markers: Option<wave::Markers>,
    ) {
        if let Some(m) = &markers {
            m.add(self, &song, &page)
        }
        if page.collection.is_empty() {
            pane.append(&label("Больше комментариев нет.", "subtitle"));
        }
        for comment in page.collection {
            let line = row(12);
            let avatar = self.artwork(
                comment
                    .user
                    .as_ref()
                    .and_then(|u| cdn_url(u.avatar_url.as_deref()?)),
                38,
            );
            avatar.add_css_class("portrait");
            avatar.set_valign(gtk::Align::Start);
            line.append(&avatar);
            let text = column(4);
            text.set_hexpand(true);
            let author = row(10);
            author.append(&single_line(
                comment
                    .user
                    .as_ref()
                    .map(|u| u.username.as_str())
                    .unwrap_or("Слушатель"),
                "track-title",
            ));
            if let Some(ms) = comment.timestamp {
                let jump = gtk::Button::with_label(&format_duration(ms));
                jump.add_css_class("bare");
                jump.connect_clicked(glib::clone!(
                    #[weak(rename_to=app)]
                    self,
                    #[strong]
                    song,
                    move |_| app.player.seek_song(&song, ms as f64 / 1000.)
                ));
                author.append(&jump);
            }
            text.append(&author);
            let body = label(&comment.body, "body");
            body.set_selectable(true);
            body.set_wrap_mode(pango::WrapMode::WordChar);
            body.set_max_width_chars(55);
            text.append(&body);
            line.append(&text);
            pane.append(&line);
        }
        if let Some(next) = page.next_href {
            let more = gtk::Button::with_label("Ещё комментарии");
            pane.append(&more);
            more.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                #[weak]
                pane,
                move |b| {
                    pane.remove(b);
                    app.load_comments(&pane, song.clone(), Some(next.clone()), markers.clone());
                }
            ));
        }
    }
}
