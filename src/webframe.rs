//! Browser-style navigation uses the existing controls and destinations.
use super::*;

const CONTENT_WIDTH: i32 = 1240;

mod imp {
    use super::*;
    use gtk::subclass::prelude::*;
    #[derive(Default)]
    pub struct WebWidth;
    #[glib::object_subclass]
    impl ObjectSubclass for WebWidth {
        const NAME: &'static str = "CloudWaveWebWidth";
        type Type = super::WebWidth;
        type ParentType = gtk::Widget;
    }
    impl ObjectImpl for WebWidth {
        fn dispose(&self) {
            if let Some(child) = self.obj().first_child() {
                child.unparent()
            }
        }
    }
    impl WidgetImpl for WebWidth {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(child) = self.obj().first_child() else {
                return (0, 0, -1, -1);
            };
            child.measure(orientation, for_size)
        }
        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let Some(child) = self.obj().first_child() else {
                return;
            };
            let cap = self
                .obj()
                .root()
                .and_downcast::<gtk::Window>()
                .is_some_and(|w| w.has_css_class("soundcloud"));
            let inner = if cap { width.min(CONTENT_WIDTH) } else { width };
            let shift = gtk::gsk::Transform::new()
                .translate(&gtk::graphene::Point::new(((width - inner) / 2) as f32, 0.));
            child.allocate(inner, height, baseline, Some(shift))
        }
    }
}
glib::wrapper! {
    pub struct WebWidth(ObjectSubclass<imp::WebWidth>) @extends gtk::Widget,
        @implements gtk::Accessible,gtk::Buildable,gtk::ConstraintTarget;
}

// Allocating the child directly avoids large margins raising the window's minimum width.
pub fn center(w: &gtk::ApplicationWindow, child: &impl IsA<gtk::Widget>, grow: bool) -> WebWidth {
    let holder: WebWidth = glib::Object::new();
    holder.set_hexpand(true);
    holder.set_vexpand(grow);
    child.set_parent(&holder);
    w.connect_css_classes_notify(glib::clone!(
        #[weak]
        holder,
        move |_| holder.queue_allocate()
    ));
    holder
}

pub fn logo() -> gtk::DrawingArea {
    let mark = gtk::DrawingArea::builder()
        .content_width(48)
        .content_height(22)
        .valign(gtk::Align::Center)
        .build();
    mark.set_draw_func(move |w, c, width, height| {
        // Draw at device scale to keep the fine edges sharp on HiDPI screens.
        let scale = (width as f64 / 143.).min(height as f64 / 64.);
        c.translate(
            (width as f64 - 143. * scale) / 2.,
            (height as f64 - 64. * scale) / 2.,
        );
        c.scale(scale, scale);
        c.set_source_color(&w.color());
        c.move_to(70., 60.);
        c.line_to(70., 7.);
        c.curve_to(70., 3., 77., 0., 87., 0.);
        c.curve_to(102., 0., 115., 11., 118., 26.);
        c.curve_to(131., 22., 143., 32., 143., 45.);
        c.curve_to(143., 56., 134., 64., 123., 64.);
        c.line_to(74., 64.);
        c.curve_to(72., 64., 70., 62., 70., 60.);
        c.close_path();
        for (x, y, base) in [
            (3., 33., 57.),
            (13., 27., 63.),
            (23., 29., 64.),
            (33., 18., 64.),
            (42.5, 14., 64.),
            (52.5, 15., 64.),
            (62.5, 9., 64.),
        ] {
            let h = base - y;
            c.move_to(x - 1.6, y + 1.6);
            c.curve_to(x - 1.4, y - 0.6, x + 1.4, y - 0.6, x + 1.6, y + 1.6);
            c.curve_to(
                x + 3.8,
                y + h / 3.,
                x + 3.8,
                base - h / 3.,
                x + 1.6,
                base - 1.6,
            );
            c.curve_to(
                x + 1.4,
                base + 0.6,
                x - 1.4,
                base + 0.6,
                x - 1.6,
                base - 1.6,
            );
            c.curve_to(
                x - 3.8,
                base - h / 3.,
                x - 3.8,
                y + h / 3.,
                x - 1.6,
                y + 1.6,
            );
            c.close_path();
        }
        let _ = c.fill();
    });
    mark
}

