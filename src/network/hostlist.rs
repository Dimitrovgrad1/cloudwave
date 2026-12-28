//! Optional integration with an existing user-maintained list. Never run the
//! selected directory's scripts or replace the inode shared by Linux installs.
use super::DOMAINS;
use gtk::{gio, glib, prelude::*};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::path::{Component, Path, PathBuf};

const LIST: &str = "list-general-user.txt";
const LIMIT: u64 = 1024 * 1024;
const INVALID: &str = "Выбери папку установленного zapret с service.sh или service.bat и готовым пользовательским списком.";
const UNSAFE: &str = "Нужны обычная папка и текстовый список без символических ссылок.";
const CHANGED: &str = "Список изменился. Выбери папку повторно.";
const ACCESS: &str = "Нет доступа к пользовательскому списку для чтения и записи.";
type Result<T> = std::result::Result<T, &'static str>;

fn checked(path: &Path) -> Result<fs::Metadata> {
    let m = path.symlink_metadata().map_err(|_| INVALID)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err(UNSAFE); // Includes directory junctions.
        }
    }
    if m.is_symlink() || !(m.is_dir() || m.is_file()) {
        return Err(UNSAFE);
    }
    Ok(m)
}

fn locate(root: &Path) -> Result<PathBuf> {
    if !root.is_absolute()
        || root.components().any(|c| matches!(c, Component::ParentDir))
        || root
            .to_str()
            .is_none_or(|s| s.chars().any(char::is_control))
    {
        return Err(UNSAFE);
    }
    #[cfg(windows)]
    if !matches!(root.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
    {
        return Err(UNSAFE);
    }
    for ancestor in root.ancestors() {
        if !checked(ancestor)?.is_dir() {
            return Err(UNSAFE);
        }
    }
    let (marker, subdir) = match (
        root.join("service.sh").try_exists(),
        root.join("service.bat").try_exists(),
    ) {
        (Ok(true), Ok(false)) => ("service.sh", "user-lists"),
        (Ok(false), Ok(true)) => ("service.bat", "lists"),
        _ => return Err(INVALID),
    };
    let dir = root.join(subdir);
    let path = dir.join(LIST);
    if !checked(&root.join(marker))?.is_file()
        || !checked(&dir)?.is_dir()
        || !checked(&path)?.is_file()
    {
        return Err(INVALID);
    }
    Ok(path)
}

fn snapshot(file: &mut File, root: &Path, path: &Path) -> Result<Vec<u8>> {
    let m = file.metadata().map_err(|_| ACCESS)?;
    if !m.is_file() || m.len() > LIMIT || locate(root)? != path {
        return Err(UNSAFE);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let same = |other: fs::Metadata| (other.dev(), other.ino()) == (m.dev(), m.ino());
        if !same(checked(path)?) {
            return Err(CHANGED);
        }
        if m.nlink() != 1 {
            let repo = root.join("zapret-latest");
            let lists = repo.join("lists");
            if m.nlink() != 2
                || path != root.join("user-lists").join(LIST)
                || !checked(&repo)?.is_dir()
                || !checked(&lists)?.is_dir()
                || !same(checked(&lists.join(LIST))?)
            {
                return Err(UNSAFE);
            }
        }
    }
    let mut bytes = vec![];
    file.rewind().map_err(|_| ACCESS)?;
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ACCESS)?;
    if bytes.len() as u64 > LIMIT
        || bytes
            .iter()
            .any(|b| b.is_ascii_control() && !b.is_ascii_whitespace())
    {
        return Err(UNSAFE);
    }
    Ok(bytes)
}

struct Plan {
    root: PathBuf,
    path: PathBuf,
    file: File,
    before: Vec<u8>,
    missing: Vec<&'static str>,
}

impl Plan {
    fn inspect(root: PathBuf) -> Result<Self> {
        let path = locate(&root)?;
        let mut options = OpenOptions::new();
        options.read(true).append(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1).custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        let mut file = options.open(&path).map_err(|_| ACCESS)?;
        let before = snapshot(&mut file, &root, &path)?;
        let text = std::str::from_utf8(&before)
            .map_err(|_| UNSAFE)?
            .trim_start_matches('\u{feff}');
        let missing = DOMAINS
            .into_iter()
            .filter(|d| {
                !text.lines().any(|line| {
                    line.split('#')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case(d)
                })
            })
            .collect();
        Ok(Self {
            root,
            path,
            file,
            before,
            missing,
        })
    }

    fn apply(mut self, confirmed: bool) -> Result<()> {
        if !confirmed || self.missing.is_empty() {
            return Ok(());
        }
        if snapshot(&mut self.file, &self.root, &self.path)? != self.before {
            return Err(CHANGED);
        }
        let crlf = self.before.windows(2).any(|s| s == b"\r\n")
            || (!self.before.contains(&b'\n') && self.path == self.root.join("lists").join(LIST));
        let eol = if crlf { "\r\n" } else { "\n" };
        let mut add = String::new();
        if !self.before.is_empty() && !self.before.ends_with(b"\n") {
            add.push_str(eol);
        }
        add.push_str(&self.missing.join(eol));
        add.push_str(eol);
        self.file
            .write_all(add.as_bytes())
            .and_then(|_| self.file.sync_data())
            .map_err(|_| "Ошибка записи. Проверь пользовательский список.")
    }
}

