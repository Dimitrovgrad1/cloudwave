use super::*;
use gtk::gdk_pixbuf::Pixbuf;

// SoundCloud's PNG masks may have either transparent peaks or a transparent background.
fn levels(image: &Pixbuf) -> Vec<f64> {
    let bytes = image.read_pixel_bytes();
    let data = bytes.as_ref();
    let stride = image.rowstride() as usize;
    let channels = image.n_channels() as usize;
    let h = image.height() as usize;
    let w = image.width() as usize;
    let value =
        |x: usize, y: usize| data[y * stride + x * channels + if channels == 4 { 3 } else { 0 }];
    let edge = value(0, 0);
    (0..w)
        .map(|x| {
            let span = (0..h).filter(|&y| value(x, y).abs_diff(edge) > 30).count();
            span as f64 / h as f64
        })
        .collect()
}
fn decode_wave(bytes: Vec<u8>) -> Option<Vec<f64>> {
    #[derive(serde::Deserialize)]
    struct Peaks {
        height: f64,
        samples: Vec<f64>,
    }
    if let Ok(peaks) = serde_json::from_slice::<Peaks>(&bytes) {
        if peaks.height <= 0. || peaks.samples.is_empty() {
            return None;
        }
        return Some(
            peaks
                .samples
                .iter()
                .map(|n| (n / peaks.height).clamp(0., 1.))
                .collect(),
        );
    }
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes));
    let image =
        Pixbuf::from_stream_at_scale(&stream, 1600, 140, false, gio::Cancellable::NONE).ok()?;
    Some(levels(&image))
}

