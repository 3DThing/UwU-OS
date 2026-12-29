use std::collections::{HashMap, HashSet};

use gio::prelude::*;
use gtk::glib::{Variant, variant::ObjectPath};
use uwu_network::{Security, fields, security};

use crate::{
    design::Result,
    system::{command, command_input},
};

#[derive(Clone)]
enum Target {
    Wifi {
        bssid: String,
        interface: String,
        security: Security,
    },
    Bluetooth {
        path: ObjectPath,
        paired: bool,
        connected: bool,
    },
}

#[derive(Clone)]
pub struct Device {
    pub label: String,
    pub password: bool,
    pub group: Group,
    pub detail: String,
    signal: u8,
    target: Target,
}

async fn bluez(path: &str, interface: &str) -> Result<gio::DBusProxy> {
    Ok(gio::DBusProxy::for_bus_future(
        gio::BusType::System,
        gio::DBusProxyFlags::DO_NOT_LOAD_PROPERTIES | gio::DBusProxyFlags::DO_NOT_CONNECT_SIGNALS,
        None,
        "org.bluez",
        path,
        interface,
    )
    .await?)
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Wifi,
    Bluetooth,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    Connected,
    Available,
    Paired,
}

pub fn changes_devices(member: &str, parameters: &Variant) -> bool {
    match member {
        "InterfacesAdded" | "InterfacesRemoved" | "AccessPointAdded" | "AccessPointRemoved" => true,
        "PropertiesChanged" => parameters
            .get::<(String, Properties, Vec<String>)>()
            .is_some_and(|(_, values, invalidated)| {
                [
                    "ActiveAccessPoint",
                    "WirelessEnabled",
                    "Connected",
                    "Powered",
                    "Paired",
                    "Alias",
                    "Ssid",
                    "State",
                ]
                .iter()
                .any(|key| {
                    values.contains_key(*key) || invalidated.iter().any(|value| value == key)
                })
            }),
        _ => false,
    }
}

type Properties = HashMap<String, Variant>;
type Objects = HashMap<ObjectPath, HashMap<String, Properties>>;

async fn bluez_objects() -> Result<Objects> {
    let proxy = bluez("/", "org.freedesktop.DBus.ObjectManager").await?;
    let data = proxy
        .call_future("GetManagedObjects", None, gio::DBusCallFlags::NONE, 12_000)
        .await?;
    let (objects,): (Objects,) = data
        .get()
        .ok_or_else(|| std::io::Error::other("Invalid BlueZ response"))?;
    Ok(objects)
}

fn adapter(objects: &Objects) -> Option<(&ObjectPath, bool)> {
    objects
        .iter()
        .filter_map(|(path, interfaces)| {
            let properties = interfaces.get("org.bluez.Adapter1")?;
            let powered = properties.get("Powered")?.get::<bool>()?;
            Some((path, powered))
        })
        .min_by_key(|(path, powered)| (!powered, path.as_str()))
}

pub async fn bluetooth_power() -> Result<bool> {
    adapter(&bluez_objects().await?)
        .map(|(_, powered)| powered)
        .ok_or_else(|| std::io::Error::other("No BlueZ adapter").into())
}

pub async fn toggle_bluetooth() -> Result<()> {
    use gtk::glib::variant::ToVariant;
    let objects = bluez_objects().await?;
    let (selected, powered) =
        adapter(&objects).ok_or_else(|| std::io::Error::other("No BlueZ adapter"))?;
    let targets: Vec<_> = if powered {
        objects
            .iter()
            .filter_map(|(path, interfaces)| {
                let properties = interfaces.get("org.bluez.Adapter1")?;
                properties.get("Powered")?.get::<bool>()?.then_some(path)
            })
            .collect()
    } else {
        vec![selected]
    };
    for path in targets {
        let proxy = bluez(path.as_str(), "org.freedesktop.DBus.Properties").await?;
        let value = ("org.bluez.Adapter1", "Powered", (!powered).to_variant()).to_variant();
        proxy
            .call_future("Set", Some(&value), gio::DBusCallFlags::NONE, 12_000)
            .await?;
    }
    Ok(())
}

