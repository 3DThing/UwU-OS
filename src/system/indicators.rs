use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use image::RgbaImage;
use smithay::reexports::calloop::channel;
use zbus::{
    blocking::{Connection, MessageIterator, Proxy, connection::Builder},
    message::Header,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};

const PATH: &str = "/StatusNotifierWatcher";
const WATCHERS: [&str; 2] = [
    "org.kde.StatusNotifierWatcher",
    "org.freedesktop.StatusNotifierWatcher",
];
const ITEM_INTERFACES: [&str; 2] = [
    "org.kde.StatusNotifierItem",
    "org.freedesktop.StatusNotifierItem",
];
const HOST: &str = "org.kde.StatusNotifierHost.UwU";
const DBUS: &str = "org.freedesktop.DBus";
const MENU: &str = "com.canonical.dbusmenu";
type Props = HashMap<String, OwnedValue>;

#[derive(Clone, PartialEq, Eq)]
pub struct Item {
    pub id: u64,
    pub key: String,
    pub title: String,
    pub icon: Option<Arc<RgbaImage>>,
    pub attention: bool,
}

#[derive(Clone)]
pub struct MenuEntry {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub submenu: bool,
}

pub enum Update {
    Items(Vec<Item>),
    Menu {
        id: u64,
        parent: i32,
        entries: Vec<MenuEntry>,
    },
}

pub enum Click {
    Activate,
    Secondary,
    Menu,
    Scroll(i32, &'static str),
    Submenu(i32),
    Select(i32),
}

#[derive(Clone)]
struct Registration {
    owner: String,
    service: String,
    path: String,
}

impl Registration {
    fn address(&self) -> String {
        format!("{}{}", self.service, self.path)
    }
}

enum Request {
    Register(Registration),
    Signal(zbus::Message),
    Click(u64, Click, i32, i32),
    Dismiss,
    Stop,
}

#[derive(Clone)]
struct Watcher {
    commands: mpsc::Sender<Request>,
    registered: Arc<Mutex<Vec<String>>>,
}

impl Watcher {
    async fn register(
        &self,
        service: String,
        header: Header<'_>,
        conn: &zbus::Connection,
    ) -> zbus::fdo::Result<()> {
        let sender = header
            .sender()
            .ok_or_else(|| zbus::fdo::Error::Failed("Missing sender".into()))?;
        let (service, path) = if service.starts_with('/') {
            (sender.to_string(), service)
        } else {
            (service, "/StatusNotifierItem".into())
        };
        let _: ObjectPath<'_> = path
            .as_str()
            .try_into()
            .map_err(|_| zbus::fdo::Error::InvalidArgs("Invalid item path".into()))?;
        if service != sender.as_str() {
            let name = zbus::names::BusName::try_from(service.as_str())
                .map_err(|_| zbus::fdo::Error::InvalidArgs("Invalid item service".into()))?;
            let owner = zbus::fdo::DBusProxy::new(conn)
                .await?
                .get_name_owner(name)
                .await?;
            if owner != *sender {
                return Err(zbus::fdo::Error::AccessDenied(
                    "Item belongs to another connection".into(),
                ));
            }
        }
        self.commands
            .send(Request::Register(Registration {
                owner: sender.to_string(),
                service,
                path,
            }))
            .map_err(|_| zbus::fdo::Error::Failed("Tray is closing".into()))
    }
}

macro_rules! watcher {
    ($name:ident, $interface:literal) => {
        struct $name(Watcher);

        #[zbus::interface(name = $interface)]
        impl $name {
            async fn register_status_notifier_item(
                &self,
                service: String,
                #[zbus(header)] header: Header<'_>,
                #[zbus(connection)] conn: &zbus::Connection,
            ) -> zbus::fdo::Result<()> {
                self.0.register(service, header, conn).await
            }

            async fn register_status_notifier_host(
                &self,
                service: String,
                #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
            ) -> zbus::fdo::Result<()> {
                // Hosting is provided by this session for the watcher's whole lifetime.
                let _ = zbus::names::BusName::try_from(service.as_str())
                    .map_err(|_| zbus::fdo::Error::InvalidArgs("Invalid host service".into()))?;
                Self::status_notifier_host_registered(&emitter).await?;
                Ok(())
            }

            #[zbus(property(emits_changed_signal = "false"))]
            fn registered_status_notifier_items(&self) -> Vec<String> {
                self.0.registered.lock().unwrap().clone()
            }
            #[zbus(property(emits_changed_signal = "const"))]
            fn is_status_notifier_host_registered(&self) -> bool {
                true
            }
            #[zbus(property(emits_changed_signal = "const"))]
            fn protocol_version(&self) -> i32 {
                0
            }
            #[zbus(signal)]
            async fn status_notifier_item_registered(
                emitter: &zbus::object_server::SignalEmitter<'_>,
                service: &str,
            ) -> zbus::Result<()>;
            #[zbus(signal)]
            async fn status_notifier_item_unregistered(
                emitter: &zbus::object_server::SignalEmitter<'_>,
                service: &str,
            ) -> zbus::Result<()>;
            #[zbus(signal)]
            async fn status_notifier_host_registered(
                emitter: &zbus::object_server::SignalEmitter<'_>,
            ) -> zbus::Result<()>;
        }
    };
}

watcher!(KdeWatcher, "org.kde.StatusNotifierWatcher");
watcher!(FreedesktopWatcher, "org.freedesktop.StatusNotifierWatcher");

pub struct Indicators {
    commands: mpsc::Sender<Request>,
}

impl Indicators {
    pub fn start(
        address: &str,
    ) -> Result<(Self, channel::Channel<Update>), Box<dyn std::error::Error>> {
        let (commands, requests) = mpsc::channel();
        let service = Self { commands };
        let registered = Arc::new(Mutex::new(Vec::new()));
        let watcher = Watcher {
            commands: service.commands.clone(),
            registered: registered.clone(),
        };
        let mut builder = Builder::address(address)?
            .method_timeout(Duration::from_secs(2))
            .serve_at(PATH, KdeWatcher(watcher.clone()))?
            .serve_at(PATH, FreedesktopWatcher(watcher))?
            .name(HOST)?;
        for name in WATCHERS {
            builder = builder.name(name)?;
        }
        let bus = builder.build()?;
        let monitor = Builder::address(address)?.build()?;
        let messages = indicator_signals(&monitor)?;
        let events = service.commands.clone();
        let (updates, source) = channel::channel();
        std::thread::spawn(move || {
            for message in messages {
                let Ok(message) = message else { break };
                if message.message_type() != zbus::message::Type::Signal {
                    continue;
                }
                let header = message.header();
                let iface = header
                    .interface()
                    .map(|name| name.as_str())
                    .unwrap_or_default();
                if (iface == DBUS
                    || iface == MENU
                    || iface == "org.freedesktop.DBus.Properties"
                    || ITEM_INTERFACES.contains(&iface))
                    && events.send(Request::Signal(message)).is_err()
                {
                    break;
                }
            }
        });
        std::thread::spawn(move || run(bus, requests, updates, registered));
        Ok((service, source))
    }

