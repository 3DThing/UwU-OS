use std::{sync::Mutex, time::Duration};

use smithay::reexports::calloop::channel;
use zbus::{
    blocking::{Proxy, connection::Builder},
    message::Header,
    zvariant::ObjectPath,
};

use super::{BLUEZ, Update};

const AGENT: &str = "/org/uwu/Tray/PairingAgent";

pub struct Prompt {
    pub name: String,
    pub message: String,
    pub code: Option<String>,
    pub input: Option<usize>,
    reply: Option<async_channel::Sender<Option<String>>>,
}

impl Prompt {
    pub fn can_accept(&self) -> bool {
        self.reply.is_some()
    }

    pub fn respond(self, reply: Option<String>) {
        if let Some(sender) = self.reply {
            let _ = sender.try_send(reply);
        }
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum Error {
    Rejected(String),
    Canceled(String),
    #[zbus(error)]
    ZBus(zbus::Error),
}

struct Agent {
    name: String,
    device: String,
    owner: String,
    updates: channel::Sender<Update>,
    reply: Mutex<Option<async_channel::Sender<Option<String>>>>,
}

impl Agent {
    fn check(&self, header: &Header<'_>, device: Option<&ObjectPath<'_>>) -> Result<(), Error> {
        if header
            .sender()
            .is_none_or(|sender| sender.as_str() != self.owner)
            || device.is_some_and(|path| path.as_str() != self.device)
        {
            return Err(Error::Rejected("Unexpected pairing request".into()));
        }
        Ok(())
    }

    fn send(
        &self,
        message: String,
        code: Option<String>,
        input: Option<usize>,
        reply: Option<async_channel::Sender<Option<String>>>,
    ) -> Result<(), Error> {
        self.updates
            .send(Update::Pairing(Some(Prompt {
                name: self.name.clone(),
                message,
                code,
                input,
                reply,
            })))
            .map_err(|_| Error::Canceled("The shell closed".into()))
    }

    async fn request(
        &self,
        message: &str,
        code: Option<String>,
        input: Option<usize>,
    ) -> Result<String, Error> {
        let (sender, receiver) = async_channel::bounded(1);
        {
            let mut active = self.reply.lock().unwrap();
            if let Some(old) = active.replace(sender.clone()) {
                old.close();
            }
        }
        self.send(message.into(), code, input, Some(sender))?;
        receiver
            .recv()
            .await
            .ok()
            .flatten()
            .ok_or_else(|| Error::Canceled("Pairing canceled".into()))
    }

    fn finish(&self) {
        if let Some(sender) = self.reply.lock().unwrap().take() {
            sender.close();
        }
        let _ = self.updates.send(Update::Pairing(None));
    }
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    fn release(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        self.check(&header, None)?;
        self.finish();
        Ok(())
    }

    fn cancel(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        self.release(header)
    }

    async fn request_pin_code(
        &self,
        device: ObjectPath<'_>,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, Error> {
        self.check(&header, Some(&device))?;
        let pin = self
            .request("Введите PIN устройства", None, Some(16))
            .await?;
        if pin.is_empty() || pin.len() > 16 || !pin.is_ascii() {
            return Err(Error::Rejected("Invalid PIN".into()));
        }
        Ok(pin)
    }

    fn display_pin_code(
        &self,
        device: ObjectPath<'_>,
        pincode: String,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Error> {
        self.check(&header, Some(&device))?;
        self.send(
            "Введите этот PIN на устройстве".into(),
            Some(pincode),
            None,
            None,
        )
    }

    async fn request_passkey(
        &self,
        device: ObjectPath<'_>,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<u32, Error> {
        self.check(&header, Some(&device))?;
        let pin = self
            .request("Введите шестизначный код", None, Some(6))
            .await?;
        pin.parse::<u32>()
            .ok()
            .filter(|_| pin.len() == 6)
            .ok_or_else(|| Error::Rejected("Invalid passkey".into()))
    }

    fn display_passkey(
        &self,
        device: ObjectPath<'_>,
        passkey: u32,
        entered: u16,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Error> {
        self.check(&header, Some(&device))?;
        self.send(
            format!("Введите код на устройстве ({}/6)", entered.min(6)),
            Some(format!("{passkey:06}")),
            None,
            None,
        )
    }

    async fn request_confirmation(
        &self,
        device: ObjectPath<'_>,
        passkey: u32,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Error> {
        self.check(&header, Some(&device))?;
        self.request(
            "Совпадает ли код на устройстве?",
            Some(format!("{passkey:06}")),
            None,
        )
        .await
        .map(drop)
    }

    async fn request_authorization(
        &self,
        device: ObjectPath<'_>,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Error> {
        self.check(&header, Some(&device))?;
        self.request("Разрешить сопряжение?", None, None)
            .await
            .map(drop)
    }

    async fn authorize_service(
        &self,
        device: ObjectPath<'_>,
        uuid: String,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Error> {
        self.check(&header, Some(&device))?;
        self.request("Разрешить подключение профиля?", Some(uuid), None)
            .await
            .map(drop)
    }
}

pub(super) fn pair(path: &str, name: String, updates: channel::Sender<Update>) -> zbus::Result<()> {
    let bus = Builder::system()?
        .method_timeout(Duration::from_secs(60))
        .build()?;
    let owner = Proxy::new(
        &bus,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )?
    .call::<_, _, String>("GetNameOwner", &(BLUEZ,))?;
    let manager = Proxy::new(&bus, BLUEZ, "/org/bluez", "org.bluez.AgentManager1")?;
    let agent = ObjectPath::try_from(AGENT)?;
    bus.object_server().at(
        AGENT,
        Agent {
            name,
            device: path.into(),
            owner,
            updates: updates.clone(),
            reply: Mutex::new(None),
        },
    )?;
    manager.call::<_, _, ()>("RegisterAgent", &(&agent, "KeyboardDisplay"))?;
    let device = Proxy::new(&bus, BLUEZ, path, "org.bluez.Device1")?;
    let result = device.call::<_, _, ()>("Pair", &()).and_then(|_| {
        if device.get_property::<bool>("Connected").unwrap_or(false) {
            Ok(())
        } else {
            device.call("Connect", &())
        }
    });
    let _ = manager.call::<_, _, ()>("UnregisterAgent", &(&agent,));
    let _ = updates.send(Update::Pairing(None));
    result
}
