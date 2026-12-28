//! Optional, separate external browser for the *existing* PKCE transaction.
//! Only the disposable profile gets a proxy configuration. CloudWave never
//! opens the browser's cookie store or injects anything into the login page.
use super::*;
use std::fs;
use std::net::{Ipv4Addr, SocketAddrV4};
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

fn pac(endpoint: &str) -> Option<String> {
    let addr: SocketAddrV4 = endpoint.strip_prefix("http://")?.parse().ok()?;
    (*addr.ip() == Ipv4Addr::LOCALHOST && addr.port() != 0)
        .then(|| format!("http://{addr}/cloudwave.pac"))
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

fn command(exe: &Path, dir: &Path, pac: &str, url: &Url) -> std::io::Result<Command> {
    let mut cmd = Command::new(exe);
    if exe.ends_with("firefox") {
        // Firefox's own preference file format. No browser extension or page script.
        fs::write(
            dir.join("prefs.js"),
            format!(
                "user_pref(\"network.proxy.type\", 2);\nuser_pref(\"network.proxy.autoconfig_url\", \"{pac}\");\n"
            ),
        )?;
        cmd.arg("--new-instance")
            .arg("--profile")
            .arg(dir)
            .arg("--private-window");
    } else {
        let mut profile = std::ffi::OsString::from("--user-data-dir=");
        profile.push(dir);
        cmd.arg(profile)
            .arg("--no-first-run")
            .arg(if cfg!(windows) {
                "--inprivate"
            } else {
                "--incognito"
            })
            .arg(format!("--proxy-pac-url={pac}"));
    }
    cmd.arg(url.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(cmd)
}

fn open(pac: &str, url: &Url) -> Result<(), &'static str> {
    let exe = executable().ok_or(if cfg!(windows) {
        "Для отдельного входа нужен Microsoft Edge."
    } else {
        "Для отдельного входа нужен Firefox или Chromium."
    })?;
    let dir = profile().map_err(|_| "Не удалось создать временный профиль браузера.")?;
    let Ok(mut child) = command(&exe, &dir, pac, url).and_then(|mut cmd| cmd.spawn()) else {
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
    let route = pac(network::automatic_endpoint()?)?;
    let parent = message.parent().and_downcast::<gtk::Box>()?;
    let button = gtk::Button::with_label("Сайт не открывается? Открыть через CloudWave");
    button.set_tooltip_text(Some("Продолжить этот же вход в отдельном приватном окне браузера. Прочие окна сохранят свои настройки сети."));
    let url = url.clone();
    button.connect_clicked(glib::clone!(
        #[weak]
        message,
        move |button| {
            button.set_sensitive(false);
            let (url, route) = (url.clone(), route.clone());
            let message = message.clone();
            let button = button.clone();
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || open(&route, &url)).await;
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
    fn login_route_only_accepts_local_endpoint() {
        for other in [
            "http://localhost:80",
            "http://127.0.0.1:0",
            "http://127.0.0.1:123/extra",
            "http://example.org:9000",
            "http://127.0.0.1:8\"",
        ] {
            assert!(pac(other).is_none());
        }
    }
    #[test]
    fn browser_uses_separate_profile_and_same_authorization_request() {
        let route = pac("http://127.0.0.1:8081").unwrap();
        assert_eq!(route, "http://127.0.0.1:8081/cloudwave.pac");
        let url =
            Url::parse("https://secure.soundcloud.com/authorize?state=demo&code_challenge=dummy")
                .unwrap();
        let dir = profile().unwrap();
        for exe in ["firefox", "chromium"] {
            let cmd = command(Path::new(exe), &dir, &route, &url).unwrap();
            let args = cmd
                .get_args()
                .map(|arg| arg.to_string_lossy())
                .collect::<Vec<_>>();
            assert_eq!(args.last().unwrap(), url.as_str());
            assert!(args.iter().any(|arg| arg.contains(dir.to_str().unwrap())));
            if exe == "firefox" {
                let prefs = fs::read_to_string(dir.join("prefs.js")).unwrap();
                assert!(prefs.contains(&route));
                assert!(!prefs.contains("code_challenge"));
            } else {
                assert!(args.iter().any(|arg| arg.contains(&route)));
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
