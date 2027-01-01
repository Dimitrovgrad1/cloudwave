//! GitHub Releases updater. Only GTK work and the final hand-off run on the main thread.
use super::*;
use reqwest::blocking::{Client, Response};
use reqwest::header::{ACCEPT, LOCATION};
use ring::digest::{Context, SHA256};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

const REPOSITORY: Option<&str> = option_env!("CLOUDWAVE_REPOSITORY");
const VERSION: &str = env!("CARGO_PKG_VERSION");
const BAD: &str = "Некорректный манифест обновления.";
const NET: &str = "Не удалось связаться с GitHub. Проверь подключение.";
const IO: &str = "Не удалось записать обновление. Проверь свободное место и права на папку.";
const MAX_BYTES: u64 = 512 * 1024 * 1024;
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Auto,
    #[default]
    Notify,
    Manual,
}

#[derive(Default)]
pub struct State {
    status: RefCell<String>,
    busy: Cell<bool>,
    candidate: RefCell<Option<Update>>,
    progress: RefCell<Option<Arc<Progress>>>,
}

#[derive(Default)]
struct Progress {
    done: AtomicU64,
    total: AtomicU64,
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    channel: String,
    changelog: String,
    #[cfg(target_os = "windows")]
    windows: Asset,
    #[cfg(target_os = "linux")]
    linux: Asset,
}
#[derive(Deserialize)]
struct Asset {
    url: String,
    sha256: String,
}
#[derive(Clone)]
struct Update {
    version: Version,
    notes: String,
    uri: String,
    sha256: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Link>,
}
#[derive(Deserialize)]
struct Link {
    id: u64,
    name: String,
}
impl Release {
    fn uri(&self, repo: &str, name: &str) -> Result<String> {
        let id = self
            .assets
            .iter()
            .find(|a| a.name == name)
            .ok_or("В релизе нет нужного файла.")?
            .id;
        Ok(format!(
            "https://api.github.com/repos/{repo}/releases/assets/{id}"
        ))
    }
}
fn valid_repo(s: &str) -> bool {
    let valid = |part: &str| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    s.split_once('/').is_some_and(|(a, b)| valid(a) && valid(b))
}
fn repository() -> Result<&'static str> {
    static REPO: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    REPO.get_or_init(|| {
        REPOSITORY
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                std::env::var("CLOUDWAVE_REPOSITORY")
                    .ok()
                    .filter(|v| !v.is_empty())
            })
            .or_else(|| Some("Dimitrovgrad1/cloudwave".to_string()))
    })
    .as_deref()
    .filter(|v| valid_repo(v))
    .ok_or("Для этой сборки не задан репозиторий GitHub.")
}
fn client() -> Result<Client> {
    Client::builder()
        .user_agent(concat!("CloudWave/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::none())
        .https_only(true)
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|_| NET)
}
fn token() -> Option<String> {
    std::env::var("CLOUDWAVE_GITHUB_TOKEN")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

fn allowed(url: &Url, repo: &str) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && match url.host_str() {
            Some("github.com") => url.path().starts_with(&format!("/{repo}/releases/")),
            Some("api.github.com") => url.path().starts_with(&format!("/repos/{repo}/releases")),
            Some(
                "release-assets.githubusercontent.com"
                | "objects.githubusercontent.com"
                | "github-releases.githubusercontent.com",
            ) => true,
            _ => false,
        }
}
fn get(c: &Client, repo: &str, uri: &str, json: bool) -> Result<Response> {
    let mut url = Url::parse(uri).map_err(|_| BAD)?;
    for hop in 0..5 {
        if !allowed(&url, repo) {
            return Err("Переход за пределы GitHub заблокирован.");
        }
        let mut request = c.get(url.clone());
        if url.host_str() == Some("api.github.com") {
            request = request.header(
                ACCEPT,
                if json {
                    "application/vnd.github+json"
                } else {
                    "application/octet-stream"
                },
            );
            // No authorization headers on redirects to asset storage.
            if hop == 0
                && let Some(auth) = token()
            {
                request = request.bearer_auth(auth)
            }
        }
        let response = request.send().map_err(|_| NET)?;
        match response.status().as_u16() {
            200 => return Ok(response),
            301 | 302 | 303 | 307 | 308 => {
                url = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| url.join(v).ok())
                    .ok_or(BAD)?;
            }
            401 | 403 => return Err("Нет доступа к релизу или исчерпан лимит GitHub."),
            404 => {
                return Err(
                    "Релиз не найден. Для закрытого репозитория нужен доступ через CLOUDWAVE_GITHUB_TOKEN.",
                );
            }
            _ => return Err(NET),
        }
    }
    Err(BAD)
}

