use super::*;

thread_local! {
    pub(super) static SESSION: RefCell<Option<[String; 3]>> = RefCell::default();
}

fn parse(body: impl std::io::Read, finish: bool) -> Result<String, &'static str> {
    let v: serde_json::Value = serde_json::from_reader(body.take(65536))
        .map_err(|_| "Last.fm вернул некорректный ответ")?;
    if let Some(code) = v["error"].as_i64() {
        return Err(match code {
            14 => "Разреши доступ в браузере и подтверди ещё раз",
            10 | 13 => "Проверь API Key и Shared Secret приложения Last.fm",
            15 => "Время входа истекло. Начни заново",
            29 => "Лимит запросов Last.fm. Попробуй позже",
            _ => "Last.fm отклонил запрос",
        });
    }
    let key = if finish {
        &v["session"]["key"]
    } else {
        &v["token"]
    };
    key.as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256 && s.bytes().all(|c| c.is_ascii_alphanumeric()))
        .map(str::to_owned)
        .ok_or("Last.fm не подтвердил вход")
}

fn request(api: &str, secret: &str, token: Option<&str>) -> Result<String, &'static str> {
    let method = if token.is_some() {
        "auth.getSession"
    } else {
        "auth.getToken"
    };
    let mut params = BTreeMap::from([("api_key", api.to_owned()), ("method", method.to_owned())]);
    if let Some(t) = token {
        params.insert("token", t.into());
    }
    let response = post(params, secret).map_err(|_| "Не удалось связаться с Last.fm")?;
    parse(response, token.is_some())
}

pub(crate) fn controls(page: &gtk::Box) {
    let group = gtk::Expander::new(Some("Подключить Last.fm через браузер"));
    let form = column(6);
    let status = label(
        "Введи данные приложения Last.fm. Сеанс действует до закрытия CloudWave.",
        "subtitle",
    );
    status.set_wrap(true);
    let api = gtk::Entry::builder().placeholder_text("API Key").build();
    let secret = gtk::Entry::builder()
        .placeholder_text("Shared Secret")
        .visibility(false)
        .build();
    for (field, key) in [(&api, "LASTFM_API_KEY"), (&secret, "LASTFM_SECRET")] {
        if let Ok(value) = std::env::var(key) {
            field.set_text(&value);
        }
        form.append(field);
    }
    let submit = gtk::Button::with_label("Войти через Last.fm");
    let clear = gtk::Button::with_label("Сбросить подключение в памяти");
    form.append(&status);
    form.append(&submit);
    form.append(&clear);
    group.set_child(Some(&form));
    page.append(&group);
    let pending = Rc::new(RefCell::new(None::<String>));
    clear.connect_clicked(glib::clone!(
        #[strong]
        pending,
        #[weak]
        submit,
        #[weak]
        api,
        #[weak]
        secret,
        #[weak]
        status,
        move |_| {
            pending.take();
            SESSION.with_borrow_mut(|s| *s = None);
            reset();
            api.set_sensitive(true);
            secret.set_sensitive(true);
            secret.set_text("");
            submit.set_label("Войти через Last.fm");
            submit.set_sensitive(true);
            status.set_label("Сеанс в памяти очищен. Настройки окружения сохранены.");
        }
    ));
    submit.connect_clicked(move |button| {
        let key = api.text().trim().to_owned();
        let shared = secret.text().trim().to_owned();
        if ![&key, &shared]
            .iter()
            .all(|v| v.len() == 32 && v.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            status.set_label("Нужны API Key и Shared Secret по 32 шестнадцатеричных символа");
            return;
        }
        let token = pending.borrow().clone();
        let finish = token.is_some();
        for b in [button, &clear] {
            b.set_sensitive(false);
        }
        api.set_sensitive(false);
        secret.set_sensitive(false);
        status.set_label("Связываемся с Last.fm…");
        let job =
            gio::spawn_blocking(move || (request(&key, &shared, token.as_deref()), key, shared));
        glib::spawn_future_local(glib::clone!(
            #[weak]
            button,
            #[weak]
            api,
            #[weak]
            secret,
            #[weak]
            clear,
            #[weak]
            status,
            #[strong]
            pending,
            async move {
                let result = job.await;
                if button.root().is_none() {
                    return;
                }
                clear.set_sensitive(true);
                button.set_sensitive(true);
                api.set_sensitive(!finish);
                secret.set_sensitive(!finish);
                match result {
                    Ok((Ok(value), key, shared)) if finish => {
                        reset();
                        SESSION.with_borrow_mut(|s| *s = Some([key, shared, value]));
                        pending.take();
                        secret.set_text("");
                        button.set_sensitive(false);
                        status.set_label(
                            "Last.fm подключён до закрытия CloudWave. Включи скробблинг.",
                        );
                    }
                    Ok((Ok(value), key, _)) => {
                        let mut url = Url::parse("https://www.last.fm/api/auth/").unwrap();
                        url.query_pairs_mut()
                            .append_pair("api_key", &key)
                            .append_pair("token", &value);
                        if !browser::open(&url) {
                            status.set_label("Не удалось открыть браузер");
                            return;
                        }
                        pending.replace(Some(value));
                        api.set_sensitive(false);
                        secret.set_sensitive(false);
                        button.set_label("Я разрешил доступ");
                        status.set_label("Подтверди вход на Last.fm и вернись сюда.");
                    }
                    Ok((Err(message), _, _)) => status.set_label(message),
                    Err(_) => status.set_label("Не удалось выполнить вход"),
                }
            }
        ));
    });
}

#[test]
fn login_requires_the_correct_step_and_never_echoes_errors() {
    assert_eq!(
        parse(br#"{"token":"abc"}"#.as_slice(), false),
        Ok("abc".into())
    );
    assert!(parse(br#"{"token":"abc"}"#.as_slice(), true).is_err());
    assert_eq!(
        parse(br#"{"session":{"key":"abc"}}"#.as_slice(), true),
        Ok("abc".into())
    );
    assert!(
        !parse(br#"{"error":14,"message":"secret"}"#.as_slice(), true)
            .unwrap_err()
            .contains("secret")
    );
}
