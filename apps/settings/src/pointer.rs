use gtk::prelude::*;
use uwu_preferences::pointer::{Click, Pointer, Scroll};
pub const MOUSE: u32 = 4_000_000_020;
pub const PAD: u32 = MOUSE + 1;

#[derive(Clone, Copy)]
pub enum Field {
    Speed,
    Accel,
    Left,
    Middle,
    Natural,
    Scrolling,
    Press,
    Tap,
    Swap,
    Drag,
    Lock,
    Typing,
    External,
    Reset,
}
use Field::*;
pub fn fields(page: u32) -> impl Iterator<Item = Field> {
    [Speed, Accel, Left, Middle, Natural]
        .into_iter()
        .chain(
            [Scrolling, Press, Tap, Swap, Drag, Lock, Typing, External]
                .into_iter()
                .filter(move |_| page == PAD),
        )
        .chain([Reset])
}
impl Field {
    pub fn caption(self) -> (&'static str, &'static str) {
        match self {
            Speed => ("Скорость указателя", "От −100 до 100"),
            Accel => ("Ускорение", "При быстрых движениях"),
            Left => ("Основная кнопка справа", "Для левой руки"),
            Middle => ("Средняя кнопка", "Нажать левую и правую вместе"),
            Natural => ("Естественная прокрутка", "Изменить направление прокрутки"),
            Scrolling => ("Прокрутка", "Способ прокрутки"),
            Press => ("Нажатие", "Выбор кнопки"),
            Tap => ("Касание для щелчка", "Без физического нажатия"),
            Swap => ("Два пальца — средняя кнопка", "Правая — тремя пальцами"),
            Drag => ("Перетаскивание", "Двойное касание и движение"),
            Lock => ("Удержание при переносе", "Можно ненадолго поднять палец"),
            Typing => ("Отключать при наборе", "Защита от случайных касаний"),
            External => ("Отключать при наличии мыши", "Включить после отсоединения"),
            Reset => ("Настройки по умолчанию", "Только для этого устройства"),
        }
    }
    fn set(self, page: u32, p: &mut Pointer, v: i32) {
        let m = if page == PAD {
            &mut p.pad
        } else {
            &mut p.mouse
        };
        match self {
            Speed => m.speed = v as i8,
            Accel => m.flat = v == 0,
            Left => m.left = v != 0,
            Middle => m.middle = v != 0,
            Natural => m.natural = v != 0,
            Scrolling => {
                p.scroll = match v {
                    1 => Scroll::TwoFinger,
                    2 => Scroll::Edge,
                    3 => Scroll::Off,
                    _ => Scroll::Auto,
                }
            }
            Press => {
                p.click = match v {
                    1 => Click::Fingers,
                    2 => Click::Areas,
                    _ => Click::Auto,
                }
            }
            Tap => p.tap = v != 0,
            Swap => p.swap_taps = v != 0,
            Drag => p.drag = v != 0,
            Lock => p.lock = v != 0,
            Typing => p.typing = v != 0,
            External => p.external = v != 0,
            Reset if page == PAD => {
                *p = Pointer {
                    mouse: p.mouse,
                    ..Default::default()
                }
            }
            Reset => p.mouse = Default::default(),
        }
    }
    pub fn widget(self) -> gtk::Widget {
        let w: gtk::Widget = match self {
            Speed => crate::slider::new(-100., 100., 1.).upcast(),
            Scrolling | Press => {
                let combo = gtk::ComboBoxText::new();
                let options: &[&str] = if matches!(self, Scrolling) {
                    &["Автоматически", "Двумя пальцами", "Вдоль края", "Выключена"]
                } else {
                    &["Автоматически", "По числу пальцев", "По зонам внизу"]
                };
                for item in options {
                    combo.append_text(item);
                }
                combo.upcast()
            }
            Reset => gtk::Button::with_label("Сбросить").upcast(),
            _ => {
                let toggle = gtk::Switch::new();
                toggle.set_size_request(44, 26);
                toggle.upcast()
            }
        };
        let (title, hint) = self.caption();
        w.set_tooltip_text(Some(&format!("{title} · {hint}")));
        w
    }
    pub fn connect(
        self,
        page: u32,
        w: &gtk::Widget,
        edit: impl Fn(Box<dyn FnOnce(&mut Pointer) + Send>) + 'static,
    ) {
        let save = move |v| edit(Box::new(move |p| self.set(page, p, v)));
        match self {
            Speed => crate::slider::connect(w.downcast_ref::<gtk::Scale>().unwrap(), move |w| {
                save(w.value().round() as i32)
            }),
            Scrolling | Press => w
                .downcast_ref::<gtk::ComboBoxText>()
                .unwrap()
                .connect_changed(move |w| {
                    if let Some(i) = w.active() {
                        save(i as i32)
                    }
                }),
            Reset => w
                .downcast_ref::<gtk::Button>()
                .unwrap()
                .connect_clicked(move |_| save(0)),
            _ => w
                .downcast_ref::<gtk::Switch>()
                .unwrap()
                .connect_active_notify(move |w| save(i32::from(w.is_active()))),
        };
    }
    pub fn sync(self, page: u32, w: &gtk::Widget, p: &Pointer) {
        let m = if page == PAD { p.pad } else { p.mouse };
        let active = match self {
            Speed => {
                return crate::slider::sync(
                    w.downcast_ref::<gtk::Scale>().unwrap(),
                    m.speed.into(),
                );
            }
            Scrolling | Press => {
                return w
                    .downcast_ref::<gtk::ComboBoxText>()
                    .unwrap()
                    .set_active(Some(if matches!(self, Scrolling) {
                        p.scroll as u32
                    } else {
                        p.click as u32
                    }));
            }
            Reset => return,
            Accel => !m.flat,
            Left => m.left,
            Middle => m.middle,
            Natural => m.natural,
            Tap => p.tap,
            Swap => p.swap_taps,
            Drag => p.drag,
            Lock => p.lock,
            Typing => p.typing,
            External => p.external,
        };
        w.set_sensitive(match self {
            Swap | Drag => p.tap,
            Lock => p.tap && p.drag,
            _ => true,
        });
        w.downcast_ref::<gtk::Switch>().unwrap().set_active(active);
    }
}
#[test]
fn reset_only_selected_device() {
    let mut p = Pointer::default();
    Speed.set(MOUSE, &mut p, 32);
    Tap.set(PAD, &mut p, 0);
    Reset.set(PAD, &mut p, 0);
    assert!(p.tap);
    assert_eq!(p.mouse.speed, 32);
    Reset.set(MOUSE, &mut p, 0);
    assert_eq!(p, Pointer::default());
}