#[cfg(target_os = "linux")]
const SUFFIX: &str = "linux_x64.tar.gz";
#[cfg(target_os = "windows")]
const SUFFIX: &str = "x64-setup.exe";
fn release_notes(raw: &str) -> String {
    let clean = raw.replace('\0', "");
    let mut lines = clean.trim().lines().peekable();
    if lines.peek().is_some_and(|s| {
        s.starts_with('#')
            && s.trim_start_matches('#')
                .trim_start()
                .starts_with("CloudWave ")
    }) {
        lines.next();
    }
    lines
        .map(|line| {
            if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
                format!("• {item}")
            } else {
                let heading = line.trim_start_matches('#');
                if heading.len() != line.len() && heading.starts_with(' ') {
                    heading.trim_start().to_owned()
                } else {
                    line.to_owned()
                }
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

fn validate(
    repo: &str,
    m: Manifest,
    beta: bool,
    release: Option<&Release>,
    installed: &str,
) -> Result<Option<Update>> {
    let version = Version::parse(&m.version).map_err(|_| BAD)?;
    if !version.build.is_empty()
        || m.channel
            != if version.pre.is_empty() {
                "stable"
            } else {
                "beta"
            }
    {
        return Err(BAD);
    }
    if !beta && !version.pre.is_empty() {
        return Ok(None);
    }
    if version
        .cmp_precedence(&Version::parse(installed).map_err(|_| BAD)?)
        .is_le()
    {
        return Ok(None);
    }
    #[cfg(target_os = "linux")]
    let asset = m.linux;
    #[cfg(target_os = "windows")]
    let asset = m.windows;
    let name = format!("CloudWave_{version}_{SUFFIX}");
    let tag = format!("v{version}");
    if asset.url != format!("https://github.com/{repo}/releases/download/{tag}/{name}")
        || asset.sha256.len() != 64
        || !asset.sha256.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(BAD);
    }
    let uri = if let Some(r) = release {
        if r.draft || r.tag_name != tag || r.prerelease == version.pre.is_empty() {
            return Err(BAD);
        }
        r.uri(repo, &name)?
    } else {
        asset.url
    };
    Ok(Some(Update {
        version,
        notes: release_notes(&m.changelog),
        uri,
        sha256: asset.sha256.to_lowercase(),
    }))
}
fn latest(beta: bool, installed: &str) -> Result<Option<Update>> {
    let repo = repository()?;
    if !cfg!(target_arch = "x86_64") {
        return Err("Для этой архитектуры пока нет сборок.");
    }
    let c = client()?;
    let release = if beta || token().is_some() {
        let endpoint = format!("https://api.github.com/repos/{repo}/releases");
        let r = if beta {
            let response = get(&c, repo, &format!("{endpoint}?per_page=100"), true)?;
            let releases: Vec<Release> =
                serde_json::from_reader(response.take(8 * 1024 * 1024)).map_err(|_| BAD)?;
            releases
                .into_iter()
                .filter(|r| !r.draft && r.assets.iter().any(|a| a.name == "latest.json"))
                .filter_map(|r| Some((Version::parse(r.tag_name.strip_prefix('v')?).ok()?, r)))
                .max_by(|a, b| a.0.cmp_precedence(&b.0))
                .ok_or("Пока нет релизов.")?
                .1
        } else {
            serde_json::from_reader(
                get(&c, repo, &format!("{endpoint}/latest"), true)?.take(1024 * 1024),
            )
            .map_err(|_| BAD)?
        };
        Some(r)
    } else {
        None
    };
    let uri = match &release {
        Some(r) => r.uri(repo, "latest.json")?,
        None => format!("https://github.com/{repo}/releases/latest/download/latest.json"),
    };
    let m =
        serde_json::from_reader(get(&c, repo, &uri, false)?.take(256 * 1024)).map_err(|_| BAD)?;
    validate(repo, m, beta, release.as_ref(), installed)
}

fn verify(
    mut source: impl Read,
    mut out: impl Write,
    expected: &str,
    progress: &Progress,
) -> Result<()> {
    let mut hash = Context::new(&SHA256);
    let mut buf = [0u8; 65536];
    let mut bytes = 0;
    loop {
        let count = source.read(&mut buf).map_err(|_| NET)?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        if bytes > MAX_BYTES {
            return Err("Слишком большой файл обновления.");
        }
        hash.update(&buf[..count]);
        out.write_all(&buf[..count]).map_err(|_| IO)?;
        progress.done.store(bytes, Relaxed);
    }
    let hex: String = hash
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if bytes == 0 || hex != expected {
        return Err("SHA-256 не совпадает. Обновление отменено.");
    }
    Ok(())
}

struct Staged(PathBuf);
impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
impl Staged {
    fn create(dir: &std::path::Path, suffix: &str) -> Result<(Self, File)> {
        let path = dir.join(format!("CloudWave-{}.{suffix}", glib::uuid_string_random()));
        let file = File::create_new(&path).map_err(|_| IO)?;
        Ok((Self(path), file))
    }
}

#[cfg(target_os = "linux")]
fn extract(file: impl Read, out: &mut File) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder.take(MAX_BYTES));
    for entry in archive.entries().map_err(|_| BAD)? {
        let mut entry = entry.map_err(|_| BAD)?;
        if entry.path().map_err(|_| BAD)?.as_ref() != std::path::Path::new("cloudwave") {
            continue;
        }
        // Copy just the executable; no paths, owners, links or modes from the archive.
        if !entry.header().entry_type().is_file() || entry.size() > MAX_BYTES {
            return Err(BAD);
        }
        let mut header = [0; 20];
        entry.read_exact(&mut header).map_err(|_| BAD)?;
        if !header.starts_with(b"\x7fELF\x02\x01") || header[18..] != [62, 0] {
            return Err(BAD);
        }
        out.write_all(&header).map_err(|_| IO)?;
        if std::io::copy(&mut entry, out).map_err(|_| IO)? + header.len() as u64 != entry.size() {
            return Err(BAD);
        }
        out.set_permissions(fs::Permissions::from_mode(0o755))
            .map_err(|_| IO)?;
        out.sync_all().map_err(|_| IO)?;
        return Ok(());
    }
    Err(BAD)
}
fn download(update: &Update, progress: &Progress) -> Result<Staged> {
    let repo = repository()?;
    let c = client()?;
    let body = get(&c, repo, &update.uri, false)?;
    let length = body.content_length().unwrap_or_default();
    if length > MAX_BYTES {
        return Err("Слишком большой файл обновления.");
    }
    progress.total.store(length, Relaxed);
    let dir = glib::user_cache_dir().join("cloudwave/updates");
    fs::create_dir_all(&dir).map_err(|_| IO)?;
    let (staged, mut file) = Staged::create(&dir, if cfg!(windows) { "exe" } else { "tar.gz" })?;
    verify(body, &mut file, &update.sha256, progress)?;
    file.sync_all().map_err(|_| IO)?;
    drop(file);
    #[cfg(target_os = "linux")]
    {
        let exe = std::env::current_exe().map_err(|_| IO)?;
        let (bin, mut output) = Staged::create(exe.parent().ok_or(IO)?, "new")?;
        extract(File::open(&staged.0).map_err(|_| IO)?, &mut output)?;
        Ok(bin)
    }
    #[cfg(target_os = "windows")]
    {
        Ok(staged)
    }
}
#[cfg(target_os = "linux")]
fn install(staged: Staged) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().map_err(|_| IO)?;
    replace_binary(staged, &exe, |path| Err(Command::new(path).exec()))
}

