use super::*;

pub(super) fn parts(e: &Entry) -> (&str, &str) {
    if !e.title.is_empty() {
        (e.artist.as_str(), e.title.as_str())
    } else {
        e.query
            .split_once(" — ")
            .or_else(|| e.query.split_once(" - "))
            .or_else(|| e.query.split_once(" – "))
            .unwrap_or(("", &e.query))
    }
}

fn export_text(list: &List, extension: &str) -> String {
    match extension {
        "json" => {
            let entries=list.items.iter().map(|e|{
                let (artist,title)=parts(e);
                serde_json::json!({"artist":artist,"title":title,"duration":e.seconds,"genre":e.genre})
            }).collect::<Vec<_>>();
            serde_json::json!({"playlists":[{"name":list.name,"tracks":entries}]}).to_string()
        }
        "txt" => list
            .items
            .iter()
            .map(|e| {
                let (artist, title) = parts(e);
                let line = if artist.is_empty() {
                    title.to_owned()
                } else {
                    format!("{artist} — {title}")
                };
                line.replace(['\r', '\n'], " ")
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => csv(list),
    }
}

fn csv(list: &List) -> String {
    fn field(s: &str) -> String {
        let prefix = if s.trim_start().starts_with(['=', '+', '-', '@']) {
            "'"
        } else {
            ""
        };
        format!(
            "\"{prefix}{}\"",
            s.replace('"', "\"\"").replace(['\r', '\n'], " ")
        )
    }
    let mut out = "Artist,Title,Duration,Genre\r\n".to_string();
    for e in &list.items {
        let (artist, title) = parts(e);
        out.push_str(&format!(
            "{},{},{},{}\r\n",
            field(artist),
            field(title),
            e.seconds.map(|s| s.to_string()).unwrap_or_default(),
            field(e.genre.as_deref().unwrap_or(""))
        ));
    }
    out
}

impl App {
    pub(in crate::import) fn transfer_buttons(
        self: &Rc<Self>,
        header: &gtk::Box,
        editor: &Rc<Editor>,
        status: &gtk::Label,
        run: &gtk::Button,
        filter: &gtk::DropDown,
    ) {
        let data = &editor.data;
        let export = gtk::MenuButton::builder()
            .label("Перенести")
            .tooltip_text("Выбрать сервис или сохранить список в файл")
            .build();
        let popup = gtk::Popover::new();
        let formats = column(5);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(360)
            .child(&formats)
            .build();
        popup.set_child(Some(&scroll));
        export.set_popover(Some(&popup));
        formats.append(&label("Перенос плейлиста", "section-title"));
        let hint = label(
            "В Spotify можно создать плейлист после входа. Без подключения сервиса переноси треки по одному.",
            "subtitle",
        );
        hint.set_wrap(true);
        hint.set_max_width_chars(36);
        formats.append(&hint);
        spotify::export_button(self, &formats, &popup, header, editor, filter);
        for (index, target) in Destination::ALL.into_iter().enumerate() {
            let button = gtk::Button::with_label(&format!("{} · по трекам", target.name()));
            button.connect_clicked(glib::clone!(
                #[weak]
                popup,
                #[weak]
                filter,
                #[weak]
                status,
                move |_| {
                    popup.popdown();
                    if !filter.is_sensitive() {
                        status.set_label("Дождись завершения подбора.");
                        return;
                    }
                    filter.set_selected(index as u32 + Destination::FIRST);
                }
            ));
            formats.append(&button);
        }
        let upload = gtk::Button::with_label("Создать плейлист SoundCloud");
        upload.set_tooltip_text(Some("Создать приватный плейлист из найденных треков"));
        formats.insert_child_after(&upload, Some(&hint));
        header.append(&export);
        for (extension, caption) in [
            ("csv", "CSV · исполнитель, трек, время, жанр"),
            ("txt", "TXT · исполнитель — трек"),
            ("json", "JSON · плейлист с тегами"),
        ] {
            let choice = gtk::Button::with_label(caption);
            formats.append(&choice);
            choice.connect_clicked(glib::clone!(
                #[weak]
                popup,
                #[weak(rename_to=app)]
                self,
                #[strong]
                data,
                #[weak]
                status,
                move |_| {
                    let Some(win) = app.window.upgrade() else {
                        return;
                    };
                    popup.popdown();
                    let text = export_text(&data.borrow(), extension);
                    glib::spawn_future_local(async move {
                        let dialog = gtk::FileDialog::builder()
                            .initial_name(format!("CloudWave.{extension}"))
                            .build();
                        let Ok(file) = dialog.save_future(Some(&win)).await else {
                            return;
                        };
                        let saved = file
                            .replace_contents_future(
                                text.into_bytes(),
                                None,
                                false,
                                gio::FileCreateFlags::PRIVATE,
                            )
                            .await;
                        status.set_label(if saved.is_ok() {
                            "Список сохранён."
                        } else {
                            "Ошибка записи плейлиста."
                        });
                    });
                }
            ));
        }
        upload.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[strong]
            data,
            #[weak]
            status,
            #[weak]
            run,
            #[weak]
            popup,
            #[weak]
            filter,
            move |button| {
                popup.popdown();
                if !filter.is_sensitive() {
                    status.set_label("Дождись завершения текущего переноса.");
                    return;
                }
                if !app.signed_in() {
                    app.edit_settings();
                    return;
                }
                if run.label().as_deref() == Some("Остановить") {
                    status.set_label("Дождись завершения подбора.");
                    return;
                }
                let Some(win) = app.window.upgrade() else {
                    return;
                };
                let list = data.borrow();
                let ids: Vec<_> = list.items.iter().filter_map(|e| e.urn.clone()).collect();
                if ids.is_empty() {
                    status.set_label("Сначала подбери версии SoundCloud.");
                    return;
                }
                let Some(owner) = app
                    .account
                    .borrow()
                    .user
                    .as_ref()
                    .and_then(soundcloud::User::id)
                else {
                    return;
                };
                let title = list.name.clone();
                let dialog = gtk::AlertDialog::builder()
                    .message("Создать приватный плейлист в SoundCloud?")
                    .detail(format!(
                        "«{title}» · {} из {} треков. Остальные останутся на устройстве.",
                        ids.len(),
                        list.items.len()
                    ))
                    .buttons(["Отмена", "Создать"])
                    .cancel_button(0)
                    .default_button(0)
                    .build();
                let button = button.clone();
                glib::spawn_future_local(async move {
                    if dialog.choose_future(Some(&win)).await != Ok(1) {
                        return;
                    }
                    if status.root().is_none() {
                        return;
                    }
                    button.set_sensitive(false);
                    let session = app.session.clone();
                    let res = gio::spawn_blocking(move || {
                        let mut guard = session.lock().map_err(|_| "Ошибка сеанса.")?;
                        let api = guard.as_mut().ok_or("Нет сеанса.")?;
                        if api.profile().and_then(|u| u.id()) != Some(owner) {
                            return Err("Профиль изменился.".into());
                        }
                        api.create_private_playlist(&title, ids)
                    })
                    .await;
                    button.set_sensitive(true);
                    match res {
                        Ok(Ok(())) => {
                            status.set_label("Приватный плейлист создан.");
                            app.refresh_cloud();
                        }
                        Ok(Err(e)) => status.set_label(&e),
                        Err(_) => status.set_label("Не удалось создать плейлист."),
                    }
                });
            }
        ));
    }
}

