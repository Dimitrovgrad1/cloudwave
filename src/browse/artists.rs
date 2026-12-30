use super::*;
use std::collections::HashSet;

#[derive(Default)]
struct ArtistCatalog {
    page: Page,
    tracks: HashSet<String>,
    cursors: HashSet<Url>,
}

impl ArtistCatalog {
    fn append(&mut self, page: Page) -> Option<Url> {
        self.page
            .tracks
            .extend(page.tracks.into_iter().filter(|track| {
                self.tracks
                    .insert(track.urn.as_ref().unwrap_or(&track.permalink_url).clone())
            }));
        page.next.filter(|url| self.cursors.insert(url.clone()))
    }
}

fn handle(user: &User) -> Option<String> {
    let url = artist_url(user.permalink_url.as_deref()?)?;
    Some(format!("@{}", url.path().trim_matches('/')))
}

fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut result = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            result.push(' ');
        }
        result.push(c);
    }
    result
}

fn location(user: &User) -> String {
    [user.city.as_deref(), user.country.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn summary(user: &User) -> String {
    [handle(user), Some(location(user)).filter(|s| !s.is_empty())]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("  ·  ")
}

pub(super) fn numbers(user: &User) -> String {
    [
        user.followers_count
            .map(|n| format!("Подписчики · {}", count(n))),
        user.track_count.map(|n| format!("Треки · {}", count(n))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("     ")
}

fn rank(user: &User, query: &str) -> u8 {
    let key = query.trim_start_matches('@').trim().to_lowercase();
    let name = user.username.trim().to_lowercase();
    let slug = handle(user)
        .unwrap_or_default()
        .trim_start_matches('@')
        .to_lowercase();
    if key.is_empty() {
        return 3;
    }
    if slug == key || name == key {
        0
    } else if slug.starts_with(&key) || name.starts_with(&key) {
        1
    } else if name.contains(&key) || slug.contains(&key) {
        2
    } else {
        3
    }
}

impl App {
    pub(super) fn artist_avatar(&self, user: &User, size: i32) -> gtk::Overlay {
        let photo = user.avatar_url.as_deref().and_then(cdn_url);
        let avatar = self.artwork(photo.clone(), size);
        avatar.add_css_class("artist-avatar");
        if photo.is_none() {
            if let Some(child) = avatar.last_child() {
                child.set_visible(false);
            }
            let initial = user
                .username
                .chars()
                .find(|c| c.is_alphanumeric())
                .unwrap_or('♪')
                .to_uppercase()
                .to_string();
            let text = label(&initial, if size > 80 { "heading" } else { "track-title" });
            text.set_halign(gtk::Align::Center);
            avatar.add_overlay(&text);
        }
        avatar
    }

    pub fn artist_hints(self: &Rc<Self>, query: &str) -> Vec<User> {
        let account = self.account.borrow();
        let followed = account
            .pages
            .get(FOLLOWING)
            .into_iter()
            .flat_map(|p| p.users.iter());
        let tracks = self.known_tracks();
        let mut seen = HashSet::new();
        let mut hits: Vec<_> = followed
            .chain(tracks.iter().filter_map(|t| t.user.as_ref()))
            .filter_map(|u| {
                let score = rank(u, query);
                (score < 3 && seen.insert(u.id()?)).then_some((score, u))
            })
            .collect();
        hits.sort_by_key(|(score, _)| *score);
        hits.into_iter().take(6).map(|(_, u)| u.clone()).collect()
    }

    pub fn artist_suggestion(self: &Rc<Self>, query: &str, tracks: &[Track]) {
        if let Some(artist) = tracks
            .iter()
            .filter_map(|t| t.user.as_ref())
            .find(|u| rank(u, query) == 0 && u.id().is_some())
        {
            self.results.append(&label("Исполнитель", "section-title"));
            self.results.append(&self.person(artist));
        }
    }

    pub fn search_more(self: &Rc<Self>, lists: bool) {
        if self.busy.get() {
            return;
        }
        let text = self.query.text();
        let query = text.trim().trim_start_matches('@').trim().to_owned();
        if query.is_empty() {
            self.query.grab_focus();
            return;
        }
        if query.contains("://") || query.starts_with("soundcloud.com/") {
            self.search(None, false);
            return;
        }
        self.stack.set_visible_child_name("search");
        self.reset_results();
        self.scroll_top();
        let category = if lists {
            "Плейлисты"
        } else {
            "Исполнители"
        };
        self.search_status
            .set_label(&format!("{category} · {query}"));
        let local = column(4);
        if !lists {
            for user in self.artist_hints(&query) {
                local.append(&self.person(&user));
            }
        }
        self.results.append(&local);
        let web = Url::parse_with_params(
            if lists {
                "https://soundcloud.com/search/sets"
            } else {
                "https://soundcloud.com/search/people"
            },
            [("q", query.as_str())],
        )
        .unwrap();
        let body = column(6);
        self.results.append(&body);
        let website = original::web_button(self, "Искать на сайте SoundCloud", web);
        self.results.append(&website);
        if self.guest.get() || !self.api_enabled.get() {
            return;
        }
        let request = query.clone();
        self.request(
            &body,
            move |api| api.find_people(&request, lists),
            move |app, body, mut page| {
                if page.users.is_empty() && page.lists.is_empty() {
                    body.append(&label(
                        "По этому запросу в каталоге ничего не найдено.",
                        "subtitle",
                    ));
                    return;
                }
                clear(&local);
                page.users.sort_by_cached_key(|u| rank(u, &query));
                app.page_content(
                    body,
                    if lists { "/playlists" } else { "/users" }.into(),
                    &page,
                );
            },
        );
    }

    fn artist_header(
        self: &Rc<Self>,
        target: &gtk::Box,
        user: &User,
        bio: &str,
        banner: Option<Url>,
    ) {
        clear(target);
        let top = row(24);
        top.add_css_class("artist-hero");
        let avatar = self.artist_avatar(user, 148);
        top.append(&avatar);
        let text = column(6);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        for (value, class) in [
            (user.username.clone(), "artist-name"),
            (handle(user).unwrap_or_default(), "artist-handle"),
            (location(user), "artist-handle"),
        ] {
            if value.is_empty() {
                continue;
            }
            let l = single_line(&value, class);
            l.set_halign(gtk::Align::Start);
            text.append(&l);
        }
        top.append(&text);
        let panel = design::track_banner(&top, &avatar);
        let banner = banner.or_else(|| {
            let id = user.id()?;
            self.known_tracks()
                .iter()
                .filter(|t| t.user.as_ref().and_then(User::id) == Some(id))
                .find_map(|t| t.artwork_url.as_deref().and_then(cdn_url))
        });
        if let Some(url) = banner {
            let picture = gtk::Picture::new();
            picture.set_content_fit(gtk::ContentFit::Cover);
            picture.set_can_shrink(true);
            panel.remove_overlay(&top);
            panel.add_overlay(&picture);
            panel.add_overlay(&top);
            panel.set_measure_overlay(&top, true);
            self.covers
                .pending
                .borrow_mut()
                .push_back((url, picture.downgrade()));
            self.covers.start();
        }
        panel.set_overflow(gtk::Overflow::Hidden);
        target.append(&panel);
        let line = row(12);
        let stats = row(12);
        stats.set_hexpand(true);
        for (title, total, suffix) in [
            ("Подписчики", user.followers_count, "followers"),
            ("Подписки", user.followings_count, "followings"),
            ("Треки", user.track_count, "tracks"),
        ] {
            let (Some(n), Some(id)) = (total, user.id()) else {
                continue;
            };
            let button = gtk::Button::new();
            button.add_css_class("bare");
            let pair = column(2);
            pair.append(&label(title, "subtitle"));
            pair.append(&label(&count(n), "section-title"));
            button.set_child(Some(&pair));
            button.connect_clicked(glib::clone!(
                #[weak(rename_to=app)]
                self,
                move |_| app.open_section(title, &format!("/users/soundcloud:users:{id}/{suffix}"))
            ));
            if stats.first_child().is_some() {
                stats.append(&gtk::Separator::new(gtk::Orientation::Vertical));
            }
            stats.append(&button);
        }
        line.append(&stats);
        if let Some(id) = user.id() {
            self.follow_button(&line, id);
        }
        if let Some(url) = user.permalink_url.as_deref().and_then(artist_url) {
            let copy = glyph_button(
                "edit-copy-symbolic",
                "Скопировать ссылку на исполнителя",
                "bare",
            );
            let link = url.to_string();
            copy.connect_clicked(move |b| b.clipboard().set_text(&link));
            line.append(&copy);
            line.append(&original::web_button(self, "SoundCloud ↗", url));
        }
        target.append(&line);
        if !bio.is_empty() {
            let about = gtk::Expander::new(Some("Об исполнителе"));
            let description = label(bio, "subtitle");
            description.set_selectable(true);
            description.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            description.set_max_width_chars(72);
            about.set_child(Some(&description));
            target.append(&about);
        }
    }

    pub fn artist(self: &Rc<Self>, user: User) {
        self.detail_page(&user.username);
        let header = column(10);
        self.details.append(&header);
        self.artist_header(&header, &user, "", None);
        if let Some(id) = user.id() {
            let area = column(12);
            self.details.append(&area);
            self.artist_sections_into(&area, id);
            if self.api_enabled.get() && !self.guest.get() {
                self.request(
                    &header,
                    move |api| Ok(api.artist_profile(id).ok()),
                    move |app, header, info| {
                        if let Some((profile, bio, banner)) = info {
                            app.artist_header(header, &profile, &bio, banner);
                        }
                    },
                );
            }
        } else if let Some(url) = user.permalink_url.as_deref().and_then(artist_url) {
            let body = column(6);
            self.details.append(&body);
            self.request(
                &body,
                move |api| api.user_link(&url),
                move |app, body, u| {
                    if let Some(id) = u.id() {
                        app.artist_header(&header, &u, "", None);
                        app.artist_sections_into(body, id);
                    }
                },
            );
        } else {
            self.details
                .append(&label("Нет ссылки на профиль исполнителя.", "subtitle"));
        }
    }

    fn artist_sections_into(self: &Rc<Self>, area: &gtk::Box, id: u64) {
        let nav = row(6);
        nav.add_css_class("artist-tabs");
        let scroll = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .child(&nav)
            .build();
        area.append(&scroll);
        let section = column(8);
        area.append(&section);
        let mut first = None;
        for (caption, suffix) in [
            ("Обзор", "tracks"),
            ("Треки", "tracks"),
            ("Альбомы", "playlists"),
            ("Плейлисты", "playlists"),
            ("Репосты", "reposts/tracks"),
            ("Лайки", "likes/tracks"),
            ("Похожие", "related"),
        ] {
            let tab = gtk::ToggleButton::with_label(caption);
            if first.is_none() {
                first = Some(tab.clone());
            } else {
                tab.set_group(first.as_ref());
            }
            nav.append(&tab);
            let path = format!("/users/soundcloud:users:{id}/{suffix}");
            tab.connect_toggled(glib::clone!(
                #[weak(rename_to=app)]
                self,
                #[weak]
                section,
                move |button| {
                    if !button.is_active() {
                        return;
                    }
                    clear(&section);
                    let body = column(6);
                    section.append(&body);
                    if !app.api_enabled.get() || app.guest.get() {
                        let mut seen = HashSet::new();
                        let tracks = app
                            .known_tracks()
                            .into_iter()
                            .filter(|t| {
                                t.user.as_ref().and_then(User::id) == Some(id)
                                    && seen.insert(t.permalink_url.clone())
                            })
                            .collect();
                        let page = Page {
                            tracks,
                            ..Default::default()
                        };
                        if suffix == "tracks" && !page.tracks.is_empty() {
                            body.append(&label("Из медиатеки", "subtitle"));
                            if caption == "Обзор" {
                                app.artist_overview(&body, &page);
                            } else {
                                app.render_page(&body, &page);
                            }
                        } else {
                            body.append(&label(
                                "Подключи SoundCloud, чтобы открыть этот раздел.",
                                "subtitle",
                            ));
                        }
                    } else if suffix == "playlists" {
                        app.artist_sets(&body, path.clone(), None, caption == "Альбомы");
                    } else if caption == "Обзор" {
                        app.artist_catalog(&body, path.clone(), None, ArtistCatalog::default());
                    } else {
                        app.section_page(&body, path.clone(), None);
                    }
                }
            ));
        }
        first.unwrap().set_active(true);
    }

    fn artist_sets(
        self: &Rc<Self>,
        body: &gtk::Box,
        path: String,
        cursor: Option<Url>,
        albums: bool,
    ) {
        let endpoint = path.clone();
        self.request(
            body,
            move |api| api.page(&endpoint, cursor),
            move |app, body, page| {
                for list in page.lists.iter().filter(|l| l.album() == albums) {
                    body.append(&app.collection_row(list));
                }
                if let Some(next) = page.next {
                    let more = gtk::Button::with_label("Показать ещё");
                    more.connect_clicked(glib::clone!(
                        #[weak]
                        app,
                        #[weak]
                        body,
                        move |b| {
                            body.remove(b);
                            app.artist_sets(&body, path.clone(), Some(next.clone()), albums);
                        }
                    ));
                    body.append(&more);
                } else if body.first_child().is_none() {
                    body.append(&label(
                        if albums {
                            "Альбомы не найдены."
                        } else {
                            "Плейлисты не найдены."
                        },
                        "subtitle",
                    ));
                }
            },
        );
    }

    // One request per page releases the session lock between pages. App::request
    // drops the continuation when this tab closes or the account changes.
    fn artist_catalog(
        self: &Rc<Self>,
        body: &gtk::Box,
        path: String,
        next: Option<Url>,
        mut catalog: ArtistCatalog,
    ) {
        let first = next.is_none();
        let key = path.clone();
        self.request(
            body,
            move |api| api.page(&key, next),
            move |app, body, page| {
                let next = catalog.append(page);
                if first || next.is_none() {
                    clear(body);
                    app.artist_overview(body, &catalog.page);
                }
                if let Some(cursor) = next {
                    app.artist_catalog(body, path, Some(cursor), catalog);
                }
            },
        );
    }

    fn artist_overview(self: &Rc<Self>, body: &gtk::Box, page: &Page) {
        if page.tracks.is_empty() {
            body.append(&label(
                "Пока нет доступных треков. Загляни в плейлисты или репосты.",
                "subtitle",
            ));
            return;
        }
        let heading = row(12);
        let title = label("Популярные треки", "section-title");
        title.set_tooltip_text(Some("По числу прослушиваний среди загруженных треков"));
        title.set_hexpand(true);
        heading.append(&title);
        let play = icon_button("media-playback-start-symbolic", "Слушать", "accent");
        let mut tracks = page.tracks.clone();
        tracks.sort_by_key(|t| std::cmp::Reverse(t.playback_count));
        tracks.retain(|t| t.song().is_some());
        if tracks.is_empty() {
            body.append(&label(
                "Нет доступных для воспроизведения треков.",
                "subtitle",
            ));
            return;
        }
        let queue = Rc::new(tracks.iter().filter_map(Track::song).collect::<Vec<_>>());
        play.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[strong]
            queue,
            move |_| app.player.start_queue((queue.clone(), 0))
        ));
        heading.append(&play);
        body.append(&heading);
        for (i, t) in tracks.iter().take(5).enumerate() {
            let line = self.track_row(
                queue[i].clone(),
                t.duration,
                Some((queue.clone(), i)),
                Some(t),
                false,
            );
            if let Some(n) = t.playback_count {
                let plays = single_line(&format!("▶ {}", count(n)), "subtitle");
                plays.set_tooltip_text(Some("Прослушивания"));
                line.append(&plays);
            }
            body.append(&line);
        }
        let mut recent = page
            .tracks
            .iter()
            .filter(|t| {
                !queue
                    .iter()
                    .take(5)
                    .any(|s| t.song().is_some_and(|candidate| candidate.url == s.url))
            })
            .take(3)
            .peekable();
        if recent.peek().is_none() {
            return;
        }
        body.append(&label("Ещё треки", "section-title"));
        for track in recent {
            let Some(song) = track.song() else { continue };
            let card = column(6);
            card.add_css_class("feed-card");
            card.append(&self.track_row(song.clone(), track.duration, None, Some(track), false));
            let (wave, _) = self.waveform(track, &song);
            card.append(&wave);
            body.append(&card);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn example() -> User {
        serde_json::from_value(serde_json::json!({
            "username":"Northern Lights","id":43,"followers_count":19740,"track_count":21,
            "followings_count":180,"city":"Рейкьявик","country":"Исландия",
            "permalink_url":"https://soundcloud.com/nlights?test=1"
        }))
        .unwrap()
    }
    #[test]
    fn catalog_merges_pages_and_stops_repeated_cursors() {
        let page = |name: &str| Page {
            tracks: vec![
                serde_json::from_value(serde_json::json!({
                    "title":name, "permalink_url":format!("https://soundcloud.com/test/{name}")
                }))
                .unwrap(),
            ],
            next: Some(
                Url::parse("https://api.soundcloud.com/users/43/tracks?cursor=abc").unwrap(),
            ),
            ..Page::default()
        };
        let mut catalog = ArtistCatalog::default();
        assert!(catalog.append(page("first")).is_some());
        let mut second = page("second");
        second.tracks.extend(page("first").tracks);
        assert!(catalog.append(second).is_none());
        assert_eq!(catalog.page.tracks.len(), 2);
        assert_eq!(catalog.page.tracks[1].title, "second");
    }

    #[test]
    fn search_handles_names_and_legacy_ids() {
        let user = example();
        assert_eq!(user.id(), Some(43));
        assert_eq!(count(1234567), "1 234 567");
        assert_eq!(rank(&user, "@NLights"), 0);
        assert_eq!(rank(&user, "northern"), 1);
        assert_eq!(rank(&user, "lights"), 2);
        assert_eq!(rank(&user, "else"), 3);
        assert!(!summary(&user).contains("test=1"));
    }

    #[test]
    #[ignore = "GTK, cached artist profile and search, no network"]
    fn artist_window() {
        gtk::disable_setlocale();
        gtk::test_synced(|| {
            let application = gtk::Application::builder()
                .application_id(crate::APP_ID)
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            application.register(gio::Cancellable::NONE).unwrap();
            let app = crate::build_window(&application, false);
            let win = app.window.upgrade().unwrap();
            win.set_default_size(950, 720);
            crate::design::apply(&win, "sc-dark");
            let mut user = example();
            let art = "https://i1.sndcdn.com/demo.jpg";
            user.avatar_url = Some(art.into());
            for (url, bytes) in [
                (art, include_bytes!("../art/chrome1.png").as_slice()),
                (
                    "https://i1.sndcdn.com/sky.jpg",
                    include_bytes!("../art/photo0.jpg").as_slice(),
                ),
            ] {
                let texture = gdk::Texture::from_bytes(&glib::Bytes::from_static(bytes)).unwrap();
                app.covers
                    .ready
                    .borrow_mut()
                    .push_back((cdn_url(url).unwrap(), texture));
            }
            let tracks = ["Midnight Echo","Horizon","Quiet Fields","On the Way","Frost","Summer Light"].iter().enumerate().map(|(i,title)| {
                serde_json::from_value(serde_json::json!({"user":user,"title":title,"permalink_url":format!("https://soundcloud.com/nlights/{i}"),"duration":184000,"playback_count":i*370,"artwork_url":"https://i1.sndcdn.com/sky.jpg"})).unwrap()
            }).collect();
            app.account.borrow_mut().pages.insert(
                LIKES.into(),
                Page {
                    tracks,
                    ..Default::default()
                },
            );
            app.guest.set(false);
            app.api_enabled.set(false);
            win.present();
            glib::MainContext::default().block_on(async {
                let pause = || glib::timeout_future(std::time::Duration::from_millis(330));
                app.query.set_text("@nlights");
                app.submit();
                pause().await;
                assert!(app.search_modes[1].is_active());
                assert_eq!(app.artist_hints("northern").len(), 1);
                crate::tests::save_preview(&win, "CW_ARTIST_SEARCH");
                let local = app.results.first_child().unwrap();
                local
                    .first_child()
                    .unwrap()
                    .downcast::<gtk::Button>()
                    .unwrap()
                    .emit_clicked();
                pause().await;
                assert_eq!(app.stack.visible_child_name().as_deref(), Some("details"));
                crate::tests::save_preview(&win, "CW_ARTIST_DARK");
                let area = app.details.last_child().unwrap();
                let nav = area
                    .first_child()
                    .unwrap()
                    .downcast::<gtk::ScrolledWindow>()
                    .unwrap()
                    .child()
                    .unwrap();
                let nav = if nav.is::<gtk::Viewport>() {
                    nav.first_child().unwrap()
                } else {
                    nav
                };
                let tracks = nav
                    .first_child()
                    .unwrap()
                    .next_sibling()
                    .unwrap()
                    .downcast::<gtk::ToggleButton>()
                    .unwrap();
                tracks.emit_clicked();
                crate::design::apply(&win, "classic");
                pause().await;
                assert!(tracks.is_active());
                crate::tests::save_preview(&win, "CW_ARTIST_LIGHT");
                app.back();
                assert_eq!(app.stack.visible_child_name().as_deref(), Some("search"));
            });
            win.destroy();
        });
    }
}
