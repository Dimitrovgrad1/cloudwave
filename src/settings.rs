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
    let l = label(name, "track-title");
    l.set_hexpand(true);
    r.append(&l);
    r.append(w);
    body.append(&r)
}
fn matches(w: &gtk::Widget, q: &str) -> bool {
    if w.downcast_ref::<gtk::Label>()
        .is_some_and(|l| l.text().to_lowercase().contains(q))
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
    let root = column(10);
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
    let names = [
        "Внешний вид",
        "Аудио",
        "Аккаунт SoundCloud",
        "Медиатека / Кэш / Импорт",
        "Горячие клавиши",
        "Интеграции",
        "Система",
        "Обновления",
        "Бэкап / Логи",
    ];
    let nav = gtk::DropDown::from_strings(&names);
    top.prepend(&nav);
    root.append(&top);
    let body = column(14);
    body.set_margin_top(12);
    body.set_margin_bottom(26);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .overlay_scrolling(false)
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
    appearance.prepend(&note);
    appearance.prepend(&site);
    let pages: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let b = if i == 0 { appearance.clone() } else { page() };
            b.add_css_class("preferences-section");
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
            line(&pages[$i], $name, &w)
        }};
    }
    macro_rules! num {
        ($i:expr,$name:expr,$v:ident,$a:expr,$b:expr,$step:expr) => {{
            let w = gtk::SpinButton::with_range($a, $b, $step);
            w.set_value(s.$v as f64);
            let p = p.clone();
            w.connect_value_changed(move |w| p.configure(|s| s.$v = w.value() as _));
            line(&pages[$i], $name, &w)
        }};
    }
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
    line(&pages[1], "DSP", &fx);
    num!(1, "Скорость ×", speed, 0.5, 2., 0.05);
    flag!(1, "Нормализация громкости · LUFS", lufs);
    num!(1, "Цель LUFS", target, -24., -9., 1.);
    flag!(1, "Моно вместо стерео", mono);
    num!(1, "Crossfade · секунд", fade, 0., 12., 1.);
    flag!(1, "Gapless при нулевом Crossfade", gapless);
    flag!(1, "Продолжать с последней позиции", resume);
    flag!(1, "Автоволна после очереди", radio);
    app.account_controls(&pages[2], dialog);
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
    flag!(5, "Показывать на паузе", paused);
    discord::settings(&pages[5], p);
    flag!(5, "Last.fm Scrobbling", lastfm);
    pages[5].append(&label(
        "Переменные окружения LASTFM_API_KEY, LASTFM_SECRET, LASTFM_SESSION",
        "subtitle",
    ));
    flag!(5, "Тексты LRCLIB", lyrics);
    flag!(5, "Streamer Mode · скрыть личные данные", streamer);
    flag!(5, "OBS · текстовый источник", obs);
    pages[5].append(&label(
        &dir().join("now-playing.txt").display().to_string(),
        "subtitle",
    ));
    flag!(6, "Автозапуск", startup);
    flag!(6, "Закрывать в трей", tray);
    flag!(6, "Системные уведомления", notify);
    flag!(6, "Track HUD · 3 секунды", hud);
    network::panel(&pages[6]);
    updater::settings(app, &pages[7]);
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
    pages[8].append(&label(
        &fs::read_to_string(dir().join("events.log")).unwrap_or_else(|_| "Журнал пуст".into()),
        "subtitle",
    ));
    let a = app.clone();
    let d = dialog.downgrade();
    action(&top, "Сбросить", move |_| {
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
        if let Some(d) = d.upgrade() {
            d.close()
        }
    });
    let reset_scroll = scroll.vadjustment();
    let n = nav.downgrade();
    let groups = pages.clone();
    search.connect_search_changed(move |e| {
        reset_scroll.set_value(0.);
        let q = e.text().trim().to_lowercase();
        if let Some(n) = n.upgrade() {
            n.set_sensitive(q.is_empty());
            for (i, g) in groups.iter().enumerate() {
                g.set_visible(if q.is_empty() {
                    i == n.selected() as usize
                } else {
                    matches(g.upcast_ref(), &q)
                })
            }
        }
    });
    let adj = scroll.vadjustment();
    nav.connect_selected_notify(move |n| {
        for (i, g) in pages.iter().enumerate() {
            g.set_visible(i == n.selected() as usize)
        }
        adj.set_value(0.)
    });
    nav.set_selected(category);
    root.append(&scroll);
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
