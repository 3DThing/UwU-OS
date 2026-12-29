//! GTK 3 VTE bindings for the operations used by Murmur.
use std::{
    cell::Cell,
    ffi::{CString, OsString, c_char, c_int, c_long, c_uint, c_void},
    os::unix::ffi::OsStrExt,
    ptr,
};

use gtk::{
    gdk,
    glib::{self, translate::*},
    pango,
    prelude::*,
};

type Widget = gtk::ffi::GtkWidget;
type Error = glib::ffi::GError;
type Callback = unsafe extern "C" fn(*mut Widget, c_int, *mut Error, *mut c_void);

#[link(name = "vte-2.91")]
unsafe extern "C" {
    fn vte_terminal_reset(terminal: *mut Widget, clear_tabs: c_int, clear_history: c_int);
    fn vte_terminal_new() -> *mut Widget;
    fn vte_terminal_spawn_async(
        terminal: *mut Widget,
        pty_flags: c_uint,
        directory: *const c_char,
        argv: *mut *mut c_char,
        envv: *mut *mut c_char,
        spawn_flags: c_uint,
        child_setup: Option<unsafe extern "C" fn(*mut c_void)>,
        setup_data: *mut c_void,
        setup_destroy: Option<unsafe extern "C" fn(*mut c_void)>,
        timeout: c_int,
        cancellable: *mut gio::ffi::GCancellable,
        callback: Option<Callback>,
        data: *mut c_void,
    );
    fn vte_terminal_feed(terminal: *mut Widget, data: *const u8, len: isize);
    fn vte_terminal_paste_text(terminal: *mut Widget, text: *const c_char);
    fn vte_terminal_feed_child_binary(terminal: *mut Widget, data: *const u8, len: usize);
    fn vte_terminal_set_size(terminal: *mut Widget, columns: c_long, rows: c_long);
    fn vte_terminal_set_font(terminal: *mut Widget, font: *const pango::ffi::PangoFontDescription);
    fn vte_terminal_set_scrollback_lines(terminal: *mut Widget, lines: c_long);
    fn vte_terminal_set_cursor_blink_mode(terminal: *mut Widget, mode: c_int);
    fn vte_terminal_set_cursor_shape(terminal: *mut Widget, shape: c_int);
    fn vte_terminal_set_colors(
        terminal: *mut Widget,
        fg: *const gdk::ffi::GdkRGBA,
        bg: *const gdk::ffi::GdkRGBA,
        palette: *const gdk::ffi::GdkRGBA,
        len: usize,
    );
    fn vte_terminal_set_color_cursor(terminal: *mut Widget, color: *const gdk::ffi::GdkRGBA);
    fn vte_terminal_set_color_highlight(terminal: *mut Widget, color: *const gdk::ffi::GdkRGBA);
    fn vte_terminal_copy_clipboard_format(terminal: *mut Widget, format: c_uint);
    fn vte_terminal_paste_clipboard(terminal: *mut Widget);
    fn vte_terminal_unselect_all(terminal: *mut Widget);
    fn vte_terminal_get_cursor_position(
        terminal: *mut Widget,
        column: *mut c_long,
        row: *mut c_long,
    );
    fn vte_terminal_get_char_width(terminal: *mut Widget) -> c_long;
    fn vte_terminal_get_char_height(terminal: *mut Widget) -> c_long;
    fn vte_terminal_get_column_count(terminal: *mut Widget) -> c_long;
    fn vte_terminal_get_row_count(terminal: *mut Widget) -> c_long;
    fn vte_terminal_get_has_selection(terminal: *mut Widget) -> glib::ffi::gboolean;
    fn vte_terminal_set_context_menu_model(terminal: *mut Widget, model: *mut gio::ffi::GMenuModel);
}

#[derive(Clone)]
pub struct Terminal(gtk::Widget);

impl Terminal {
    pub fn new() -> Self {
        // VTE returns a floating GTK widget. from_glib_none sinks the reference.
        let terminal = Self(unsafe { from_glib_none(vte_terminal_new()) });
        terminal.setup_clipboard();
        terminal.setup_file_drop();
        terminal
    }

    pub fn widget(&self) -> &gtk::Widget {
        &self.0
    }

    fn ptr(&self) -> *mut Widget {
        self.0.as_ptr()
    }