#[test]
fn export_preserves_order_and_omits_file_paths() {
    let list = List {
        name: "demo".into(),
        items: parse("A — Song\nB — Other"),
    };
    let text = csv(&list);
    assert_eq!(parse(&text)[0].query, "A Song");
    assert_eq!(parse(&text)[1].query, "B Other");
}

#[test]
fn export_round_trip_does_not_transfer_private_fields() {
    let mut list = List {
        name: "A".into(),
        items: parse("Artist,Title,Duration,Genre\r\nB,C,100,Rock\r\nB,C,110,Hip-Hop"),
    };
    list.items[0].transferred.push(Destination::Vk);
    list.items[0].link = Some("file:///private/abc.flac".into());
    list.items[0].art = Some("https://i1.sndcdn.com/art.jpg?private=1".into());
    for format in ["txt", "json", "csv"] {
        let text = export_text(&list, format);
        assert!(!text.contains("private"));
        assert!(!text.contains("transferred"));
        let imported = parse(&text);
        assert_eq!(imported.len(), 2);
        if format != "txt" {
            assert_eq!(imported[1].seconds, Some(110));
            assert_eq!(imported[0].genre.as_deref(), Some("Rock"));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::import) enum Destination {
    Vk,
    Yandex,
    Spotify,
}

impl Destination {
    const ALL: [Self; 3] = [Self::Vk, Self::Yandex, Self::Spotify];
    const FIRST: u32 = 5;

    pub(in crate::import) fn from_filter(index: u32) -> Option<Self> {
        Self::ALL
            .get(index.checked_sub(Self::FIRST)? as usize)
            .copied()
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Vk => "ВК",
            Self::Yandex => "Яндекс Музыка",
            Self::Spotify => "Spotify",
        }
    }

    fn search(self, text: &str) -> Url {
        let mut url = Url::parse(match self {
            Self::Vk => "https://vk.com/music",
            Self::Yandex => "https://music.yandex.ru/search",
            Self::Spotify => "https://open.spotify.com/search",
        })
        .unwrap();
        match self {
            Self::Spotify => {
                url.path_segments_mut().unwrap().push(text);
            }
            _ => {
                url.query_pairs_mut()
                    .append_pair(if self == Self::Vk { "q" } else { "text" }, text);
            }
        }
        url
    }

    fn progress(self, list: &List) -> String {
        let done = list
            .items
            .iter()
            .filter(|e| e.transferred.contains(&self))
            .count();
        format!("{} · отмечено {done} из {}", self.name(), list.items.len())
    }
}

impl App {
    pub(in crate::import) fn transfer_rows(
        self: &Rc<Self>,
        editor: &Rc<Editor>,
        body: &gtk::Box,
        status: &gtk::Label,
        target: Destination,
    ) {
        let list = editor.data.borrow();
        status.set_label(&target.progress(&list));
        let info = column(6);
        let controls = row(8);
        let hint = label(
            "Открой поиск, добавь трек в плейлист на сайте и отметь его здесь. Нажатие «Найти» передаёт сайту только имя исполнителя и название.",
            "subtitle",
        );
        hint.set_hexpand(true);
        info.append(&hint);
        if target == Destination::Yandex {
            let portal = gtk::Button::with_label("Импорт Яндекса ↗");
            portal.connect_clicked(glib::clone!(
                #[weak]
                status,
                move |_| {
                    open_url(
                        &Url::parse("https://music.yandex.ru/import").unwrap(),
                        &status,
                    )
                }
            ));
            controls.append(&portal);
        }
        let remaining = gtk::CheckButton::with_label("Осталось перенести");
        remaining.set_active(editor.remaining_only.get());
        remaining.connect_toggled(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[strong]
            editor,
            move |toggle| {
                editor.remaining_only.set(toggle.is_active());
                app.list_rows(&editor, 0);
            }
        ));
        controls.append(&reconcile::button(self, editor, target));
        controls.append(&remaining);
        info.append(&controls);
        body.append(&info);
        let visible: Vec<_> = list
            .items
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                !editor.remaining_only.get() || !entry.transferred.contains(&target)
            })
            .map(|(i, _)| i)
            .collect();
        if visible.is_empty() {
            body.append(&label(
                "Все треки отмечены. Сними фильтр, чтобы проверить список.",
                "subtitle",
            ));
            return;
        }
        let first = visible
            .iter()
            .position(|&i| !list.items[i].transferred.contains(&target))
            .unwrap_or(0);
        drop(list);
        let editor = editor.clone();
        self.rows(body, visible.len(), first, move |app, position| {
            let i = visible[position];
            let line = row(8);
            line.add_css_class("track");
            let list = editor.data.borrow();
            let entry = &list.items[i];
            let (artist, title) = parts(entry);
            let query = format!("{artist} {title}").trim().to_owned();
            let text = single_line(&format!("{}. {query}", i + 1), "track-title");
            text.set_hexpand(true);
            text.set_tooltip_text(Some(&query));
            line.append(&text);
            let find = gtk::Button::with_label("Найти ↗");
            find.set_sensitive(entry.valid() && !query.contains("://") && !query.is_empty());
            find.connect_clicked(glib::clone!(
                #[strong]
                editor,
                move |_| {
                    if let Some(status) = editor.status.upgrade() {
                        open_url(&target.search(&query), &status);
                    }
                }
            ));
            line.append(&find);
            let mark = gtk::CheckButton::with_label("Добавлено");
            mark.set_active(entry.transferred.contains(&target));
            mark.connect_toggled(glib::clone!(
                #[weak]
                app,
                #[strong]
                editor,
                move |mark| {
                    let Some(status) = editor.status.upgrade() else {
                        return;
                    };
                    let mut list = editor.data.borrow_mut();
                    let entry = &mut list.items[i];
                    let checked = mark.is_active();
                    if checked == entry.transferred.contains(&target) {
                        return;
                    }
                    let previous = entry.transferred.clone();
                    if checked {
                        entry.transferred.push(target);
                    } else {
                        entry.transferred.retain(|d| *d != target);
                    }
                    if editor.path.parent() != Some(&app.list_dir())
                        || save(&editor.path, &list).is_err()
                    {
                        list.items[i].transferred = previous;
                        drop(list);
                        mark.set_active(!checked);
                        status.set_label("Не удалось сохранить отметку. Проверь папку медиатеки.");
                        return;
                    }
                    status.set_label(&target.progress(&list));
                    drop(list);
                    if editor.remaining_only.get() {
                        app.list_rows(&editor, 0);
                    }
                }
            ));
            line.append(&mark);
            line
        });
    }
}

#[test]
fn searches_encode_titles_as_data() {
    let title = "A/B?x=1 & #Север";
    for target in Destination::ALL {
        let url = target.search(title);
        assert!(url.fragment().is_none());
        assert_eq!(url.scheme(), "https");
        if target == Destination::Spotify {
            assert_eq!(url.path_segments().unwrap().count(), 2);
            assert!(url.query().is_none());
        } else {
            assert_eq!(url.query_pairs().count(), 1);
            assert_eq!(url.query_pairs().next().unwrap().1, title);
        }
    }
}
