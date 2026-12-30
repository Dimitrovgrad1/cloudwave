use super::*;
use std::collections::HashSet;

pub fn normal(s: &str) -> String {
    s.to_lowercase()
        .replace('ё', "е")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
fn near(a: &str, b: &str) -> bool {
    if a.len().abs_diff(b.len()) > 4 {
        return false;
    }
    let mut x = a.chars().peekable();
    let mut y = b.chars().peekable();
    let mut error = false;
    while x.peek().is_some() || y.peek().is_some() {
        if x.peek() == y.peek() {
            x.next();
            y.next();
            continue;
        }
        if error {
            return false;
        }
        error = true;
        match x.clone().count().cmp(&y.clone().count()) {
            std::cmp::Ordering::Less => {
                y.next();
            }
            std::cmp::Ordering::Greater => {
                x.next();
            }
            _ => {
                x.next();
                y.next();
            }
        }
    }
    true
}
pub fn score(q: &str, t: &Track) -> usize {
    let title = normal(&t.title);
    let artist = normal(t.user.as_ref().map_or("", |u| u.username.as_str()));
    if q.is_empty() {
        return 0;
    }
    if title == q || format!("{artist} {title}") == q || format!("{title} {artist}") == q {
        return 200;
    }
    let both = format!("{title} {artist}");
    let mut total = 0;
    let mut n = 0;
    for w in q.split_whitespace() {
        let m = both
            .split_whitespace()
            .map(|word| {
                if word == w {
                    100
                } else if word.starts_with(w) {
                    86
                } else if word.contains(w) {
                    70
                } else if w.chars().count() >= 4 && near(word, w) {
                    55
                } else {
                    0
                }
            })
            .max()
            .unwrap_or_default();
        if m == 0 {
            return 0;
        }
        total += m;
        n += 1;
    }
    total / n.max(1)
        + if title.starts_with(q) {
            35
        } else if both.contains(q) {
            15
        } else {
            0
        }
}
pub fn combine(query: &str, local: Vec<Track>, remote: Vec<Track>) -> Vec<Track> {
    let q = normal(query);
    let mut seen = HashSet::new();
    let mut tracks: Vec<_> = local
        .into_iter()
        .filter(|t| score(&q, t) > 0)
        .chain(remote)
        .filter(|t| t.song().is_some_and(|s| seen.insert(s.url)))
        .collect();
    tracks.sort_by_cached_key(|t| std::cmp::Reverse(score(&q, t)));
    tracks.truncate(50);
    tracks
}
impl App {
    pub fn known_tracks(&self) -> Vec<Track> {
        let c = self.account.borrow();
        [
            account::LIKES,
            account::RECENT,
            account::FEED,
            account::SETS,
            account::STATIONS,
        ]
        .iter()
        .filter_map(|k| c.pages.get(*k))
        .flat_map(|p| {
            p.tracks
                .iter()
                .chain(p.lists.iter().flat_map(|l| &l.tracks))
        })
        .take(1200)
        .cloned()
        .collect()
    }
    pub fn search_hints(self: &Rc<Self>) {
        let timer = Rc::new(RefCell::new(None::<glib::SourceId>));
        let cancel = timer.clone();
        self.query.connect_activate(move |_| {
            if let Some(id) = cancel.take() {
                id.remove();
            }
        });
        self.query.connect_changed(glib::clone!(
            #[weak(rename_to=app)]
            self,
            move |entry| {
                if let Some(old) = timer.borrow_mut().take() {
                    old.remove();
                }
                let text = entry.text().trim().to_owned();
                if !cfg!(test)
                    && !app.busy.get()
                    && entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN)
                    && (text.starts_with("https://") || text.starts_with("soundcloud.com/"))
                {
                    let a = app.clone();
                    glib::timeout_add_local_once(
                        std::time::Duration::from_millis(180),
                        move || {
                            if a.query.text().trim() == text {
                                a.link(&text);
                            }
                        },
                    );
                    return;
                }
                if text.chars().count() < 2
                    || text.contains("://")
                    || app.busy.get()
                    || !entry.has_focus()
                        && !entry.is_focus()
                        && !entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN)
                {
                    return;
                }
                let pending = timer.clone();
                let id = glib::timeout_add_local_once(
                    std::time::Duration::from_millis(260),
                    glib::clone!(
                        #[weak]
                        app,
                        move || {
                            pending.borrow_mut().take();
                            if app.query.text().trim() != text
                                || app.busy.get()
                                || app.guest.get()
                                || !app
                                    .query
                                    .state_flags()
                                    .contains(gtk::StateFlags::FOCUS_WITHIN)
                            {
                                return;
                            }
                            if app.search_modes[2].is_active() { return; }
                            let artists = app.artist_hints(&text);
                            let people_only = text.starts_with('@') || app.search_modes[1].is_active();
                            let mut hits = if people_only { Vec::new() } else { combine(&text, app.known_tracks(), vec![]) };
                            hits.truncate(10);
                            if hits.is_empty() && artists.is_empty() {
                                return;
                            }
                            app.stack.set_visible_child_name("search");
                            app.reset_results();
                            app.search_status
                                .set_label("В медиатеке · Enter для поиска по всему SoundCloud");
                            for artist in artists.iter().take(if people_only { 6 } else { 2 }) {
                                app.results.append(&app.person(artist));
                            }
                            app.tracks(&app.results, &hits, true, false);
                        }
                    ),
                );
                timer.replace(Some(id));
            }
        ));
    }
}
impl App {
    pub fn reset_results(&self) {
        clear(&self.results);
        clear(&self.filters);
        self.filters.set_visible(false)
    }
    pub fn filtered(self: &Rc<Self>, tracks: Vec<Track>) -> usize {
        let filters = column(8);
        filters.set_width_request(165);
        let tag = gtk::Entry::new();
        tag.set_placeholder_text(Some("#tag или жанр"));
        let duration = gtk::DropDown::from_strings(&[
            "Любая длина",
            "До 5 минут",
            "5–15 минут",
            "От 15 минут",
        ]);
        let age = gtk::DropDown::from_strings(&["За всё время", "За неделю", "За месяц", "За год"]);
        let plays = gtk::DropDown::from_strings(&[
            "Прослушивания",
            "От 1 000",
            "От 10 000",
            "От 100 000",
            "Сначала популярные",
        ]);
        filters.append(&label("Фильтры", "section-title"));
        filters.append(&tag);
        for b in [&duration, &age, &plays] {
            filters.append(b)
        }
        let list = if self.results.first_child().is_some() {
            let list = column(4);
            self.results.append(&list);
            list
        } else {
            self.results.clone()
        };
        self.filters.append(&filters);
        self.filters.set_visible(true);
        let count = tracks.len();
        let apply = glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[weak]
            list,
            #[weak]
            tag,
            #[weak]
            duration,
            #[weak]
            age,
            #[weak]
            plays,
            move || {
                let filter = tag.text().trim().trim_start_matches('#').to_lowercase();
                let days = [0, 7, 30, 365][age.selected() as usize];
                let after = glib::DateTime::now_utc()
                    .and_then(|d| d.add_days(-days))
                    .and_then(|d| d.format("%Y-%m-%d"))
                    .unwrap_or_default();
                let min = [0, 1000, 10000, 100000, 0][plays.selected() as usize];
                let mut items: Vec<_> = tracks
                    .iter()
                    .filter(|t| {
                        let len = match duration.selected() {
                            1 => t.duration.is_some_and(|n| n <= 300000),
                            2 => t.duration.is_some_and(|n| n > 300000 && n < 900000),
                            3 => t.duration.is_some_and(|n| n >= 900000),
                            _ => true,
                        };
                        len && t.playback_count.unwrap_or_default() >= min
                            && (days == 0
                                || t.created_at
                                    .as_deref()
                                    .and_then(|s| s.get(..10))
                                    .is_some_and(|s| {
                                        s.replace('/', "-").as_str() >= after.as_str()
                                    }))
                            && (filter.is_empty()
                                || [&t.tag_list, &t.genre]
                                    .into_iter()
                                    .flatten()
                                    .any(|s| s.to_lowercase().contains(&filter)))
                    })
                    .cloned()
                    .collect();
                if plays.selected() == 4 {
                    items.sort_by_key(|t| std::cmp::Reverse(t.playback_count))
                }
                clear(&list);
                if app.tracks(&list, &items, true, false) == 0 {
                    list.append(&label("Нет совпадений в результатах", "subtitle"))
                }
            }
        );
        apply();
        tag.connect_changed(glib::clone!(
            #[strong]
            apply,
            move |_| apply()
        ));
        for b in [duration, age, plays] {
            b.connect_selected_notify(glib::clone!(
                #[strong]
                apply,
                move |_| apply()
            ));
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragments_typos_and_rank() {
        let make = |title: &str, id: usize| {
            serde_json::from_value::<Track>(serde_json::json!({"title":title,"user":{"username":"Mira"},"permalink_url":format!("https://soundcloud.com/test/{id}")})).unwrap()
        };
        let a = make("Ёлочка в лесу", 1);
        let b = make("Лес", 2);
        assert!(score("мир елоч",&serde_json::from_value(serde_json::json!({"title":"Ёлочка","user":{"username":"Мира"},"permalink_url":"https://soundcloud.com/test/3"})).unwrap())>0);
        assert!(score("елечка", &a) > 0);
        assert!(score("очка", &a) > 0);
        assert_eq!(score("другая", &a), 0);
        let all = combine("лес", vec![a.clone()], vec![a, b]);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].title, "Лес");
    }
}
