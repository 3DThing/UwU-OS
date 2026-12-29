//! Only AccountsService modifies accounts. Polkit authorises each operation.
use super::*;
mod photo;
mod view;
use glib::{Variant, variant::ObjectPath};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_ulong, c_void};
pub use view::show;

const SERVICE: &str = "org.freedesktop.Accounts";
const ROOT: &str = "/org/freedesktop/Accounts";
const USER: &str = "org.freedesktop.Accounts.User";
type Reply<T> = std::result::Result<T, String>;

#[derive(Clone, PartialEq, Eq)]
struct User {
    path: String,
    uid: u64,
    login: String,
    name: String,
    admin: bool,
    locked: bool,
    icon: String,
}
impl User {
    fn own(&self) -> bool {
        // Compare the numeric identity even if the login was renamed during this session.
        self.uid == u64::from(unsafe { getuid() })
    }
}
struct Service(gio::DBusConnection);
impl Service {
    fn connect() -> Reply<Self> {
        gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)
            .map(Self)
            .map_err(|e| e.to_string())
    }
}
trait Accounts {
    fn call(&self, path: &str, interface: &str, method: &str, args: Variant) -> Reply<Variant>;
    fn list(&self) -> Reply<Vec<User>> {
        let (paths,) = self
            .call(ROOT, SERVICE, "ListCachedUsers", ().to_variant())?
            .get::<(Vec<ObjectPath>,)>()
            .ok_or("Некорректный список пользователей")?;
        let mut users = Vec::new();
        for path in paths {
            let (props,) = self
                .call(
                    &path,
                    "org.freedesktop.DBus.Properties",
                    "GetAll",
                    (USER,).to_variant(),
                )?
                .get::<(HashMap<String, Variant>,)>()
                .ok_or("Не удалось получить профиль")?;
            macro_rules! prop {
                ($name:literal,$ty:ty) => {
                    props
                        .get($name)
                        .and_then(|v| v.get::<$ty>())
                        .ok_or(concat!("Нет свойства ", $name))?
                };
            }
            if prop!("SystemAccount", bool)
                || !prop!("LocalAccount", bool)
                || prop!("Uid", u64) == 0
            {
                continue;
            }
            users.push(User {
                path: path.to_string(),
                uid: prop!("Uid", u64),
                login: prop!("UserName", String),
                name: prop!("RealName", String),
                admin: prop!("AccountType", i32) == 1,
                locked: prop!("Locked", bool),
                icon: prop!("IconFile", String),
            });
        }
        users.sort_by_key(|u| (!u.own(), u.uid));
        Ok(users)
    }
    fn execute(&self, action: Action) -> Reply<()> {
        let (u, change) = match action {
            Action::Create(login, name, password) => {
                let hash = hash(password)?;
                let (path,) = self
                    .call(
                        ROOT,
                        SERVICE,
                        "CreateUser",
                        (login.as_str(), name, 0i32).to_variant(),
                    )?
                    .get::<(ObjectPath,)>()
                    .ok_or("Обновите список пользователей")?;
                return self.call(&path,USER,"SetPassword",(hash,"").to_variant())
                    .map(|_|())
                    .map_err(|e|format!("Запись {login} создана. Пароль не установлен. Обновите список и задайте пароль в профиле. {e}"));
            }
            Action::Edit(u, c) => (u, c),
        };
        let users = self.list()?;
        check(&users, &u, &change)?;
        let (method, args) = match change {
            Change::Name(v) => ("SetRealName", (v,).to_variant()),
            Change::Icon(png) => {
                // AccountsService copies this PNG while the call is in progress.
                use std::io::Write;
                let mut file = tempfile::Builder::new()
                    .suffix(".png")
                    .tempfile()
                    .map_err(|e| e.to_string())?;
                file.write_all(&png).map_err(|e| e.to_string())?;
                let path = file
                    .path()
                    .to_str()
                    .ok_or("Недопустимый путь к временному файлу")?;
                return self
                    .call(&u.path, USER, "SetIconFile", (path,).to_variant())
                    .map(|_| ());
            }
            Change::Password(password) => ("SetPassword", (hash(password)?, "").to_variant()),
            Change::Role => ("SetAccountType", (i32::from(!u.admin),).to_variant()),
            Change::Lock => ("SetLocked", (!u.locked,).to_variant()),
            Change::Delete => {
                return self
                    .call(
                        ROOT,
                        SERVICE,
                        "DeleteUser",
                        (u.uid as i64, false).to_variant(),
                    )
                    .map(|_| ());
            }
        };
        self.call(&u.path, USER, method, args).map(|_| ())
    }
}
impl Accounts for Service {
    fn call(&self, path: &str, interface: &str, method: &str, args: Variant) -> Reply<Variant> {
        self.0
            .call_sync(
                Some(SERVICE),
                path,
                interface,
                method,
                Some(&args),
                None,
                gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
                120000,
                gio::Cancellable::NONE,
            )
            .map_err(|e| e.to_string())
    }
}
#[derive(Clone)]
enum Change {
    Name(String),
    Icon(Vec<u8>),
    Password(String),
    Role,
    Lock,
    Delete,
}
enum Action {
    Create(String, String, String),
    Edit(User, Change),
}
fn check(users: &[User], u: &User, c: &Change) -> Reply<()> {
    if !users.contains(u) {
        return Err("Профиль изменился. Обновите список.".into());
    }
    if matches!(c, Change::Role | Change::Delete | Change::Lock) {
        if u.own() {
            return Err("Нельзя изменить доступ текущего пользователя".into());
        }
        if u.admin && !u.locked && !users.iter().any(|a| a.uid != u.uid && a.admin && !a.locked) {
            return Err("Необходимо оставить доступ хотя бы одному администратору".into());
        }
    }
    Ok(())
}
fn valid_login(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_'))
}

