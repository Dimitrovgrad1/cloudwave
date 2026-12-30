//! Compare metadata from one destination export. Never send it to the network.
use super::*;
use std::collections::{BTreeMap, HashMap};

fn key(entry: &Entry) -> Option<(String, String)> {
    let (artist, title) = transfer::parts(entry);
    let normalize = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let pair = (normalize(artist), normalize(title));
    (!pair.0.is_empty() && !pair.1.is_empty()).then_some(pair)
}

fn compare(list: &List, target: Destination, text: &str) -> Result<Vec<usize>, String> {
    let lists = files::archive(text);
    if lists.len() > 1 {
        return Err("В файле несколько плейлистов. Выбери выгрузку одного списка.".into());
    }
    let entries = parse(lists.first().map_or(text, |(_, body)| body.as_str()));
    let mut copies = HashMap::<_, BTreeMap<Option<u64>, usize>>::new();
    for entry in entries {
        if let Some(name) = key(&entry) {
            *copies
                .entry(name)
                .or_default()
                .entry(entry.seconds)
                .or_default() += 1;
        }
    }
    if copies.is_empty() {
        return Err("В файле нет пар «исполнитель — название».".into());
    }

    // Consume previously confirmed copies before proposing new ones. Within
    // either group, reserve timed matches before accepting untimed entries.
    let mut order: Vec<_> = (0..list.items.len()).collect();
    order.sort_by_key(|&i| {
        let item = &list.items[i];
        (
            !item.transferred.contains(&target),
            item.seconds.is_none(),
            item.seconds,
        )
    });
    let mut found = Vec::new();
    for i in order {
        let item = &list.items[i];
        let Some(times) = key(item).and_then(|k| copies.get_mut(&k)) else {
            continue;
        };
        let duration = match item.seconds {
            Some(s) => times
                .range(Some(s.saturating_sub(5))..=Some(s.saturating_add(5)))
                .next()
                .map(|(t, _)| *t)
                .unwrap_or(None),
            None => times.keys().next().copied().flatten(),
        };
        let Some(count) = times.get_mut(&duration) else {
            continue;
        };
        *count -= 1;
        if *count == 0 {
            times.remove(&duration);
        }
        if !item.transferred.contains(&target) {
            found.push(i);
        }
    }
    found.sort_unstable();
    Ok(found)
}

impl App {
    pub(super) fn record_transfer(
        self: &Rc<Self>,
        editor: &Rc<Editor>,
        target: Destination,
        indices: &[usize],
    ) -> Result<(), String> {
        if editor.path.parent() != Some(&self.list_dir())
            || editor.body.upgrade().and_then(|b| b.root()).is_none()
        {
            return Err("Плейлист закрыт или профиль изменился.".into());
        }
        let mut updated = editor.data.borrow().clone();
        for &i in indices {
            let item = updated
                .items
                .get_mut(i)
                .ok_or("Состав плейлиста изменился.")?;
            if !item.transferred.contains(&target) {
                item.transferred.push(target);
            }
        }
        save(&editor.path, &updated)?;
        editor.data.replace(updated);
        self.list_rows(editor, 0);
        Ok(())
    }
}

pub(super) fn button(app: &Rc<App>, editor: &Rc<Editor>, target: Destination) -> gtk::Button {
    let button = gtk::Button::with_label("Сверить с файлом…");
    button.set_tooltip_text(Some(
        "Сравнить с выгрузкой целевого плейлиста и отметить совпадения",
    ));
    button.connect_clicked(glib::clone!(
        #[weak] app, #[strong] editor,
        move |button| {
            let (Some(win), Some(status)) = (app.window.upgrade(), editor.status.upgrade()) else { return };
            let button = button.clone();
            button.set_sensitive(false);
            let editor = editor.clone();
            glib::spawn_future_local(async move {
                let active = || button.root().is_some() && editor.path.parent() == Some(&app.list_dir());
                let result = async {
                    let dialog = gtk::FileDialog::builder()
                        .title(format!("Выгрузка плейлиста · {}", target.name())).build();
                    let Ok(file) = dialog.open_future(Some(&win)).await else { return Ok(()) };
                    let path = file.path().ok_or("Выбери локальный файл.")?;
                    if !active() { return Ok(()) }
                    let list = editor.data.borrow().clone();
                    let found = gio::spawn_blocking(move || compare(&list, target, &read_text(path)?))
                        .await.map_err(|_| "Ошибка сверки.")??;
                    if !active() { return Ok(()) }
                    if found.is_empty() { return Err("Новых совпадений нет.".to_owned()) }
                    let confirm = gtk::AlertDialog::builder()
                        .message(format!("Отметить совпадения · {}?", target.name()))
                        .detail(format!("Новых совпадений — {}. Изменятся только отметки в CloudWave. Прежние отметки сохранятся.",found.len()))
                        .buttons(["Отмена", "Отметить"]).cancel_button(0).default_button(0).build();
                    if confirm.choose_future(Some(&win)).await != Ok(1) || !active() { return Ok(()) }
                    app.record_transfer(&editor, target, &found)?;
                    Ok(())
                }.await;
                button.set_sensitive(true);
                if let Err(message) = result && active() { status.set_label(&message); }
            });
        }
    ));
    button
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reconciliation_is_per_service_and_counts_each_copy_once() {
        let mut list = List {
            name: "test".into(),
            items: parse(
                "Artist,Title,Duration\nA,B,120\nA,B,120\nA,B (live),120\nA,C,121\nD,B,120",
            ),
        };
        let export = "Artist,Title,Duration\na,b,125\nA,C,127";
        list.items[1].transferred.push(Destination::Vk);
        assert!(compare(&list, Destination::Vk, export).unwrap().is_empty());
        assert_eq!(compare(&list, Destination::Yandex, export).unwrap(), [0]);
        assert_eq!(
            compare(&list, Destination::Vk, "A — B\nA — B\nD — B").unwrap(),
            [0, 4]
        );
        assert!(compare(&list, Destination::Spotify, "Song without artist").is_err());
        let archive = r#"{"playlists":[{"name":"one","tracks":["A — B"]},{"name":"two","tracks":["D — B"]}]}"#;
        assert!(compare(&list, Destination::Vk, archive).is_err());
    }
}
