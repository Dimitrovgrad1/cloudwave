mod login_browser;
use super::*;
use soundcloud::{User, cloud::Page};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

pub const LIKES: &str = "/me/likes/tracks";
pub const RECENT: &str = "/me/recently-played/tracks";
pub const SETS: &str = "/me/playlists";
pub const STATIONS: &str = "/me/likes/system-playlists";
pub const FEED: &str = "/me/feed";
pub const FOLLOWING: &str = "/me/followings";
pub const SECTIONS: [(&str, &str); 12] = [
    (LIKES, "Лайки"),
    (SETS, "Плейлисты"),
    (RECENT, "Недавно слушали"),
    (STATIONS, "Миксы и станции"),
    ("/me/likes/playlists", "Любимые плейлисты"),
    (FOLLOWING, "Подписки"),
    ("/me/followers", "Подписчики"),
    ("/me/tracks", "Мои треки"),
    ("/me/reposts/tracks", "Репосты треков"),
    ("/me/reposts/playlists", "Репосты плейлистов"),
    ("/me/followings/tracks", "Новинки подписок"),
    (FEED, "Лента"),
];
#[derive(Default)]
pub struct Account {
    pub user: Option<User>,
    pub pages: HashMap<String, Page>,
    pub notice: String,
    memberships: HashMap<&'static str, Membership>,
}

#[derive(Default)]
struct Membership {
    ids: HashSet<String>,
    complete: bool,
    failed: bool,
    buttons: Vec<(String, glib::WeakRef<gtk::Button>, &'static str, &'static str)>,
}

impl Membership {
    fn append(&mut self, page: &Page) {
        self.ids.extend(page.tracks.iter().filter_map(|t| t.urn.clone()));
        self.ids.extend(page.users.iter().filter_map(User::id).map(|id| id.to_string()));
        self.failed = false;
        self.complete = page.next.is_none();
        self.render();
    }

    fn render(&mut self) {
        self.buttons.retain(|(key, weak, yes, no)| {
            let Some(b) = weak.upgrade() else { return false };
            let found = self.ids.contains(key);
            b.set_label(if found { yes } else if self.complete { no } else if self.failed { "Нет данных" } else { "Проверка…" });
            b.set_tooltip_text((!found && self.failed).then_some("Обнови профиль для повторной проверки"));
            b.set_sensitive(found || self.complete);
            true
        });
    }
}