#[link(name = "crypt")]
unsafe extern "C" {
    fn crypt_gensalt_ra(
        prefix: *const c_char,
        count: c_ulong,
        bytes: *const c_char,
        len: c_int,
    ) -> *mut c_char;
    fn crypt_ra(
        phrase: *const c_char,
        setting: *const c_char,
        data: *mut *mut c_void,
        size: *mut c_int,
    ) -> *mut c_char;
    fn getuid() -> u32;
    fn free(data: *mut c_void);
}
fn hash(password: String) -> Reply<String> {
    let phrase = CString::new(password).map_err(|_| "Недопустимый символ")?;
    // libxcrypt obtains fresh randomness from the OS. Both _ra allocations
    // are private to this worker and must be released with free().
    unsafe {
        let salt = crypt_gensalt_ra(c"$y$".as_ptr(), 0, std::ptr::null(), 0);
        if salt.is_null() {
            return Err("Не удалось создать соль пароля".into());
        }
        let mut data = std::ptr::null_mut();
        let mut size = 0;
        let result = crypt_ra(phrase.as_ptr(), salt, &mut data, &mut size);
        let value =
            (!result.is_null()).then(|| CStr::from_ptr(result).to_string_lossy().into_owned());
        free(data);
        free(salt.cast());
        value
            .filter(|v| v.starts_with("$y$"))
            .ok_or_else(|| "Не удалось защитить пароль".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn login_rules() {
        for bad in ["", "-r", "foo:bar", "test me", "Root", "/tmp/x"] {
            assert!(!valid_login(bad));
        }
        assert!(valid_login("dev_user-2"));
    }
    #[test]
    fn password_salts_are_random() {
        assert_ne!(
            hash("test-password".into()).unwrap(),
            hash("test-password".into()).unwrap()
        );
    }
    #[test]
    fn guard_last_admin() {
        let u = User {
            path: "/test".into(),
            uid: 2010,
            login: "unit-test-admin".into(),
            name: "Test".into(),
            admin: true,
            locked: false,
            icon: String::new(),
        };
        for c in [Change::Delete, Change::Lock, Change::Role] {
            assert!(check(std::slice::from_ref(&u), &u, &c).is_err());
        }
        assert!(check(&[], &u, &Change::Name("X".into())).is_err());
    }
    #[test]
    #[ignore = "reads AccountsService without making changes"]
    fn read_profiles() {
        assert!(
            Service::connect()
                .unwrap()
                .list()
                .unwrap()
                .iter()
                .any(User::own)
        );
    }
}

#[cfg(test)]
mod mock {
    use super::*;
    #[derive(Default)]
    struct Bus {
        methods: RefCell<Vec<String>>,
        reject_password: Cell<bool>,
    }
    const PATH: &str = "/org/freedesktop/Accounts/User2001";
    impl Accounts for Bus {
        fn call(&self, path: &str, interface: &str, method: &str, args: Variant) -> Reply<Variant> {
            let object = ObjectPath::try_from(PATH).unwrap();
            match method {
                "ListCachedUsers" => return Ok((vec![object],).to_variant()),
                "GetAll" => {
                    assert_eq!(path, PATH);
                    let props = HashMap::from([
                        ("Uid", 2001u64.to_variant()),
                        ("UserName", "testuser".to_variant()),
                        ("RealName", "Test".to_variant()),
                        ("SystemAccount", false.to_variant()),
                        ("LocalAccount", true.to_variant()),
                        ("AccountType", 0i32.to_variant()),
                        ("Locked", false.to_variant()),
                        ("IconFile", "".to_variant()),
                    ]);
                    return Ok((props,).to_variant());
                }
                _ => self.methods.borrow_mut().push(method.into()),
            }
            if method.starts_with("Set") {
                assert_eq!((path, interface), (PATH, USER));
            } else {
                assert_eq!((path, interface), (ROOT, SERVICE));
            }
            match method {
                "CreateUser" => {
                    assert_eq!(args, ("testuser", "Test", 0i32).to_variant());
                    return Ok((object,).to_variant());
                }
                "SetPassword" => {
                    let (hash, hint) = args.get::<(String, String)>().unwrap();
                    assert!(hash.starts_with("$y$") && hint.is_empty());
                    if self.reject_password.get() {
                        return Err("denied".into());
                    }
                }
                "DeleteUser" => assert_eq!(args, (2001i64, false).to_variant()),
                "SetAccountType" => assert_eq!(args, (1i32,).to_variant()),
                "SetLocked" => assert_eq!(args, (true,).to_variant()),
                "SetRealName" => assert_eq!(args, ("Changed",).to_variant()),
                "SetIconFile" => assert_eq!(
                    std::fs::read(args.get::<(String,)>().unwrap().0).unwrap(),
                    [1, 2, 3]
                ),
                _ => panic!("Unexpected call {method}"),
            }
            Ok(().to_variant())
        }
    }
    #[test]
    fn account_lifecycle_on_test_bus() {
        let bus = Bus::default();
        let create = || Action::Create("testuser".into(), "Test".into(), "test-password".into());
        bus.execute(create()).unwrap();
        let user = bus.list().unwrap().remove(0);
        for change in [
            Change::Name("Changed".into()),
            Change::Icon(vec![1, 2, 3]),
            Change::Password("test-password2".into()),
            Change::Role,
            Change::Lock,
            Change::Delete,
        ] {
            bus.execute(Action::Edit(user.clone(), change)).unwrap();
        }
        assert_eq!(
            *bus.methods.borrow(),
            [
                "CreateUser",
                "SetPassword",
                "SetRealName",
                "SetIconFile",
                "SetPassword",
                "SetAccountType",
                "SetLocked",
                "DeleteUser"
            ]
        );
        bus.reject_password.set(true);
        assert!(bus.execute(create()).unwrap_err().contains("создана"));
    }
}
