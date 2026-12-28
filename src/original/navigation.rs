//! Web content may request at most one prompt. Only a native button can
//! launch the user's external browser, never a WebView callback directly.
use super::*;
use std::sync::mpsc::{SyncSender, sync_channel};

const SIGN_IN: &str = "https://soundcloud.com/signin";
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Destination {
    InApp,
    SignIn,
    External(Url),
    Block,
}
pub(super) type Sender = SyncSender<Destination>;

pub(super) fn destination(uri: &str, popup: bool) -> Destination {
    if popup && matches!(uri, "" | "about:blank") {
        // Some providers open a blank popup first and navigate it later.
        return Destination::SignIn;
    }
    if uri.len() > 4096 || uri.chars().any(char::is_control) {
        return Destination::Block;
    }
    let Ok(url) = Url::parse(uri) else {
        return Destination::Block;
    };
    let Some(host) = url.domain() else {
        return Destination::Block;
    };
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || !host.contains('.')
        || host.ends_with(".local")
        || host.ends_with(".localhost")
        || host.ends_with('.')
    {
        return Destination::Block;
    }
    let provider = matches!(
        host,
        "accounts.google.com"
            | "appleid.apple.com"
            | "account.apple.com"
            | "facebook.com"
            | "www.facebook.com"
            | "m.facebook.com"
            | "web.facebook.com"
    );
    let site = host == "soundcloud.com" || host.ends_with(".soundcloud.com");
    let sign_in = url.path().split('/').any(|p| {
        matches!(
            p.to_ascii_lowercase().as_str(),
            "login"
                | "log-in"
                | "sign-in"
                | "signin"
                | "connect"
                | "auth"
                | "authorize"
                | "oauth"
                | "oauth2"
                | "register"
                | "signup"
                | "sign-up"
        )
    });
    // A provider's redirect target / state belongs to the web site's session.
    // Never replay it in another user agent, even for an allowed provider.
    if provider || (site && (sign_in || host == "secure.soundcloud.com")) {
        return Destination::SignIn;
    }
    if site && !popup {
        return Destination::InApp;
    }
    // Avoid disclosing identifiers, OAuth codes or private sharing keys.
    if url.query().is_some()
        || url.fragment().is_some()
        || url
            .path()
            .split('/')
            .any(|v| v.starts_with("s-") || v.contains('%'))
    {
        return Destination::Block;
    }
    Destination::External(url)
}

pub(super) fn navigate(sender: &Sender, uri: &str, popup: bool, gesture: bool) -> bool {
    match destination(uri, popup) {
        Destination::InApp => true,
        Destination::Block => false,
        destination => {
            if gesture || popup {
                let _ = sender.try_send(destination);
            }
            false
        }
    }
}

pub(super) fn controls(bar: &gtk::Box, name: &gtk::Label) -> Sender {
    let (sender, events) = sync_channel(1);
    let open = gtk::Button::with_label("В браузере");
    open.set_visible(false);
    open.set_tooltip_text(Some("Открыть ссылку в системном браузере"));
    let cancel = gtk::Button::from_icon_name("window-close-symbolic");
    cancel.set_visible(false);
    cancel.set_tooltip_text(Some("Отклонить переход"));
    bar.append(&open);
    bar.append(&cancel);
    let pending = Rc::new(RefCell::new(None::<Url>));
    let clear = glib::clone!(
        #[weak]
        name,
        #[weak]
        open,
        #[weak]
        cancel,
        #[strong]
        pending,
        move || {
            pending.take();
            name.set_label("soundcloud.com");
            open.set_visible(false);
            cancel.set_visible(false);
        }
    );
    let reset = clear.clone();
    cancel.connect_clicked(move |_| reset());
    open.connect_clicked(glib::clone!(
        #[weak]
        name,
        #[strong]
        pending,
        move |_| {
            let Some(url) = pending.take() else { return };
            clear();
            glib::spawn_future_local(async move {
                if !gio::spawn_blocking(move || crate::browser::open(&url))
                    .await
                    .unwrap_or(false)
                {
                    name.set_label("Браузер не открылся. Для входа выбери CloudWave.");
                }
            });
        }
    ));
    glib::timeout_add_local(
        std::time::Duration::from_millis(150),
        glib::clone!(
            #[weak]
            name,
            #[weak]
            open,
            #[weak]
            cancel,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move || {
                if let Ok(event) = events.try_recv()
                    && pending.borrow().is_none()
                {
                    let url = match event {
                        Destination::SignIn => {
                            name.set_label("Вход на сайт доступен в браузере");
                            Url::parse(SIGN_IN).unwrap()
                        }
                        Destination::External(url) => {
                            name.set_label(&format!(
                                "Открыть {}?",
                                url.host_str().unwrap_or_default()
                            ));
                            url
                        }
                        _ => return glib::ControlFlow::Continue,
                    };
                    pending.replace(Some(url));
                    open.set_visible(true);
                    cancel.set_visible(true);
                }
                glib::ControlFlow::Continue
            }
        ),
    );
    sender
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_requests_are_not_replayed() {
        for target in [
            "https://secure.soundcloud.com/authorize?code=fake",
            "https://soundcloud.com/signin",
            "https://accounts.google.com/o/oauth2/auth",
            "https://www.facebook.com/dialog/oauth",
            "https://appleid.apple.com/auth/authorize",
        ] {
            for popup in [false, true] {
                assert_eq!(destination(target, popup), Destination::SignIn);
            }
        }
        assert_eq!(destination("about:blank", true), Destination::SignIn);
        for target in [
            "https://127.0.0.1/",
            "http://soundcloud.com",
            "data:text/plain,abc",
            "javascript:test()",
            "https://example.org/a?code=fake",
            "https://x.example:8443/t",
            "https://soundcloud.com/a/s-private",
            "https://user@example.com",
            "https://soundcloud.com/x#token",
        ] {
            assert_eq!(destination(target, true), Destination::Block);
        }
        assert_eq!(destination(SITE, false), Destination::InApp);
        assert!(matches!(destination(SITE, true), Destination::External(_)));
    }

    #[test]
    fn never_open_web_windows_unattended() {
        let (sender, receiver) = sync_channel(1);
        assert!(!navigate(
            &sender,
            "https://external.example/a",
            false,
            false
        ));
        assert!(receiver.try_recv().is_err());
        assert!(!navigate(
            &sender,
            "https://soundcloud.com/signin",
            true,
            true
        ));
        assert!(!navigate(&sender, "https://other.example/", true, true));
        assert_eq!(receiver.try_recv().unwrap(), Destination::SignIn);
        assert!(receiver.try_recv().is_err());
    }
}