impl Account {
    pub fn member(&self, path: &str, key: &str) -> Option<bool> {
        let index = self.memberships.get(path)?;
        if index.ids.contains(key) { Some(true) } else { index.complete.then_some(false) }
    }
    pub fn mark(&mut self, path: &'static str, key: String, active: bool) {
        let index = self.memberships.entry(path).or_default();
        if active { index.ids.insert(key); } else { index.ids.remove(&key); }
        index.render();
    }
    pub fn bind_member(&mut self, path: &'static str, key: String, b: &gtk::Button, yes: &'static str, no: &'static str) {
        let index = self.memberships.entry(path).or_default();
        index.buttons.push((key, b.downgrade(), yes, no));
        index.render();
    }
    pub fn invalidate_memberships(&mut self) {
        for index in self.memberships.values_mut() {
            index.complete = false;
            index.failed = false;
            index.ids.clear();
            index.render();
        }
    }
}
impl App {
    pub fn profile_changed(self: &Rc<Self>, user: Option<User>) {
        self.cloud_epoch.set(self.cloud_epoch.get().wrapping_add(1));
        self.nav.reset();
        clear(&self.feed);
        self.guest
            .set(user.is_none() && self.relay_host.borrow().is_some());
        self.set_api_ready(self.api_enabled.get());
        self.player.reset_profile();
        self.covers.pending.borrow_mut().clear();
        self.covers.ready.borrow_mut().clear();
        let mut dir = glib::user_data_dir().join("cloudwave");
        if let Some(id) = user.as_ref().and_then(User::id) {
            dir = dir.join("profiles").join(id.to_string());
        }
        self.player.profile.replace(dir.clone());
        self.store.open(dir.join("mixes.json"));
        self.player.restore_queue();
        self.library
            .replace(Library::open(dir.join("bookmarks.json")));
        self.history
            .replace(mixes::History::open(dir.join("history.json")));
        if let Some(url) = user
            .as_ref()
            .and_then(|u| u.avatar_url.as_deref())
            .and_then(cdn_url)
        {
            let face = self.artwork(Some(url), 40);
            face.add_css_class("portrait");
            self.settings.set_child(Some(&face));
        } else {
            self.settings
                .set_child(Some(&home::fixed_art(include_bytes!("art/photo1.jpg"), 40)));
        }
        self.account.replace(Account {
            user,
            ..Account::default()
        });
        self.query.set_text("");
        self.search_status.set_label("");
        self.reset_results();
        clear(&self.details);
        clear(&self.cloud_menu);
        self.stack.set_visible_child_name("home");
        self.nav.reset();
        self.back_button.set_sensitive(false);
        self.forward_button.set_sensitive(false);
        self.render_bookmarks();
        self.cloud_menu.set_visible(self.signed_in());
        if self.signed_in() {
            self.library_tabs(&self.cloud_menu, LIKES);
        }
        home::populate(self);
        self.refresh_cloud();
    }
    pub fn signed_in(&self) -> bool {
        self.account.borrow().user.is_some()
    }
    pub fn refresh_cloud(self: &Rc<Self>) {
        if !self.signed_in() {
            return;
        }
        let epoch = self.cloud_epoch.get().wrapping_add(1);
        self.cloud_epoch.set(epoch);
        let app = self.clone();
        self.account.borrow_mut().notice = "Обновляем SoundCloud…".into();
        glib::spawn_future_local(async move {
            let mut failures = Vec::new();
            let mut pending = std::collections::VecDeque::new();
            for path in [
                LIKES,
                RECENT,
                SETS,
                STATIONS,
                FEED,
                FOLLOWING,
                "/me/likes/playlists",
            ] {
                if epoch != app.cloud_epoch.get() {
                    return;
                }
                let session = app.session.clone();
                let result = gio::spawn_blocking(move || {
                    session
                        .lock()
                        .map_err(|_| "Ошибка сеанса.")?
                        .as_mut()
                        .ok_or("Нет сеанса.")?
                        .page(path, None)
                })
                .await;
                if epoch != app.cloud_epoch.get() {
                    return;
                }
                match result {
                    Ok(Ok(page)) => {
                        let mut account = app.account.borrow_mut();
                        if matches!(path, LIKES | FOLLOWING) {
                            let index = account.memberships.entry(path).or_default();
                            if !index.complete {
                                index.ids.clear();
                                index.append(&page);
                                if let Some(url) = page.next.clone() {
                                    pending.push_back((path, url));
                                }
                            }
                        }
                        account.pages.insert(path.into(), page);
                    }
                    Ok(Err(e)) => failures.push(e),
                    Err(_) => failures.push("Сбой фоновой загрузки раздела.".into()),
                }
                if path == FEED {
                    clear(&app.feed);
                    if app.stack.visible_child_name().as_deref() == Some("feed") {
                        app.show_feed();
                    }
                }
            }
            // Optional endpoints have independent permissions. A denied page does not
            // invalidate /me, clear the token or prevent fetching the next section.
            app.account.borrow_mut().notice = failures.first().map_or_else(String::new, |error| {
                format!("Пропущено разделов — {}. {error}", failures.len())
            });
            if app.stack.visible_child_name().as_deref() != Some("bookmarks") {
                clear(&app.cloud_menu);
                app.library_tabs(&app.cloud_menu, LIKES);
            }
            home::populate(&app);
            // Keep only identifiers beyond the first page. Release the session
            // lock between requests and cancel on account changes.
            let mut seen = HashSet::new();
            while let Some((path, cursor)) = pending.pop_front() {
                if !seen.insert(cursor.clone()) { continue; }
                glib::timeout_future(std::time::Duration::from_millis(150)).await;
                if app.cloud_epoch.get() != epoch { return; }
                let session = app.session.clone();
                let page = gio::spawn_blocking(move || {
                    session.lock().ok()?.as_mut()?.page(path, Some(cursor)).ok()
                }).await;
                if app.cloud_epoch.get() != epoch { return; }
                let Ok(Some(page)) = page else { continue };
                app.account.borrow_mut().memberships.entry(path).or_default().append(&page);
                if let Some(url) = page.next { pending.push_back((path, url)); }
            }
            if app.cloud_epoch.get() == epoch {
                let mut account = app.account.borrow_mut();
                for path in [LIKES, FOLLOWING] {
                    let index = account.memberships.entry(path).or_default();
                    if !index.complete {
                        index.failed = true;
                        index.render();
                    }
                }
            }
        });
    }
    pub fn account_controls(self: &Rc<Self>, content: &gtk::Box, dialog: &gtk::Window) {
        let user = self.account.borrow().user.clone();
        let signed = user.is_some();
        let pending = self
            .session
            .try_lock()
            .ok()
            .is_some_and(|s| s.as_ref().is_some_and(Session::pending_profile));
        let header = row(12);
        let name = single_line(
            &user
                .map(|u| u.username)
                .unwrap_or_else(|| "SoundCloud".into()),
            "section-title",
        );
        name.set_hexpand(true);
        header.append(&name);
        let action = gtk::Button::with_label(if signed {
            "Выйти"
        } else if pending {
            "Повторить загрузку профиля"
        } else {
            "Войти через SoundCloud"
        });
        action.add_css_class("accent");
        header.append(&action);
        content.append(&header);
        let message = label(
            if signed {
                "Данные этого профиля хранятся отдельно."
            } else if self.api_enabled.get() {
                "Вход откроется в браузере. Разреши доступ на странице SoundCloud."
            } else {
                "Не удалось подключиться. Попробуй перезапустить приложение."
            },
            "subtitle",
        );
        message.set_max_width_chars(55);
        content.append(&message);
        let relay = self.relay_host.borrow().clone();
        let remember = gtk::CheckButton::with_label("Запомнить вход на этом устройстве");
        let protection = label(
            if cfg!(windows) {
                "Windows Credential Manager или файл с защитой DPAPI."
            } else {
                "Secret Service или зашифрованный файл systemd-creds (0600). Если оба недоступны, вход действует до закрытия приложения."
            },
            "subtitle",
        );
        let forget = gtk::Button::with_label("Очистить сеанс и начать заново");
        if !signed {
            if pending {
                message.set_label("Токен получен. Повтори загрузку профиля без нового входа.");
            } else if let Some(host) = relay {
                message.set_label(&format!("Сервер {host} получит токены доступа к профилю. Продолжай, только если доверяешь владельцу сервера."));
            }
            content.append(&remember);
            content.append(&protection);
            content.append(&forget);
            forget.set_visible(pending);
            remember.set_visible(!pending);
            protection.set_visible(!pending);
        }
        if !signed {
            let web = gtk::Button::with_label("Открыть сайт SoundCloud в приложении");
            web.set_visible(pending);
            web.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                #[weak]
                dialog,
                move |_| {
                    dialog.close();
                    original::visit(&app);
                }
            ));
            message.connect_label_notify(glib::clone!(
                #[weak]
                web,
                move |text| {
                    web.set_visible(
                        text.text().contains(network::REGION) || text.text().contains("HTTP 429"),
                    );
                }
            ));
            content.append(&web);
        }
        authlog::panel(self, content);
        action.set_sensitive(self.api_enabled.get());
        let reset_button = forget.clone();
        let start = Rc::new(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[weak]
            dialog,
            #[weak]
            message,
            move |button: &gtk::Button, reset: bool| {
                if app.busy.get() {
                    return;
                }
                let retry = forget.is_visible() && !signed && !reset;
                let pending = if signed || reset || retry {
                    None
                } else {
                    let id = app
                        .session
                        .try_lock()
                        .ok()
                        .and_then(|s| s.as_ref().map(Session::client_id));
                    let Some(id) = id else {
                        message.set_label("Дождись завершения загрузки и повтори вход.");
                        return;
                    };
                    let login = match oauth::Login::start(&id) {
                        Ok(l) => l,
                        Err(e) => {
                            message.set_label(&e);
                            return;
                        }
                    };
                    let cancel = login.cancel.clone();
                    dialog.connect_close_request(move |_| {
                        cancel.store(true, Ordering::Relaxed);
                        glib::Propagation::Proceed
                    });
                    message.set_label(
                        "Жду ответа от SoundCloud. Чтобы отменить вход, закрой это окно.",
                    );

                    Some(login)
                };
                app.set_busy(true);
                button.set_sensitive(false);
                if let Some(section) = message.next_sibling() {
                    let mut next = Some(section);
                    while let Some(child) = next {
                        child.set_sensitive(false);
                        next = child.next_sibling();
                    }
                }
                let waiting=pending.as_ref().and_then(|login|{
                    let parent=message.parent().and_downcast::<gtk::Box>()?;
                    let controls=row(8);
                    let copy=gtk::Button::with_label("Скопировать ссылку для входа");
                    let stop=gtk::Button::with_label("Отменить вход");
                    controls.append(&copy);
                    controls.append(&stop);
                    parent.insert_child_after(&controls,Some(&message));
                    let link=login.url.clone();
                    copy.connect_clicked(move|b|{
                        b.clipboard().set_text(link.as_str());
                        b.set_label("Ссылка скопирована");
                    });
                    let cancel=login.cancel.clone();
                    stop.connect_clicked(move|b|{
                        cancel.store(true,Ordering::Release);
                        b.set_sensitive(false)
                    });
                    let alternative=login_browser::offer(&message,&login.url);
                    let url=login.url.clone();
                    let weak=controls.downgrade();
                    let note=message.clone();
                    glib::spawn_future_local(async move{
                        let opened=gio::spawn_blocking(move||browser::open(&url)).await.unwrap_or(false);
                        if weak.upgrade().is_none_or(|b|b.parent().is_none()){return}
                        if opened {authlog::mark("Ссылка передана браузеру");}
                        else{
                            authlog::failure("Запуск браузера","Нет обработчика HTTPS или запуск отклонён");
                            note.set_label("Браузер не открылся. Скопируй ссылку и открой её на этом компьютере. Ссылка действует 5 минут, не пересылай её.");
                        }
                    });
                    Some((parent,controls,alternative))
                });
                let save = remember.is_active();
                let session = app.session.clone();
                let button = button.clone();
                let remember = remember.clone();
                let forget = forget.clone();
                let protection = protection.clone();
                glib::spawn_future_local(async move {
                    let grant = match pending {
                        Some(login) => gio::spawn_blocking(move || login.wait())
                            .await
                            .unwrap_or_else(|_| Err("Не удалось дождаться входа.".into()))
                            .map(Some),
                        None => Ok(None),
                    };
                    if let Some((parent, controls, alternative)) = waiting {
                        parent.remove(&controls);
                        if let Some((parent, alternate)) = alternative {
                            parent.remove(&alternate);
                        }
                        if grant.is_ok() {
                            message.set_label("Ответ получен. Обмениваем код и загружаем профиль…");
                        }
                    } else if retry {
                        message.set_label("Загрузка профиля…");
                    }
                    let result = gio::spawn_blocking(move || {
                        let data = grant?;
                        let mut guard = session.lock().map_err(|_| "Ошибка сеанса.")?;
                        let api = guard.as_mut().ok_or("Повтори вход через SoundCloud.")?;
                        let (user,persisted)=if let Some((code,verifier,reply))=data{
                            let result=api.sign_in(&code,&verifier,save)?;
                            reply.success();
                            result
                        }else if retry{
                            api.complete_sign_in()?
                        }else{
                            return Ok::<_,String>((None,api.sign_out().err()));
                        };
                        Ok((Some(user),(!persisted).then(||"Ты вошёл до закрытия приложения. Не удалось сохранить сеанс на устройстве.".to_string())))
                    })
                    .await;
                    app.set_busy(false);
                    match result {
                        Ok(Ok((user, warning))) => {
                            authlog::mark(if user.is_some() {
                                "Интерфейс · вход выполнен"
                            } else {
                                "Интерфейс · выход"
                            });
                            app.profile_changed(user);
                            dialog.close();
                            if let Some(parent) = app.window.upgrade() {
                                parent.present();
                            }
                            if let Some(w) = warning {
                                app.account.borrow_mut().notice = w;
                                home::populate(&app);
                            }
                        }
                        _ => {
                            button.set_sensitive(true);
                            if !dialog.is_visible()
                                && let Some(w) = app.window.upgrade()
                            {
                                w.present();
                            }
                            if app
                                .session
                                .try_lock()
                                .ok()
                                .is_some_and(|s| s.as_ref().is_some_and(Session::pending_profile))
                            {
                                button.set_label("Повторить загрузку профиля");
                                remember.set_visible(false);
                                protection.set_visible(false);
                                forget.set_visible(true);
                            }
                            let mut next = message.next_sibling();
                            while let Some(child) = next {
                                child.set_sensitive(true);
                                next = child.next_sibling();
                            }
                            message.set_label(
                                &result
                                    .ok()
                                    .and_then(Result::err)
                                    .unwrap_or_else(|| "Не удалось войти.".into()),
                            );
                        }
                    }
                });
            }
        ));
        let weak = action.downgrade();
        // Keep the secondary button's signal weak to avoid an ownership cycle.
        let clear = Rc::downgrade(&start);
        if !signed {
            reset_button.connect_clicked(move |_| {
                if let (Some(b), Some(start)) = (weak.upgrade(), clear.upgrade()) {
                    start(&b, true)
                }
            });
        }
        action.connect_clicked(move |button| start(button, false));
    }
}

#[test]
fn membership_waits_for_last_page() {
    let mut account = Account::default();
    let index = account.memberships.entry(FOLLOWING).or_default();
    let user = |id| serde_json::from_value(serde_json::json!({"username":"test","id":id})).unwrap();
    index.append(&Page { users: (1..=30).map(user).collect(), next: Url::parse("https://api.soundcloud.com/me/followings?cursor=x").ok(), ..Default::default() });
    assert_eq!(account.member(FOLLOWING, "31"), None);
    account.memberships.get_mut(FOLLOWING).unwrap().append(&Page { users: vec![user(31)], ..Default::default() });
    assert_eq!(account.member(FOLLOWING, "31"), Some(true));
    assert_eq!(account.member(FOLLOWING, "32"), Some(false));
    account.mark(FOLLOWING, "31".into(), false);
    assert_eq!(account.member(FOLLOWING, "31"), Some(false));
    account.invalidate_memberships();
    assert_eq!(account.member(FOLLOWING, "31"), None);
}
