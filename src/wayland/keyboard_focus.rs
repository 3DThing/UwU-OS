use std::borrow::Cow;

use smithay::{
    backend::input::KeyState,
    desktop::{PopupKind, Window},
    input::{
        Seat,
        keyboard::{KeyboardTarget, KeysymHandle, ModifiersState},
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{IsAlive, Serial},
    wayland::seat::WaylandFocus,
    xwayland::X11Surface,
};

use super::Session;

#[derive(Clone, Debug, PartialEq)]
#[expect(
    clippy::large_enum_variant,
    reason = "Focus targets are cloned on keyboard dispatch. Boxing the X11 handle would allocate per event."
)]
pub enum KeyboardFocus {
    Wayland(WlSurface),
    X11(X11Surface, WlSurface),
}

impl KeyboardFocus {
    pub(super) fn for_window(window: &Window) -> Option<Self> {
        let surface = window.wl_surface()?.into_owned();
        Some(match window.x11_surface() {
            Some(x11) => Self::X11(x11.clone(), surface),
            None => Self::Wayland(surface),
        })
    }

    pub fn surface(&self) -> &WlSurface {
        match self {
            Self::Wayland(surface) | Self::X11(_, surface) => surface,
        }
    }
}

impl From<KeyboardFocus> for WlSurface {
    fn from(focus: KeyboardFocus) -> Self {
        match focus {
            KeyboardFocus::Wayland(surface) | KeyboardFocus::X11(_, surface) => surface,
        }
    }
}

impl From<WlSurface> for KeyboardFocus {
    fn from(surface: WlSurface) -> Self {
        Self::Wayland(surface)
    }
}

impl From<PopupKind> for KeyboardFocus {
    fn from(popup: PopupKind) -> Self {
        Self::Wayland(popup.wl_surface().clone())
    }
}

impl IsAlive for KeyboardFocus {
    fn alive(&self) -> bool {
        match self {
            Self::Wayland(surface) => surface.alive(),
            Self::X11(surface, _) => surface.alive(),
        }
    }
}

impl WaylandFocus for KeyboardFocus {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        Some(Cow::Borrowed(self.surface()))
    }
}

impl KeyboardTarget<Session> for KeyboardFocus {
    fn enter(
        &self,
        seat: &Seat<Session>,
        state: &mut Session,
        keys: Vec<KeysymHandle<'_>>,
        serial: Serial,
    ) {
        match self {
            Self::Wayland(surface) => KeyboardTarget::enter(surface, seat, state, keys, serial),
            Self::X11(surface, _) => KeyboardTarget::enter(surface, seat, state, keys, serial),
        }
    }

    fn leave(&self, seat: &Seat<Session>, state: &mut Session, serial: Serial) {
        match self {
            Self::Wayland(surface) => KeyboardTarget::leave(surface, seat, state, serial),
            Self::X11(surface, _) => KeyboardTarget::leave(surface, seat, state, serial),
        }
    }

    fn key(
        &self,
        seat: &Seat<Session>,
        state: &mut Session,
        key: KeysymHandle<'_>,
        key_state: KeyState,
        serial: Serial,
        time: u32,
    ) {
        match self {
            Self::Wayland(surface) => surface.key(seat, state, key, key_state, serial, time),
            Self::X11(surface, _) => surface.key(seat, state, key, key_state, serial, time),
        }
    }

    fn modifiers(
        &self,
        seat: &Seat<Session>,
        state: &mut Session,
        modifiers: ModifiersState,
        serial: Serial,
    ) {
        match self {
            Self::Wayland(surface) => surface.modifiers(seat, state, modifiers, serial),
            Self::X11(surface, _) => surface.modifiers(seat, state, modifiers, serial),
        }
    }
}