#[test]
#[ignore = "requires GTK display"]
fn controls_round_trip() {
    use std::{cell::RefCell, rc::Rc};
    gtk::init().unwrap();
    let p = Rc::new(RefCell::new(Pointer::default()));
    for page in [MOUSE, PAD] {
        for field in fields(page) {
            let w = field.widget();
            field.sync(page, &w, &p.borrow());
            let state = p.clone();
            field.connect(page, &w, move |change| change(&mut state.borrow_mut()));
            let value = match field {
                Speed => {
                    w.downcast_ref::<gtk::Scale>().unwrap().set_value(-46.);
                    -46
                }
                Press | Scrolling => {
                    w.downcast_ref::<gtk::ComboBoxText>()
                        .unwrap()
                        .set_active(Some(2));
                    2
                }
                Reset => {
                    w.downcast_ref::<gtk::Button>().unwrap().emit_clicked();
                    0
                }
                _ => {
                    let switch = w.downcast_ref::<gtk::Switch>().unwrap();
                    switch.set_active(!switch.is_active());
                    i32::from(switch.is_active())
                }
            };
            let mut expected = *p.borrow();
            field.set(page, &mut expected, value);
            assert_eq!(expected, *p.borrow(), "{}", field.caption().0);
        }
        assert_eq!(*p.borrow(), Pointer::default());
    }
}
