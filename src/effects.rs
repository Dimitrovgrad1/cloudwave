use super::*;
#[cfg(test)]
use gtk::gdk_pixbuf::Pixbuf;

const BANDS: [i32; 10] = [31, 60, 120, 250, 500, 1000, 2000, 4000, 8000, 16000];
type Gains = [i8; 10];

fn filter(gains: Gains) -> String {
    if gains == [0; 10] {
        return String::new();
    }
    let headroom = gains.into_iter().max().unwrap().max(0);
    let mut af = format!("lavfi=[volume=-{headroom}dB");
    for (hz, g) in BANDS.into_iter().zip(gains) {
        if g != 0 {
            af.push_str(&format!(",equalizer=f={hz}:t=q:w=1:g={g}"));
        }
    }
    af.push_str(",alimiter=limit=0.95:level=0]");
    af
}

pub fn equalizer(player: &Rc<Player>) -> gtk::MenuButton {
    let menu = gtk::MenuButton::builder()
        .label("EQ")
        .tooltip_text("Эквалайзер")
        .valign(gtk::Align::Center)
        .build();
    let pop = gtk::Popover::new();
    menu.set_popover(Some(&pop));
    let body = column(10);
    body.add_css_class("eq");
    pop.set_child(Some(&body));
    let status = label("Эквалайзер", "section-title");
    body.append(&status);
    let sliders = row(5);
    body.append(&sliders);
    let presets = gtk::DropDown::from_strings(&[
        "Flat",
        "Bass Boost",
        "Electronic",
        "Hip-Hop",
        "Rock",
        "Vocal",
        "Custom",
    ]);
    body.append(&presets);
    let quick = row(8);
    for (i, name) in ["Flat", "Bass Boost", "Vocal"].iter().enumerate() {
        let b = gtk::Button::with_label(name);
        let c = presets.clone();
        b.connect_clicked(move |_| c.set_selected([0, 1, 5][i]));
        quick.append(&b)
    }
    body.append(&quick);
    let gains = Rc::new(Cell::new(player.prefs.borrow().eq));
    let weak = Rc::downgrade(player);
    let apply = Rc::new(move |values: Gains, manual: bool| {
        if let Some(p) = weak.upgrade() {
            p.configure(|s| {
                s.eq = values;
                if manual {
                    s.custom = values
                }
            })
        }
    });
    let mut bands = Vec::new();
    let changing = Rc::new(Cell::new(false));
    for (i, hz) in BANDS.into_iter().enumerate() {
        let band = column(5);
        let number = label(&format!("{:+}", gains.get()[i]), "subtitle");
        number.set_xalign(0.5);
        band.append(&number);
        let slider = gtk::Scale::with_range(gtk::Orientation::Vertical, -10., 10., 1.);
        slider.set_inverted(true);
        slider.set_round_digits(0);
        slider.set_size_request(38, 150);
        slider.set_value(gains.get()[i].into());
        slider.set_tooltip_text(Some(&format!("{hz} Гц")));
        slider.add_mark(0., gtk::PositionType::Left, None);
        let state = gains.clone();
        let apply = apply.clone();
        let changing = changing.clone();
        let chooser = presets.downgrade();
        slider.connect_value_changed(move |s| {
            let mut values = state.get();
            values[i] = s.value().round() as i8;
            number.set_label(&format!("{:+}", values[i]));
            state.set(values);
            if !changing.get() {
                apply(values, true);
                if let Some(c) = chooser.upgrade() {
                    changing.set(true);
                    c.set_selected(6);
                    changing.set(false)
                }
            }
        });
        band.append(&slider);
        bands.push(slider);
        let caption = label(
            &if hz >= 1000 {
                format!("{}k", hz / 1000)
            } else {
                hz.to_string()
            },
            "subtitle",
        );
        caption.set_xalign(0.5);
        band.append(&caption);
        sliders.append(&band);
    }
    let curves = [
        [0; 10],
        [7, 6, 4, 2, 0, -1, 0, 1, 1, 0],
        [4, 5, 2, 0, -2, 1, 2, 4, 5, 3],
        [6, 5, 3, 1, -1, 0, 1, 2, 2, 1],
        [4, 3, 1, -1, -2, 1, 3, 4, 3, 2],
        [-4, -3, -2, -1, 1, 3, 4, 2, 0, -1],
    ];
    let update = Rc::new(move |v: Gains| {
        changing.set(true);
        for (w, n) in bands.iter().zip(v) {
            w.set_value(n.into())
        }
        changing.set(false)
    });
    let sync = update.clone();
    let weak = Rc::downgrade(player);
    let choice = presets.downgrade();
    pop.connect_show(move |_| {
        if let (Some(p), Some(c)) = (weak.upgrade(), choice.upgrade()) {
            let v = p.prefs.borrow().eq;
            sync(v);
            c.set_selected(curves.iter().position(|a| *a == v).unwrap_or(6) as u32)
        }
    });
    let weak = Rc::downgrade(player);
    presets.connect_selected_notify(move |w| {
        if let Some(p) = weak.upgrade() {
            let v = curves
                .get(w.selected() as usize)
                .copied()
                .unwrap_or(p.prefs.borrow().custom);
            update(v);
            apply(v, false)
        }
    });
    menu
}

