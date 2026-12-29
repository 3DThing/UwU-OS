use crate::{
    actions,
    collect::{Key, read_task},
    dialogs, selected,
};
use gtk::{glib, prelude::*};
use std::{
    io::{Read, Write},
    os::{
        fd::{AsFd, AsRawFd},
        unix::net::UnixStream,
    },
    sync::{Mutex, OnceLock},
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_millis(650);
struct Channel {
    socket: UnixStream,
    replies: std::sync::mpsc::Receiver<u64>,
}
static CHANNEL: OnceLock<Mutex<Option<Channel>>> = OnceLock::new();
static VISIBILITY: OnceLock<async_channel::Receiver<bool>> = OnceLock::new();
pub fn visibility() -> Option<async_channel::Receiver<bool>> {
    VISIBILITY.get().cloned()
}

fn send(stream: &mut UnixStream, pid: i32, token: u64) -> std::io::Result<()> {
    let mut bytes = [0; 12];
    bytes[..4].copy_from_slice(&pid.to_le_bytes());
    bytes[4..].copy_from_slice(&token.to_le_bytes());
    stream.write_all(&bytes)
}
impl Channel {
    fn new(socket: UnixStream, visible: async_channel::Sender<bool>) -> std::io::Result<Self> {
        socket.set_write_timeout(Some(TIMEOUT))?;
        let mut reader = socket.try_clone()?;
        let (tx, replies) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("monitor-channel".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let mut frame = [0; 8];
                while reader.read_exact(&mut frame).is_ok() {
                    let id = u64::from_le_bytes(frame);
                    if id >= u64::MAX - 1 {
                        let _ = visible.force_send(id == u64::MAX);
                    } else if tx.try_send(id).is_err() {
                        break;
                    }
                }
                let _ = visible.force_send(false);
            })?;
        Ok(Self { socket, replies })
    }
}
impl Drop for Channel {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
    }
}
pub fn init() {
    if std::env::var("UWU_MONITOR_CHANNEL").as_deref() != Ok("2") {
        return;
    }
    let Ok(fd) = std::io::stdin().as_fd().try_clone_to_owned() else {
        return;
    };
    let Ok(null) = std::fs::File::open("/dev/null") else {
        return;
    };
    if unsafe { libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) } < 0 {
        return;
    }
    let (tx, rx) = async_channel::bounded(1);
    let Ok(mut channel) = Channel::new(UnixStream::from(fd), tx) else {
        return;
    };
    if send(&mut channel.socket, std::process::id() as i32, u64::MAX).is_ok() {
        let _ = CHANNEL.set(Mutex::new(Some(channel)));
        let _ = VISIBILITY.set(rx);
    }
}
fn transact(slot: &mut Option<Channel>, pid: i32, token: u64) -> Result<Option<u64>, ()> {
    // One outstanding request. Discard a desynchronized connection, never replay a close.
    let mut channel = slot.take().ok_or(())?;
    send(&mut channel.socket, pid, token).map_err(|_| ())?;
    let id = channel.replies.recv_timeout(TIMEOUT).map_err(|_| ())?;
    *slot = Some(channel);
    Ok((id != 0).then_some(id))
}
async fn exchange(key: Key, token: u64) -> Result<Option<u64>, ()> {
    gtk::gio::spawn_blocking(move || {
        let mut guard = CHANNEL.get().ok_or(())?.lock().map_err(|_| ())?;
        let Some(process) = read_task(key.0) else {
            return Ok(None);
        };
        if process.key != key || actions::protected(&process).is_some() {
            return Ok(None);
        }
        transact(&mut guard, key.0, token)
    })
    .await
    .map_err(|_| ())?
}

#[test]
fn transport_drops_late_or_partial_reply_and_accepts_new_channel() {
    for mode in [0, 1, 2, 0] {
        let (mut peer, client) = UnixStream::pair().unwrap();
        let (tx, _rx) = async_channel::bounded(1);
        let mut slot = Some(Channel::new(client, tx).unwrap());
        let handle = std::thread::spawn(move || {
            let mut request = [0; 12];
            peer.read_exact(&mut request).unwrap();
            assert_eq!(&request[4..], &5u64.to_le_bytes());
            peer.write_all(&u64::MAX.to_le_bytes()).unwrap();
            if mode == 1 {
                std::thread::sleep(TIMEOUT + Duration::from_millis(50));
            }
            let _ = peer.write_all(&5u64.to_le_bytes()[..if mode == 2 { 3 } else { 8 }]);
        });
        let result = transact(&mut slot, 10, 5);
        assert_eq!(slot.is_some(), mode == 0);
        if mode == 0 {
            assert_eq!(result, Ok(Some(5)))
        } else {
            assert!(result.is_err());
        }
        handle.join().unwrap();
    }
}
pub fn attach(view: &gtk::TreeView, footer: &gtk::Box) {
    let status = gtk::Label::new(Some(
        "Для закрытия окон откройте монитор из меню сеанса UwU",
    ));
    status.set_line_wrap(true);
    status.set_no_show_all(true);
    footer.add(&status);
    if CHANNEL.get().is_none() {
        status.show();
        return;
    }
    let button = gtk::Button::with_label("Закрыть окно");
    button.set_no_show_all(true);
    footer.add(&button);
    let target = std::rc::Rc::new(std::cell::Cell::new(None));
    view.selection().connect_changed(
        glib::clone!(@weak view, @weak button, @strong target, @weak status => move |_| {
            button.hide();
            target.set(None);
            let Some((key, _)) = selected(&view) else {
                return;
            };
            let weak = view.downgrade();
            let btn = button.downgrade();
            let target = target.clone();let status=status.clone();
            glib::MainContext::default().spawn_local(async move {
                glib::timeout_future(Duration::from_millis(150)).await;
                let (Some(view), Some(button)) = (weak.upgrade(), btn.upgrade()) else {
                    return;
                };
                if selected(&view).is_none_or(|s|s.0!=key){return;}
                let result=exchange(key,0).await;
                if selected(&view).is_none_or(|s|s.0!=key){return;}
                match result{
                    Ok(Some(token))=>{target.set(Some((key,token)));button.show();}
                    Err(())=>{status.set_text("Связь потеряна. Откройте монитор заново из меню UwU.");status.show();}
                    Ok(None)=>()
                }
            });
        }),
    );
    button.connect_clicked(glib::clone!(@weak view => move |b| {
        let Some((key, token)) = target.get() else {
            return;
        };
        let Some((current, name)) = selected(&view) else {
            return;
        };
        if key != current
            || !dialogs::message(
                b,
                &format!("Закрыть окно «{name}»?"),
                "Приложение сможет предложить сохранить изменения.",
                Some("Закрыть окно"),
            )
        {
            return;
        }
        if selected(&view).is_none_or(|s|s.0!=key) || target.take()!=Some((key,token)){return;}
        b.hide();
        let status=status.clone();
        let view = view.downgrade();
        glib::MainContext::default().spawn_local(async move {
            let result=exchange(key,token).await;
            if result.is_err(){status.set_text("Связь потеряна. Откройте монитор заново из меню UwU.");status.show();}
            let sent=result==Ok(Some(token));
            if let Some(view) = view.upgrade() {
                dialogs::message(
                    &view,
                    if sent {
                        "Запрос закрытия передан окну"
                    } else if result.is_ok() {"Сеанс отклонил запрос"} else {
                        "Результат закрытия неизвестен"
                    },
                    "Сигналы процессу не отправлялись.",
                    None,
                );
            }
        });
    }));
}