#[cfg(target_os = "linux")]
fn replace_binary(
    staged: Staged,
    exe: &std::path::Path,
    restart: impl FnOnce(&std::path::Path) -> std::io::Result<()>,
) -> Result<()> {
    let backup = exe.with_file_name(".cloudwave-previous");
    let link = staged.0.with_extension("old");
    fs::hard_link(exe, &link).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "Файл запущенной версии перемещён или заменён. Перезапусти CloudWave и проверь обновления ещё раз.",
        std::io::ErrorKind::PermissionDenied => "Нет прав для резервной копии в папке CloudWave. Установи приложение в домашнюю папку.",
        _ => "Не удалось создать резервную копию CloudWave. Текущая версия сохранена.",
    })?;
    let old = Staged(link);
    fs::rename(&old.0, &backup).map_err(|_| IO)?;
    fs::rename(&staged.0, exe).map_err(|_| IO)?;
    // exec preserves the process ID and avoids a race with single-instance activation.
    if restart(exe).is_ok() {
        return Ok(());
    }
    fs::rename(backup, exe).map_err(|_| {
        "Перезапуск и откат не удались. Предыдущая версия осталась в файле .cloudwave-previous рядом с приложением."
    })?;
    Err("Перезапуск не удался, предыдущая версия восстановлена.")
}
#[cfg(target_os = "windows")]
fn install(staged: Staged) -> Result<()> {
    Command::new(&staged.0)
        .args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/RESTARTCLOUDWAVE",
        ])
        .spawn()
        .map_err(|_| "Не удалось запустить установщик.")?;
    // The running installer needs this file until installation has finished.
    std::mem::forget(staged);
    Ok(())
}

