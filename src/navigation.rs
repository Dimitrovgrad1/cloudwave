use super::*;
#[derive(Default)]
pub struct Navigation {
    entries: RefCell<VecDeque<Visit>>,
    future: RefCell<VecDeque<Visit>>,
    current: RefCell<String>,
    restoring: Cell<bool>,
    pending: Cell<bool>,
    pub history_changed: Cell<bool>,
}
struct Visit {
    name: String,
    scroll: f64,
    widgets: Vec<gtk::Widget>,
}
impl Navigation {
    pub fn reset(&self) {
        self.entries.borrow_mut().clear();
        self.future.borrow_mut().clear();
        self.current.replace("home".into());
    }
}
impl App {
    pub fn schedule_home(self: &Rc<Self>) {
        if self.nav.pending.replace(true) {
            return;
        }
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move || {
                app.nav.pending.set(false);
                home::populate(&app);
            }
        ));
    }
    pub fn bind_navigation(self: &Rc<Self>, logo: &gtk::Button) {
        self.nav.reset();
        self.back_button.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| app.back()
        ));
        self.forward_button.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| app.travel(true)
        ));
        logo.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| {
                app.stack.set_visible_child_name("home");
                app.scroll_top();
            }
        ));
        self.stack.connect_visible_child_name_notify(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |s| {
                let Some(name) = s.visible_child_name() else {
                    return;
                };
                if name == "home" && app.nav.history_changed.replace(false) {
                    app.schedule_home()
                }
                if name == "feed" {
                    app.show_feed();
                }
                let previous = app.nav.current.replace(name.to_string());
                if !app.nav.restoring.get() && previous != name.as_str() {
                    app.save_visit(&previous);
                }
            }
        ));
    }
    pub fn save_visit(&self, name: &str) {
        self.nav.future.borrow_mut().clear();
        self.forward_button.set_sensitive(false);
        self.capture(name, &self.nav.entries);
        self.back_button
            .set_sensitive(!self.nav.entries.borrow().is_empty());
    }
    fn capture(&self, name: &str, stack: &RefCell<VecDeque<Visit>>) {
        let Some(scroll) = self
            .stack
            .child_by_name(name)
            .and_downcast::<gtk::ScrolledWindow>()
        else {
            return;
        };
        let position = scroll.vadjustment().value();
        let mut widgets = vec![];
        if name == "details" {
            while let Some(w) = self.details.first_child() {
                self.details.remove(&w);
                widgets.push(w);
            }
            if widgets.is_empty() {
                return;
            }
        }
        let mut entries = stack.borrow_mut();
        entries.push_back(Visit {
            name: name.to_string(),
            scroll: position,
            widgets,
        });
    }
    pub fn back(self: &Rc<Self>) {
        self.travel(false);
    }
    pub fn travel(self: &Rc<Self>, forward: bool) {
        let (from, to) = if forward {
            (&self.nav.future, &self.nav.entries)
        } else {
            (&self.nav.entries, &self.nav.future)
        };
        let Some(visit) = from.borrow_mut().pop_back() else {
            return;
        };
        self.capture(&self.nav.current.borrow(), to);
        self.forward_button
            .set_sensitive(!self.nav.future.borrow().is_empty());
        self.nav.restoring.set(true);
        clear(&self.details);
        for w in visit.widgets {
            self.details.append(&w);
        }
        self.stack.set_visible_child_name(&visit.name);
        self.nav.restoring.set(false);
        self.back_button
            .set_sensitive(!self.nav.entries.borrow().is_empty());
        if let Some(scroll) = self
            .stack
            .visible_child()
            .and_downcast::<gtk::ScrolledWindow>()
        {
            scroll.add_tick_callback(move |s, _| {
                s.vadjustment().set_value(visit.scroll);
                glib::ControlFlow::Break
            });
        }
    }
    pub fn show_feed(self: &Rc<Self>) {
        if self.feed.first_child().is_some() {
            return;
        }
        let header = row(12);
        let title = label("Лента", "heading");
        title.set_hexpand(true);
        header.append(&title);
        self.feed.append(&header);
        if !self.signed_in() {
            let login = gtk::Button::with_label("Войти через SoundCloud");
            login.add_css_class("accent");
            login.set_halign(gtk::Align::Start);
            login.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                move |_| app.edit_settings()
            ));
            self.feed.append(&label(
                "Войди, чтобы видеть треки и репосты из подписок.",
                "subtitle",
            ));
            self.feed.append(&login);
            return;
        }
        let refresh = glyph_button("view-refresh-symbolic", "Обновить", "bare");
        refresh.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| {
                clear(&app.feed);
                app.account.borrow_mut().pages.remove(account::FEED);
                app.show_feed();
            }
        ));
        let mode = gtk::DropDown::from_strings(&["Все публикации", "Новинки подписок"]);
        mode.set_tooltip_text(Some("Фильтр ленты"));
        header.append(&mode);
        header.append(&refresh);
        let holder = column(0);
        self.feed.append(&holder);
        let load = glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[weak]
            holder,
            move |mode: &gtk::DropDown| {
                clear(&holder);
                let body = column(6);
                holder.append(&body);
                let path = if mode.selected() == 0 {
                    account::FEED
                } else {
                    "/me/followings/tracks"
                };
                if let Some(page) = app.account.borrow().pages.get(path) {
                    app.page_content(&body, path.into(), page);
                } else {
                    app.section_page(&body, path.into(), None);
                }
            }
        );
        load(&mode);
        mode.connect_selected_notify(load);
    }
    pub fn my_profile(self: &Rc<Self>) {
        let user = self.account.borrow().user.clone();
        let Some(user) = user else {
            self.edit_settings();
            return;
        };
        self.detail_page("Мой профиль");
        let top = row(18);
        top.append(&self.artwork(user.avatar_url.as_deref().and_then(cdn_url), 96));
        let info = column(5);
        info.set_hexpand(true);
        info.append(&label("МОЙ ПРОФИЛЬ", "eyebrow"));
        info.append(&single_line(&user.username, "heading"));
        if let Some(n) = user.followers_count {
            info.append(&label(&format!("Подписчики · {n}"), "subtitle"));
        }
        top.append(&info);
        let gear = glyph_button("emblem-system-symbolic", "Настройки", "bare");
        gear.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |_| app.edit_settings()
        ));
        top.append(&gear);
        let sync = glyph_button(
            "view-refresh-symbolic",
            "Обновить профиль SoundCloud",
            "bare",
        );
        top.append(&sync);
        sync.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[weak]
            info,
            move |_| {
                app.request(&info, Session::sync_user, |app, _, user| {
                    if app.account.borrow().user.as_ref().and_then(|u| u.id()) != user.id() {
                        return;
                    }
                    if let Some(url) = user.avatar_url.as_deref().and_then(cdn_url) {
                        app.settings.set_child(Some(&app.artwork(Some(url), 40)))
                    }
                    app.account.borrow_mut().user = Some(user);
                    app.account.borrow_mut().invalidate_memberships();
                    app.my_profile();
                    app.refresh_cloud()
                });
            }
        ));
        self.profile_banner(&top, &user);
        self.library_tabs(&self.details, "/me/tracks");
    }

    pub fn library_tabs(self: &Rc<Self>, target: &gtk::Box, initial: &str) {
        let bar = row(5);
        bar.add_css_class("library-tabs");
        let scroll = gtk::ScrolledWindow::builder()
            .child(&bar)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .build();
        target.append(&scroll);
        let panel = column(8);
        target.append(&panel);
        let mut group = None;
        for (path, title) in account::SECTIONS {
            let (title, icon) = match path {
                "/me/followings/tracks" | account::FEED | "/me/reposts/playlists" => continue,
                "/me/reposts/tracks" => ("Репосты", "media-playlist-repeat-symbolic"),

                account::LIKES => (title, "emblem-favorite-symbolic"),
                account::RECENT => ("Недавние", "document-open-recent-symbolic"),
                account::STATIONS => ("Миксы", "media-playlist-shuffle-symbolic"),
                account::FOLLOWING | "/me/followers" => (title, "system-users-symbolic"),
                "/me/tracks" => (title, "audio-x-generic-symbolic"),
                _ => (title, "view-list-symbolic"),
            };
            let b = gtk::ToggleButton::new();
            if let Some(first) = &group {
                b.set_group(Some(first));
            } else {
                group = Some(b.clone());
            }
            b.add_css_class("bare");
            b.set_tooltip_text(Some(title));
            let content = row(5);
            content.append(&gtk::Image::from_icon_name(icon));
            let count = self
                .account
                .borrow()
                .pages
                .get(path)
                .map(|p| {
                    let n = p.users.len() + p.lists.len() + p.tracks.len();
                    format!(" {n}{}", if p.next.is_some() { "+" } else { "" })
                })
                .unwrap_or_default();
            let caption = label(&format!("{title}{count}"), "tab-title");
            caption.set_wrap(false);
            content.append(&caption);
            b.set_child(Some(&content));
            bar.append(&b);
            b.connect_toggled(glib::clone!(
                #[weak(rename_to=app)]
                self,
                #[weak]
                panel,
                #[weak]
                caption,
                move |button| {
                    if !button.is_active() {
                        return;
                    }
                    clear(&panel);
                    let body = column(6);
                    if path == "/me/reposts/tracks" {
                        let filter = gtk::DropDown::from_strings(&["Треки", "Плейлисты"]);
                        filter.set_halign(gtk::Align::Start);
                        panel.append(&filter);
                        filter.connect_selected_notify(glib::clone!(
                            #[weak]
                            app,
                            #[weak]
                            panel,
                            move |f| {
                                if let Some(old) = panel.last_child() {
                                    panel.remove(&old);
                                }
                                let fresh = column(6);
                                panel.append(&fresh);
                                let key = if f.selected() == 0 {
                                    path
                                } else {
                                    "/me/reposts/playlists"
                                };
                                app.section_page(&fresh, key.into(), None);
                            }
                        ));
                    }
                    panel.append(&body);
                    if let Some(page) = app.account.borrow().pages.get(path) {
                        if matches!(path, account::SETS | account::LIKES | account::STATIONS) {
                            app.shelf(&body, title, None, page);
                        }
                        app.page_content(&body, path.into(), page);
                    } else {
                        app.request(
                            &body,
                            move |api| api.page(path, None),
                            move |app, body, page| {
                                let n = page.tracks.len() + page.lists.len() + page.users.len();
                                caption.set_label(&format!(
                                    "{title} {n}{}",
                                    if page.next.is_some() { "+" } else { "" }
                                ));
                                app.page_content(body, path.into(), &page);
                            },
                        );
                    }
                }
            ));
            if path == initial {
                b.set_active(true);
                let adj = scroll.hadjustment();
                b.connect_map(move |button| {
                    let bounds = button.allocation();
                    adj.clamp_page(bounds.x() as f64, (bounds.x() + bounds.width()) as f64);
                });
            }
        }
    }
}
