"""Isolated GTK 3 window for Linux hosts that only have WebKitGTK 4.1."""
import sys
from urllib.parse import urlsplit
import gi

gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import GLib, Gtk, WebKit2

GLib.set_prgname("io.github.cloudwave")
GLib.set_application_name("CloudWave")
window = Gtk.Window(title="SoundCloud · CloudWave")
window.set_icon_name("io.github.cloudwave")
window.set_default_size(int(sys.argv[1]), int(sys.argv[2]))
bar = Gtk.HeaderBar(title="soundcloud.com", show_close_button=True)
window.set_titlebar(bar)
back = Gtk.Button(label="←  CloudWave")
bar.pack_start(back)
view = WebKit2.WebView()
reload = Gtk.Button.new_from_icon_name("view-refresh-symbolic", Gtk.IconSize.BUTTON)
bar.pack_start(reload)
window.add(view)


def navigation(_, decision, kind):
    if kind == WebKit2.PolicyDecisionType.RESPONSE:
        return False
    try:
        url = urlsplit(decision.get_navigation_action().get_request().get_uri())
        if (kind == WebKit2.PolicyDecisionType.NAVIGATION_ACTION and
                url.scheme == "https" and url.port in (None, 443) and
                url.username is None and url.hostname and
                (url.hostname == "soundcloud.com" or url.hostname.endswith(".soundcloud.com"))):
            return False
    except ValueError:
        pass
    decision.ignore()
    return True


view.connect("decide-policy", navigation)
reload.connect("clicked", lambda *_: view.reload())
back.connect("clicked", lambda *_: window.destroy())
window.connect("destroy", Gtk.main_quit)
window.show_all()
if sys.argv[3] == "test":
    GLib.timeout_add(450, window.destroy)
else:
    view.load_uri("https://soundcloud.com/discover")
Gtk.main()