fn check(app: &Rc<App>, manual: bool) {
    let (mode, beta) = {
        let s = app.player.prefs.borrow();
        (s.update_mode, s.beta)
    };
    let state = &app.updater;
    if (!manual && mode == Mode::Manual) || state.busy.replace(true) {
        return;
    }
    let previous = state.status.replace("Проверяю GitHub Releases…".into());
    let weak = Rc::downgrade(app);
    glib::spawn_future_local(async move {
        let found = gio::spawn_blocking(move || latest(beta, VERSION))
            .await
            .unwrap_or(Err(NET));
        let Some(app) = weak.upgrade() else { return };
        let state = &app.updater;
        state.busy.set(false);
        let prefs = app.player.prefs.borrow();
        if prefs.beta != beta || (!manual && prefs.update_mode == Mode::Manual) {
            state.status.replace(previous);
            return;
        }
        let mode = prefs.update_mode;
        drop(prefs);
        let result = match found {
            Err(error) => {
                if manual {
                    error.into()
                } else {
                    previous
                }
            }
            Ok(None) => {
                state.candidate.take();
                format!("Установлена актуальная версия {VERSION}.")
            }
            Ok(Some(update)) => {
                let message = format!("Доступна CloudWave {}", update.version);
                let changed = state
                    .candidate
                    .borrow()
                    .as_ref()
                    .is_none_or(|old| old.version != update.version);
                state.candidate.replace(Some(update));
                if mode == Mode::Auto && !defer_update(&app) {
                    start(&app, false);
                    return;
                }
                if !manual
                    && changed
                    && let Some(a) = app.window.upgrade().and_then(|w| w.application())
                {
                    let n = gio::Notification::new(&message);
                    n.set_body(Some("Открой Настройки → Обновления для установки."));
                    a.send_notification(Some("release"), &n);
                }
                message
            }
        };
        state.status.replace(result);
    });
}

fn defer_update(app: &App) -> bool {
    app.player.playback_pending()
        || app.window.upgrade().is_some_and(|w| w.has_css_class("site-open"))
}

