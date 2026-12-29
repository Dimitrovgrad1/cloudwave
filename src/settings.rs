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
#[cfg(test)]
fn test_config() -> PathBuf {
    struct Config(PathBuf);
    impl Drop for Config {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    thread_local! {
        static CONFIG: Config = Config(std::env::temp_dir().join(glib::uuid_string_random().as_str()));
    }
    CONFIG.with(|config| config.0.clone())
}
pub fn dir() -> PathBuf {
    #[cfg(test)]
    return test_config();
    #[cfg(not(test))]
    glib::user_config_dir().join("cloudwave")
}
pub fn save(path: PathBuf, data: &[u8]) -> bool {
    // Other modules can pass paths outside the test profile (e.g. OBS).
    #[cfg(test)]
    if !path.starts_with(dir()) {
        return true;
    }
    write_private(path, data)
}
pub(crate) fn write_private(path: PathBuf, data: &[u8]) -> bool {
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
#[derive(Serialize, Deserialize)]
struct Backup {
    version: u8,
    settings: Settings,
    theme: String,
    wave: String,
    zoom: i32,
    discord_id: String,
}
impl Backup {
    fn capture(app: &App) -> Option<Self> {
        let w = app.window.upgrade()?;
        Some(Self {
            version: 1,
            settings: app.player.prefs.borrow().clone(),
            theme: design::current(&w).into(),
            wave: ["playable", "bouncy"]
                .into_iter()
                .find(|c| w.has_css_class(c))
                .unwrap_or("classic-wave")
                .into(),
            zoom: app.layout.percent(),
            discord_id: app.player.discord.app_id(),
        })
    }
    fn decode(b: &[u8]) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_slice(b).ok()?;
        value.get("settings")?.get("eq")?;
        let v: Self = serde_json::from_value(value).ok()?;
        (v.version == 1
            && design::valid(&v.theme)
            && matches!(v.wave.as_str(), "classic-wave" | "playable" | "bouncy")
            && (80..=120).contains(&v.zoom)
            && discord::valid(&v.discord_id))
        .then_some(v)
    }
    fn load(path: &std::path::Path, current: &Self) -> Option<Self> {
        use std::io::Read;
        const MAX: u64 = 256 * 1024;
        let meta = fs::metadata(path).ok()?;
        if !meta.is_file() || meta.len() > MAX {
            return None;
        }
        let mut bytes = Vec::new();
        fs::File::open(path)
            .ok()?
            .take(MAX + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX {
            return None;
        }
        if let Some(copy) = Self::decode(&bytes) {
            return Some(copy);
        }
        // Unversioned backups only contained Settings.
        let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        if value.get("version").is_some() || value.get("eq").is_none() {
            return None;
        }
        Some(Self {
            settings: serde_json::from_value(value).ok()?,
            theme: current.theme.clone(),
            wave: current.wave.clone(),
            zoom: current.zoom,
            discord_id: current.discord_id.clone(),
            version: 1,
        })
    }
    fn store(&self, path: PathBuf) -> bool {
        serde_json::to_vec_pretty(self).is_ok_and(|bytes| save(path, &bytes))
    }
    fn summary(&self) -> String {
        let state = |on| if on { "вкл." } else { "выкл." };
        let s = &self.settings;
        format!(
            "Оформление — {}, масштаб {}%. Волна — {}.\nИзменятся звук, горячие клавиши и обновления. Лимит кэша составит {} ГБ. При уменьшении лимита старые загрузки могут удалиться.\nАвтозапуск — {}, Discord — {}, Last.fm — {}, OBS — {}, режим стримера — {}.\n\nТекущие параметры можно вернуть в разделе «Копии и журнал». Вход и медиатека сохранятся.",
            design::title(&self.theme),
            self.zoom,
            match self.wave.as_str() {
                "playable" => "Playable",
                "bouncy" => "Bouncy",
                _ => "Classic",
            },
            s.cache.clamp(1, 100),
            state(s.startup),
            state(s.discord),
            state(s.lastfm),
            state(s.obs),
            state(s.streamer)
        )
    }
    fn restore(self, app: &App) -> bool {
        let Some(w) = app.window.upgrade() else {
            return false;
        };
        if !save(dir().join("theme"), self.theme.as_bytes())
            || !save(dir().join("wave"), self.wave.as_bytes())
            || !app.player.discord.restore(self.discord_id)
            || !app.layout.set(self.zoom)
            || !app.player.configure_checked(|s| *s = self.settings.clean())
        {
            return false;
        }
        design::apply(&w, &self.theme);
        for c in ["playable", "bouncy", "classic-wave"] {
            w.remove_css_class(c)
        }
        w.add_css_class(&self.wave);
        true
    }
}
fn backup_actions(page: &gtk::Box, app: &Rc<App>, dialog: &gtk::Window) {
    let a = app.clone();
    action(
        page,
        "Создать локальную копию настроек",
        move |b| {
            let ok =
                Backup::capture(&a).is_some_and(|v| v.store(dir().join("settings.backup.json")));
            b.set_label(if ok {
                "Локальная копия сохранена"
            } else {
                "Ошибка записи"
            });
        },
    );
    let d = dialog.downgrade();
    let a = app.clone();
    action(
        page,
        "Экспортировать настройки в файл…",
        move |b| {
            let Some(d) = d.upgrade() else { return };
            let Some(copy) = Backup::capture(&a) else {
                return;
            };
            let b = b.clone();
            glib::spawn_future_local(async move {
                let chooser = gtk::FileDialog::builder()
                    .initial_name("CloudWave-settings.json")
                    .build();
                let Ok(file) = chooser.save_future(Some(&d)).await else {
                    return;
                };
                let ok = file.path().is_some_and(|path| copy.store(path));
                b.set_label(if ok {
                    "Файл сохранён"
                } else {
                    "Не удалось записать файл"
                });
            });
        },
    );
    for (title, source) in [
        (
            "Восстановить локальную копию…",
            Some("settings.backup.json"),
        ),
        ("Импортировать настройки из файла…", None),
        (
            "Вернуть предыдущие настройки…",
            Some("settings.before-restore.json"),
        ),
    ] {
        if source == Some("settings.before-restore.json")
            && !dir().join("settings.before-restore.json").is_file()
        {
            continue;
        }
        let d = dialog.downgrade();
        let a = app.clone();
        action(page, title, move |b| {
            let Some(d) = d.upgrade() else { return };
            let a = a.clone();
            let b = b.clone();
            glib::spawn_future_local(async move {
                let path = if let Some(name) = source {
                    dir().join(name)
                } else {
                    let Ok(file) = gtk::FileDialog::new().open_future(Some(&d)).await else {
                        return;
                    };
                    let Some(path) = file.path() else {
                        b.set_label("Выбери локальный файл");
                        return;
                    };
                    path
                };
                let Some(previous) = Backup::capture(&a) else {
                    return;
                };
                let Some(next) = Backup::load(&path, &previous) else {
                    b.set_label("Копия недоступна или несовместима");
                    return;
                };
                let confirmation = gtk::AlertDialog::builder()
                    .message("Применить настройки из копии?")
                    .detail(next.summary())
                    .buttons(["Отмена", "Применить"])
                    .cancel_button(0)
                    .default_button(0)
                    .build();
                if confirmation.choose_future(Some(&d)).await != Ok(1) {
                    return;
                }
                if !previous.store(dir().join("settings.before-restore.json")) {
                    b.set_label("Не удалось создать точку возврата");
                } else if next.restore(&a) {
                    d.close();
                } else {
                    b.set_label(if previous.restore(&a) {
                        "Восстановление отменено"
                    } else {
                        "Ошибка восстановления. Проверь права записи"
                    });
                }
            });
        });
    }
}
#[test]
fn backup_validates_version_and_appearance() {
    let backup = Backup {
        version: 1,
        settings: Settings::default(),
        theme: "sc-dark".into(),
        wave: "playable".into(),
        zoom: 115,
        discord_id: "1586492884167688345".into(),
    };
    let mut json = serde_json::to_value(backup).unwrap();
    let decode = |v: &serde_json::Value| Backup::decode(&serde_json::to_vec(v).unwrap());
    let folder = std::env::temp_dir().join(glib::uuid_string_random().as_str());
    let path = folder.join("settings.backup.json");
    assert!(write_private(
        path.clone(),
        &serde_json::to_vec(&json).unwrap()
    ));
    let restored = Backup::decode(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        (
            restored.theme.as_str(),
            restored.zoom,
            restored.wave.as_str()
        ),
        ("sc-dark", 115, "playable")
    );
    let exported = dir().join("portable.json");
    assert!(restored.store(exported.clone()));
    assert_eq!(Backup::load(&exported, &restored).unwrap().zoom, 115);
    fs::write(&exported, br#"{"eq":[1,2,3,4,5,6,7,8,9,0]}"#).unwrap();
    let legacy = Backup::load(&exported, &restored).unwrap();
    assert_eq!(legacy.theme, restored.theme);
    assert_eq!(legacy.settings.eq[8], 9);
    fs::write(&exported, br#"{"version":3,"eq":[1,2,3,4,5,6,7,8,9,0]}"#).unwrap();
    assert!(Backup::load(&exported, &restored).is_none());
    fs::write(&exported, vec![b' '; 262145]).unwrap();
    assert!(Backup::load(&exported, &restored).is_none());
    fs::remove_dir_all(folder).unwrap();
    let mut partial = json.clone();
    partial["settings"] = serde_json::json!({});
    assert!(decode(&partial).is_none());
    json["version"] = 2.into();
    assert!(decode(&json).is_none());
    json["version"] = 1.into();
    json["theme"] = "unknown".into();
    assert!(decode(&json).is_none());
}
impl Player {
    pub fn configure(&self, f: impl FnOnce(&mut Settings)) {
        self.configure_checked(f);
    }
    fn configure_checked(&self, f: impl FnOnce(&mut Settings)) -> bool {
        let mut s = self.prefs.borrow_mut();
        let old = s.clone();
        f(&mut s);
        if old.eq != s.eq
            || old.effect != s.effect
            || old.speed != s.speed
            || old.target != s.target
            || old.lufs != s.lufs
            || old.mono != s.mono
            || old.device != s.device
            || old.gapless != s.gapless
        {
            if let Some(m) = self.audio()
                && let Err(error) = effects::apply(&m, &s, self.visual.get())
            {
                let restored = effects::apply(&m, &old, self.visual.get()).is_ok();
                *s = old;
                self.status.set_label(if restored {
                    error
                } else {
                    "Ошибка звука. Проверь устройство и фильтры"
                });
                return false;
            }
        }
        let startup_changed = old.startup != s.startup;
        if startup_changed && !system::startup(s.startup) {
            if let Some(m) = self.audio() {
                let _ = effects::apply(&m, &old, self.visual.get());
            }
            *s = old;
            self.status.set_label("Ошибка автозапуска");
            return false;
        }
        if !save(
            dir().join("settings.json"),
            &serde_json::to_vec_pretty(&*s).unwrap(),
        ) {
            if startup_changed {
                system::startup(old.startup);
            }
            self.status.set_label("Не удалось сохранить настройки");
            if let Some(m) = self.audio() {
                if let Err(e) = effects::apply(&m, &old, self.visual.get()) {
                    self.status.set_label(e);
                }
            }
            *s = old;
            return false;
        }
        if old.lastfm != s.lastfm || old.streamer != s.streamer {
            stats::reset_lastfm();
        }
        if old.resume && !s.resume && !cfg!(test) {
            let _ = fs::remove_file(self.profile.borrow().join("queue.json"));
        }
        if old.cache != s.cache {
            offline::enforce(self.profile.borrow().clone(), s.cache)
        }
        true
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
    search.set_tooltip_text(Some(
        "Ctrl+F — поиск, Enter — перейти к результату, Esc — очистить",
    ));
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
            w.connect_active_notify(move |w| {
                let old = p.prefs.borrow().$v;
                if old != w.is_active() && !p.configure_checked(|s| s.$v = w.is_active()) {
                    let value = p.prefs.borrow().$v;
                    w.set_active(value);
                }
            });
            line(&pages[$i], $name, &w);
            w
        }};
    }
    macro_rules! num {
        ($i:expr,$name:expr,$v:ident,$a:expr,$b:expr,$step:expr) => {{
            let w = gtk::SpinButton::with_range($a, $b, $step);
            w.set_value(s.$v as f64);
            let p = p.clone();
            w.connect_value_changed(move |w| {
                let old = p.prefs.borrow().$v as f64;
                if old != w.value() && !p.configure_checked(|s| s.$v = w.value() as _) {
                    let value = p.prefs.borrow().$v as f64;
                    w.set_value(value);
                }
            });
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
    fx.connect_selected_notify(move |w| {
        let old = pp.prefs.borrow().effect;
        if old != w.selected() && !pp.configure_checked(|s| s.effect = w.selected()) {
            let value = pp.prefs.borrow().effect;
            w.set_selected(value);
        }
    });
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
    flag!(1, "Восстанавливать очередь и позицию при запуске", resume);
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
    let usage = label("Читаем кэш…", "subtitle");
    offline::usage(p.profile.borrow().clone(), &usage);
    pages[3].append(&usage);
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
    let lastfm = label(&stats::lastfm_status(&s), "subtitle");
    lastfm.set_wrap(true);
    pages[5].append(&lastfm);
    stats::lastfm_controls(&pages[5]);
    let status = lastfm.downgrade();
    let lastfm_player = p.clone();
    glib::timeout_add_seconds_local(2, move || {
        let Some(label) = status.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let text = stats::lastfm_status(&lastfm_player.prefs.borrow());
        if label.text() != text.as_str() {
            label.set_label(&text)
        }
        glib::ControlFlow::Continue
    });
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
    backup_actions(&pages[8], app, dialog);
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
    search.connect_activate(glib::clone!(
        #[weak]
        body,
        move |entry| {
            if !entry.text().trim().is_empty() {
                body.child_focus(gtk::DirectionType::TabForward);
            }
        }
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
    let file = dir().join("settings.json");
    assert!(save(file.clone(), &serde_json::to_vec(&s).unwrap()));
    let copy = Settings::read();
    assert!(!save(file.join("blocked"), b"invalid"));
    assert_eq!(Settings::read().eq, s.eq);
    assert_eq!(copy.eq, s.eq);
    assert_eq!(copy.cache, 20);
    assert_eq!(copy.fade, 12);
    assert_eq!(copy.rate(), 2.);
    assert!(copy.discord && copy.paused);
    let legacy: Settings = serde_json::from_str("{}").unwrap();
    assert!(!legacy.paused && legacy.discord);
}
