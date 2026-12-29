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
        data: &Rc<RefCell<List>>,
        status: &gtk::Label,
        run: &gtk::Button,
    ) {
        let export = gtk::MenuButton::builder()
            .icon_name("document-save-symbolic")
            .tooltip_text("Экспорт списка для переноса в другой сервис")
            .build();
        let popup = gtk::Popover::new();
        let formats = column(5);
        popup.set_child(Some(&formats));
        export.set_popover(Some(&popup));
        formats.append(&label("Перенос плейлиста", "section-title"));
        let hint = label(
            "Spotify · прямой перенос. Для ВК и Яндекс Музыки сохрани список названий в файл.",
            "subtitle",
        );
        hint.set_wrap(true);
        hint.set_max_width_chars(36);
        formats.append(&hint);
        spotify::export_button(&formats, &popup, header, data, status, run);
        let upload = glyph_button(
            "folder-upload-symbolic",
            "Создать приватный плейлист SoundCloud из найденных треков",
            "bare",
        );
        header.append(&export);
        header.append(&upload);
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
            move |button| {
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
    list.items[0].link = Some("file:///private/abc.flac".into());
    list.items[0].art = Some("https://i1.sndcdn.com/art.jpg?private=1".into());
    for format in ["txt", "json", "csv"] {
        let text = export_text(&list, format);
        assert!(!text.contains("private"));
        let imported = parse(&text);
        assert_eq!(imported.len(), 2);
        if format != "txt" {
            assert_eq!(imported[1].seconds, Some(110));
            assert_eq!(imported[0].genre.as_deref(), Some("Rock"));
        }
    }
}