fn start(app: &Rc<App>, confirmed: bool) {
    let state = &app.updater;
    let Some(update) = state.candidate.borrow().clone() else {
        return;
    };
    if state.busy.replace(true) {
        return;
    }
    let settings = app.player.prefs.borrow();
    let mode = settings.update_mode;
    let beta = settings.beta;
    drop(settings);
    state
        .status
        .replace(format!("Скачиваю CloudWave {}…", update.version));
    let progress = Arc::new(Progress::default());
    state.progress.replace(Some(progress.clone()));
    let weak = Rc::downgrade(app);
    glib::spawn_future_local(async move {
        let ready = gio::spawn_blocking(move || download(&update, &progress))
            .await
            .unwrap_or(Err(IO));
        let Some(app) = weak.upgrade() else { return };
        let state = &app.updater;
        state.progress.take();
        state.busy.set(false);
        if app.window.upgrade().is_none() {
            return;
        }
        let prefs = app.player.prefs.borrow();
        if prefs.beta != beta || prefs.update_mode != mode {
            state
                .status
                .replace("Настройки изменились. Проверь обновления ещё раз.".into());
            return;
        }
        drop(prefs);
        if !confirmed && defer_update(&app) && ready.is_ok() {
            state
                .status
                .replace("Обновление отложено до следующей проверки. Закрой встроенный сайт и останови воспроизведение для автоматической установки.".into());
            return;
        }
        if ready.is_ok() && !app.player.save_queue() {
            state.status.replace(
                "Не удалось сохранить очередь. Проверь место на диске и права записи, затем повтори обновление.".into(),
            );
            return;
        }
        match ready.and_then(install) {
            Err(e) => {
                state.status.replace(e.into());
            }
            Ok(()) => {
                if let Some(application) = app.window.upgrade().and_then(|w| w.application()) {
                    application.quit()
                }
            }
        }
    });
}

pub fn watch(app: &Rc<App>) {
    let weak = Rc::downgrade(app);
    glib::timeout_add_local_once(Duration::from_secs(5), move || {
        if let Some(app) = weak.upgrade() {
            check(&app, false)
        }
        glib::timeout_add_seconds_local(4 * 60 * 60, move || {
            let Some(app) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            check(&app, false);
            glib::ControlFlow::Continue
        });
    });
}

pub fn settings(app: &Rc<App>, page: &gtk::Box) {
    page.append(&label(
        &format!("CloudWave {VERSION} · GitHub Releases"),
        "track-title",
    ));
    let modes = [Mode::Auto, Mode::Notify, Mode::Manual];
    let mode = gtk::DropDown::from_strings(&["Авто в фоне", "Уведомлять", "Вручную"]);
    let channel = gtk::DropDown::from_strings(&["stable", "beta"]);
    let prefs = app.player.prefs.borrow();
    channel.set_selected(prefs.beta as u32);
    mode.set_selected(
        modes
            .iter()
            .position(|v| *v == prefs.update_mode)
            .unwrap_or(1) as u32,
    );
    drop(prefs);
    let selectors = row(12);
    selectors.append(&label("Канал", "subtitle"));
    selectors.append(&channel);
    selectors.append(&label("Режим", "subtitle"));
    selectors.append(&mode);
    page.append(&selectors);
    let info = label(
        "Автообновление откладывается, пока играет музыка. Вручную можно установить в любой момент.",
        "subtitle",
    );
    info.set_max_width_chars(55);
    page.append(&info);
    let p = app.player.clone();
    mode.connect_selected_notify(move |w| {
        if let Some(m) = modes.get(w.selected() as usize) {
            p.configure(|s| s.update_mode = *m)
        }
    });
    let weak = Rc::downgrade(app);
    channel.connect_selected_notify(move |w| {
        if let Some(a) = weak.upgrade() {
            a.player.configure(|s| s.beta = w.selected() == 1);
            a.updater.candidate.take();
            a.updater.status.replace(String::new());
        }
    });
    let check_button = gtk::Button::with_label("Проверить сейчас");
    let install_button = gtk::Button::with_label("Установить и перезапустить");
    install_button.add_css_class("accent");
    let actions = row(12);
    actions.append(&check_button);
    actions.append(&install_button);
    page.append(&actions);
    let weak = Rc::downgrade(app);
    check_button.connect_clicked(move |_| {
        if let Some(a) = weak.upgrade() {
            check(&a, true)
        }
    });
    let weak = Rc::downgrade(app);
    install_button.connect_clicked(move |_| {
        if let Some(a) = weak.upgrade() {
            start(&a, true)
        }
    });
    let status = label("", "subtitle");
    let progress = gtk::ProgressBar::new();
    progress.set_show_text(true);
    let notes = label("", "body");
    notes.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    notes.set_selectable(true);
    notes.set_max_width_chars(52);
    page.append(&status);
    page.append(&progress);
    page.append(&notes);
    let weak = Rc::downgrade(app);
    let page = page.downgrade();
    let render = move || {
        let Some(app) = weak.upgrade().filter(|_| page.upgrade().is_some()) else {
            return glib::ControlFlow::Break;
        };
        let state = &app.updater;
        let busy = state.busy.get();
        let available = state.candidate.borrow();
        install_button.set_visible(available.is_some());
        install_button.set_sensitive(!busy);
        check_button.set_sensitive(!busy);
        mode.set_sensitive(!busy);
        channel.set_sensitive(!busy);
        if status.text() != state.status.borrow().as_str() {
            status.set_label(&state.status.borrow())
        }
        let changelog = available
            .as_ref()
            .map(|u| format!("Изменения в {}\n{}", u.version, u.notes))
            .unwrap_or_default();
        if notes.text() != changelog.as_str() {
            notes.set_label(&changelog)
        }
        let transfer = state.progress.borrow();
        progress.set_visible(transfer.is_some());
        if let Some(task) = transfer.as_ref() {
            let done = task.done.load(Relaxed);
            let total = task.total.load(Relaxed);
            if total == 0 {
                progress.pulse();
                progress.set_text(Some(&format!("{:.1} МБ", done as f64 / 1048576.)))
            } else {
                let ratio = (done as f64 / total as f64).min(1.0);
                progress.set_fraction(ratio);
                progress.set_text(Some(&format!("{:.0} %", 100. * ratio)))
            }
        }
        glib::ControlFlow::Continue
    };
    let _ = render();
    glib::timeout_add_local(Duration::from_millis(180), render);
}