pub fn links(
    header: &gtk::Box,
    app: &Rc<App>,
    theme: &gtk::Button,
    gear: &gtk::Button,
    placeholder: &gtk::Box,
    avatar: &gtk::Box,
) {
    let Some(win) = app.window.upgrade() else {
        return;
    };
    let upload = gtk::Button::with_label("Загрузить");
    upload.add_css_class("web-upload");
    upload.set_tooltip_text(Some("Загрузить трек на SoundCloud"));
    let login = gtk::Button::with_label("Войти");
    login.add_css_class("web-login");
    login.set_valign(gtk::Align::Center);
    login.connect_clicked(glib::clone!(
        #[weak]
        app,
        move |_| app.edit_settings()
    ));
    let bell = glyph_button(
        "preferences-system-notifications-symbolic",
        "Уведомления SoundCloud",
        "web-tool",
    );
    let inbox = glyph_button("mail-unread-symbolic", "Сообщения SoundCloud", "web-tool");
    for (b, path) in [
        (&upload, "upload"),
        (&bell, "notifications"),
        (&inbox, "messages"),
    ] {
        b.connect_clicked(glib::clone!(
            #[weak]
            app,
            move |_| {
                let url = Url::parse(&format!("https://soundcloud.com/{path}")).unwrap();
                open_url(&url, &app.player.status)
            }
        ));
    }
    let more = gtk::MenuButton::builder()
        .child(&gtk::Label::new(Some("•••")))
        .tooltip_text("Ещё · Настройки CloudWave")
        .valign(gtk::Align::Center)
        .build();
    more.add_css_class("web-more");
    let pop = gtk::Popover::new();
    let list = column(2);
    let shortcut = |title: &str, b: &gtk::Button| {
        let item = gtk::Button::with_label(title);
        b.bind_property("sensitive", &item, "sensitive")
            .sync_create()
            .build();
        item.connect_clicked(glib::clone!(
            #[weak]
            pop,
            #[weak]
            b,
            move |_| {
                pop.popdown();
                b.emit_clicked()
            }
        ));
        list.append(&item);
        item
    };
    shortcut("Настройки CloudWave", gear);
    shortcut("Сменить тему", theme);
    let profile = shortcut("Мой профиль", &app.settings);
    let upload_link = shortcut("Загрузить трек", &upload);
    let notifications = shortcut("Уведомления", &bell);
    let messages = shortcut("Сообщения", &inbox);
    shortcut("Назад · Alt + ←", &app.back_button);
    shortcut("Вперёд · Alt + →", &app.forward_button);
    pop.set_child(Some(&list));
    more.set_popover(Some(&pop));
    header.insert_child_after(&upload, Some(placeholder));
    header.insert_child_after(&login, Some(&upload));
    header.insert_child_after(&bell, Some(avatar));
    header.insert_child_after(&inbox, Some(&bell));
    header.insert_child_after(&more, Some(&inbox));
    let render = Rc::new(glib::clone!(
        #[weak]
        app,
        #[weak]
        win,
        #[weak]
        avatar,
        #[weak]
        theme,
        #[weak]
        gear,
        move || {
            let web = win.has_css_class("soundcloud");
            let private = app.player.prefs.borrow().streamer;
            let account = !private && app.signed_in();
            let compact = win.has_css_class("compact");
            let narrow = win.has_css_class("small-window");
            upload.set_visible(web && !narrow);
            login.set_visible(web && !account && !private);
            bell.set_visible(web && account && !narrow);
            inbox.set_visible(web && account && !narrow);
            profile.set_visible(account);
            upload_link.set_visible(narrow);
            notifications.set_visible(narrow && account);
            messages.set_visible(narrow && account);
            more.set_visible(web);
            avatar.set_visible(!web || account);
            if let Some(face) = app.settings.child() {
                let n = if web { 28 } else { 40 };
                face.set_size_request(n, n)
            }
            for b in [&app.back_button, &app.forward_button, &theme, &gear] {
                b.set_visible(!web)
            }
            if !web {
                app.query.set_placeholder_text(Some(if compact {
                    "Поиск"
                } else {
                    "Поиск в SoundCloud"
                }))
            }
        }
    ));
    render();
    let r = render.clone();
    win.connect_css_classes_notify(move |_| r());
    let r = render.clone();
    app.settings.connect_child_notify(move |_| {
        let r = r.clone();
        glib::idle_add_local_once(move || r());
    });
    app.settings.connect_visible_notify(move |_| render());
}
