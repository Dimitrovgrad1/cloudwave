use super::*;
use serde::{Deserialize, Serialize};
use std::fs;
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub eq: [i8; 10],
    pub custom: [i8; 10],
    pub effect: u32,
    pub lufs: bool,
    pub target: i32,
    pub mono: bool,
    pub speed: f64,
    pub fade: u32,
    pub gapless: bool,
    pub resume: bool,
    pub radio: bool,
    pub device: String,
    pub cache: u32,
    pub discord: bool,
    pub paused: bool,
    pub streamer: bool,
    pub obs: bool,
    pub lastfm: bool,
    pub tray: bool,
    pub notify: bool,
    pub hud: bool,
    pub startup: bool,
    pub keys: [String; 3],
    pub global: bool,
    pub lyrics: bool,
    pub update_mode: updater::Mode,
    pub beta: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            eq: [0; 10],
            custom: [0; 10],
            effect: 0,
            lufs: false,
            target: -14,
            mono: false,
            speed: 1.,
            fade: 0,
            gapless: true,
            resume: false,
            radio: false,
            device: "auto".into(),
            cache: 5,
            discord: true,
            paused: false,
            streamer: false,
            obs: false,
            lastfm: false,
            tray: false,
            notify: false,
            hud: false,
            startup: false,
            keys: ["Ctrl+Alt+Space", "Ctrl+Alt+Left", "Ctrl+Alt+Right"].map(String::from),
            global: false,
            lyrics: true,
            update_mode: updater::Mode::Notify,
            beta: false,
        }
    }
}
pub fn dir() -> PathBuf {
    glib::user_config_dir().join("cloudwave")
}
pub fn save(path: PathBuf, data: &[u8]) -> bool {
    if cfg!(test) {
        return true;
    }
    fs::create_dir_all(path.parent().unwrap()).is_ok()
        && gio::File::for_path(path)
            .replace_contents(
                data,
                None,
                false,
                gio::FileCreateFlags::PRIVATE | gio::FileCreateFlags::REPLACE_DESTINATION,
                gio::Cancellable::NONE,
            )
            .is_ok()
}
impl Settings {
    pub fn read() -> Self {
        if cfg!(test) {
            return Self::default();
        }
        if let Some(s) = fs::read(dir().join("settings.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Self>(&b).ok())
        {
            return s.clean();
        }
        let mut s = Self::default();
        if let Some(old) = fs::read(dir().join("equalizer.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<[i8; 8]>(&b).ok())
        {
            s.eq[1..9].copy_from_slice(&old);
            s.custom = s.eq
        }
        s.clean()
    }
    fn clean(mut self) -> Self {
        self.eq = self.eq.map(|v| v.clamp(-10, 10));
        self.custom = self.custom.map(|v| v.clamp(-10, 10));
        self.speed = self.speed.clamp(0.5, 2.);
        self.effect = self.effect.min(4);
        self.fade = self.fade.min(12);
        self.target = self.target.clamp(-24, -9);
        self.cache = self.cache.clamp(1, 100);
        self
    }
    pub fn effect_rate(&self) -> f64 {
        match self.effect {
            1 => 0.82,
            2 => 1.23,
            _ => 1.,
        }
    }
    pub fn rate(&self) -> f64 {
        (self.speed * self.effect_rate()).clamp(0.5, 2.)
    }
}
impl Player {
    pub fn configure(&self, f: impl FnOnce(&mut Settings)) {
        let mut s = self.prefs.borrow_mut();
        let old = s.clone();
        f(&mut s);
        if !save(
            dir().join("settings.json"),
            &serde_json::to_vec_pretty(&*s).unwrap(),
        ) {
            self.status.set_label("Не удалось сохранить настройки")
        }
        if old.cache != s.cache {
            offline::enforce(self.profile.borrow().clone(), s.cache)
        }
        if old.startup != s.startup && !system::startup(s.startup) {
            self.status.set_label("Ошибка автозапуска")
        }
        if old.eq != s.eq
            || old.effect != s.effect
            || old.speed != s.speed
            || old.target != s.target
            || old.lufs != s.lufs
            || old.mono != s.mono
            || old.device != s.device
            || old.gapless != s.gapless
        {
            if let Some(m) = self.audio() {
                effects::apply(&m, &s, self.visual.get())
            }
        }
    }
}
fn action(body: &gtk::Box, name: &str, f: impl Fn(&gtk::Button) + 'static) {
    let b = gtk::Button::with_label(name);
    b.connect_clicked(f);
    body.append(&b);
}
fn line(body: &gtk::Box, name: &str, w: &impl IsA<gtk::Widget>) {
    let r = row(10);
    r.add_css_class("pref-row");
    w.set_valign(gtk::Align::Center);
    let l = label(name, "track-title");
    l.set_hexpand(true);
    l.set_mnemonic_widget(Some(w));
    r.append(&l);
    r.append(w);
    body.append(&r)
}
fn matches(w: &gtk::Widget, q: &str) -> bool {
    if w.downcast_ref::<gtk::Expander>().is_some_and(|e| {
        e.label()
            .is_some_and(|name| name.to_lowercase().contains(q))
    }) {
        return true;
    }
    if w.downcast_ref::<gtk::Label>()
        .is_some_and(|l| l.text().to_lowercase().replace('ё', "е").contains(q))
        || w.tooltip_text()
            .is_some_and(|t| t.to_lowercase().contains(q))
    {
        return true;
    }
    let mut c = w.first_child();
    while let Some(x) = c {
        if matches(&x, q) {
            return true;
        }
        c = x.next_sibling()
    }
    false
}
pub fn build(app: &Rc<App>, dialog: &gtk::Window, appearance: gtk::Box, category: u32) {
    dialog.add_css_class("preferences");
    let root = column(12);
    root.set_margin_top(16);
    root.set_margin_bottom(16);
    root.set_margin_start(18);
    root.set_margin_end(18);
    let top = row(8);
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Поиск по настройкам")
        .hexpand(true)
        .build();
    top.append(&search);
    search.set_tooltip_text(Some("Ctrl+F — найти настройку, Esc — очистить поиск"));
    let names = [
        "Внешний вид",
        "Аудио",
        "Аккаунт SoundCloud",
        "Медиатека",
        "Горячие клавиши",
        "Интеграции",
        "Система",
        "Обновления",
        "Копии и журнал",
    ];
    let nav = gtk::DropDown::from_strings(&names);
    top.prepend(&nav);
    nav.set_visible(false);
    root.append(&top);
    let panes = row(16);
    let menu = gtk::ListBox::new();
    menu.add_css_class("navigation-sidebar");
    menu.set_selection_mode(gtk::SelectionMode::Single);
    for (name, icon) in names.iter().zip([
        "preferences-desktop-theme-symbolic",
        "audio-volume-high-symbolic",
        "avatar-default-symbolic",
        "folder-music-symbolic",
        "input-keyboard-symbolic",
        "network-workgroup-symbolic",
        "preferences-system-symbolic",
        "software-update-available-symbolic",
        "document-save-symbolic",
    ]) {
        let item = row(10);
        item.append(&gtk::Image::from_icon_name(icon));
        let caption = label(name, "pref-name");
        caption.set_wrap(false);
        item.append(&caption);
        menu.append(&item);
    }
    let side = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&menu)
        .build();
    panes.append(&side);
    dialog.connect_realize(glib::clone!(
        #[weak]
        side,
        #[weak]
        nav,
        move |window| {
            if let Some(surface) = window.surface() {
                surface.connect_layout(glib::clone!(
                    #[weak]
                    side,
                    #[weak]
                    nav,
                    move |_, width, _| {
                        let wide = width >= 800;
                        if side.is_visible() != wide {
                            side.set_visible(wide);
                            nav.set_visible(!wide);
                        }
                    }
                ));
            }
        }
    ));
    let body = column(14);
    let empty = label("Ничего не найдено. Попробуй другое название.", "subtitle");
    empty.set_visible(false);
    body.append(&empty);
    body.set_margin_top(12);
    body.set_margin_bottom(26);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .overlay_scrolling(false)
        .hexpand(true)
        .min_content_height(260)
        .propagate_natural_height(false)
        .vexpand(true)
        .child(&body)
        .build();
    let site = gtk::Button::with_label("SoundCloud · Оригинал");
    site.connect_clicked(glib::clone!(
        #[weak]
        app,
        #[weak]
        dialog,
        move |_| {
            dialog.close();
            original::open(&app);
        }
    ));
    let note = gtk::Label::new(Some(
        "Сайт в окне приложения. Вход и воспроизведение отдельно от плеера CloudWave.",
    ));
    note.set_xalign(0.);
    note.set_wrap(true);
    note.add_css_class("subtitle");
    let site_panel = column(6);
    site_panel.append(&site);
    site_panel.append(&note);
    appearance.append(&site_panel);
    let pages: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let b = if i == 0 { appearance.clone() } else { page() };
            b.add_css_class("preferences-section");
            b.set_spacing(10);
            b.prepend(&label(name, "section-title"));
            body.append(&b);
            b.set_visible(i == 0);
            b
        })
        .collect();
    let p = &app.player;
    let s = p.prefs.borrow().clone();
    macro_rules! flag {
        ($i:expr,$name:expr,$v:ident) => {{
            let w = gtk::Switch::builder()
                .active(s.$v)
                .valign(gtk::Align::Center)
                .build();
            let p = p.clone();
            w.connect_active_notify(move |w| p.configure(|s| s.$v = w.is_active()));
            line(&pages[$i], $name, &w);
            w
        }};
    }
    macro_rules! num {
        ($i:expr,$name:expr,$v:ident,$a:expr,$b:expr,$step:expr) => {{
            let w = gtk::SpinButton::with_range($a, $b, $step);
            w.set_value(s.$v as f64);
            let p = p.clone();
            w.connect_value_changed(move |w| p.configure(|s| s.$v = w.value() as _));
            line(&pages[$i], $name, &w);
            w
        }};
    }
    let output = app.output_picker();
    output.set_label(if s.device == "auto" {
        "Системный выход"
    } else {
        "Выбрать устройство"
    });
    output.set_tooltip_text(Some("Audio Output · динамики и наушники"));
    line(&pages[1], "Устройство вывода звука", &output);
    line(&pages[1], "Эквалайзер · 10 полос", &effects::equalizer(p));
    let fx = gtk::DropDown::from_strings(&[
        "Без эффектов",
        "Slowed + Reverb",
        "Nightcore",
        "8D",
        "Bass Boost",
    ]);
    fx.set_selected(s.effect);
    fx.set_tooltip_text(Some("DSP Slowed Reverb Nightcore 8D Bass Boost"));
    let pp = p.clone();
    fx.connect_selected_notify(move |w| pp.configure(|s| s.effect = w.selected()));
    line(&pages[1], "Звуковые эффекты · DSP", &fx);
    num!(1, "Скорость ×", speed, 0.5, 2., 0.05);
    flag!(1, "Нормализация громкости · LUFS", lufs);
    num!(1, "Целевая громкость · LUFS", target, -24., -9., 1.);
    flag!(1, "Моно вместо стерео", mono);
    let fade = num!(1, "Crossfade · секунд", fade, 0., 12., 1.);
    let gapless = flag!(1, "Без пауз между треками · Gapless", gapless);
    gapless.set_tooltip_text(Some("Доступно при Crossfade 0 секунд"));
    gapless.set_sensitive(fade.value_as_int() == 0);
    fade.connect_value_changed(move |spin| gapless.set_sensitive(spin.value_as_int() == 0));
    flag!(1, "Продолжать с последней позиции", resume);
    flag!(1, "Автоволна после очереди", radio);
    let account = column(12);
    app.account_controls(&account, dialog);
    pages[2].append(&account);
    let d = dialog.downgrade();
    let a = app.clone();
    action(
        &pages[3],
        "Перенести плейлист · ВК, Spotify, Яндекс Музыка, SoundCloud",
        move |_| {
            if let Some(d) = d.upgrade() {
                d.close();
            }
            a.import_vk();
        },
    );
    num!(3, "Офлайн-кэш · ГБ", cache, 1., 100., 1.);
    let d = dialog.downgrade();
    let a = app.clone();
    action(
        &pages[3],
        "Добавить папку с музыкой",
        move |_| {
            if let Some(d) = d.upgrade() {
                d.close()
            }
            a.folder()
        },
    );
    let d = dialog.downgrade();
    let a = app.clone();
    action(
        &pages[3],
        "Импорт аудиофайлов",
        move |_| {
            if let Some(d) = d.upgrade() {
                d.close()
            }
            a.pick_local()
        },
    );
    let d = dialog.downgrade();
    let a = app.clone();
    action(&pages[3], "Офлайн-треки", move |_| {
        if let Some(d) = d.upgrade() {
            d.close()
        }
        a.offline_list()
    });
    let d = dialog.downgrade();
    let a = app.clone();
    action(&pages[3], "Мой Wrapped", move |_| {
        if let Some(d) = d.upgrade() {
            d.close()
        }
        stats::show(&a)
    });
    flag!(4, "Глобальные комбинации", global);
    for (i, key) in s.keys.iter().enumerate() {
        let e = gtk::Entry::builder().text(key).build();
        let pp = p.clone();
        e.connect_changed(move |e| {
            let v = e.text().to_string();
            if v.parse::<global_hotkey::hotkey::HotKey>().is_ok() {
                e.remove_css_class("error");
                pp.configure(|s| s.keys[i] = v)
            } else {
                e.add_css_class("error")
            }
        });
        line(&pages[4], ["Пауза", "Назад", "Вперёд"][i], &e)
    }
    pages[4].append(&label(
        "Ctrl+K · поиск     ← / → · ±10 с     Ctrl+↑ / ↓ · громкость",
        "subtitle",
    ));
    flag!(5, "Discord Rich Presence", discord);
    flag!(5, "Показывать в Discord на паузе", paused);
    let discord_panel = column(10);
    discord::settings(&discord_panel, p);
    pages[5].append(&discord_panel);
    flag!(5, "Скробблинг Last.fm", lastfm);
    pages[5].append(&label(
        "Для Last.fm нужны LASTFM_API_KEY, LASTFM_SECRET и LASTFM_SESSION.",
        "subtitle",
    ));
    flag!(5, "Тексты LRCLIB", lyrics);
    flag!(5, "Streamer Mode · скрыть личные данные", streamer);
    flag!(5, "OBS · текстовый источник", obs);
    let obs_path = label(
        &dir().join("now-playing.txt").display().to_string(),
        "subtitle",
    );
    obs_path.set_selectable(true);
    obs_path.set_wrap_mode(pango::WrapMode::WordChar);
    obs_path.set_tooltip_text(Some("Путь к файлу OBS"));
    pages[5].append(&obs_path);
    flag!(6, "Автозапуск", startup);
    flag!(6, "Закрывать в трей", tray);
    flag!(6, "Системные уведомления", notify);
    flag!(6, "Track HUD · 3 секунды", hud);
    let network_panel = column(10);
    network::panel(&network_panel);
    pages[6].append(&network_panel);
    let updates = column(12);
    updater::settings(app, &updates);
    pages[7].append(&updates);
    let backup = dir().join("settings.backup.json");
    let file = backup.clone();
    let pp = p.clone();
    action(
        &pages[8],
        "Создать резервную копию настроек",
        move |b| {
            b.set_label(
                if save(
                    file.clone(),
                    &serde_json::to_vec(&*pp.prefs.borrow()).unwrap(),
                ) {
                    "Копия сохранена"
                } else {
                    "Ошибка записи"
                },
            )
        },
    );
    let pp = p.clone();
    let d = dialog.downgrade();
    action(
        &pages[8],
        "Восстановить настройки",
        move |b| {
            if let Some(v) = fs::read(&backup)
                .ok()
                .and_then(|v| serde_json::from_slice::<Settings>(&v).ok())
            {
                pp.configure(|s| *s = v.clean());
                if let Some(d) = d.upgrade() {
                    d.close()
                }
            } else {
                b.set_label("Нет читаемой копии")
            }
        },
    );
    let log = gtk::Expander::builder().label("Журнал событий").build();
    let events = label(
        &fs::read_to_string(dir().join("events.log")).unwrap_or_else(|_| "Журнал пуст".into()),
        "subtitle",
    );
    events.set_selectable(true);
    events.set_wrap_mode(pango::WrapMode::WordChar);
    log.set_child(Some(&events));
    pages[8].append(&log);
    let a = app.clone();
    let d = dialog.downgrade();
    action(
        &pages[8],
        "Сбросить настройки…",
        move |_| {
            let Some(d) = d.upgrade() else { return };
            let confirmation = gtk::AlertDialog::builder()
            .message("Сбросить настройки CloudWave?")
            .detail("Оформление, звук и интеграции вернутся к исходным значениям. Аккаунт, плейлисты и история сохранятся.")
            .buttons(["Отмена", "Сбросить"]).cancel_button(0).default_button(0).build();
            let a = a.clone();
            glib::spawn_future_local(async move {
                if confirmation.choose_future(Some(&d)).await != Ok(1) {
                    return;
                }
                a.player.configure(|v| *v = Settings::default());
                a.player.discord.reset();
                save(dir().join("proxy"), b"");
                a.layout.set(100);
                a.player.volume.set_value(75.);
                if let Some(w) = a.window.upgrade() {
                    design::apply(&w, "modern");
                    w.remove_css_class("playable");
                    w.remove_css_class("bouncy");
                    save(dir().join("theme"), b"modern");
                    save(dir().join("wave"), b"classic-wave");
                }
                d.close();
            });
        },
    );
    let adj = scroll.vadjustment();
    let filter = Rc::new(move |index: u32, text: &str| {
        adj.set_value(0.);
        let q = text.trim().to_lowercase().replace('ё', "е");
        let mut any = false;
        for (i, section) in pages.iter().enumerate() {
            let all = q.is_empty()
                || names[i].to_lowercase().contains(&q)
                || i == 8 && matches!(q.as_str(), "бэкап" | "бекап" | "логи" | "backup")
                || i == 0 && matches!(q.as_str(), "тема" | "темы" | "дизайн");
            let mut found = false;
            let mut child = section.first_child().and_then(|title| title.next_sibling());
            while let Some(w) = child {
                let hit = all || matches(&w, &q);
                w.set_visible(hit);
                found |= hit;
                child = w.next_sibling();
            }
            section.set_visible(if q.is_empty() {
                i == index as usize
            } else {
                found
            });
            any |= found;
        }
        empty.set_visible(!any);
    });
    let update = filter.clone();
    search.connect_changed(glib::clone!(
        #[weak]
        nav,
        move |e| update(nav.selected(), &e.text())
    ));
    menu.connect_row_selected(glib::clone!(
        #[weak]
        nav,
        #[weak]
        search,
        move |_, r| {
            if let Some(r) = r {
                nav.set_selected(r.index() as u32);
                search.set_text("");
            }
        }
    ));
    menu.connect_row_activated(glib::clone!(
        #[weak]
        search,
        move |_, _| search.set_text("")
    ));
    nav.connect_selected_notify(glib::clone!(
        #[weak]
        menu,
        #[weak]
        search,
        move |n| {
            search.set_text("");
            menu.select_row(menu.row_at_index(n.selected() as i32).as_ref());
            filter(n.selected(), "");
        }
    ));
    menu.select_row(menu.row_at_index(category as i32).as_ref());
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        search,
        #[weak]
        dialog,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, mods| {
            if key == gdk::Key::Escape {
                if search.text().is_empty() {
                    dialog.close();
                } else {
                    search.set_text("");
                }
            } else if key == gdk::Key::f && mods.contains(gdk::ModifierType::CONTROL_MASK) {
                search.grab_focus();
                search.select_region(0, -1);
            } else {
                return glib::Propagation::Proceed;
            }
            glib::Propagation::Stop
        }
    ));
    dialog.add_controller(keys);
    panes.append(&scroll);
    root.append(&panes);
    dialog.set_child(Some(&root));
}

#[test]
fn settings_round_trip_and_range_guards() {
    let s = Settings {
        speed: 1.75,
        fade: 35,
        effect: 2,
        cache: 20,
        eq: [7; 10],
        paused: true,
        ..Default::default()
    };
    let bytes = serde_json::to_vec(&s).unwrap();
    let copy = serde_json::from_slice::<Settings>(&bytes).unwrap().clean();
    assert_eq!(copy.eq, s.eq);
    assert_eq!(copy.cache, 20);
    assert_eq!(copy.fade, 12);
    assert_eq!(copy.rate(), 2.);
    assert!(copy.discord && copy.paused);
    let legacy: Settings = serde_json::from_str("{}").unwrap();
    assert!(!legacy.paused && legacy.discord);
}