async fn select(win: &gtk::Window) -> Result<&'static str> {
    let picker = gtk::FileDialog::builder()
        .title("Папка установленного zapret")
        .build();
    let Ok(folder) = picker.select_folder_future(Some(win)).await else {
        return Ok("");
    };
    let root = folder.path().ok_or(INVALID)?;
    let plan = gio::spawn_blocking(move || Plan::inspect(root))
        .await
        .map_err(|_| ACCESS)??;
    if plan.missing.is_empty() {
        return Ok("Все домены уже есть в списке.");
    }
    let ask = gtk::AlertDialog::builder()
        .message("Добавить домены SoundCloud в zapret?")
        .detail(format!("{}\n\n{}\n\nСписок действует для всех приложений, которые обслуживает zapret. CloudWave не перезапускает службу.", plan.path.display(), plan.missing.join("\n")))
        .buttons(["Отмена", "Добавить"]).cancel_button(0).default_button(0).build();
    if ask.choose_future(Some(win)).await != Ok(1) || !win.is_visible() {
        return Ok("");
    }
    gio::spawn_blocking(move || plan.apply(true))
        .await
        .map_err(|_| ACCESS)??;
    Ok("Домены добавлены. Для применения перезапусти zapret.")
}

pub(super) fn controls(body: &gtk::Box) {
    let section = gtk::Expander::new(Some("Уже используешь zapret?"));
    let content = crate::column(6);
    content.append(&crate::label("Для версий Flowseal и Sergeydigl3 можно добавить домены SoundCloud в существующий пользовательский список.", "subtitle"));
    let pick = gtk::Button::with_label("Выбрать папку zapret");
    let status = crate::label("", "subtitle");
    content.append(&pick);
    content.append(&status);
    section.set_child(Some(&content));
    body.append(&section);
    pick.connect_clicked(move |b| {
        let Some(win) = b.root().and_downcast::<gtk::Window>() else {
            return;
        };
        b.set_sensitive(false);
        let b = b.clone();
        let status = status.clone();
        glib::spawn_future_local(async move {
            let result = select(&win).await.unwrap_or_else(|e| e);
            status.set_label(result);
            b.set_sensitive(true);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Install(PathBuf, PathBuf);
    impl Install {
        fn new(linux: bool, bytes: &[u8]) -> Self {
            let root = std::env::temp_dir().join(format!("cw-list-{}", glib::uuid_string_random()));
            let (script, dir) = if linux {
                ("service.sh", "user-lists")
            } else {
                ("service.bat", "lists")
            };
            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join(dir)).unwrap();
            fs::write(root.join(script), []).unwrap();
            let path = root.join(dir).join(LIST);
            fs::write(&path, bytes).unwrap();
            Self(root, path)
        }
        fn plan(&self) -> Plan {
            Plan::inspect(self.0.clone()).unwrap()
        }
    }
    impl Drop for Install {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn windows_list_preserves_bytes_and_skips_duplicates() {
        let before = b"# note\r\nSOUNDCLOUD.COM\r\nexample.org";
        let install = Install::new(false, before);
        let plan = install.plan();
        assert_eq!(plan.missing, ["sndcdn.com", "soundcloud.cloud"]);
        plan.apply(false).unwrap();
        assert_eq!(fs::read(&install.1).unwrap(), before);
        install.plan().apply(true).unwrap();
        install.plan().apply(true).unwrap();
        assert_eq!(
            fs::read(&install.1).unwrap(),
            b"# note\r\nSOUNDCLOUD.COM\r\nexample.org\r\nsndcdn.com\r\nsoundcloud.cloud\r\n"
        );
    }

    #[test]
    fn linux_preserves_hardlink() {
        let install = Install::new(true, b"# soundcloud.com\n");
        let dir = install.0.join("zapret-latest/lists");
        fs::create_dir_all(&dir).unwrap();
        let alias = dir.join(LIST);
        fs::hard_link(&install.1, &alias).unwrap();
        install.plan().apply(true).unwrap();
        assert_eq!(
            fs::read(alias).unwrap(),
            b"# soundcloud.com\nsoundcloud.com\nsndcdn.com\nsoundcloud.cloud\n"
        );
        assert!(install.plan().missing.is_empty());
    }

    #[test]
    fn rejects_wrong_folder_invalid_and_missing_files() {
        let install = Install::new(false, b"bin\0ary");
        assert!(Plan::inspect(install.0.clone()).is_err());
        fs::remove_file(&install.1).unwrap();
        assert!(Plan::inspect(install.0.clone()).is_err());
        assert!(!install.1.exists());
        fs::write(&install.1, b"example.org").unwrap();
        fs::remove_file(install.0.join("service.bat")).unwrap();
        assert!(Plan::inspect(install.0.clone()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_changes_and_unexpected_links() {
        let install = Install::new(true, b"example.org");
        let plan = install.plan();
        fs::write(&install.1, b"changed").unwrap();
        assert_eq!(plan.apply(true), Err(CHANGED));
        let target = install.0.join("other");
        fs::rename(&install.1, &target).unwrap();
        fs::hard_link(&target, &install.1).unwrap();
        assert!(Plan::inspect(install.0.clone()).is_err());
        fs::remove_file(&install.1).unwrap();
        std::os::unix::fs::symlink(&target, &install.1).unwrap();
        assert!(Plan::inspect(install.0.clone()).is_err());
        assert_eq!(fs::read(target).unwrap(), b"changed");
    }
}
