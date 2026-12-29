use super::*;
const STYLES: [(&str, &str, &str, &str, &str, &str, &str); 8] = [
    (
        "classic",
        "SoundCloud · Светлая",
        "#FFFFFF",
        "#FFFFFF",
        "#FFFFFF",
        "#121212",
        "#FF5500",
    ),
    (
        "sc-dark",
        "SoundCloud · Тёмная",
        "#121212",
        "#303030",
        "#121212",
        "#FFFFFF",
        "#FF5500",
    ),
    (
        "modern",
        "CloudWave Modern",
        "#0c0c0c",
        "#222222",
        "#353535",
        "#fafafa",
        "#c9efff",
    ),
    (
        "minimal", "Minimal", "#161616", "#191919", "#222222", "#eeeeee", "#ddddee",
    ),
    (
        "oled",
        "OLED Black",
        "#000000",
        "#090909",
        "#101010",
        "#ffffff",
        "#92efff",
    ),
    (
        "catppuccin",
        "Catppuccin",
        "#1e1e2e",
        "#313244",
        "#181825",
        "#cdd6f4",
        "#cba6f7",
    ),
    (
        "dracula", "Dracula", "#282a36", "#44475a", "#21222c", "#f8f8f2", "#ff79c6",
    ),
    (
        "nord", "Nord", "#2e3440", "#3b4252", "#434c5e", "#eceff4", "#88c0d0",
    ),
];
pub fn css() -> String {
    let mut css = include_str!("style.css").to_owned();
    // Expand tokens at load time, including on GTK versions before CSS variables.
    for rule in include_str!("design.css").trim().split_terminator('}') {
        if !rule.contains("var(--cw-") {
            css.push_str(rule);
            css.push('}');
            continue;
        }
        for (name, _, bg, surface, header, fg, accent) in STYLES {
            let rule = rule
                .replace(".cloudwave", &format!(".cloudwave.{name}"))
                .replace("var(--cw-bg)", bg)
                .replace("var(--cw-surface)", surface)
                .replace("var(--cw-header)", header)
                .replace("var(--cw-fg)", fg)
                .replace("var(--cw-accent)", accent);
            css.push_str(&rule);
            css.push('}');
        }
    }
    css.push_str(include_str!("webframe.css"));
    css.push_str(include_str!("webhome.css"));
    css.push_str(include_str!("webplayer.css"));
    css
}
fn config(k: &str, v: &str) {
    if cfg!(test) {
        return;
    }
    let dir = glib::user_config_dir().join("cloudwave");
    let _ = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join(k), v));
}
pub fn apply(w: &impl IsA<gtk::Widget>, name: &str) {
    // All layout observers must see the final palette in a single notification.
    // In particular, switching between both SoundCloud styles keeps the EQ in place.
    let _changes = w.freeze_notify();
    let name = if valid(name) { name } else { "modern" };
    for (class, ..) in STYLES {
        w.remove_css_class(class)
    }
    for class in ["light", "soundcloud", "palette", "dynamic"] {
        w.remove_css_class(class)
    }
    if name == "classic" {
        w.add_css_class("light")
    }
    if matches!(name, "classic" | "sc-dark") {
        w.add_css_class("soundcloud")
    } else if name != "minimal" {
        w.add_css_class("dynamic")
    }
    w.add_css_class(name);
    if !matches!(name, "modern" | "light") {
        w.add_css_class("palette")
    }
    w.queue_draw();
}
pub fn title(name: &str) -> &str {
    STYLES.iter()
        .find(|style| style.0 == name)
        .map_or("Светлая", |style| style.1)
}
pub fn valid(name: &str) -> bool {
    name == "light" || STYLES.iter().any(|(s, ..)| *s == name)
}
pub fn current(w: &gtk::ApplicationWindow) -> &'static str {
    STYLES
        .iter()
        .find(|(class, ..)| w.has_css_class(class))
        .map(|s| s.0)
        .unwrap_or(if w.has_css_class("light") {
            "light"
        } else {
            "modern"
        })
}
pub fn inherit(w: &gtk::ApplicationWindow, dialog: &gtk::Window) {
    apply(dialog, current(w));
}
pub fn init(w: &gtk::ApplicationWindow, b: &gtk::Button, connect: bool) {
    let read = |k: &str| {
        connect
            .then(|| {
                std::fs::read_to_string(glib::user_config_dir().join("cloudwave").join(k)).ok()
            })
            .flatten()
            .unwrap_or_default()
    };
    apply(w, &read("theme"));
    if matches!(read("wave").as_str(), "bouncy" | "playable") {
        w.add_css_class(&read("wave"))
    }
    b.set_label(if w.has_css_class("light") {
        "☾"
    } else {
        "☼"
    });
    w.connect_css_classes_notify(glib::clone!(
        #[weak]
        b,
        move |w| {
            b.set_label(if w.has_css_class("light") {
                "☾"
            } else {
                "☼"
            });
        }
    ));
    b.connect_clicked(glib::clone!(
        #[weak]
        w,
        move |b| {
            let name = match (w.has_css_class("soundcloud"), w.has_css_class("light")) {
                (true, true) => "sc-dark",
                (true, false) => "classic",
                (false, true) => "modern",
                _ => "light",
            };
            apply(&w, name);
            b.set_label(if w.has_css_class("light") {
                "☾"
            } else {
                "☼"
            });
            if connect {
                config("theme", name)
            }
        }
    ));
}
pub fn cards(w: &gtk::ApplicationWindow, d: &gtk::Window, content: &gtk::Box) {
    let themes = column(8);
    themes.append(&label("Оформление", "pref-heading"));
    let grid = gtk::Grid::new();
    grid.set_column_homogeneous(true);
    grid.set_row_spacing(6);
    grid.set_column_spacing(6);
    for (i, (name, title, bg, surface, header, fg, accent)) in STYLES.into_iter().enumerate() {
        let b = gtk::Button::new();
        let box_ = column(5);
        let preview = gtk::DrawingArea::new();
        preview.set_content_height(if i < 4 { 56 } else { 20 });
        preview.set_draw_func(move |_, c, w, h| {
            let rect = |x: f64, y: f64, a: f64, b: f64, s: &str| {
                c.set_source_color(&gdk::RGBA::parse(s).unwrap());
                c.rectangle(x * w as f64, y * h as f64, a * w as f64, b * h as f64);
                let _ = c.fill();
            };
            rect(0., 0., 1., 1., bg);
            rect(0., 0., 1., 0.22, header);
            rect(0., 0., 0.15, 0.22, accent);
            rect(0.3, 0.08, 0.5, 0.06, fg);
            rect(0., 0.8, 1., 0.2, surface);
            rect(0.1, 0.88, 0.5, 0.05, accent);
            if i < 4 {
                for j in 0..4 {
                    let x = 0.05 + j as f64 * 0.23;
                    rect(
                        x,
                        0.3,
                        0.19,
                        0.32,
                        if surface == bg { "#eaeaea" } else { surface },
                    );
                    rect(x, 0.66, 0.12, 0.04, fg)
                }
            }
        });
        box_.append(&preview);
        let text = label(title, "body");
        text.set_wrap(true);
        text.set_max_width_chars(21);
        let caption = row(4);
        text.set_hexpand(true);
        caption.append(&text);
        let selected = gtk::Image::from_icon_name("object-select-symbolic");
        selected.set_tooltip_text(Some("Текущая тема"));
        selected.set_visible(d.has_css_class(name));
        d.connect_css_classes_notify(glib::clone!(
            #[weak]
            selected,
            move |dialog| selected.set_visible(dialog.has_css_class(name))
        ));
        caption.append(&selected);
        box_.append(&caption);
        b.set_child(Some(&box_));
        grid.attach(&b, i as i32 % 2, i as i32 / 2, 1, 1);
        b.connect_clicked(glib::clone!(
            #[weak]
            w,
            #[weak]
            d,
            move |_| {
                apply(&w, name);
                apply(&d, name);
                config("theme", name)
            }
        ));
    }
    themes.append(&grid);
    content.append(&themes);
    let wave = gtk::DropDown::from_strings(&["Classic", "Playable", "Bouncy"]);
    wave.set_selected(if w.has_css_class("bouncy") {
        2
    } else if w.has_css_class("playable") {
        1
    } else {
        0
    });
    wave.connect_selected_notify(glib::clone!(
        #[weak]
        w,
        move |b| {
            let name = ["classic-wave", "playable", "bouncy"][b.selected() as usize];
            for c in ["playable", "bouncy", "classic-wave"] {
                w.remove_css_class(c)
            }
            w.add_css_class(name);
            w.queue_draw();
            config("wave", name)
        }
    ));
    let wave_row = row(8);
    let wave_label = label("Звуковая волна", "track-title");
    wave_label.set_hexpand(true);
    wave_row.append(&wave_label);
    wave_row.append(&wave);
    content.append(&wave_row);
}

