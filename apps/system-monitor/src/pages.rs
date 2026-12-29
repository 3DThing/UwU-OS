use crate::{collect::Snapshot, scroll};
use gtk::prelude::*;
use std::collections::BTreeMap;

pub struct Report {
    store: gtk::ListStore,
    previous: Vec<Vec<String>>,
}
impl Report {
    fn new(
        stack: &gtk::Stack,
        id: &str,
        title: &str,
        hint: &str,
        headers: &[&str],
        icons: Option<crate::AppIcons>,
    ) -> Self {
        let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let note = crate::label(hint);
        note.style_context().add_class("hint");
        note.set_line_wrap(true);
        page.add(&note);
        let store = gtk::ListStore::new(&vec![String::static_type(); headers.len()]);
        let view = gtk::TreeView::with_model(&store);
        for (i, title) in headers.iter().enumerate() {
            let col = gtk::TreeViewColumn::new();
            col.set_title(title);
            col.set_expand(i == 0);
            let cell = gtk::CellRendererText::new();
            cell.set_padding(12, 9);
            if i == 0 {
                if let Some(icons) = &icons {
                    crate::add_app_icon(&col, icons.clone(), 0);
                }
                cell.set_ellipsize(gtk::pango::EllipsizeMode::End);
            } else {
                cell.set_xalign(1.);
                col.set_alignment(1.);
            }
            gtk::prelude::TreeViewColumnExt::pack_start(&col, &cell, true);
            gtk::prelude::TreeViewColumnExt::add_attribute(&col, &cell, "text", i as i32);
            view.append_column(&col);
        }
        view.selection().set_mode(gtk::SelectionMode::None);
        page.pack_start(&scroll(&view), true, true, 0);
        stack.add_titled(&page, id, title);
        Self {
            store,
            previous: vec![],
        }
    }
    pub fn update(&mut self, rows: Vec<Vec<String>>) {
        for (i, row) in rows.iter().enumerate() {
            if self.previous.get(i) == Some(row) {
                continue;
            }
            let it = self
                .store
                .iter_nth_child(None, i as i32)
                .unwrap_or_else(|| self.store.append());
            for (j, text) in row.iter().enumerate() {
                self.store.set_value(&it, j as u32, &text.to_value());
            }
        }
        while let Some(it) = self.store.iter_nth_child(None, rows.len() as i32) {
            self.store.remove(&it);
        }
        self.previous = rows;
    }
}
pub fn attach(stack: &gtk::Stack) -> Report {
    Report::new(
        stack,
        "users",
        "Пользователи",
        "Сумма RSS включает общие страницы повторно. ≈ — часть процессов.",
        &["Учётная запись", "Процессы", "Процессор", "Память"],
        None,
    )
}
pub fn users(s: &Snapshot) -> Vec<Vec<String>> {
    let mut data = BTreeMap::new();
    for p in &s.tasks {
        let (n, r, c, k) = data.entry(p.uid).or_insert((0, 0u64, 0., 0));
        if p.cpu.is_some() {
            *k += 1;
        }
        *n += 1;
        *r += p.rss;
        *c += p.cpu.unwrap_or_default();
    }
    data.into_iter()
        .map(|(uid, (n, r, c, k))| {
            let name = if uid == unsafe { libc::getuid() } {
                format!("{} (вы)", gtk::glib::user_name().to_string_lossy())
            } else if uid == 0 {
                "Система".into()
            } else {
                format!("UID {uid}")
            };
            vec![
                name,
                n.to_string(),
                format!(
                    "{}{}",
                    if k > 0 && k < n { "≈" } else { "" },
                    crate::pct((k > 0).then_some(c))
                ),
                crate::memory(r),
            ]
        })
        .collect()
}
pub fn history_page(stack: &gtk::Stack, icons: crate::AppIcons) -> Report {
    Report::new(
        stack,
        "history",
        "История процессов",
        "Последний час · до 100 строк по времени ЦП. Пик RSS одного процесса. При сворачивании сбор приостановлен.",
        &["Имя процесса", "UID", "Время процессора", "Пик памяти"],
        Some(icons),
    )
}
type Bucket = (std::time::Instant, BTreeMap<(String, u32), (f64, u64)>);
#[derive(Default)]
pub struct Usage {
    // Minute buckets, no command lines or persistent records.
    buckets: std::collections::VecDeque<Bucket>,
    gap: Option<std::time::Instant>,
    truncated: Option<std::time::Instant>,
    last: Option<std::time::Instant>,
}
impl Usage {
    pub fn record(&mut self, now: std::time::Instant, s: &Snapshot) {
        let elapsed = self
            .last
            .replace(now)
            .map_or(0., |t| (now - t).as_secs_f64());
        while self
            .buckets
            .front()
            .is_some_and(|(t, _)| (now - *t).as_secs() >= 3600)
        {
            self.buckets.pop_front();
        }
        if self
            .buckets
            .back()
            .is_none_or(|(t, _)| (now - *t).as_secs() >= 60)
        {
            self.buckets.push_back((now, BTreeMap::new()));
        }
        if elapsed >= 3. {
            self.gap = Some(now)
        }
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
        let bucket = &mut self.buckets.back_mut().unwrap().1;
        for p in &s.tasks {
            let key = (p.executable.as_ref().unwrap_or(&p.name).clone(), p.uid);
            if bucket.len() >= 1024 && !bucket.contains_key(&key) {
                self.truncated = Some(now);
                continue;
            }
            let row = bucket.entry(key).or_default();
            if let Some(n) = p.elapsed_ticks
                && hz > 0.
            {
                row.0 += n as f64 / hz;
            }
            row.1 = row.1.max(p.rss);
        }
    }
    pub fn report(&self) -> Vec<Vec<String>> {
        let mut all = BTreeMap::new();
        for (_, bucket) in &self.buckets {
            for (name, (cpu, rss)) in bucket {
                let item = all.entry(name).or_insert((0., 0u64));
                item.0 += cpu;
                item.1 = item.1.max(*rss);
            }
        }
        let mut rows: Vec<_> = all.into_iter().collect();
        rows.sort_by(|a, b| b.1.0.total_cmp(&a.1.0));
        let mut result = Vec::new();
        for (t, text) in [
            (self.gap, "Есть пропуски наблюдения"),
            (self.truncated, "Достигнут лимит 1024 имён/мин"),
        ] {
            if t.is_some_and(|t| t.elapsed().as_secs() < 3600) {
                result.push(vec![
                    text.into(),
                    String::new(),
                    String::new(),
                    String::new(),
                ])
            }
        }
        result.extend(rows.into_iter().take(100).map(|((name, uid), (cpu, rss))| {
            vec![
                name.clone(),
                uid.to_string(),
                format!("{cpu:.2} с"),
                crate::memory(rss),
            ]
        }));
        result
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expires_after_hour() {
        let now = std::time::Instant::now();
        let mut usage = Usage::default();
        let mut s = Snapshot::default();
        s.tasks
            .push(crate::collect::read_task(std::process::id() as i32).unwrap());
        usage.record(now, &s);
        assert!(
            usage
                .report()
                .iter()
                .any(|row| row[0] == *s.tasks[0].executable.as_ref().unwrap_or(&s.tasks[0].name))
        );
        usage.record(
            now + std::time::Duration::from_secs(3600),
            &Snapshot::default(),
        );
        assert!(
            !usage
                .report()
                .iter()
                .any(|row| row[0] == *s.tasks[0].executable.as_ref().unwrap_or(&s.tasks[0].name))
        );
    }
}