    pub fn dismiss(&self) {
        let _ = self.commands.send(Request::Dismiss);
    }

    pub fn click(&self, id: u64, click: Click, x: i32, y: i32) {
        let _ = self.commands.send(Request::Click(id, click, x, y));
    }
}

impl Drop for Indicators {
    fn drop(&mut self) {
        let _ = self.commands.send(Request::Stop);
    }
}

struct Remote {
    key: Registration,
    item: Option<Item>,
    menu: Option<OwnedObjectPath>,
    menu_only: bool,
    interface: &'static str,
}

impl Remote {
    fn refresh(&mut self, bus: &Connection, id: u64) {
        let Ok(props) = Proxy::new(
            bus,
            self.key.owner.as_str(),
            self.key.path.as_str(),
            "org.freedesktop.DBus.Properties",
        ) else {
            return;
        };
        let Some((interface, values)) = ITEM_INTERFACES.into_iter().find_map(|iface| {
            props
                .call::<_, _, Props>("GetAll", &(iface,))
                .ok()
                .filter(|props| !props.is_empty())
                .map(|props| (iface, props))
        }) else {
            return;
        };
        self.interface = interface;
        self.menu = values
            .get("Menu")
            .and_then(|value| <&ObjectPath>::try_from(value).ok())
            .filter(|path| path.as_str() != "/")
            .map(|path| path.to_owned().into());
        self.menu_only = values
            .get("ItemIsMenu")
            .and_then(|value| bool::try_from(value).ok())
            .unwrap_or(false);
        let status = str_prop(&values, "Status");
        let attention = status == "NeedsAttention";
        let title = [
            str_prop(&values, "Title"),
            str_prop(&values, "Id"),
            &self.key.service,
        ]
        .into_iter()
        .find(|title| !title.is_empty())
        .unwrap_or_default();
        let advertised_id = str_prop(&values, "Id");
        let identity = if !advertised_id.is_empty() {
            advertised_id
        } else if !self.key.service.starts_with(':') {
            self.key.service.as_str()
        } else {
            title
        };
        let key = format!("{}:{}", identity, self.key.path)
            .chars()
            .filter(|c| !c.is_control())
            .take(256)
            .collect();
        self.item = (status != "Passive").then(|| Item {
            id,
            key,
            title: title.chars().take(128).collect(),
            icon: attention
                .then(|| icon(&values, "Attention"))
                .flatten()
                .or_else(|| icon(&values, ""))
                .map(Arc::new),
            attention,
        });
    }

