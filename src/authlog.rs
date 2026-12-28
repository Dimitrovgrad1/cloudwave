//! Diagnostics only accept static, application-owned labels. No URLs, account
//! names, callback parameters, response bodies, or platform error strings.
use super::*;
use std::sync::{LazyLock, Mutex};

struct Trace {
    id: String,
    stage: &'static str,
    error: Option<&'static str>,
    http: Option<u16>,
    callback: bool,
    recent: VecDeque<String>,
}
impl Default for Trace {
    fn default() -> Self {
        Self {
            id: glib::uuid_string_random().to_string(),
            stage: "Ожидание",
            error: None,
            http: None,
            callback: false,
            recent: VecDeque::new(),
        }
    }
}
static TRACE: LazyLock<Mutex<Trace>> = LazyLock::new(Default::default);
fn trace() -> std::sync::MutexGuard<'static, Trace> {
    TRACE.lock().unwrap_or_else(|e| e.into_inner())
}
pub fn id() -> String {
    trace().id.clone()
}
pub fn begin() {
    *trace() = Trace::default();
    mark("Начало входа");
}
pub fn callback(active: bool) {
    trace().callback = active;
    mark(if active {
        "Callback запущен"
    } else {
        "Callback остановлен"
    });
}
pub fn mark(stage: &'static str) {
    record(stage, None, None)
}
pub fn failure(stage: &'static str, err: &'static str) {
    record(stage, None, Some(err))
}
pub fn record(stage: &'static str, status: Option<u16>, error: Option<&'static str>) {
    let mut t = trace();
    t.stage = stage;
    if status.is_some() {
        t.http = status
    }
    if error.is_some() {
        t.error = error;
    }
    let time = glib::DateTime::now_utc()
        .and_then(|d| d.format("%T UTC"))
        .map(|s| s.to_string())
        .unwrap_or_default();
    let code = status.map(|c| format!(" HTTP {c}")).unwrap_or_default();
    let entry = format!("{time}  {stage}{code} · {}", error.unwrap_or("OK"));
    if t.recent.len() >= 24 {
        t.recent.pop_front();
    }
    t.recent.push_back(entry.clone());
    let prefix = t.id.clone();
    drop(t);
    system::event(&format!("OAuth {prefix} {entry}"));
}

fn report(a: &App) -> String {
    let signed = a.signed_in();
    let (storage, pending) = a
        .session
        .try_lock()
        .ok()
        .and_then(|s| {
            s.as_ref()
                .map(|api| (api.storage_status(), api.pending_profile()))
        })
        .unwrap_or(("Ожидание хранилища", false));
    let state = if signed {
        "Вход выполнен"
    } else if pending {
        "Ожидается профиль"
    } else {
        "Вход не выполнен"
    };
    let t = trace();
    format!(
        "CloudWave {} · {}\nID {}\n{}\nЭтап · {}\nПоследняя ошибка · {}\nПоследний HTTP · {}\nCallback · {}\nХранилище · {}\n{}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        t.id,
        state,
        t.stage,
        t.error.unwrap_or("нет"),
        t.http
            .map(|s| s.to_string())
            .unwrap_or_else(|| "нет".into()),
        if t.callback {
            "ожидание на 127.0.0.1:43821"
        } else {
            "остановлен"
        },
        storage,
        t.recent.iter().cloned().collect::<Vec<_>>().join("\n")
    )
}

pub fn panel(a: &Rc<App>, content: &gtk::Box) {
    let exp = gtk::Expander::new(Some("Диагностика авторизации"));
    let body = column(8);
    let status = label(&report(a), "subtitle");
    status.set_selectable(true);
    status.set_wrap_mode(pango::WrapMode::WordChar);
    status.set_max_width_chars(55);
    let copy = gtk::Button::with_label("Скопировать обезличенный отчёт");
    copy.connect_clicked(glib::clone!(
        #[weak]
        a,
        move |b| {
            b.clipboard().set_text(&report(&a));
            b.set_label("Отчёт скопирован");
        }
    ));
    body.append(&copy);
    body.append(&status);
    exp.set_child(Some(&body));
    content.append(&exp);
    let weak = status.downgrade();
    let a = Rc::downgrade(a);
    glib::timeout_add_local(Duration::from_millis(450), move || {
        let (Some(a), Some(w)) = (a.upgrade(), weak.upgrade()) else {
            return glib::ControlFlow::Break;
        };
        if w.is_mapped() {
            let value = report(&a);
            if w.text() != value {
                w.set_label(&value)
            }
        }
        glib::ControlFlow::Continue
    });
}
use std::time::Duration;
