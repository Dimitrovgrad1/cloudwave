use super::*;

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
        let (artist, title) = if !e.title.is_empty() {
            (e.artist.as_str(), e.title.as_str())
        } else {
            e.query
                .split_once(" — ")
                .or_else(|| e.query.split_once(" - "))
                .unwrap_or(("", &e.query))
        };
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
        let export = glyph_button("document-save-symbolic", "Экспорт списка в CSV", "bare");
        let upload = glyph_button(
            "folder-upload-symbolic",
            "Создать приватный плейлист SoundCloud из найденных треков",
            "bare",
        );
        header.append(&export);
        header.append(&upload);
        export.connect_clicked(glib::clone!(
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
                let text = csv(&data.borrow());
                glib::spawn_future_local(async move {
                    let dialog = gtk::FileDialog::builder()
                        .initial_name("CloudWave.csv")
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
                        "Ошибка записи CSV."
                    });
                });
            }
        ));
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
