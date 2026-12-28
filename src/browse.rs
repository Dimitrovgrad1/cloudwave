use super::*;
use account::*;
use soundcloud::{
    User,
    cloud::{Collection, Page},
};

impl App {
    pub fn open_section(self: &Rc<Self>, title: &str, path: &str) {
        self.detail_page(title);
        self.details.append(&label(title, "heading"));
        let body = column(6);
        self.details.append(&body);
        self.section_page(&body, path.to_string(), None);
    }
    pub fn section_page(self: &Rc<Self>, body: &gtk::Box, path: String, next: Option<Url>) {
        let key = path.clone();
        self.request(
            body,
            move |api| {
                if key == STATIONS && next.is_none() {
                    api.all_stations()
                } else {
                    api.page(&key, next)
                }
            },
            move |app, body, page| app.page_content(body, path, &page),
        );
    }
    pub fn page_content(self: &Rc<Self>, body: &gtk::Box, path: String, page: &Page) {
        let app = self.clone();
        if matches!(path.as_str(), FEED | "/me/followings/tracks") && !page.tracks.is_empty() {
            for list in &page.lists {
                body.append(&app.collection_row(list))
            }
            let order = Rc::new(
                page.tracks
                    .iter()
                    .filter_map(Track::song)
                    .collect::<Vec<_>>(),
            );
            for (i, t) in page
                .tracks
                .iter()
                .filter(|t| t.song().is_some())
                .enumerate()
            {
                let song = order[i].clone();
                let card = column(6);
                card.add_css_class("feed-card");
                card.append(&app.track_row(
                    song.clone(),
                    t.duration,
                    Some((order.clone(), i)),
                    Some(t),
                    false,
                ));
                let (wave, markers) = app.waveform(t, &song);
                card.append(&wave);
                app.composer(&card, &song, markers.clone());
                let exp = gtk::Expander::new(Some(&format!(
                    "Комментарии · {}",
                    t.comment_count.unwrap_or_default()
                )));
                let comments = column(4);
                exp.set_child(Some(&comments));
                card.append(&exp);
                exp.connect_expanded_notify(glib::clone!(
                    #[weak]
                    app,
                    #[weak]
                    comments,
                    move |e| {
                        if e.is_expanded() && comments.first_child().is_none() {
                            app.load_comments(&comments, song.clone(), None, Some(markers.clone()))
                        }
                    }
                ));
                body.append(&card);
            }
        } else {
            app.render_page(body, page)
        }
        if let Some(next) = page.next.clone()
            && !(page.tracks.is_empty() && page.users.is_empty() && page.lists.is_empty())
        {
            let more = gtk::Button::with_label("Показать ещё");
            more.connect_clicked(glib::clone!(
                #[weak]
                app,
                #[weak]
                body,
                move |b| {
                    body.remove(b);
                    app.section_page(&body, path.clone(), Some(next.clone()));
                }
            ));
            body.append(&more);
        }
    }
    pub fn render_page(self: &Rc<Self>, target: &gtk::Box, page: &Page) {
        if page.users.is_empty() && page.tracks.is_empty() && page.lists.is_empty() {
            target.append(&label("Пока здесь ничего нет.", "subtitle"));
        }
        for u in &page.users {
            target.append(&self.person(u));
        }
        for list in &page.lists {
            target.append(&self.collection_row(list));
        }
        self.tracks(target, &page.tracks, true, false);
    }
    pub fn person(self: &Rc<Self>, user: &User) -> gtk::Button {
        let button = gtk::Button::new();
        button.add_css_class("person");
        button.add_css_class("bare");
        let line = row(10);
        let avatar = self.artwork(user.avatar_url.as_deref().and_then(cdn_url), 40);
        avatar.add_css_class("portrait");
        line.append(&avatar);
        let info = column(2);
        info.set_hexpand(true);
        info.set_valign(gtk::Align::Center);
        let name = single_line(&user.username, "track-title");
        name.set_max_width_chars(18);
        info.append(&name);
        if let Some(count) = user.followers_count {
            info.append(&single_line(&format!("Подписчики · {count}"), "subtitle"));
        }
        line.append(&info);
        line.append(&gtk::Image::from_icon_name("go-next-symbolic"));
        button.set_child(Some(&line));
        self.bind_artist(&button, user.clone());
        button
    }
    pub fn bind_artist(self: &Rc<Self>, button: &gtk::Button, user: User) {
        button.set_tooltip_text(Some(&format!("Открыть профиль · {}", user.username)));
        button.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| app.artist(user.clone())
        ));
    }
    pub fn artist(self: &Rc<Self>, user: User) {
        self.detail_page(&user.username);
        let top = row(18);
        let portrait = self.artwork(user.avatar_url.as_deref().and_then(cdn_url), 106);
        portrait.add_css_class("portrait");
        top.append(&portrait);
        let copy = column(5);
        copy.set_valign(gtk::Align::Center);
        copy.set_hexpand(true);
        copy.append(&label("ИСПОЛНИТЕЛЬ", "eyebrow"));
        copy.append(&single_line(&user.username, "heading"));
        if let Some(n) = user.followers_count {
            copy.append(&label(&format!("Подписчики · {n}"), "subtitle"));
        }
        top.append(&copy);
        self.details.append(&top);
        if let Some(url) = user.permalink_url.as_deref().and_then(artist_url) {
            top.append(&self.external(&url));
        }
        let Some(id) = user.id() else {
            self.details
                .append(&label("Идентификатор исполнителя недоступен.", "subtitle"));
            return;
        };
        if self.signed_in() && self.account.borrow().user.as_ref().and_then(User::id) != Some(id) {
            let following = self
                .account
                .borrow()
                .pages
                .get(FOLLOWING)
                .is_some_and(|p| p.users.iter().any(|u| u.id() == Some(id)));
            let b = gtk::Button::with_label(if following {
                "Отписаться"
            } else {
                "Подписаться"
            });
            copy.append(&b);
            let state = Rc::new(Cell::new(following));
            b.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                #[weak]
                copy,
                move |b| {
                    let yes = !state.get();
                    let state_ref = b.clone();
                    let state = state.clone();
                    app.request(
                        &copy,
                        move |api| api.follow(id, yes),
                        move |app, _, _| {
                            state.set(yes);
                            state_ref.set_label(if yes {
                                "Отписаться"
                            } else {
                                "Подписаться"
                            });
                            app.refresh_cloud()
                        },
                    );
                }
            ));
        }
        let nav = row(8);
        self.details.append(&nav);
        let section = column(6);
        self.details.append(&section);
        for (i, (title, suffix)) in [
            ("Треки", "tracks"),
            ("Плейлисты", "playlists"),
            ("Репосты", "reposts/tracks"),
            ("Лайки", "likes/tracks"),
            ("Похожие", "related"),
        ]
        .iter()
        .enumerate()
        {
            let button = gtk::Button::with_label(title);
            let path = format!("/users/soundcloud:users:{id}/{suffix}");
            button.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                #[weak]
                section,
                #[weak]
                nav,
                move |b| {
                    clear(&section);
                    let list = column(6);
                    section.append(&list);
                    let mut child = nav.first_child();
                    while let Some(c) = child {
                        c.remove_css_class("accent");
                        child = c.next_sibling();
                    }
                    b.add_css_class("accent");
                    app.section_page(&list, path.clone(), None);
                }
            ));
            nav.append(&button);
            if i == 0 {
                button.emit_clicked();
            }
        }
    }
    fn collection_row(self: &Rc<Self>, list: &Collection) -> gtk::Button {
        let b = gtk::Button::new();
        b.add_css_class("bare");
        b.add_css_class("track");
        let line = row(14);
        line.append(&self.artwork(list_art(list), 54));
        let text = single_line(&list.title, "track-title");
        text.set_hexpand(true);
        line.append(&text);
        if let Some(n) = list.track_count {
            line.append(&label(&format!("Треков · {n}"), "subtitle"));
        }
        line.append(&gtk::Image::from_icon_name("go-next-symbolic"));
        b.set_child(Some(&line));
        let list = list.clone();
        b.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| app.collection(&list)
        ));
        b
    }
    fn collection(self: &Rc<Self>, list: &Collection) {
        self.detail_page(&list.title);
        let header = row(12);
        let title = single_line(&list.title, "heading");
        title.set_hexpand(true);
        header.append(&title);
        self.details.append(&header);
        if let Some(url) = list.permalink_url.as_deref().and_then(public_link) {
            header.append(&self.external(&url));
        }
        let body = column(4);
        self.details.append(&body);
        if list
            .urn
            .as_deref()
            .is_some_and(|s| s.starts_with("soundcloud:system-playlists:"))
        {
            self.play_system(list, false);
        } else if let Some(urn) = list.urn.as_deref().filter(|s| {
            s.strip_prefix("soundcloud:playlists:")
                .and_then(|v| v.parse::<u64>().ok())
                .is_some()
        }) {
            header.append(&self.download_set(
                vec![],
                Some(format!("/playlists/{urn}/tracks")),
                list.permalink_url.as_deref().and_then(public_link),
            ));
            self.section_page(&body, format!("/playlists/{urn}/tracks"), None);
        } else if self.tracks(&body, &list.tracks, true, false) == 0 {
            if let Some(url) = list.permalink_url.as_deref().and_then(public_link) {
                self.open_item(Song {
                    title: list.title.clone(),
                    url,
                    author: String::new(),
                    artwork: list_art(list),
                    urn: None,
                });
            } else {
                body.append(&label("В этом списке нет доступных треков.", "subtitle"));
            }
        }
    }
    pub fn search_more(self: &Rc<Self>, lists: bool) {
        if self.guest.get() {
            self.edit_settings();
            return;
        }
        let query = self.query.text().trim().to_string();
        if query.is_empty() {
            self.query.grab_focus();
            return;
        }
        if self.busy.get() {
            return;
        }
        self.stack.set_visible_child_name("search");
        self.reset_results();
        self.search_status.set_label(if lists {
            "Плейлисты"
        } else {
            "Исполнители"
        });
        let body = column(6);
        self.results.append(&body);
        self.request(
            &body,
            move |api| api.find_people(&query, lists),
            |app, body, page| app.render_page(body, &page),
        );
    }
    pub fn like_action(self: &Rc<Self>, track: &Track) -> Option<gtk::Button> {
        let urn = track.urn.clone()?;
        if !self.signed_in() {
            return None;
        }
        let known = track.user_favorite == Some(true)
            || self
                .account
                .borrow()
                .pages
                .get(LIKES)
                .is_some_and(|p| p.tracks.iter().any(|t| t.urn.as_ref() == Some(&urn)));
        let b = gtk::Button::with_label(if known {
            "Убрать лайк"
        } else {
            "Лайк в SoundCloud"
        });
        let liked = Rc::new(Cell::new(known));
        b.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |b| {
                let next = !liked.get();
                let liked = liked.clone();
                let urn = urn.clone();
                let profile = app.account.borrow().user.as_ref().and_then(User::id);
                let session = app.session.clone();
                let button = b.clone();
                b.set_sensitive(false);
                let epoch = app.cloud_epoch.get();
                glib::spawn_future_local(async move {
                    let result = gio::spawn_blocking(move || {
                        session
                            .lock()
                            .map_err(|_| "Ошибка сеанса.")?
                            .as_mut()
                            .filter(|api| api.profile().and_then(|u| u.id()) == profile)
                            .ok_or("Нет сеанса.")?
                            .set_like(&urn, next)
                    })
                    .await;
                    button.set_sensitive(true);
                    if epoch != app.cloud_epoch.get() {
                        return;
                    }
                    if matches!(result, Ok(Ok(()))) {
                        liked.set(next);
                        button.set_label(if next {
                            "Убрать лайк"
                        } else {
                            "Лайк в SoundCloud"
                        });
                        app.refresh_cloud();
                    } else {
                        button.set_label("Повторить");
                    }
                });
            }
        ));
        Some(b)
    }
    pub fn shelf(
        self: &Rc<Self>,
        root: &gtk::Box,
        title: &str,
        path: Option<&'static str>,
        page: &Page,
    ) {
        let lists: Vec<_> = page
            .lists
            .iter()
            .filter(|l| {
                path != Some(STATIONS)
                    || !l.urn.as_deref().is_some_and(|u| {
                        u.starts_with("soundcloud:system-playlists:personalized-tracks::")
                    })
            })
            .collect();
        if page.tracks.is_empty() && lists.is_empty() {
            return;
        }
        let top = row(8);
        let caption = label(title, "section-title");
        caption.set_hexpand(true);
        top.append(&caption);
        let items = row(14);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .child(&items)
            .build();
        if let Some(path) = path
            && (page.next.is_some() || page.tracks.len() + page.lists.len() > 16)
        {
            let all = gtk::Button::with_label("Все");
            all.add_css_class("bare");
            let name = title.to_string();
            all.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                move |_| app.open_section(&name, path)
            ));
            top.append(&all);
        }
        for (icon, delta) in [("go-previous-symbolic", -1.), ("go-next-symbolic", 1.)] {
            let b = round_button(
                icon,
                if delta > 0. {
                    "Вперёд"
                } else {
                    "Назад"
                },
            );
            b.add_css_class("small");
            let adj = scroll.hadjustment();
            b.connect_clicked(move |_| {
                adj.set_value(adj.value() + delta * (adj.page_size() * 0.8).max(170.))
            });
            top.append(&b);
        }
        root.append(&top);
        root.append(&scroll);
        let queue = Rc::new(
            page.tracks
                .iter()
                .filter_map(Track::song)
                .collect::<Vec<_>>(),
        );
        for (i, t) in page
            .tracks
            .iter()
            .filter(|t| t.song().is_some())
            .take(16)
            .enumerate()
        {
            let Some(song) = t.song() else { continue };
            let (card, play) = self.tile(&song.title, &song.author, song.artwork.clone());
            self.player.bind_row(&play, song, Some((queue.clone(), i)));
            let t = t.clone();
            card.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                move |_| app.track_detail(t.clone())
            ));
            items.append(&card);
        }
        for list in lists.into_iter().take(16) {
            let (card, play) = self.tile(
                &list.title,
                &format!(
                    "Треков · {}",
                    list.track_count.unwrap_or(list.tracks.len() as u64)
                ),
                list_art(list),
            );
            let list = list.clone();
            play.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                #[strong]
                list,
                move |_| {
                    if list
                        .urn
                        .as_deref()
                        .is_some_and(|s| s.starts_with("soundcloud:system-playlists:"))
                    {
                        app.play_system(&list, true);
                    } else if let Some(url) = list.permalink_url.as_deref().and_then(public_link) {
                        app.request(
                            &app.landing,
                            move |api| api.resolve(&url),
                            |app, _, item| {
                                if let CatalogItem::Playlist(p) = item {
                                    app.queue_tracks(&p.tracks);
                                }
                            },
                        );
                    } else {
                        app.queue_tracks(&list.tracks);
                    }
                }
            ));
            card.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                move |_| app.collection(&list)
            ));
            items.append(&card);
        }
    }
    fn queue_tracks(&self, tracks: &[Track]) {
        let songs = tracks.iter().filter_map(Track::song).collect::<Vec<_>>();
        if !songs.is_empty() {
            self.player.start_queue((Rc::new(songs), 0));
        }
    }
    fn tile(&self, title: &str, subtitle: &str, art: Option<Url>) -> (gtk::Button, gtk::Button) {
        let card = gtk::Button::new();
        card.add_css_class("mix");
        let info = column(4);
        let cover = self.artwork(art, 154);
        let play = home::quick_play(&cover);
        info.append(&cover);
        for (s, c) in [(title, "mix-title"), (subtitle, "subtitle")] {
            let l = single_line(s, c);
            l.set_max_width_chars(1);
            info.append(&l);
        }
        card.set_child(Some(&info));
        (card, play)
    }
    pub fn track_detail(self: &Rc<Self>, track: Track) {
        self.detail_page(&track.title);
        let body = column(16);
        self.details.append(&body);
        self.show_track(&body, track);
    }
    pub fn update_up(self: &Rc<Self>) {
        if let Some(up) = self.up.borrow().upgrade() {
            self.render_up(&up)
        }
    }
    pub fn render_up(self: &Rc<Self>, up: &gtk::Box) {
        clear(up);
        let Some((songs, index)) = self.player.queue() else {
            return;
        };
        let heading = gtk::Button::with_label("Next Up");
        up.append(&heading);
        heading.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| app.player.list.emit_clicked()
        ));
        for (i, s) in songs.iter().enumerate().skip(index + 1).take(4) {
            let b = gtk::Button::new();
            let title = single_line(&s.title, "track-title");
            title.set_max_width_chars(20);
            b.set_child(Some(&title));
            up.append(&b);
            b.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                #[strong]
                songs,
                move |_| app.player.start_queue((songs.clone(), i))
            ));
        }
    }
    pub(super) fn unheard(&self, feed: &Page, recent: Option<&Page>) -> Page {
        let mut heard = self.history.borrow().listened_urls();
        let mut ids = std::collections::HashSet::new();
        for song in recent
            .into_iter()
            .flat_map(|p| &p.tracks)
            .filter_map(Track::song)
        {
            heard.insert(song.url);
            if let Some(urn) = song.urn {
                ids.insert(urn);
            }
        }
        let tracks = feed
            .tracks
            .iter()
            .filter(|t| {
                t.song()
                    .is_some_and(|s| heard.insert(s.url) && s.urn.is_none_or(|u| ids.insert(u)))
            })
            .cloned()
            .collect();
        Page {
            tracks,
            ..Default::default()
        }
    }

    pub fn dashboard(self: &Rc<Self>, main: &gtk::Box, side: &gtk::Box) {
        let account = self.account.borrow();
        let up = column(5);
        side.append(&up);
        self.render_up(&up);
        self.up.replace(up.downgrade());
        if self.signed_in() {
            let charts = row(8);
            charts.append(&label("Charts", "section-title"));
            charts.append(&original::charts(self));
            main.append(&charts);
            if let Some(feed) = account.pages.get(FEED) {
                let fresh = self.unheard(feed, account.pages.get(RECENT));
                self.shelf(main, "Unheard Drops", None, &fresh);
            }
        }
        if let Some(p) = account.pages.get(RECENT) {
            side.append(&label("История", "rail-heading"));
            for t in p.tracks.iter().take(4) {
                side.append(&self.mini(t))
            }
        }
        let card = column(12);
        card.add_css_class("profile-panel");
        side.append(&card);
        if let Some(user) = &account.user {
            card.append(&self.person(user));
        } else {
            card.append(&label("SoundCloud", "section-title"));
            let hint = label(
                "Для музыки и миксов достаточно обычного аккаунта SoundCloud.",
                "subtitle",
            );
            hint.set_max_width_chars(22);
            hint.set_wrap(true);
            hint.set_width_chars(18);
            card.append(&hint);
            let login = gtk::Button::with_label("Войти в SoundCloud");
            login.add_css_class("accent");
            login.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                move |_| {
                    if !app.busy.get() {
                        app.edit_settings();
                    }
                }
            ));
            card.append(&login);
        }
        if !account.notice.is_empty() {
            let msg = label(&account.notice, "subtitle");
            msg.set_max_width_chars(22);
            card.append(&msg);
        }
        for (key, title) in [
            (RECENT, "Недавно слушали"),
            (STATIONS, "Миксы и станции SoundCloud"),
            (SETS, "Мои плейлисты"),
            (LIKES, "Любимые треки"),
            ("/me/likes/playlists", "Любимые плейлисты"),
            (FEED, "Новинки ленты"),
        ] {
            if let Some(page) = account.pages.get(key) {
                self.shelf(main, title, Some(key), page);
            }
        }
        if let Some(p) = account.pages.get(FOLLOWING) {
            side.append(&label("Подписки", "rail-heading"));
            for u in p.users.iter().take(5) {
                side.append(&self.person(u));
            }
        }
        if let Some(p) = account.pages.get(LIKES) {
            side.append(&label("Лайки", "rail-heading"));
            for t in p.tracks.iter().take(5) {
                side.append(&self.mini(t));
            }
        }
        if !self.signed_in() {
            let history = self.history.borrow();
            let entries = history.recent();
            if !entries.is_empty() {
                main.append(&label("Недавно слушали", "section-title"));
                for s in entries {
                    main.append(&self.track_row(s, None, None, None, false));
                }
            }
            side.append(&label("Медиатека", "rail-heading"));
            if let Ok(links) = &self.library.borrow().links {
                for link in links.iter().take(5).filter_map(|s| public_link(s)) {
                    let b = gtk::Button::new();
                    b.add_css_class("bare");
                    let text = single_line(&link_title(&link), "track-title");
                    text.set_max_width_chars(18);
                    b.set_child(Some(&text));
                    b.connect_clicked(glib::clone!(
                        #[weak(rename_to=app)]
                        self,
                        move |_| app.open_item(Song {
                            title: link_title(&link),
                            url: link.clone(),
                            author: String::new(),
                            urn: None,
                            artwork: None
                        })
                    ));
                    side.append(&b);
                }
            }
        }
        let all = icon_button("user-bookmarks-symbolic", "Вся медиатека", "bare");
        all.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| app.stack.set_visible_child_name("bookmarks")
        ));
        side.append(&all);
    }
    fn mini(self: &Rc<Self>, t: &Track) -> gtk::Button {
        let b = gtk::Button::new();
        b.add_css_class("bare");
        let line = row(8);
        line.append(&self.artwork(t.artwork(), 42));
        let text = column(3);
        text.set_hexpand(true);
        let name = single_line(&t.title, "track-title");
        name.set_max_width_chars(17);
        text.append(&name);
        if let Some(u) = &t.user {
            let by = single_line(&u.username, "subtitle");
            by.set_max_width_chars(17);
            text.append(&by);
        }
        line.append(&text);
        b.set_child(Some(&line));
        let track = t.clone();
        b.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| app.track_detail(track.clone())
        ));
        b
    }
}

fn list_art(list: &Collection) -> Option<Url> {
    if list
        .urn
        .as_deref()
        .is_some_and(|s| s.starts_with("soundcloud:system-playlists:"))
        && let Some(art) = list
            .tracks
            .iter()
            .filter_map(Track::song)
            .find_map(|s| s.artwork)
    {
        return Some(art);
    }
    list.artwork_url
        .as_deref()
        .and_then(cdn_url)
        .or_else(|| list.tracks.iter().find_map(Track::artwork))
}

pub fn artist_url(input: &str) -> Option<Url> {
    let mut u = Url::parse(input).ok()?;
    if u.scheme() != "https"
        || !matches!(
            u.host_str(),
            Some("soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com")
        )
        || !u.username().is_empty()
        || u.password().is_some()
        || u.port().is_some()
    {
        return None;
    }
    let path = u.path().trim_matches('/').to_string();
    if path.is_empty()
        || path.contains('/')
        || matches!(
            path.as_str(),
            "you" | "discover" | "stream" | "search" | "settings"
        )
    {
        return None;
    }
    u.set_host(Some("soundcloud.com")).ok()?;
    u.set_query(None);
    u.set_fragment(None);
    Some(u)
}