pub fn track_banner(top: &gtk::Box, art: &gtk::Overlay) -> gtk::Overlay {
    let panel = gtk::Overlay::new();
    let background = gtk::DrawingArea::new();
    panel.set_child(Some(&background));
    panel.add_overlay(top);
    panel.set_measure_overlay(top, true);
    if let Some(pic) = art.last_child().and_downcast::<gtk::Picture>() {
        let update = glib::clone!(
            #[weak]
            background,
            move |p: &gtk::Picture| {
                let Some(t) = p.paintable().and_downcast::<gdk::Texture>() else {
                    return;
                };
                let Some(pixels) = gdk::pixbuf_get_from_texture(&t)
                    .and_then(|b| b.scale_simple(2, 1, gtk::gdk_pixbuf::InterpType::Bilinear))
                else {
                    return;
                };
                background.set_draw_func(move |w, c, width, height| {
                    let light = w
                        .root()
                        .and_downcast::<gtk::Window>()
                        .is_some_and(|win| win.has_css_class("light"));
                    let grad = gtk::cairo::LinearGradient::new(0., 0., width as f64, height as f64);
                    for (i, p) in pixels
                        .read_pixel_bytes()
                        .chunks_exact(pixels.n_channels() as usize)
                        .take(2)
                        .enumerate()
                    {
                        let v = |x: usize| {
                            if light {
                                0.68 + p[x] as f64 / 820.
                            } else {
                                0.04 + p[x] as f64 / 680.
                            }
                        };
                        grad.add_color_stop_rgb(i as f64, v(0), v(1), v(2));
                    }
                    let _ = c.set_source(&grad);
                    let _ = c.paint();
                })
            }
        );
        update(&pic);
        pic.connect_paintable_notify(update);
    }
    panel
}
impl App {
    pub fn profile_banner(self: &Rc<Self>, top: &gtk::Box, user: &soundcloud::User) {
        let overlay = gtk::Overlay::new();
        let photo = gtk::Picture::new();
        photo.set_can_shrink(true);
        photo.set_content_fit(gtk::ContentFit::Cover);
        let path = self.library.borrow().path.with_file_name("banner.png");
        if path.exists() {
            photo.set_filename(Some(&path))
        }
        overlay.set_child(Some(&column(0)));
        overlay.add_overlay(&photo);
        overlay.add_overlay(top);
        overlay.set_measure_overlay(top, true);
        top.add_css_class("profile-banner");
        overlay.set_overflow(gtk::Overflow::Hidden);
        let actions = column(4);
        let change = gtk::Button::with_label("Сменить баннер на устройстве");
        actions.append(&change);
        if let Some(url) = user.permalink_url.as_deref().and_then(browse::artist_url) {
            let edit = original::web_button(self, "Профиль на SoundCloud", url.clone());
            edit.set_tooltip_text(Some("Открыть профиль в CloudWave и выбрать Edit. У сайта отдельный вход."));
            let external = self.external(&url);
            external.set_label("Открыть в браузере ↗");
            actions.append(&external);
            actions.append(&edit)
        }
        top.append(&actions);
        change.connect_clicked(glib::clone!(
            #[weak(rename_to=app)]
            self,
            #[weak]
            photo,
            move |button| {
                let file = gtk::FileDialog::builder().title("Баннер профиля").build();
                let path = path.clone();
                let button = button.clone();
                file.open(
                    app.window.upgrade().as_ref(),
                    gio::Cancellable::NONE,
                    move |result| {
                        let Ok(f) = result else { return };
                        let Some(src) = f.path() else { return };
                        let path = path.clone();
                        glib::spawn_future_local(async move {
                            let result = gio::spawn_blocking(move || {
                                let p = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(
                                    src, 1800, 600, true,
                                )
                                .ok()?;
                                std::fs::create_dir_all(path.parent()?).ok()?;
                                let bytes = p.save_to_bufferv("png", &[]).ok()?;
                                gio::File::for_path(&path)
                                    .replace_contents(
                                        &bytes,
                                        None,
                                        false,
                                        gio::FileCreateFlags::PRIVATE,
                                        gio::Cancellable::NONE,
                                    )
                                    .ok()?;
                                gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok()
                            })
                            .await;
                            if let Ok(Some(texture)) = result {
                                photo.set_paintable(Some(&texture))
                            } else {
                                button.set_label("Не удалось сохранить баннер")
                            }
                        });
                    },
                );
            }
        ));
        self.details.append(&overlay);
    }
}
