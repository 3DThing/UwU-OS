//! Shared formatting for the shell's SVG fragments.
use std::{fmt, ops::Deref};

#[derive(Clone, Copy)]
pub(super) struct Color([u8; 7]);

pub(super) fn color(rgb: [u8; 3]) -> Color {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = *b"#000000";
    for (pair, value) in bytes[1..].as_chunks_mut::<2>().0.iter_mut().zip(rgb) {
        pair[0] = HEX[usize::from(value >> 4)];
        pair[1] = HEX[usize::from(value & 15)];
    }
    Color(bytes)
}

impl Deref for Color {
    type Target = str;

    fn deref(&self) -> &str {
        std::str::from_utf8(&self.0).expect("ASCII hex color")
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self)
    }
}

pub(super) fn text(value: &str) -> String {
    escape(value.chars())
}

pub(super) fn label(value: &str, limit: usize) -> String {
    let mut chars = value.chars().filter(|ch| !ch.is_control());
    let mut result = escape(chars.by_ref().take(limit));
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

pub(super) fn escape(chars: impl Iterator<Item = char>) -> String {
    let mut result = String::with_capacity(chars.size_hint().0);
    for ch in chars {
        match ch {
            '&' => result.push_str("&amp;"),
            '<' => result.push_str("&lt;"),
            '>' => result.push_str("&gt;"),
            '"' => result.push_str("&quot;"),
            '\'' => result.push_str("&apos;"),
            _ => result.push(ch),
        }
    }
    result
}