impl Device {
    pub fn is_current_wifi(&self) -> bool {
        matches!(self.target, Target::Wifi { .. }) && self.group == Group::Connected
    }
    pub async fn connect(&self, password: Option<String>) -> Result<()> {
        match &self.target {
            Target::Wifi {
                bssid,
                interface,
                security,
            } => {
                if self.group == Group::Connected {
                    // Verify the selected AP is still active before disconnecting.
                    let current = command(
                        "nmcli",
                        &[
                            "-t",
                            "-f",
                            "IN-USE,BSSID,DEVICE",
                            "device",
                            "wifi",
                            "list",
                            "--rescan",
                            "no",
                        ],
                    )
                    .await?;
                    if !current.lines().any(|line| {
                        fields(line) == vec![String::from("*"), bssid.clone(), interface.clone()]
                    }) {
                        return Err(std::io::Error::other("Активное подключение изменилось").into());
                    }
                    command("nmcli", &["device", "disconnect", interface]).await?;
                    return Ok(());
                }
                if *security == Security::Enterprise {
                    let ssid = self.label.clone();
                    let bssid = bssid.clone();
                    let result = gio::spawn_blocking(move || {
                        uwu_network::connect_saved_enterprise(&ssid, &bssid)
                    })
                    .await
                    .map_err(|_| std::io::Error::other("Не удалось проверить профили 802.1X"))??;
                    if !result {
                        let mut editor = std::process::Command::new("nm-connection-editor")
                            .args(["--create", "--type=wifi"])
                            .spawn()
                            .map_err(|error| {
                                std::io::Error::other(format!(
                                    "Настройте 802.1X через nm-connection-editor: {error}"
                                ))
                            })?;
                        std::thread::spawn(move || {
                            let _ = editor.wait();
                        });
                    }
                    return Ok(());
                }
                if *security == Security::Unsupported {
                    return Err(std::io::Error::other(
                        "Этот тип защиты требует ручной настройки NetworkManager",
                    )
                    .into());
                }
                let mut args = vec!["--wait", "20"];
                if password.is_some() {
                    args.push("--ask");
                }
                args.extend(["device", "wifi", "connect", bssid.as_str()]);
                let input = password.map(|password| format!("{password}\n"));
                command_input("nmcli", &args, input).await?;
            }
            Target::Bluetooth {
                path,
                paired,
                connected,
            } => {
                let proxy = bluez(path.as_str(), "org.bluez.Device1").await?;
                if !paired {
                    proxy
                        .call_future("Pair", None, gio::DBusCallFlags::NONE, 30_000)
                        .await?;
                }
                proxy
                    .call_future(
                        if *connected { "Disconnect" } else { "Connect" },
                        None,
                        gio::DBusCallFlags::NONE,
                        15_000,
                    )
                    .await?;
            }
        }
        Ok(())
    }
}

pub async fn devices(kind: Kind, rescan: bool) -> Result<Vec<Device>> {
    if kind == Kind::Bluetooth {
        let objects = bluez_objects().await?;
        if rescan && let Some((path, true)) = adapter(&objects) {
            let adapter = bluez(path.as_str(), "org.bluez.Adapter1").await?;
            adapter
                .call_future("StartDiscovery", None, gio::DBusCallFlags::NONE, 5_000)
                .await?;
            gtk::glib::timeout_future_seconds(5).await;
            let found = Box::pin(devices(kind, false)).await;
            adapter
                .call_future("StopDiscovery", None, gio::DBusCallFlags::NONE, 5_000)
                .await?;
            return found;
        }
        let mut devices: Vec<_> = objects
            .into_iter()
            .filter_map(|(path, interfaces)| {
                let properties = interfaces.get("org.bluez.Device1")?;
                let alias = properties.get("Alias")?.get::<String>()?;
                let paired = properties
                    .get("Paired")
                    .and_then(Variant::get::<bool>)
                    .unwrap_or(false);
                let connected = properties
                    .get("Connected")
                    .and_then(Variant::get::<bool>)
                    .unwrap_or(false);
                let group = if connected {
                    Group::Connected
                } else if paired {
                    Group::Paired
                } else {
                    Group::Available
                };
                Some(Device {
                    label: alias,
                    password: false,
                    group,
                    detail: String::new(),
                    signal: 0,
                    target: Target::Bluetooth {
                        path,
                        paired,
                        connected,
                    },
                })
            })
            .collect();
        devices.sort_by(|a, b| {
            (a.group != Group::Connected, &a.label).cmp(&(b.group != Group::Connected, &b.label))
        });
        return Ok(devices);
    }
    let list = command(
        "nmcli",
        &[
            "--wait",
            "15",
            "-t",
            "-f",
            "IN-USE,BSSID,SSID,SECURITY,SIGNAL,DEVICE",
            "device",
            "wifi",
            "list",
            "--rescan",
            if rescan { "yes" } else { "no" },
        ],
    )
    .await?;
    let mut points: Vec<_> = list
        .lines()
        .filter_map(|line| {
            let [active, bssid, name, protection, signal, interface]: [String; 6] =
                fields(line).try_into().ok()?;
            if name.is_empty() || bssid.is_empty() {
                return None;
            }
            let security = security(&protection);
            let password = security == Security::Personal;
            Some(Device {
                label: name,
                password,
                group: if active == "*" {
                    Group::Connected
                } else {
                    Group::Available
                },
                detail: if security == Security::Open {
                    String::new()
                } else {
                    protection
                },
                signal: signal.parse::<u8>().unwrap_or_default().min(100),
                target: Target::Wifi {
                    bssid,
                    interface,
                    security,
                },
            })
        })
        .collect();
    points.sort_by_key(|point| {
        (
            point.group != Group::Connected,
            std::cmp::Reverse(point.signal),
        )
    });
    let mut seen = HashSet::new();
    points.retain(|point| seen.insert((point.label.clone(), point.detail.clone())));
    Ok(points)
}
