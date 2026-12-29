//! Durable, machine-wide curves. Never persist a boot-local inode, hwmon
//! number, sysfs write path, service instance, or fixed manual speed.
use super::{Fan, Profile, name};
use std::{collections::BTreeMap, fs, io, os::unix::fs::PermissionsExt, path::Path};

const FILE: &str = "/var/lib/uwu-cooling/curves.json";
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct Curves(BTreeMap<String, [u32; 6]>);

fn key(fan: &Fan) -> io::Result<String> {
    let dir = fan
        .mode
        .parent()
        .ok_or_else(|| io::Error::other("Missing controller"))?;
    let driver = name(dir).ok_or_else(|| io::Error::other("Missing driver"))?;
    // The resolved platform or PCI parent survives hwmon enumeration changes.
    let device = if dir.parent().is_some_and(|p| p.ends_with("hwmon")) {
        dir.parent().unwrap().parent().unwrap()
    } else {
        dir
    };
    let identity = ["vendor", "device", "subsystem_vendor", "subsystem_device"].map(|attr| {
        fs::read_to_string(device.join(attr))
            .ok()
            .map(|s| s.trim().to_owned())
    });
    Ok(serde_json::to_string(&(
        device,
        identity,
        driver,
        fan.mode.file_name(),
        fan.target.file_name(),
        fan.pwm_max,
        fan.max,
    ))?)
}

impl Curves {
    pub fn load() -> io::Result<Self> {
        Self::read(Path::new(FILE))
    }
    fn read(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Ok(Self(serde_json::from_slice(&bytes)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }
    pub fn get(&self, fan: &Fan) -> Option<[u32; 6]> {
        self.lookup(fan, false)
    }
    /// Inactive editor presets must never be restored by the boot service.
    pub fn preset(&self, fan: &Fan) -> Option<[u32; 6]> {
        self.lookup(fan, true)
    }
    fn lookup(&self, fan: &Fan, include_inactive: bool) -> Option<[u32; 6]> {
        let k = key(fan).ok()?;
        let points = *self.0.get(&k).or_else(|| {
            if include_inactive {
                self.0.get(&format!("inactive:{k}"))
            } else {
                None
            }
        })?;
        fan.valid_from(
            Profile::Curve(points),
            if fan.is_smc() { 1 } else { fan.min },
        )
        .then_some(points)
    }
    pub fn update(&mut self, fan: &Fan, profile: Profile) -> io::Result<()> {
        if self.change(fan, profile)? {
            self.write(Path::new(FILE))?;
        }
        Ok(())
    }
    pub fn from_active(fans: &[Fan]) -> io::Result<Self> {
        let mut curves = Self::default();
        for fan in fans {
            if let Profile::Curve(points) = fan.current()? {
                curves.change(fan, Profile::Curve(points))?;
            }
        }
        Ok(curves)
    }
    pub fn count(&self) -> usize {
        self.0
            .keys()
            .filter(|k| !k.starts_with("inactive:"))
            .count()
    }
    fn change(&mut self, fan: &Fan, profile: Profile) -> io::Result<bool> {
        match profile {
            Profile::Manual(_) => Ok(false),
            Profile::Standard => {
                let k = key(fan)?;
                let Some(points) = self.0.remove(&k) else {
                    return Ok(false);
                };
                self.0.insert(format!("inactive:{k}"), points);
                Ok(true)
            }
            Profile::Curve(points) => {
                let k = key(fan)?;
                if !fan.valid_from(profile, if fan.is_smc() { 1 } else { fan.min }) {
                    return Err(io::Error::other("Invalid curve"));
                }
                self.0.remove(&format!("inactive:{k}"));
                Ok(self.0.insert(k, points) != Some(points))
            }
        }
    }
    fn write(&self, path: &Path) -> io::Result<()> {
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(tmp.as_file(), &self.0)?;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o644))?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
        fs::File::open(dir)?.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn survives_reenumeration_but_not_device_or_unit_changes() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("curves.json");
        let device = root.path().join("pci0000:01");
        let hw = device.join("hwmon/hwmon2");
        fs::create_dir_all(&hw).unwrap();
        fs::write(hw.join("name"), "amdgpu").unwrap();
        let mut fan = Fan {
            id: "2_1_100".into(),
            label: "GPU".into(),
            mode: hw.join("pwm1_enable"),
            target: hw.join("pwm1"),
            tach: hw.join("fan1_input"),
            min: 35,
            max: 100,
            trip: 90,
            pwm_max: Some(255),
            inode: 100,
            sensors: vec![],
        };
        let points = fan.defaults();
        let mut saved = Curves::read(&file).unwrap();
        assert!(saved.change(&fan, Profile::Curve(points)).unwrap());
        saved.write(&file).unwrap();
        let mut saved = Curves::read(&file).unwrap();
        let new = device.join("hwmon/hwmon8");
        fs::rename(hw, &new).unwrap();
        fan.mode = new.join("pwm1_enable");
        fan.target = new.join("pwm1");
        fan.inode = 567;
        fan.id = "8_1_567".into();
        assert_eq!(saved.get(&fan), Some(points));
        fan.pwm_max = Some(100);
        assert!(saved.get(&fan).is_none());
        fan.pwm_max = Some(255);
        fs::write(device.join("vendor"), "0x1234").unwrap();
        assert!(saved.get(&fan).is_none());
        fs::remove_file(device.join("vendor")).unwrap();
        assert!(!saved.change(&fan, Profile::Manual(60)).unwrap());
        assert_eq!(saved.get(&fan), Some(points));
        assert!(saved.change(&fan, Profile::Standard).unwrap());
        saved.write(&file).unwrap();
        let mut saved = Curves::read(&file).unwrap();
        assert_eq!(saved.count(), 0);
        assert!(saved.get(&fan).is_none());
        assert_eq!(saved.preset(&fan), Some(points));
        assert!(saved.change(&fan, Profile::Curve(points)).unwrap());
        assert_eq!(saved.count(), 1);
        assert_eq!(saved.get(&fan), Some(points));
    }
}
