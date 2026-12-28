//! Optional, separate external browser for the *existing* PKCE transaction.
//! Only the disposable profile receives network preferences. CloudWave never
//! opens the browser's cookie store or injects anything into the login page.
use super::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(target_os = "linux")]
fn executable() -> Option<PathBuf> {
    [
        "/usr/bin/firefox",
        "/usr/bin/chromium",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/google-chrome",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|path| path.is_file())
}

#[cfg(target_os = "windows")]
fn executable() -> Option<PathBuf> {
    ["ProgramFiles(x86)", "ProgramFiles"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|dir| PathBuf::from(dir).join(r"Microsoft\Edge\Application\msedge.exe"))
        .find(|path| path.is_absolute() && path.is_file())
}

fn profile() -> std::io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("cloudwave-login-{}", glib::uuid_string_random()));
    let builder = &mut fs::DirBuilder::new();
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&path)?;
    Ok(path)
}

fn command(exe: &Path, dir: &Path, url: &Url) -> std::io::Result<Command> {
    if url.scheme() != "https"
        || url.host_str() != Some("secure.soundcloud.com")
        || url.path() != "/authorize"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mut cmd = Command::new(exe);
    if exe.ends_with("firefox") {
        // Try browser-native DNS over HTTPS with the normal DNS fallback.
        fs::write(
            dir.join("prefs.js"),
            r#"user_pref("network.proxy.type", 0);
user_pref("network.trr.mode", 2);
user_pref("network.trr.uri", "https://cloudflare-dns.com/dns-query");
user_pref("network.trr.bootstrapAddress", "1.1.1.1");
"#,
        )?;
        cmd.arg("--new-instance")
            .arg("--profile")
            .arg(dir)
            .arg("--private-window");
    } else {
        // This is a new, empty user-data directory, never an existing profile.
        // Chromium may leave Secure DNS disabled under managed browser policies.
        fs::write(
            dir.join("Local State"),
            r#"{"dns_over_https":{"mode":"automatic","templates":"https://cloudflare-dns.com/dns-query"}}"#,
        )?;
        let mut profile = std::ffi::OsString::from("--user-data-dir=");
        profile.push(dir);
        cmd.arg(profile)
            .arg("--no-first-run")
            .arg(if cfg!(windows) {
                "--inprivate"
            } else {
                "--incognito"
            })
            .arg("--no-proxy-server");
    }
    cmd.arg(url.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(cmd)
}

fn open(url: &Url) -> Result<(), &'static str> {
    let exe = executable().ok_or(if cfg!(windows) {
        "Для отдельного входа нужен Microsoft Edge."
    } else {
        "Для отдельного входа нужен Firefox или Chromium."
    })?;
    let dir = profile().map_err(|_| "Не удалось создать временный профиль браузера.")?;
    let Ok(mut child) = command(&exe, &dir, url).and_then(|mut cmd| cmd.spawn()) else {
        let _ = fs::remove_dir_all(dir);
        return Err("Не удалось открыть отдельное окно браузера.");
    };
    // Never close the user's browser when the OAuth listener stops.
    std::thread::spawn(move || {
        if child.wait().is_ok() {
            let _ = fs::remove_dir_all(dir);
        }
    });
    Ok(())
}

pub(super) fn offer(message: &gtk::Label, url: &Url) -> Option<(gtk::Box, gtk::Button)> {
    if !network::direct() {
        return None;
    }
    let parent = message.parent().and_downcast::<gtk::Box>()?;
    let button = gtk::Button::with_label("Сайт не открывается? Открыть напрямую");
    button.set_tooltip_text(Some("Продолжить вход в отдельном приватном окне без прокси. Браузер может запросить адреса сайтов у Cloudflare по HTTPS. Настройки других окон сохранятся."));
    let url = url.clone();
    button.connect_clicked(glib::clone!(
        #[weak]
        message,
        move |button| {
            button.set_sensitive(false);
            let url = url.clone();
            let message = message.clone();
            let button = button.clone();
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || open(&url)).await;
                if button.parent().is_none() {
                    return;
                }
                match result {
                    Ok(Ok(())) => message.set_label(
                        "Заверши вход в приватном окне браузера. После входа его можно закрыть.",
                    ),
                    other => {
                        button.set_sensitive(true);
                        message.set_label(
                            other
                                .ok()
                                .and_then(Result::err)
                                .unwrap_or("Не удалось запустить браузер."),
                        );
                    }
                }
            });
        }
    ));
    parent.insert_child_after(&button, Some(message));
    Some((parent, button))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_browser_accepts_only_authorization_page() {
        let dir = profile().unwrap();
        for other in [
            "http://secure.soundcloud.com/authorize",
            "https://secure.soundcloud.com:8080/authorize",
            "https://secure.soundcloud.com.evil.example/authorize",
            "https://secure.soundcloud.com/authorize#fragment",
            "https://user@secure.soundcloud.com/authorize",
            "https://secure.soundcloud.com/signin",
        ] {
            assert!(command(Path::new("firefox"), &dir, &Url::parse(other).unwrap()).is_err());
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn browser_uses_separate_profile_and_same_authorization_request() {
        let url =
            Url::parse("https://secure.soundcloud.com/authorize?state=demo&code_challenge=dummy")
                .unwrap();
        for exe in ["firefox", "chromium", "msedge.exe"] {
            let dir = profile().unwrap();
            let cmd = command(Path::new(exe), &dir, &url).unwrap();
            let args = cmd
                .get_args()
                .map(|arg| arg.to_string_lossy())
                .collect::<Vec<_>>();
            assert_eq!(args.last().unwrap(), url.as_str());
            assert!(args.iter().any(|arg| arg.contains(dir.to_str().unwrap())));
            assert!(!args.iter().any(|arg| arg.starts_with("--proxy-")));
            let filename = if exe == "firefox" {
                "prefs.js"
            } else {
                "Local State"
            };
            let prefs = fs::read_to_string(dir.join(filename)).unwrap();
            assert!(prefs.contains("https://cloudflare-dns.com/dns-query"));
            assert!(!prefs.contains("code_challenge"));
            assert!(!prefs.contains("autoconfig_url"));
            if exe == "firefox" {
                assert!(prefs.contains(r#""network.proxy.type", 0"#));
                assert!(prefs.contains(r#""network.trr.mode", 2"#));
            } else {
                assert!(args.iter().any(|arg| arg == "--no-proxy-server"));
                let settings: serde_json::Value = serde_json::from_str(&prefs).unwrap();
                assert_eq!(settings["dns_over_https"]["mode"], "automatic");
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }
}