#[cfg(test)]
mod tests {
    use super::*;
    const PROJECT: &str = "demo/cloudwave";
    fn manifest(version: &str, channel: &str) -> Manifest {
        let asset = Asset {
            url: format!(
                "https://github.com/{PROJECT}/releases/download/v{version}/CloudWave_{version}_{SUFFIX}"
            ),
            sha256: "af".repeat(32),
        };
        Manifest {
            version: version.into(),
            channel: channel.into(),
            changelog: "Release".into(),
            #[cfg(target_os = "linux")]
            linux: asset,
            #[cfg(target_os = "windows")]
            windows: asset,
        }
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn install_and_rollback_preserve_profile_files() {
        let dir = std::env::temp_dir().join(glib::uuid_string_random().as_str());
        fs::create_dir(&dir).unwrap();
        let exe = dir.join("cloudwave");
        let backup = dir.join(".cloudwave-previous");
        let files = [
            "settings.json",
            "queue.json",
            "session.json",
            "bookmarks.json",
        ];
        for file in files {
            fs::write(dir.join(file), file).unwrap();
        }
        let (stale, handle) = Staged::create(&dir, "new").unwrap();
        drop(handle);
        let path = stale.0.clone();
        let cause = replace_binary(stale, &exe, |_| panic!("missing executable")).unwrap_err();
        assert!(cause.contains("Перезапусти"));
        assert!(!path.exists());
        fs::write(&exe, b"old version").unwrap();
        let restart = |path: &std::path::Path| Command::new(path).status().map(|_| ());
        let (bad, handle) = Staged::create(&dir, "new").unwrap();
        drop(handle);
        assert!(
            replace_binary(bad, &exe, restart)
                .unwrap_err()
                .contains("восстановлена")
        );
        assert_eq!(fs::read(&exe).unwrap(), b"old version");
        let (good, handle) = Staged::create(&dir, "new").unwrap();
        drop(handle);
        fs::copy("/bin/true", &good.0).unwrap();
        replace_binary(good, &exe, restart).unwrap();
        assert_eq!(fs::read(backup).unwrap(), b"old version");
        assert_eq!(fs::read(exe).unwrap(), fs::read("/bin/true").unwrap());
        for file in files {
            assert_eq!(fs::read_to_string(dir.join(file)).unwrap(), file);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "GitHub Releases, download and verify only; no installation"]
    fn github_staged_update() {
        for beta in [false, true] {
            let update = latest(beta, "0.0.0").unwrap().unwrap();
            let progress = Progress::default();
            let staged = download(&update, &progress).unwrap();
            assert!(progress.done.load(Relaxed) > 0);
            assert!(staged.0.metadata().unwrap().len() > 0);
            eprintln!("Verified {} (beta={beta})", update.version);
            let path = staged.0.clone();
            drop(staged);
            assert!(!path.exists());
        }
    }

    #[test]
    fn plain_release_notes() {
        assert_eq!(
            release_notes("## CloudWave 0.6.3 RC4\r\n\r\n- One\n* Two"),
            "• One\n• Two"
        );
        assert_eq!(release_notes("#123"), "#123");
        assert_eq!(
            release_notes("### Исправления\nТекст\0"),
            "Исправления\nТекст"
        );
    }

    #[test]
    fn channels_and_semver() {
        assert!(
            validate(PROJECT, manifest("0.0.1", "stable"), false, None, VERSION)
                .unwrap()
                .is_none()
        );
        assert!(
            validate(
                PROJECT,
                manifest("100.0.0-beta.2", "beta"),
                false,
                None,
                VERSION
            )
            .unwrap()
            .is_none()
        );
        assert!(
            validate(
                PROJECT,
                manifest("100.0.0-beta.2", "beta"),
                true,
                None,
                VERSION
            )
            .unwrap()
            .is_some()
        );
        assert!(
            validate(
                PROJECT,
                manifest("100.0.0-beta.2", "stable"),
                true,
                None,
                VERSION
            )
            .is_err()
        );
        assert!(
            validate(PROJECT, manifest("100.0.0", "stable"), false, None, VERSION)
                .unwrap()
                .is_some()
        );
        assert!(
            validate(
                "other/project",
                manifest("100.0.0", "stable"),
                false,
                None,
                VERSION
            )
            .is_err()
        );
    }
    #[test]
    fn limits_and_hosts() {
        assert!(valid_repo(PROJECT));
        assert!(!valid_repo("../cloudwave"));
        assert!(!valid_repo("owner/repo/fake"));
        for url in [
            "http://github.com/demo/cloudwave/releases/latest",
            "https://github.com/malware/repo/releases/latest",
            "https://user@github.com/demo/cloudwave/releases/latest",
            "https://github.com.evil.example/demo/cloudwave/releases/latest",
        ] {
            assert!(!allowed(&Url::parse(url).unwrap(), PROJECT))
        }
        assert!(allowed(
            &Url::parse("https://release-assets.githubusercontent.com/asset").unwrap(),
            PROJECT
        ));
        let mut out = vec![];
        let p = Progress::default();
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        verify("abc".as_bytes(), &mut out, hash, &p).unwrap();
        assert_eq!(p.done.load(Relaxed), 3);
        assert_eq!(out, b"abc");
        assert!(verify("abcd".as_bytes(), &mut out, hash, &p).is_err());
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn archive_only_copies_regular_binary() {
        let mut header = tar::Header::new_gnu();
        let mut payload = [0; 200];
        payload[..6].copy_from_slice(b"\x7fELF\x02\x01");
        payload[18] = 62;
        header.set_size(payload.len() as u64);
        header.set_mode(0o644);
        let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
            vec![],
            flate2::Compression::fast(),
        ));
        for name in ["unrelated", "cloudwave"] {
            archive
                .append_data(&mut header, name, payload.as_slice())
                .unwrap()
        }
        let data = archive.into_inner().unwrap().finish().unwrap();
        let (file, mut out) = Staged::create(&std::env::temp_dir(), "test").unwrap();
        extract(data.as_slice(), &mut out).unwrap();
        assert_eq!(fs::read(&file.0).unwrap(), payload);
        assert!(extract(b"invalid".as_slice(), &mut out).is_err());
    }
}
