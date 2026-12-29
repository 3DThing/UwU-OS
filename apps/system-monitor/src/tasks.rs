use crate::{
    collect::{Key, Task},
    groups::Application,
    meters::{Reading, Readings},
};
use gtk::prelude::*;
use std::collections::HashMap;

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Name,
    Pid,
    Status,
    Cpu,
    Rss,
    Uid,
    Start,
    Disk,
    Tcp,
    Gpu,
    Icons,
    Markers,
    Count,
}
use Column::*;
impl Column {
    pub fn get<T: for<'a> gtk::glib::value::FromValue<'a>>(
        self,
        m: &gtk::TreeModel,
        it: &gtk::TreeIter,
    ) -> T {
        m.value(it, self as i32).get().expect("task schema")
    }
}
pub fn store() -> gtk::TreeStore {
    gtk::TreeStore::new(&[
        String::static_type(),
        i32::static_type(),
        String::static_type(),
        f64::static_type(),
        u64::static_type(),
        u32::static_type(),
        u64::static_type(),
        f64::static_type(),
        f64::static_type(),
        f64::static_type(),
        String::static_type(),
        String::static_type(),
        u32::static_type(),
    ])
}
pub fn status(state: char) -> &'static str {
    match state {
        'R' => "В работе",
        'S' | 'I' => "Ожидает",
        'D' => "Ожидает устройство",
        'T' | 't' => "Приостановлен",
        'Z' | 'X' => "Завершён",
        _ => "Прочее",
    }
}
#[derive(PartialEq)]
struct Row {
    name: String,
    uid: u32,
    state: char,
    rss: u64,
    cpu: Reading,
    extra: Readings,
    count: u32,
}
type Id = (Option<Key>, Key);
type Rows = HashMap<Id, (gtk::TreeIter, Row)>;
#[derive(Default)]
pub struct Tasks {
    pub snapshot: Vec<Task>,
    pub apps: Vec<Application>,
    rows: Rows,
    detailed: bool,
    pub ready: bool,
}
impl Tasks {
    pub fn task(&self, key: Key) -> Option<&Task> {
        self.snapshot.iter().find(|t| t.key == key)
    }
    pub fn render(
        &mut self,
        store: &gtk::TreeStore,
        detailed: bool,
        mine: bool,
        query: &str,
    ) -> usize {
        if detailed != self.detailed {
            store.clear();
            self.rows.clear();
            self.detailed = detailed;
        }
        let mut next = Rows::with_capacity(self.rows.len());
        let mut count = 0;
        let mut put =
            |parent: Option<(Key, gtk::TreeIter)>, p: &Task, app: Option<&Application>| {
                let id = (parent.as_ref().map(|x| x.0), p.key);
                let row = Row {
                    name: app.map_or(&p.name, |a| &a.name).clone(),
                    uid: p.uid,
                    state: p.state,
                    rss: app.map_or(p.rss, |a| a.rss),
                    cpu: app.map_or(
                        Reading {
                            value: p.cpu,
                            warming: p.cpu.is_none(),
                            ..Default::default()
                        },
                        |a| a.cpu,
                    ),
                    extra: app.map_or(p.extra, |a| a.extra),
                    count: app.map_or(0, |a| a.members.len() as u32),
                };
                let old = self.rows.remove(&id);
                if let Some((it, previous)) = old.as_ref()
                    && previous == &row
                {
                    let it = *it;
                    next.insert(id, old.unwrap());
                    return it;
                }
                let it = old.map_or_else(|| store.append(parent.as_ref().map(|x| &x.1)), |x| x.0);
                let title = if app.is_some() {
                    format!("{}  ·  {}", row.name, row.count)
                } else if parent.is_some() {
                    format!("{}  ·  PID {}", row.name, p.key.0)
                } else {
                    row.name.clone()
                };
                let r = row.extra;
                let marks = [row.cpu, r.disk, r.tcp, r.gpu]
                    .map(|v| match v.marker() {
                        "" => ' ',
                        s => s.chars().next().unwrap(),
                    })
                    .iter()
                    .collect::<String>();
                store.set(
                    &it,
                    &[
                        (Name as u32, &title),
                        (Pid as u32, &p.key.0),
                        (Start as u32, &p.key.1),
                        (Uid as u32, &p.uid),
                        (Status as u32, &status(p.state)),
                        (Cpu as u32, &row.cpu.value.unwrap_or(-1.)),
                        (Rss as u32, &row.rss),
                        (Disk as u32, &r.disk.value.unwrap_or(-1.)),
                        (Tcp as u32, &r.tcp.value.unwrap_or(-1.)),
                        (Gpu as u32, &r.gpu.value.unwrap_or(-1.)),
                        (Icons as u32, &row.name),
                        (Markers as u32, &marks),
                        (Count as u32, &row.count),
                    ],
                );
                next.insert(id, (it, row));
                it
            };
        if detailed {
            for t in &self.snapshot {
                if mine && t.uid != unsafe { libc::getuid() } {
                    continue;
                }
                if !query.is_empty()
                    && !t.name.to_lowercase().contains(query)
                    && !t.key.0.to_string().contains(query)
                {
                    continue;
                }
                put(None, t, None);
                count += 1;
            }
        } else {
            for app in &self.apps {
                if !query.is_empty() && !app.name.to_lowercase().contains(query) {
                    continue;
                }
                let Some(root) = app
                    .members
                    .iter()
                    .map(|&i| &self.snapshot[i])
                    .find(|p| p.key == app.key)
                else {
                    continue;
                };
                let it = put(None, root, Some(app));
                count += 1;
                for &i in &app.members {
                    put(Some((app.key, it)), &self.snapshot[i], None);
                }
            }
        }
        // Children must go first because removing a parent invalidates its subtree.
        for child in [true, false] {
            for ((parent, _), (it, _)) in &self.rows {
                if parent.is_some() == child {
                    store.remove(it);
                }
            }
        }
        self.rows = next;
        count
    }
}