#[cfg(test)]
#[test]
fn waveform_normalizes_samples_and_rejects_empty_data() {
    assert_eq!(
        decode_wave(br#"{"height":100,"samples":[0,25,100,150]}"#.to_vec()).unwrap(),
        [0., 0.25, 1., 1.]
    );
    assert!(decode_wave(br#"{"height":0,"samples":[2]}"#.to_vec()).is_none());
    assert!(decode_wave(vec![]).is_none());
}

#[derive(Clone, Default)]
pub struct Markers {
    layer: gtk::Overlay,
    points: Rc<RefCell<Vec<(f64, gtk::Overlay)>>>,
    duration: u64,
}
impl Markers {
    pub fn add(&self, app: &App, song: &Song, page: &soundcloud::Comments) {
        if self.duration == 0 {
            return;
        }
        for c in &page.collection {
            let Some(ms) = c.timestamp.filter(|n| *n <= self.duration) else {
                continue;
            };
            let Some(user) = &c.user else { continue };
            let f = ms as f64 / self.duration as f64;
            let w = app.artwork(user.avatar_url.as_deref().and_then(cdn_url), 22);
            w.set_tooltip_text(Some(&format!(
                "{}  ·  {}\n{}",
                format_duration(ms),
                user.username,
                c.body
            )));
            w.set_cursor_from_name(Some("pointer"));
            let click = gtk::GestureClick::new();
            click.connect_released(glib::clone!(
                #[weak(rename_to=p)]
                app.player,
                #[strong]
                song,
                move |_, _, _, _| p.seek_song(&song, ms as f64 / 1000.)
            ));
            w.add_controller(click);
            self.layer.add_overlay(&w);
            self.points.borrow_mut().push((f, w));
        }
        if let Some(area) = self.layer.child() {
            area.queue_draw()
        }
    }
}
impl App {
    pub fn waveform(&self, track: &Track, song: &Song) -> (gtk::Box, Markers) {
        let strip = column(2);
        let area = gtk::DrawingArea::new();
        area.set_content_height(74);
        area.set_hexpand(true);
        let times = row(8);
        let pos = label("0:00", "subtitle");
        pos.set_hexpand(true);
        times.append(&pos);
        let duration = track.duration.unwrap_or_default();
        times.append(&label(&format_duration(duration), "subtitle"));
        let markers = Markers {
            duration,
            ..Default::default()
        };
        let overlay = &markers.layer;
        overlay.set_child(Some(&area));
        let points = markers.points.clone();
        overlay.connect_get_child_position(move |layer, child| {
            let points = points.borrow();
            let (f, _) = points
                .iter()
                .find(|(_, w)| w.upcast_ref::<gtk::Widget>() == child)?;
            let x = (f * (layer.width() - 22).max(0) as f64).round() as i32;
            Some(gdk::Rectangle::new(x, layer.height() - 22, 22, 22))
        });
        strip.append(overlay);
        strip.append(&times);
        let samples = Rc::new(RefCell::new(Vec::<f64>::new()));
        if let Some(url) = track.waveform_url.as_deref().and_then(cdn_url) {
            let weak = area.downgrade();
            let samples = samples.clone();
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || {
                    #[cfg(test)]
                    if url.as_str() == "https://wave.sndcdn.com/offline-test.json" {
                        let values: Vec<_> = (0..280)
                            .map(|i| {
                                let x = i as f64;
                                ((0.15 + 0.8 * (x * 0.057).sin().abs())
                                    * (0.5 + 0.5 * (x * 1.17).cos().abs())
                                    * 100.) as u32
                            })
                            .collect();
                        return decode_wave(
                            serde_json::to_vec(&serde_json::json!({"height":100,"samples":values}))
                                .ok()?,
                        );
                    }
                    decode_wave(soundcloud::fetch_cdn(url, true)?)
                })
                .await;
                if let (Ok(Some(data)), Some(area)) = (result, weak.upgrade()) {
                    samples.replace(data);
                    area.queue_draw();
                }
            });
        }
        let fraction = Rc::new(Cell::new(0.0));
        let refresh = glib::clone!(
            #[weak]
            area,
            #[weak]
            pos,
            #[strong]
            fraction,
            #[strong]
            song,
            #[weak(rename_to=p)]
            self.player,
            move || {
                let ms = (p.position_for(&song.url) * 1000.) as u64;
                pos.set_label(&format_duration(ms));
                fraction.set(ms as f64 / duration.max(1) as f64);
                area.queue_draw();
            }
        );
        refresh();
        let id = self.player.seek.connect_value_changed(move |_| refresh());
        let seek = self.player.seek.downgrade();
        let id = Cell::new(Some(id));
        area.connect_destroy(move |_| {
            if let (Some(seek), Some(id)) = (seek.upgrade(), id.take()) {
                seek.disconnect(id);
            }
        });
        let hover = Rc::new(Cell::new(None::<f64>));
        let points = markers.points.clone();
        let pointer = hover.clone();
        area.set_draw_func(move |area, ctx, w, h| {
            let root = area.root().and_downcast::<gtk::Window>();
            let mode = |name| root.as_ref().is_some_and(|r| r.has_css_class(name));
            let bouncy = mode("bouncy");
            let n = (w / if mode("playable") { 3 } else { 4 }).max(1) as usize;
            let data = samples.borrow();
            let color = area.color();
            let mut bins = [0u32; 48];
            for (f, _) in points.borrow().iter() {
                bins[(*f * 47.) as usize] += 1
            }
            let peak = (*bins.iter().max().unwrap()).max(1) as f64;
            let baseline = h as f64 * 0.66;
            if bouncy {
                ctx.set_line_cap(gtk::cairo::LineCap::Round)
            }
            ctx.set_line_width(if mode("playable") { 2. } else { 2.8 });
            for i in 0..n {
                let x = (i as f64 + 0.5) / n as f64;
                let amp = data
                    .get((x * data.len() as f64) as usize)
                    .copied()
                    .unwrap_or(0.03);
                let heat = bins[i * 48 / n] as f64 / peak;
                let progress = fraction.get();
                let pulse = if bouncy && progress > 0. {
                    1. + 0.32 * (1. - (x - progress).abs() * 30.).max(0.)
                } else {
                    1.
                };
                let a = (amp * pulse).clamp(0.02, 1.);
                let px = x * w as f64;
                for (offset, alpha) in [
                    (-a * (baseline - 5.), 1.),
                    (a * (h as f64 - baseline - 2.), 0.42),
                ] {
                    if x <= progress || pointer.get().is_some_and(|f| x <= f) {
                        ctx.set_source_rgba(
                            1.,
                            0.333,
                            0.,
                            alpha * if x <= progress { 1. } else { 0.5 },
                        );
                    } else {
                        ctx.set_source_rgba(
                            color.red() as f64,
                            color.green() as f64,
                            color.blue() as f64,
                            alpha * 0.53,
                        )
                    }
                    ctx.move_to(px, baseline + offset.signum());
                    ctx.line_to(px, baseline + offset);
                    let _ = ctx.stroke();
                }
                ctx.set_source_rgba(1., 0.23, 0., (heat * 0.8 + amp.powi(3) * 0.45).min(1.));
                ctx.rectangle(px - 2., 0., 4., 3.);
                let _ = ctx.fill();
            }
        });
        if duration > 0 {
            area.set_cursor_from_name(Some("pointer"));
            let motion = gtk::EventControllerMotion::new();
            let hint = label("", "subtitle");
            times.insert_child_after(&hint, Some(&pos));
            let update = glib::clone!(
                #[weak]
                area,
                #[weak]
                hint,
                #[strong]
                hover,
                move |x: f64| {
                    let f = (x / area.width().max(1) as f64).clamp(0., 1.);
                    hover.set(Some(f));
                    hint.set_label(&format_duration((f * duration as f64) as u64));
                    area.queue_draw();
                }
            );
            motion.connect_motion(glib::clone!(
                #[strong]
                update,
                move |_, x, _| update(x)
            ));
            motion.connect_leave(glib::clone!(
                #[weak]
                area,
                #[weak]
                hint,
                move |_| {
                    hover.set(None);
                    hint.set_label("");
                    area.queue_draw()
                }
            ));
            area.add_controller(motion);
            let drag = gtk::GestureDrag::new();
            drag.connect_drag_update(move |g, dx, _| {
                if let Some((x, _)) = g.start_point() {
                    update(x + dx)
                }
            });
            drag.connect_drag_end(glib::clone!(
                #[weak]
                area,
                #[strong]
                song,
                #[weak(rename_to=p)]
                self.player,
                move |g, dx, _| {
                    if let Some((x, _)) = g.start_point() {
                        p.seek_song(
                            &song,
                            ((x + dx) / area.width().max(1) as f64).clamp(0., 1.) * duration as f64
                                / 1000.,
                        )
                    }
                }
            ));
            area.add_controller(drag);
        }
        (strip, markers)
    }
}