    pub fn spawn(
        &self,
        args: &[OsString],
        directory: &std::path::Path,
        cancellable: &gio::Cancellable,
        complete: impl FnOnce(Result<(), glib::Error>) + 'static,
    ) {
        let args = match args
            .iter()
            .map(|arg| CString::new(arg.as_bytes()))
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(args) if !args.is_empty() => args,
            _ => {
                complete(Err(glib::Error::new(
                    gio::IOErrorEnum::InvalidArgument,
                    "Некорректные аргументы процесса",
                )));
                return;
            }
        };
        let mut argv: Vec<_> = args
            .iter()
            .map(|arg| arg.as_ptr().cast_mut())
            .chain([ptr::null_mut()])
            .collect();
        type Completion = Box<dyn FnOnce(Result<(), glib::Error>)>;
        unsafe extern "C" fn done(_: *mut Widget, _: c_int, error: *mut Error, data: *mut c_void) {
            let callback = unsafe { Box::from_raw(data.cast::<Completion>()) };
            // Never unwind Rust through a C callback.
            let result = if error.is_null() {
                Ok(())
            } else {
                Err(unsafe { from_glib_none(error) })
            };
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(result))).is_err()
            {
                eprintln!("Murmur: VTE completion callback panicked");
            }
        }
        let callback: Box<Completion> = Box::new(Box::new(complete));
        let directory = CString::new(directory.as_os_str().as_bytes()).ok();
        // VTE copies argv and the directory before returning and owns the completion callback.
        unsafe {
            vte_terminal_spawn_async(
                self.ptr(),
                0,
                directory.as_ref().map_or(ptr::null(), |path| path.as_ptr()),
                argv.as_mut_ptr(),
                ptr::null_mut(),
                glib::ffi::G_SPAWN_SEARCH_PATH,
                None,
                ptr::null_mut(),
                None,
                -1,
                cancellable.as_ptr(),
                Some(done),
                Box::into_raw(callback).cast(),
            );
        }
    }

    pub fn feed(&self, bytes: &[u8]) {
        unsafe { vte_terminal_feed(self.ptr(), bytes.as_ptr(), bytes.len() as isize) }
    }

    pub fn feed_when_mapped(&self, bytes: &'static [u8]) {
        let seeded = std::cell::Cell::new(false);
        self.0.connect_map(move |widget| {
            if !seeded.replace(true) {
                // The signal is connected to the VTE widget constructed in Terminal::new.
                unsafe { vte_terminal_feed(widget.as_ptr(), bytes.as_ptr(), bytes.len() as isize) }
            }
        });
    }

    pub fn send(&self, bytes: &[u8]) {
        unsafe { vte_terminal_feed_child_binary(self.ptr(), bytes.as_ptr(), bytes.len()) }
    }

    fn setup_file_drop(&self) {
        let targets = [gtk::TargetEntry::new(
            "text/uri-list",
            gtk::TargetFlags::empty(),
            0,
        )];
        self.0
            .drag_dest_set(gtk::DestDefaults::MOTION, &targets, gdk::DragAction::COPY);
        self.0.connect_drag_drop(|widget, context, _, _, time| {
            let Some(target) = widget.drag_dest_find_target(context, None) else {
                return false;
            };
            widget.drag_get_data(context, &target, time);
            widget.stop_signal_emission_by_name("drag-drop");
            true
        });
        self.0
            .connect_drag_data_received(|widget, context, _, _, data, _, time| {
                let paths = data
                    .uris()
                    .iter()
                    .map(|uri| {
                        let file = gio::File::for_uri(uri.as_str());
                        file.path().map(|path| glib::shell_quote(path.as_os_str()))
                    })
                    .collect::<Option<Vec<_>>>();
                let text = paths.filter(|paths| !paths.is_empty()).and_then(|paths| {
                    let mut text = OsString::new();
                    for (i, path) in paths.into_iter().enumerate() {
                        if i != 0 {
                            text.push(" ");
                        }
                        text.push(path);
                    }
                    text.to_str().and_then(|text| CString::new(text).ok())
                });
                if let Some(text) = &text {
                    // Use VTE paste, including bracketed-paste handling, not shell execution.
                    unsafe {
                        vte_terminal_paste_text(widget.as_ptr(), text.as_ptr());
                    }
                    widget.grab_focus();
                }
                widget.stop_signal_emission_by_name("drag-data-received");
                context.drag_finish(text.is_some(), false, time);
            });
    }

    fn setup_clipboard(&self) {
        let actions = gio::SimpleActionGroup::new();
        let menu = gio::Menu::new();
        for (name, label, action) in [
            ("copy", "Копировать", ClipboardAction::Copy),
            ("paste", "Вставить", ClipboardAction::Paste),
        ] {
            let item = gio::SimpleAction::new(name, None);
            let widget = self.0.downgrade();
            item.connect_activate(move |_, _| {
                if let Some(widget) = widget.upgrade() {
                    action.run(&widget);
                }
            });
            if action == ClipboardAction::Copy {
                item.set_enabled(false);
                let item = item.clone();
                self.0.connect_closure(
                    "selection-changed",
                    false,
                    glib::closure_local!(move |widget: gtk::Widget| {
                        item.set_enabled(unsafe {
                            from_glib(vte_terminal_get_has_selection(widget.as_ptr()))
                        });
                    }),
                );
            }
            actions.add_action(&item);
            menu.append(Some(label), Some(&format!("terminal.{name}")));
        }
        self.0.insert_action_group("terminal", Some(&actions));
        unsafe {
            vte_terminal_set_context_menu_model(
                self.ptr(),
                menu.upcast_ref::<gio::MenuModel>().as_ptr(),
            );
        }
        let keyboard_selection = std::rc::Rc::new(Cell::new(None));
        let pointer_selection = keyboard_selection.clone();
        self.0.connect_button_press_event(move |_, event| {
            if !event.is_send_event() {
                pointer_selection.set(None);
            }
            glib::Propagation::Proceed
        });
        let shortcuts = uwu_gtk_shortcuts::Shortcuts::shared();
        self.0.connect_key_press_event(move |widget, event| {
            use gdk::{ModifierType as M, keys::constants as K};

            let action = match shortcuts.command(widget, event, uwu_gtk_shortcuts::Scope::Terminal)
            {
                Some(uwu_preferences::shortcuts::Command::TerminalClear) => {
                    unsafe { vte_terminal_reset(widget.as_ptr(), 0, 1) };
                    return glib::Propagation::Stop;
                }
                Some(uwu_preferences::shortcuts::Command::TerminalReset) => {
                    unsafe { vte_terminal_reset(widget.as_ptr(), 1, 0) };
                    return glib::Propagation::Stop;
                }
                Some(uwu_preferences::shortcuts::Command::TerminalCopy) => {
                    Some(ClipboardAction::Copy)
                }
                Some(uwu_preferences::shortcuts::Command::TerminalPaste) => {
                    Some(ClipboardAction::Paste)
                }
                _ => None,
            };
            if let Some(action) = action {
                action.run(widget);
                return glib::Propagation::Stop;
            }
            if event.state() & gtk::accelerator_get_default_mod_mask() == M::SHIFT_MASK {
                let step = match event.keyval() {
                    K::Left | K::KP_Left => -1,
                    K::Right | K::KP_Right => 1,
                    _ => return glib::Propagation::Proceed,
                };
                extend_selection(widget, &keyboard_selection, step, event.time());
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }

    pub fn set_grid(&self, columns: c_long, rows: c_long) {
        unsafe { vte_terminal_set_size(self.ptr(), columns, rows) }
    }

    pub fn set_blink(&self, blink: bool) {
        const ON: c_int = 1;
        const OFF: c_int = 2;
        unsafe { vte_terminal_set_cursor_blink_mode(self.ptr(), if blink { ON } else { OFF }) }
    }

    pub fn appearance(&self, font: &str, history: u32, shape: i32, colors: &[gdk::RGBA; 20]) {
        let palette: Vec<_> = colors[4..]
            .iter()
            .map(|color| gdk::ffi::GdkRGBA {
                red: color.red(),
                green: color.green(),
                blue: color.blue(),
                alpha: color.alpha(),
            })
            .collect();
        unsafe {
            let font = pango::FontDescription::from_string(font);
            vte_terminal_set_font(self.ptr(), font.to_glib_none().0);
            vte_terminal_set_scrollback_lines(self.ptr(), history.into());
            vte_terminal_set_cursor_shape(self.ptr(), shape);
            vte_terminal_set_colors(
                self.ptr(),
                colors[0].to_glib_none().0,
                colors[1].to_glib_none().0,
                palette.as_ptr(),
                palette.len(),
            );
            vte_terminal_set_color_cursor(self.ptr(), colors[2].to_glib_none().0);
            vte_terminal_set_color_highlight(self.ptr(), colors[3].to_glib_none().0);
        }
    }
}

#[derive(Clone, Copy)]
struct KeyboardSelection {
    row: c_long,
    anchor: c_long,
    end: c_long,
}

fn extend_selection(
    widget: &gtk::Widget,
    previous: &Cell<Option<KeyboardSelection>>,
    step: c_long,
    time: u32,
) {
    let terminal = widget.as_ptr();
    let (mut anchor, mut row) = (0, 0);
    // VTE reports an absolute row, including scrollback.
    let (width, height, columns, rows, has_selection) = unsafe {
        vte_terminal_get_cursor_position(terminal, &mut anchor, &mut row);
        (
            vte_terminal_get_char_width(terminal) as f64,
            vte_terminal_get_char_height(terminal) as f64,
            vte_terminal_get_column_count(terminal),
            vte_terminal_get_row_count(terminal),
            from_glib(vte_terminal_get_has_selection(terminal)),
        )
    };
    let Some(scrollable) = widget.dynamic_cast_ref::<gtk::Scrollable>() else {
        return;
    };
    let Some(adjustment) = scrollable.vadjustment() else {
        return;
    };
    let mut top = adjustment.value();
    if (row as f64) < top || row as f64 >= top + rows as f64 {
        adjustment.set_value(adjustment.upper() - adjustment.page_size());
        top = adjustment.value();
    }
    let visible_row = row as f64 - top;
    if !(0.0..rows as f64).contains(&visible_row) {
        return;
    }

    let end = previous
        .get()
        .filter(|selection| has_selection && selection.row == row && selection.anchor == anchor)
        .map_or(anchor, |selection| selection.end);
    let end = (end + step).clamp(0, columns);

    let Some(window) = widget.window().and_then(|parent| {
        parent.children().into_iter().find(|child| {
            let mut owner = ptr::null_mut();
            unsafe { gdk::ffi::gdk_window_get_user_data(child.as_ptr(), &mut owner) };
            owner == terminal.cast()
        })
    }) else {
        return;
    };

    let style = widget.style_context();
    let padding = style.padding(style.state());
    let left = f64::from(padding.left);
    let right = left + columns as f64 * width;
    let x = |column| left + column as f64 * width;
    let y = f64::from(padding.top) + (visible_row + 0.5) * height;

    // VTE's GTK accessibility setter uses rows relative to the viewport.
    // Send widget-local pointer events so VTE resolves the real grid selection
    // and draws it using the same path as an ordinary mouse drag.
    unsafe { vte_terminal_unselect_all(terminal) };
    previous.set(None);
    if end == anchor {
        return;
    }
    let device = widget
        .display()
        .default_seat()
        .and_then(|seat| seat.pointer());
    let send = |kind, x, state: gdk::ModifierType| {
        let mut event = gdk::Event::new(kind);
        event.set_device(device.as_ref());
        unsafe {
            let event_ptr: *mut gdk::ffi::GdkEvent = event.to_glib_none_mut().0;
            (*event_ptr).any.window = window.to_glib_full();
            (*event_ptr).any.send_event = 1;
            if kind == gdk::EventType::MotionNotify {
                let motion = &mut (*event_ptr).motion;
                motion.time = time;
                motion.x = x;
                motion.y = y;
                motion.state = state.bits();
            } else {
                let button = &mut (*event_ptr).button;
                button.time = time;
                button.x = x;
                button.y = y;
                button.state = state.bits();
                button.button = 1;
            }
        }
        widget.event(&event)
    };
    use gdk::{EventType as E, ModifierType as M};
    if send(E::ButtonPress, x(anchor), M::SHIFT_MASK) {
        let held = M::SHIFT_MASK | M::BUTTON1_MASK;
        // Start the drag even if one cell is smaller than the GTK drag threshold.
        if !widget.drag_check_threshold(x(anchor) as i32, y as i32, x(end) as i32, y as i32) {
            let past_threshold = if x(anchor) - left > right - x(anchor) {
                left
            } else {
                right
            };
            send(E::MotionNotify, past_threshold, held);
        }
        send(E::MotionNotify, x(end), held);
        send(E::ButtonRelease, x(end), held);
        previous.set(Some(KeyboardSelection { row, anchor, end }));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipboardAction {
    Copy,
    Paste,
}

impl ClipboardAction {
    fn run(self, widget: &gtk::Widget) {
        unsafe {
            match self {
                Self::Copy => {
                    const VTE_FORMAT_TEXT: c_uint = 1;
                    vte_terminal_copy_clipboard_format(widget.as_ptr(), VTE_FORMAT_TEXT);
                }
                Self::Paste => vte_terminal_paste_clipboard(widget.as_ptr()),
            }
        }
    }
}