pub fn tint(texture: &gdk::Texture) -> Option<String> {
    let p = gdk::pixbuf_get_from_texture(texture)?.scale_simple(
        24,
        24,
        gtk::gdk_pixbuf::InterpType::Bilinear,
    )?;
    let pixels = p.read_pixel_bytes();
    let mut bins = [[0u32; 4]; 64];
    for row in pixels.chunks(p.rowstride() as usize) {
        for c in row.chunks_exact(p.n_channels() as usize).take(24) {
            if c.get(3).is_some_and(|a| *a < 100) {
                continue;
            }
            let hi = *c[..3].iter().max()?;
            let lo = *c[..3].iter().min()?;
            let score = 1 + u32::from(hi - lo) / 8;
            let index = (c[0] >> 6) * 16 + (c[1] >> 6) * 4 + (c[2] >> 6);
            let bin = &mut bins[index as usize];
            bin[3] += score;
            for k in 0..3 {
                bin[k] += u32::from(c[k]) * score;
            }
        }
    }
    let b = bins.iter().max_by_key(|b| b[3])?;
    if b[3] == 0 {
        return None;
    }
    let [r, g, b, _] = b.map(|x| x / b[3]);
    let rgb = |base, f| {
        format!(
            "rgb({},{},{})",
            base + r * f / 100,
            base + g * f / 100,
            base + b * f / 100
        )
    };
    Some(format!(
        ".cloudwave.dynamic .player-bar {{ background: linear-gradient(110deg,{},{} 65%,{});border-color:{}; }} .cloudwave.dynamic .player-bar scale highlight, .cloudwave.dynamic .player-bar button.play {{background:{};}}",
        rgb(16, 35),
        rgb(14, 11),
        rgb(16, 24),
        rgb(70, 50),
        rgb(155, 39)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters_and_color() {
        assert_eq!(filter([0; 10]), "");
        assert!(
            filter([0, 5, 0, 0, 0, 0, 0, 0, -2, 0])
                .contains("volume=-5dB,equalizer=f=60:t=q:w=1:g=5,equalizer=f=8000:t=q:w=1:g=-2")
        );
        let p = Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 2, 2).unwrap();
        p.fill(0xff0000ff);
        assert!(
            tint(&gdk::Texture::for_pixbuf(&p))
                .unwrap()
                .contains("rgb(105,16,16)")
        );
    }
}
pub fn chain(s: &settings::Settings, visual: bool) -> String {
    let mut af = vec![];
    let eq = filter(s.eq);
    if !eq.is_empty() {
        af.push(eq)
    }
    let mut fx = vec![];
    match s.effect {
        1 => fx.push("aecho=0.8:0.72:60|110|185:0.3|0.19|0.12".into()),
        3 => fx.push("apulsator=hz=0.12:amount=0.85:mode=sine".into()),
        4 => fx.push("bass=g=7:f=95,alimiter=limit=0.95:level=0".into()),
        _ => {}
    }
    if s.lufs {
        fx.push(format!(
            "loudnorm=I={}:TP=-1.5:LRA=11,aresample=48000",
            s.target
        ))
    }
    if s.mono {
        fx.push("aformat=channel_layouts=mono".into())
    }
    if !fx.is_empty() {
        af.push(format!("lavfi=[{}]", fx.join(",")))
    }
    if visual {
        af.push("@fft:lavfi=[aformat=channel_layouts=stereo,asplit=2[main][b];[b]pan=mono|c0=0.5*c0+0.5*c1,acrossover=split=75 150 300 600 1200 2400 4800 9600[l0][l1][l2][l3][l4][l5][l6][l7][l8];[main][l0][l1][l2][l3][l4][l5][l6][l7][l8]amerge=inputs=10,aspectralstats=win_size=2048:overlap=0.5,pan=stereo|c0=c0|c1=c1]".into())
    }
    af.join(",")
}
pub fn apply(m: &libmpv2::Mpv, s: &settings::Settings, visual: bool) -> Result<(), &'static str> {
    m.set_property("audio-device", s.device.as_str())
        .map_err(|_| "Устройство вывода недоступно")?;
    m.set_property("audio-pitch-correction", !matches!(s.effect, 1 | 2))
        .map_err(|_| "Не удалось изменить высоту звука")?;
    m.set_property("speed", s.rate())
        .map_err(|_| "Не удалось изменить скорость")?;
    m.set_property("gapless-audio", if s.gapless { "yes" } else { "no" })
        .map_err(|_| "Не удалось применить Gapless")?;
    m.set_property("af", chain(s, visual).as_str())
        .map_err(|_| "Не удалось применить аудиофильтры")
}