    fn show_menu(
        &self,
        bus: &Connection,
        updates: &channel::Sender<Update>,
        id: u64,
        parent: i32,
        prepare: bool,
    ) -> Option<()> {
        let path = self.menu.as_ref()?;
        let menu = Proxy::new(bus, self.key.owner.as_str(), path.as_str(), MENU).ok()?;
        if prepare {
            let _ = menu.call::<_, _, bool>("AboutToShow", &(parent,));
        }
        let properties: &[&str] = &[
            "label",
            "visible",
            "enabled",
            "type",
            "children-display",
            "toggle-state",
        ];
        let reply: zbus::Result<(u32, Layout)> =
            menu.call("GetLayout", &(parent, 1i32, properties));
        let (_, (_, _, children)) = reply
            .inspect_err(|error| tracing::debug!(%error, "Application menu unavailable"))
            .ok()?;
        let entries = children
            .into_iter()
            .take(256)
            .filter_map(menu_entry)
            .collect();
        updates
            .send(Update::Menu {
                id,
                parent,
                entries,
            })
            .ok()
    }

    fn click(
        &self,
        bus: &Connection,
        updates: &channel::Sender<Update>,
        id: u64,
        click: Click,
        x: i32,
        y: i32,
    ) {
        let proxy = |path, iface| Proxy::new(bus, self.key.owner.as_str(), path, iface);
        let open = |parent| self.show_menu(bus, updates, id, parent, true);
        match click {
            Click::Menu | Click::Activate if self.menu_only || matches!(click, Click::Menu) => {
                if open(0).is_none()
                    && let Ok(item) = proxy(self.key.path.as_str(), self.interface)
                {
                    let _ = item.call_noreply("ContextMenu", &(x, y));
                }
            }
            Click::Submenu(parent) => {
                open(parent);
            }
            Click::Select(entry) => {
                if let Some(path) = self.menu.as_ref()
                    && let Ok(menu) = proxy(path.as_str(), MENU)
                {
                    let _ =
                        menu.call_noreply("Event", &(entry, "clicked", Value::from(0i32), 0u32));
                }
            }
            other => {
                if let Ok(item) = proxy(self.key.path.as_str(), self.interface) {
                    match other {
                        Click::Activate => {
                            let _ = item.call_noreply("Activate", &(x, y));
                        }
                        Click::Secondary => {
                            let _ = item.call_noreply("SecondaryActivate", &(x, y));
                        }
                        Click::Scroll(delta, orientation) => {
                            let _ = item.call_noreply("Scroll", &(delta, orientation));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

type Layout = (i32, Props, Vec<OwnedValue>);

fn menu_entry(value: OwnedValue) -> Option<MenuEntry> {
    let (id, props, _): Layout = value.try_into().ok()?;
    let flag = |name| {
        props
            .get(name)
            .and_then(|value| bool::try_from(value).ok())
            .unwrap_or(true)
    };
    let kind = str_prop(&props, "type");
    if !flag("visible") || kind == "separator" {
        return None;
    }
    let label = str_prop(&props, "label")
        .replace("__", "\0")
        .replace('_', "")
        .replace('\0', "_");
    let checked = props
        .get("toggle-state")
        .and_then(|value| i32::try_from(value).ok())
        == Some(1);
    let label = if checked {
        format!("✓ {label}")
    } else {
        label
    };
    Some(MenuEntry {
        id,
        label,
        enabled: flag("enabled"),
        submenu: str_prop(&props, "children-display") == "submenu",
    })
}

fn str_prop<'a>(props: &'a Props, name: &str) -> &'a str {
    props
        .get(name)
        .and_then(|value| <&str>::try_from(value).ok())
        .unwrap_or_default()
}

// Subscribe before accepting registrations. Keep the stream live while
// installing rules so owner changes during setup cannot be lost.
fn indicator_signals(monitor: &Connection) -> zbus::Result<MessageIterator> {
    let messages = MessageIterator::from(monitor);
    let daemon = Proxy::new(monitor, DBUS, "/org/freedesktop/DBus", DBUS)?;
    let subscribe = |rule: String| daemon.call::<_, _, ()>("AddMatch", &(rule.as_str(),));
    subscribe(format!(
        "type='signal',sender='{DBUS}',interface='{DBUS}',member='NameOwnerChanged'"
    ))?;
    for interface in ITEM_INTERFACES {
        subscribe(format!("type='signal',interface='{interface}'"))?;
        subscribe(format!(
            "type='signal',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',arg0='{interface}'"
        ))?;
    }
    for member in ["LayoutUpdated", "ItemsPropertiesUpdated"] {
        subscribe(format!(
            "type='signal',interface='{MENU}',member='{member}'"
        ))?;
    }
    Ok(messages)
}

fn run(
    bus: Connection,
    requests: mpsc::Receiver<Request>,
    updates: channel::Sender<Update>,
    registered: Arc<Mutex<Vec<String>>>,
) {
    let mut remotes = std::collections::BTreeMap::<u64, Remote>::new();
    let mut next = 0;
    let mut previous = Vec::new();
    let mut active_menu = None;
    let emitter =
        zbus::object_server::SignalEmitter::new(bus.inner(), PATH).expect("valid watcher path");
    let notify = |added, address: &str| {
        futures_lite::future::block_on(async {
            let results = if added {
                [
                    KdeWatcher::status_notifier_item_registered(&emitter, address).await,
                    FreedesktopWatcher::status_notifier_item_registered(&emitter, address).await,
                ]
            } else {
                [
                    KdeWatcher::status_notifier_item_unregistered(&emitter, address).await,
                    FreedesktopWatcher::status_notifier_item_unregistered(&emitter, address).await,
                ]
            };
            for error in results.into_iter().filter_map(Result::err) {
                tracing::debug!(%error, "Application tray signal could not be delivered");
            }
        });
    };
    for request in requests {
        match request {
            Request::Stop => break,
            Request::Dismiss => {
                active_menu = None;
                continue;
            }
            Request::Register(key) => {
                if remotes.len() >= 128
                    || remotes
                        .values()
                        .any(|entry| entry.key.owner == key.owner && entry.key.path == key.path)
                {
                    continue;
                }
                next += 1;
                let address = key.address();
                let mut remote = Remote {
                    key,
                    item: None,
                    menu: None,
                    menu_only: false,
                    interface: ITEM_INTERFACES[0],
                };
                remote.refresh(&bus, next);
                remotes.insert(next, remote);
                registered.lock().unwrap().push(address.clone());
                notify(true, &address);
            }
            Request::Signal(message) => {
                let header = message.header();
                let iface = header
                    .interface()
                    .map(|iface| iface.as_str())
                    .unwrap_or_default();
                if iface == DBUS
                    && header
                        .sender()
                        .is_some_and(|sender| sender.as_str() == DBUS)
                    && header
                        .member()
                        .is_some_and(|member| member.as_str() == "NameOwnerChanged")
                {
                    let body = message.body();
                    if let Ok((name, old, new)) = body.deserialize::<(&str, &str, &str)>()
                        && !old.is_empty()
                        && old != new
                    {
                        remotes.retain(|_, remote| {
                            if remote.key.owner == old
                                && (remote.key.service == name || remote.key.owner == name)
                            {
                                let address = remote.key.address();
                                registered
                                    .lock()
                                    .unwrap()
                                    .retain(|record| record != &address);
                                notify(false, &address);
                                false
                            } else {
                                true
                            }
                        });
                    }
                } else if let (Some(sender), Some(path)) = (header.sender(), header.path()) {
                    let member = header
                        .member()
                        .map(|name| name.as_str())
                        .unwrap_or_default();
                    if iface == MENU
                        && matches!(member, "LayoutUpdated" | "ItemsPropertiesUpdated")
                        && let Some((id, parent)) = active_menu
                        && let Some(remote) = remotes.get(&id)
                        && remote.key.owner == sender.as_str()
                        && remote
                            .menu
                            .as_ref()
                            .is_some_and(|menu| menu.as_str() == path.as_str())
                    {
                        remote.show_menu(&bus, &updates, id, parent, false);
                        continue;
                    }

                    for (&id, remote) in &mut remotes {
                        if remote.key.owner == sender.as_str()
                            && remote.key.path == path.as_str()
                            && (iface == "org.freedesktop.DBus.Properties"
                                || (ITEM_INTERFACES.contains(&iface)
                                    && matches!(
                                        member,
                                        "NewIcon"
                                            | "NewAttentionIcon"
                                            | "NewStatus"
                                            | "NewTitle"
                                            | "NewOverlayIcon"
                                    )))
                        {
                            remote.refresh(&bus, id);
                        }
                    }
                }
            }
            Request::Click(id, click, x, y) => {
                if let Some(remote) = remotes.get(&id).filter(|remote| remote.item.is_some()) {
                    match click {
                        Click::Menu => active_menu = Some((id, 0)),
                        Click::Activate if remote.menu_only => active_menu = Some((id, 0)),
                        Click::Submenu(parent) => active_menu = Some((id, parent)),
                        Click::Select(_) | Click::Activate => active_menu = None,
                        _ => {}
                    }
                    remote.click(&bus, &updates, id, click, x, y);
                }
                continue;
            }
        }
        let items = remotes.values().filter_map(|remote| remote.item.as_ref());
        if !items.clone().eq(previous.iter()) {
            let items: Vec<_> = items.cloned().collect();
            previous = items.clone();
            if updates.send(Update::Items(items)).is_err() {
                break;
            }
        }
    }
}

fn icon(props: &Props, prefix: &str) -> Option<RgbaImage> {
    let pixmaps = props
        .get(&format!("{prefix}IconPixmap"))
        .and_then(|value| value.try_clone().ok())
        .and_then(|value| Vec::<(i32, i32, Vec<u8>)>::try_from(value).ok());
    if let Some((width, height, mut bytes)) = pixmaps
        .into_iter()
        .flatten()
        .filter(|(w, h, bytes)| {
            (1..=512).contains(w) && (1..=512).contains(h) && (*w * *h * 4) as usize == bytes.len()
        })
        .min_by_key(|(w, h, _)| (w.max(h) - 24).abs())
    {
        for pixel in bytes.as_chunks_mut::<4>().0 {
            pixel.rotate_left(1);
        }
        return RgbaImage::from_raw(width as u32, height as u32, bytes)
            .map(|image| super::icons::fit(image, 24));
    }
    super::icons::named_icon(
        str_prop(props, &format!("{prefix}IconName")),
        str_prop(props, "IconThemePath"),
        24,
    )
}

#[cfg(test)]
#[test]
#[ignore = "run with dbus-run-session on a private session bus"]
fn indicator_bus_filters_unrelated_signals() {
    let monitor = Connection::session().unwrap();
    let sender = Connection::session().unwrap();
    let messages = indicator_signals(&monitor).unwrap();
    let properties = "org.freedesktop.DBus.Properties";
    for _ in 0..100 {
        sender
            .emit_signal(
                None::<&str>,
                PATH,
                properties,
                "PropertiesChanged",
                &("org.example.Noise", Props::new(), Vec::<String>::new()),
            )
            .unwrap();
    }
    for interface in ITEM_INTERFACES {
        sender
            .emit_signal(
                None::<&str>,
                PATH,
                properties,
                "PropertiesChanged",
                &(interface, Props::new(), Vec::<String>::new()),
            )
            .unwrap();
        sender
            .emit_signal(None::<&str>, PATH, interface, "NewIcon", &())
            .unwrap();
    }
    sender
        .emit_signal(None::<&str>, PATH, MENU, "LayoutUpdated", &(1u32, 0i32))
        .unwrap();
    let expected = sender.unique_name().unwrap();
    let received: Vec<_> = messages
        .map(Result::unwrap)
        .filter(|m| m.header().sender() == Some(expected))
        .map(|m| m.header().member().unwrap().to_string())
        .take(5)
        .collect();
    assert_eq!(
        received,
        [
            "PropertiesChanged",
            "NewIcon",
            "PropertiesChanged",
            "NewIcon",
            "LayoutUpdated"
        ]
    );
}
