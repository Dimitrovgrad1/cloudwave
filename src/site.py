"""Isolated GTK 3 window for Linux hosts that only have WebKitGTK 4.1."""
import ipaddress
import sys
from urllib.parse import urlsplit
import gi

gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import Gio, GLib, Gtk, WebKit2

GLib.set_prgname("io.github.cloudwave")
GLib.set_application_name("CloudWave")
window = Gtk.Window(title="SoundCloud · CloudWave")
window.set_icon_name("io.github.cloudwave")
window.set_default_size(int(sys.argv[1]), int(sys.argv[2]))
bar = Gtk.HeaderBar(title="soundcloud.com", show_close_button=True)
window.set_titlebar(bar)
back = Gtk.Button(label="←  CloudWave")
bar.pack_start(back)
login = Gtk.Button(label="Вход в CloudWave")
login.set_tooltip_text("Открыть настройки аккаунта CloudWave для входа в системном браузере")
bar.pack_end(login)
view = WebKit2.WebView()
if len(sys.argv) > 4 and sys.argv[4] == "direct":
    manager = view.get_context().get_website_data_manager()
    manager.set_network_proxy_settings(WebKit2.NetworkProxyMode.NO_PROXY, None)
reload = Gtk.Button.new_from_icon_name("view-refresh-symbolic", Gtk.IconSize.BUTTON)
bar.pack_start(reload)
body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
notice = Gtk.Box(spacing=8)
message = Gtk.Label()
accept = Gtk.Button(label="В браузере")
dismiss = Gtk.Button(label="Закрыть")
notice.pack_start(message, True, True, 8)
notice.pack_end(dismiss, False, False, 8)
notice.pack_end(accept, False, False, 0)
body.pack_start(notice, False, False, 0)
body.pack_end(view, True, True, 0)
window.add(body)
requested_login = False
pending = None
providers = {"accounts.google.com", "appleid.apple.com", "account.apple.com",
             "facebook.com", "www.facebook.com", "m.facebook.com", "web.facebook.com"}
auth_paths = {"login", "log-in", "sign-in", "signin", "connect", "auth",
              "authorize", "oauth", "oauth2", "register", "signup", "sign-up"}


def account(*_):
    global requested_login
    requested_login = True
    window.destroy()


def prompt(target, title):
    global pending
    if pending is None:
        pending = target
        message.set_text(title)
        notice.show()


def clear(*_):
    global pending
    pending = None
    notice.hide()


def external(*_):
    def done(_, result, *_user_data):
        try:
            Gio.AppInfo.launch_default_for_uri_finish(result)
        except GLib.Error:
            bar.set_subtitle("Не удалось открыть браузер")
    if pending:
        Gio.AppInfo.launch_default_for_uri_async(pending, None, None, done)
    clear()


def consider(action, popup):
    try:
        uri = action.get_request().get_uri() or ""
        if len(uri) > 4096 or any(ord(c) < 32 for c in uri):
            return False
        url = urlsplit(uri)
        host = url.hostname or ""
        blank = popup and uri in ("", "about:blank")
        if not blank:
            if (url.scheme != "https" or url.port not in (None, 443) or
                    url.username is not None or "." not in host or
                    host.endswith((".local", ".localhost", ".")) or
                    not host.isascii() or not all(c.isalnum() or c in ".-" for c in host)):
                return False
            try:
                ipaddress.ip_address(host)
                return False
            except ValueError:
                pass
        site = host == "soundcloud.com" or host.endswith(".soundcloud.com")
        auth = host == "secure.soundcloud.com" or bool(auth_paths.intersection(url.path.lower().split("/")))
        if blank or host in providers or (site and auth):
            if popup or action.is_user_gesture():
                prompt("https://soundcloud.com/signin", "Вход на сайт доступен в браузере")
        elif site and not popup:
            return True
        elif ((popup or action.is_user_gesture()) and not url.query and not url.fragment
              and "%" not in url.path and "/s-" not in url.path and len(host) <= 64
              and host.rsplit(".", 1)[-1].isalpha() and "\\" not in uri):
            prompt(uri, f"Открыть {host}?")
    except (ValueError, AttributeError):
        pass
    return False


def navigation(_, decision, kind):
    if kind == WebKit2.PolicyDecisionType.RESPONSE:
        return False
    if consider(decision.get_navigation_action(), kind == WebKit2.PolicyDecisionType.NEW_WINDOW_ACTION):
        return False
    decision.ignore()
    return True


def create(_, action):
    consider(action, True)
    return None


view.connect("decide-policy", navigation)
view.connect("create", create)
reload.connect("clicked", lambda *_: view.reload())
login.connect("clicked", account)
back.connect("clicked", lambda *_: window.destroy())
accept.connect("clicked", external)
dismiss.connect("clicked", clear)
window.connect("destroy", Gtk.main_quit)
window.show_all()
notice.hide()
def initial_page(uri):
    try:
        page = urlsplit(uri)
        return (len(uri) <= 4096 and page.scheme == "https"
                and page.netloc in ("soundcloud.com", "on.soundcloud.com")
                and not page.fragment and not auth_paths.intersection(page.path.lower().split("/"))
                and (not page.query or page.path == "/search/sounds" and page.query.startswith("q=")))
    except ValueError:
        return False


if sys.argv[3] == "test":
    assert initial_page("https://soundcloud.com/search/sounds?q=example")
    assert initial_page("https://soundcloud.com/artist/track")
    assert not initial_page("https://soundcloud.com.evil.example/user/track")
    assert not initial_page("https://soundcloud.com/login?code=x")
    # Exercise the fallback's policy without navigating or opening any site.
    class Action:
        def __init__(self, value):
            self.value = value

        def get_request(self):
            return self

        def get_uri(self):
            return self.value

        def is_user_gesture(self):
            return True

    assert consider(Action("https://soundcloud.com/discover"), False)
    assert not consider(Action("https://appleid.apple.com/auth/authorize?state=test"), True)
    assert pending == "https://soundcloud.com/signin"
    assert not consider(Action("https://example.org/a"), True)
    assert pending == "https://soundcloud.com/signin"
    clear()
    assert not consider(Action("file:///tmp/test"), True) and not pending
    GLib.timeout_add(450, window.destroy)
elif initial_page(sys.argv[3]):
    view.load_uri(sys.argv[3])
else:
    sys.exit(1)
Gtk.main()
sys.exit(32 if requested_login else 0)
