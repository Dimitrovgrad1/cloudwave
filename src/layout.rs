use super::*;

pub struct Layout {
    provider: gtk::CssProvider,
    percent: Cell<i32>,
    path: Option<PathBuf>,
}

// GTK CSS has no global zoom. Scale the size declarations from the original sheet
// on every change, preserving fine strokes, gradient stops and percentages.
fn scaled_css(css: &str, percent: i32) -> String {
    let mut result = String::with_capacity(css.len());
    let mut rest = css;
    while let Some((part, tail)) = rest.split_once("px") {
        let start = part
            .trim_end_matches(|c: char| c.is_ascii_digit() || c == '.')
            .len();
        let value = &part[start..];
        if let Ok(n) = value.parse::<f64>() {
            if n >= 4.0 {
                result.push_str(&part[..start]);
                result.push_str(&format!("{:.1}", n * percent as f64 / 100.));
            } else {
                result.push_str(part);
            }
        } else {
            result.push_str(part);
        }
        result.push_str("px");
        rest = tail;
    }
    result.push_str(rest);
    result
}

impl Layout {
    pub fn new(persist: bool) -> Self {
        let path = persist.then(|| settings::dir().join("zoom"));
        let percent = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| s.trim().parse::<i32>().ok())
            .unwrap_or(100)
            .clamp(80, 120);
        let provider = gtk::CssProvider::new();
        provider.load_from_data(&scaled_css(&design::css(), percent));
        gtk::style_context_add_provider_for_display(
            &gdk::Display::default().unwrap(),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        Self {
            provider,
            percent: Cell::new(percent),
            path,
        }
    }
    pub fn percent(&self) -> i32 {
        self.percent.get()
    }
    pub fn set(&self, p: i32) -> bool {
        let p = p.clamp(80, 120);
        if self.percent.get() == p {
            return true;
        }
        if let Some(path) = &self.path
            && !settings::save(path.clone(), p.to_string().as_bytes())
        {
            return false;
        }
        self.percent.set(p);
        self.provider.load_from_data(&scaled_css(&design::css(), p));
        true
    }
}

pub fn initial_size() -> (i32, i32) {
    let geometry = gdk::Display::default()
        .and_then(|display| display.monitors().item(0))
        .and_downcast::<gdk::Monitor>()
        .map(|m| m.geometry());
    geometry.map_or((1180, 780), |g| {
        (
            (g.width() * 3 / 4).clamp(850, 1500),
            initial_height(g.height()),
        )
    })
}

// Full HD at 200% leaves 540 logical pixels including the taskbar.
fn initial_height(height: i32) -> i32 {
    (height * 84 / 100).clamp(460, 960)
}

#[cfg(test)]
mod tests {
    #[test]
    fn small_desktops_leave_room_for_the_taskbar() {
        for height in [864, 720, 617, 540] {
            assert!(super::initial_height(height) <= height - 48);
        }
    }

    #[test]
    fn scales_without_rounding_drift_or_changing_colors() {
        assert_eq!(
            super::scaled_css("padding: 20px 4px; border: 1px solid #fff; width: 50%;", 80),
            "padding: 16.0px 3.2px; border: 1px solid #fff; width: 50%;"
        );
    }
}
