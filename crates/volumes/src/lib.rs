//! UDisks2-backed removable volumes shared by the shell and Files.
//! Operations use system D-Bus and the normal polkit authorization rules.
use gio::glib::{
    self, Variant,
    variant::{ObjectPath, ToVariant},
};
use std::{
    collections::HashMap,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
    time::Duration,
};

const SERVICE: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const FS: &str = "org.freedesktop.UDisks2.Filesystem";
type Properties = HashMap<String, Variant>;
type Objects = HashMap<ObjectPath, HashMap<String, Properties>>;

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Key {
    pub block: String,
    pub drive: String,
    pub uuid: String,
    pub serial: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Volume {
    pub key: Key,
    pub name: String,
    pub root: Option<PathBuf>,
}

fn error(message: &str) -> glib::Error {
    glib::Error::new(gio::IOErrorEnum::Failed, message)
}

fn property<T: glib::variant::FromVariant>(properties: &Properties, key: &str) -> Option<T> {
    properties.get(key)?.get::<T>()
}

fn flag(properties: &Properties, key: &str) -> bool {
    property(properties, key).unwrap_or(false)
}

fn removable(drive: &Properties) -> bool {
    flag(drive, "Removable")
        || flag(drive, "MediaRemovable")
        || property::<String>(drive, "ConnectionBus").as_deref() == Some("usb")
}

fn mount_paths(fs: &Properties) -> Vec<PathBuf> {
    property::<Vec<Vec<u8>>>(fs, "MountPoints")
        .unwrap_or_default()
        .into_iter()
        .filter_map(|mut raw| {
            if raw.last() == Some(&0) {
                raw.pop();
            }
            if raw.contains(&0) {
                return None;
            }
            let path = PathBuf::from(std::ffi::OsString::from_vec(raw));
            path.is_absolute().then_some(path)
        })
        .collect()
}

fn protected_root(path: &Path) -> bool {
    [
        "/",
        "/boot",
        "/boot/efi",
        "/efi",
        "/usr",
        "/var",
        "/home",
        "/opt",
        "/etc",
        "/run",
        "/tmp",
    ]
    .iter()
    .any(|root| path == Path::new(root))
}

fn safe_block(block: &Properties, fs: &Properties) -> bool {
    !property::<bool>(block, "HintSystem").unwrap_or(true)
        && !flag(block, "HintIgnore")
        && !mount_paths(fs).iter().any(|path| protected_root(path))
}

fn volumes(objects: &Objects) -> Vec<Volume> {
    let mut result = Vec::new();
    for (path, interfaces) in objects {
        let (Some(block), Some(fs)) = (interfaces.get(BLOCK), interfaces.get(FS)) else {
            continue;
        };
        if !safe_block(block, fs) {
            continue;
        }
        let Some(drive_path) = property::<ObjectPath>(block, "Drive") else {
            continue;
        };
        let Some(drive) = objects
            .get(&drive_path)
            .and_then(|object| object.get(DRIVE))
        else {
            continue;
        };
        if !removable(drive) {
            continue;
        }
        let label = property::<String>(block, "IdLabel").unwrap_or_default();
        let model = property::<String>(drive, "Model").unwrap_or_default();
        let device = path.as_str().rsplit('/').next().unwrap_or("USB");
        let name = if !label.trim().is_empty() {
            label
        } else if !model.trim().is_empty() {
            format!("{} ({device})", model.trim())
        } else {
            format!("Съёмный диск ({device})")
        };
        // Do not allow control characters in desktop labels.
        let name: String = name
            .chars()
            .filter(|ch| !ch.is_control())
            .take(120)
            .collect();
        result.push(Volume {
            key: Key {
                block: path.as_str().to_owned(),
                drive: drive_path.as_str().to_owned(),
                uuid: property(block, "IdUUID").unwrap_or_default(),
                serial: property(drive, "Serial").unwrap_or_default(),
            },
            name,
            root: mount_paths(fs).into_iter().next(),
        });
    }
    result.sort_by(|a, b| (&a.name, &a.key.block).cmp(&(&b.name, &b.key.block)));
    result
}

async fn objects(bus: &gio::DBusConnection) -> Result<Objects, glib::Error> {
    let reply = bus
        .call_future(
            Some(SERVICE),
            ROOT,
            MANAGER,
            "GetManagedObjects",
            None,
            None,
            gio::DBusCallFlags::NONE,
            10_000,
        )
        .await?;
    reply
        .get::<(Objects,)>()
        .map(|(objects,)| objects)
        .ok_or_else(|| error("Некорректный ответ UDisks2"))
}

async fn bus() -> Result<gio::DBusConnection, glib::Error> {
    gio::bus_get_future(gio::BusType::System).await
}

fn find(objects: &Objects, key: &Key) -> Result<Volume, glib::Error> {
    volumes(objects)
        .into_iter()
        .find(|volume| &volume.key == key)
        .ok_or_else(|| error("Носитель отключён или изменился"))
}

async fn method(
    bus: &gio::DBusConnection,
    path: &str,
    interface: &str,
    method: &str,
) -> Result<Variant, glib::Error> {
    let args = (Properties::new(),).to_variant();
    bus.call_future(
        Some(SERVICE),
        path,
        interface,
        method,
        Some(&args),
        None,
        gio::DBusCallFlags::NONE,
        120_000,
    )
    .await
}

/// Return the exact mount root, mounting only when necessary.
pub async fn open(key: &Key) -> Result<PathBuf, glib::Error> {
    let bus = bus().await?;
    let volume = find(&objects(&bus).await?, key)?;
    if let Some(root) = volume.root {
        return Ok(root);
    }
    let reply = method(&bus, &key.block, FS, "Mount").await?;
    let (path,) = reply
        .get::<(String,)>()
        .ok_or_else(|| error("UDisks2 не вернул точку монтирования"))?;
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err(error("Некорректная точка монтирования"));
    }
    Ok(path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal {
    PoweredOff,
    Ejected,
    Unmounted,
}

impl Removal {
    pub fn message(self) -> &'static str {
        match self {
            Self::PoweredOff | Self::Ejected => "Носитель безопасно извлечён. Его можно отключить.",
            Self::Unmounted => {
                "Все разделы размонтированы. Устройство не поддерживает отключение питания."
            }
        }
    }
}

fn mounted_on_drive(objects: &Objects, key: &Key) -> Result<Vec<String>, glib::Error> {
    find(objects, key)?;
    let mut paths = Vec::new();
    for (path, interfaces) in objects {
        let (Some(block), Some(fs)) = (interfaces.get(BLOCK), interfaces.get(FS)) else {
            continue;
        };
        if property::<ObjectPath>(block, "Drive").is_none_or(|drive| drive.as_str() != key.drive) {
            continue;
        }
        if mount_paths(fs).is_empty() {
            continue;
        }
        if !safe_block(block, fs) {
            return Err(error(
                "На носителе есть системный или защищённый раздел; извлечение запрещено",
            ));
        }
        paths.push(path.as_str().to_owned());
    }
    paths.sort();
    Ok(paths)
}

/// Never force unmount. Validate every mounted partition before changing any;
/// recheck the selected device and mounts before powering off the whole drive.
/// UDisks performs the final kernel busy check and flushes the device.
pub async fn eject(key: &Key) -> Result<Removal, glib::Error> {
    let bus = bus().await?;
    let initial = objects(&bus).await?;
    let mounted = mounted_on_drive(&initial, key)?;
    for path in mounted {
        let current = objects(&bus).await?;
        if mounted_on_drive(&current, key)?.contains(&path) {
            method(&bus, &path, FS, "Unmount").await?;
        }
    }
    let current = objects(&bus).await?;
    if !mounted_on_drive(&current, key)?.is_empty() {
        return Err(error("На носителе ещё есть смонтированные разделы"));
    }
    let drive_path =
        ObjectPath::try_from(key.drive.as_str()).map_err(|_| error("Некорректный носитель"))?;
    let drive = current
        .get(&drive_path)
        .and_then(|object| object.get(DRIVE))
        .ok_or_else(|| error("Носитель уже отключён"))?;
    if flag(drive, "CanPowerOff") {
        // PowerOff can also remove other logical drives on a multi-slot reader.
        // Leave those alone instead of unexpectedly detaching another device.
        if let Some(sibling) = property::<String>(drive, "SiblingId").filter(|id| !id.is_empty())
            && current.iter().any(|(path, object)| {
                path != &drive_path
                    && object.get(DRIVE).is_some_and(|other| {
                        property::<String>(other, "SiblingId").as_ref() == Some(&sibling)
                    })
            })
        {
            if flag(drive, "Ejectable") {
                method(&bus, &key.drive, DRIVE, "Eject").await?;
                return Ok(Removal::Ejected);
            }
            return Err(error(
                "Устройство содержит несколько связанных дисков; разделы размонтированы, отключение питания отменено",
            ));
        }
        method(&bus, &key.drive, DRIVE, "PowerOff").await?;
        Ok(Removal::PoweredOff)
    } else if flag(drive, "Ejectable") {
        method(&bus, &key.drive, DRIVE, "Eject").await?;
        Ok(Removal::Ejected)
    } else {
        Ok(Removal::Unmounted)
    }
}

struct Subscriptions(gio::DBusConnection, Vec<gio::SignalSubscriptionId>);
impl Drop for Subscriptions {
    fn drop(&mut self) {
        for id in self.1.drain(..) {
            self.0.signal_unsubscribe(id);
        }
    }
}

/// Subscribe first, then enumerate, so a hotplug between startup and initial
/// enumeration cannot be lost. A one-slot channel coalesces signal bursts.
/// The caller runs this future on its own GLib context; no polling when idle.
pub async fn watch(mut changed: impl FnMut(Vec<Volume>) -> bool) -> Result<(), glib::Error> {
    let bus = bus().await?;
    let (tx, rx) = async_channel::bounded::<()>(1);
    let mut subscriptions = Subscriptions(bus.clone(), Vec::new());
    for member in ["InterfacesAdded", "InterfacesRemoved"] {
        let tx = tx.clone();
        subscriptions.1.push(bus.signal_subscribe(
            Some(SERVICE),
            Some(MANAGER),
            Some(member),
            Some(ROOT),
            None,
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, _, _| {
                let _ = tx.try_send(());
            },
        ));
    }
    let signal = tx.clone();
    subscriptions.1.push(bus.signal_subscribe(
        Some(SERVICE),
        Some("org.freedesktop.DBus.Properties"),
        Some("PropertiesChanged"),
        None,
        None,
        gio::DBusSignalFlags::NONE,
        move |_, _, _, _, _, params| {
            if let Some((interface, properties, invalidated)) =
                params.get::<(String, Properties, Vec<String>)>()
            {
                let relevant = match interface.as_str() {
                    FS => &["MountPoints"][..],
                    BLOCK => &["IdLabel", "IdUUID", "Drive", "HintSystem", "HintIgnore"][..],
                    DRIVE => &[
                        "Removable",
                        "MediaRemovable",
                        "ConnectionBus",
                        "Model",
                        "Serial",
                        "MediaAvailable",
                    ][..],
                    _ => &[][..],
                };
                if relevant.iter().any(|name| {
                    properties.contains_key(*name) || invalidated.iter().any(|value| value == name)
                }) {
                    let _ = signal.try_send(());
                }
            }
        },
    ));
    subscriptions.1.push(bus.signal_subscribe(
        Some("org.freedesktop.DBus"),
        Some("org.freedesktop.DBus"),
        Some("NameOwnerChanged"),
        Some("/org/freedesktop/DBus"),
        Some(SERVICE),
        gio::DBusSignalFlags::NONE,
        move |_, _, _, _, _, _| {
            let _ = tx.try_send(());
        },
    ));
    let mut last = None;
    loop {
        match objects(&bus).await {
            Ok(objects) => {
                let next = volumes(&objects);
                if last.as_ref() != Some(&next) {
                    if !changed(next.clone()) {
                        return Ok(());
                    }
                    last = Some(next);
                }
            }
            Err(problem) => {
                // A failed enumeration is not evidence that the disk vanished.
                // Keep the last snapshot; actions always revalidate via UDisks.
                eprintln!("UwU removable media: {problem}");
            }
        }
        if rx.recv().await.is_err() {
            return Ok(());
        }
        glib::timeout_future(Duration::from_millis(100)).await;
        while rx.try_recv().is_ok() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn object(path: &str) -> ObjectPath {
        ObjectPath::try_from(path).unwrap()
    }
    fn props(values: &[(&str, Variant)]) -> Properties {
        values
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect()
    }
    fn fixture() -> Objects {
        let drive = object("/drive/usb");
        let block = object("/block/usb1");
        let mut objects = Objects::new();
        objects.insert(
            drive.clone(),
            HashMap::from([(
                DRIVE.into(),
                props(&[
                    ("ConnectionBus", "usb".to_variant()),
                    ("Serial", "123".to_variant()),
                ]),
            )]),
        );
        objects.insert(
            block,
            HashMap::from([
                (
                    BLOCK.into(),
                    props(&[
                        ("Drive", drive.to_variant()),
                        ("HintSystem", false.to_variant()),
                        ("IdUUID", "abcd".to_variant()),
                        ("IdLabel", "USB disk".to_variant()),
                    ]),
                ),
                (
                    FS.into(),
                    props(&[(
                        "MountPoints",
                        vec![b"/run/media/user/USB disk\0".to_vec()].to_variant(),
                    )]),
                ),
            ]),
        );
        objects
    }
    #[test]
    fn usb_root_is_exact_and_unmounted_volume_is_visible() {
        let mut objects = fixture();
        let list = volumes(&objects);
        assert_eq!(list.len(), 1);
        assert_eq!(
            list[0].root.as_deref(),
            Some(Path::new("/run/media/user/USB disk"))
        );
        objects
            .get_mut(&object("/block/usb1"))
            .unwrap()
            .get_mut(FS)
            .unwrap()
            .insert("MountPoints".into(), Vec::<Vec<u8>>::new().to_variant());
        let next = volumes(&objects);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].key, list[0].key);
        assert!(next[0].root.is_none());
    }
    #[test]
    fn system_partition_and_reused_identity_are_not_operated_on() {
        let mut objects = fixture();
        let key = volumes(&objects)[0].key.clone();
        let mut second = objects[&object("/block/usb1")].clone();
        second
            .get_mut(BLOCK)
            .unwrap()
            .insert("HintSystem".into(), true.to_variant());
        objects.insert(object("/block/usb2"), second);
        assert!(mounted_on_drive(&objects, &key).is_err());
        objects
            .get_mut(&object("/block/usb1"))
            .unwrap()
            .get_mut(BLOCK)
            .unwrap()
            .insert("IdUUID".into(), "different".to_variant());
        assert!(find(&objects, &key).is_err());
    }
    #[test]
    fn internal_drive_does_not_appear() {
        let mut objects = fixture();
        objects
            .get_mut(&object("/drive/usb"))
            .unwrap()
            .get_mut(DRIVE)
            .unwrap()
            .insert("ConnectionBus".into(), "ata".to_variant());
        assert!(volumes(&objects).is_empty());
    }
}
