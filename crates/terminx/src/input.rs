//! Keyboard → VT escape-sequence translation.
//!
//! Follows the same conventions as xterm/alacritty: application cursor keys
//! (`DECCKM`), application keypad (`DECKPAM`), xterm modifier encodings
//! (`CSI 1;5A` for Ctrl+Up), and legacy Ctrl-letter control bytes.

use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, KeyLocation, ModifiersState, NamedKey};

/// Terminal state the translator needs to pick the right sequence.
#[derive(Debug, Default, Clone, Copy)]
pub struct KeyContext {
    pub mods: ModifiersState,
    /// `DECCKM`: arrows/Home/End emit SS3 instead of CSI.
    pub app_cursor: bool,
    /// `DECKPAM`: numpad keys emit SS3 sequences.
    pub app_keypad: bool,
}

impl KeyContext {
    /// xterm modifier parameter: `1 + shift(1) + alt(2) + ctrl(4)`; `1` when
    /// no modifiers are held.
    fn modifier_param(&self) -> u8 {
        let mut m = 1u8;
        if self.mods.shift_key() {
            m += 1;
        }
        if self.mods.alt_key() {
            m += 2;
        }
        if self.mods.control_key() {
            m += 4;
        }
        m
    }

    fn plain(&self) -> bool {
        self.modifier_param() == 1
    }
}

/// The parts of a key event the translator cares about.
///
/// Kept separate from [`KeyEvent`] so the mapping can be unit-tested without
/// constructing winit's platform-private fields.
#[derive(Debug, Clone)]
pub struct KeyInput<'a> {
    pub key: &'a Key,
    pub text: Option<&'a str>,
    pub location: KeyLocation,
    pub pressed: bool,
}

impl<'a> KeyInput<'a> {
    pub fn from_event(event: &'a KeyEvent) -> Self {
        Self {
            key: &event.logical_key,
            text: event.text.as_deref(),
            location: event.location,
            pressed: event.state == ElementState::Pressed,
        }
    }
}

/// Translate a key event into bytes for the PTY, or `None` when the event
/// should be ignored (key releases, bare modifier presses, unknown keys).
pub fn translate(event: &KeyEvent, ctx: &KeyContext) -> Option<Vec<u8>> {
    translate_input(&KeyInput::from_event(event), ctx)
}

/// Translate a [`KeyInput`] into bytes for the PTY.
pub fn translate_input(input: &KeyInput<'_>, ctx: &KeyContext) -> Option<Vec<u8>> {
    if !input.pressed {
        return None;
    }

    // Modifier keys themselves never produce terminal input.
    if matches!(
        input.key,
        Key::Named(
            NamedKey::Shift
                | NamedKey::Control
                | NamedKey::Alt
                | NamedKey::AltGraph
                | NamedKey::Meta
                | NamedKey::Super
                | NamedKey::Hyper
                | NamedKey::CapsLock
                | NamedKey::NumLock
                | NamedKey::ScrollLock
                | NamedKey::Fn
                | NamedKey::FnLock
                | NamedKey::Symbol
                | NamedKey::SymbolLock
        )
    ) {
        return None;
    }

    match input.key {
        Key::Named(named) => named_sequence(named, input, ctx),
        Key::Character(_) | Key::Unidentified(_) => text_sequence(input, ctx),
        // Dead keys and IME composition produce no terminal input alone.
        Key::Dead(_) => None,
    }
}

/// Escape sequences for named (non-text) keys.
fn named_sequence(key: &NamedKey, input: &KeyInput<'_>, ctx: &KeyContext) -> Option<Vec<u8>> {
    let mods = ctx.modifier_param();
    let plain = mods == 1;

    match key {
        NamedKey::Enter => Some(vec![b'\r']),
        NamedKey::Tab => Some(vec![b'\t']),
        NamedKey::Backspace => Some(vec![0x7f]),
        NamedKey::Escape => Some(vec![0x1b]),
        NamedKey::Space => Some(vec![b' ']),

        NamedKey::Insert => Some(numbered(2, mods)),
        NamedKey::Delete => Some(numbered(3, mods)),
        NamedKey::PageUp => Some(numbered(5, mods)),
        NamedKey::PageDown => Some(numbered(6, mods)),

        NamedKey::F5 => Some(numbered(15, mods)),
        NamedKey::F6 => Some(numbered(17, mods)),
        NamedKey::F7 => Some(numbered(18, mods)),
        NamedKey::F8 => Some(numbered(19, mods)),
        NamedKey::F9 => Some(numbered(20, mods)),
        NamedKey::F10 => Some(numbered(21, mods)),
        NamedKey::F11 => Some(numbered(23, mods)),
        NamedKey::F12 => Some(numbered(24, mods)),

        NamedKey::F1 => Some(function_key(b'P', mods)),
        NamedKey::F2 => Some(function_key(b'Q', mods)),
        NamedKey::F3 => Some(function_key(b'R', mods)),
        NamedKey::F4 => Some(function_key(b'S', mods)),

        NamedKey::ArrowUp => cursor_key(b'A', ctx, plain),
        NamedKey::ArrowDown => cursor_key(b'B', ctx, plain),
        NamedKey::ArrowRight => cursor_key(b'C', ctx, plain),
        NamedKey::ArrowLeft => cursor_key(b'D', ctx, plain),
        NamedKey::Home => cursor_key(b'H', ctx, plain),
        NamedKey::End => cursor_key(b'F', ctx, plain),

        // Everything else (media keys, browser keys, …) has no VT mapping.
        _ => {
            let _ = input;
            None
        }
    }
}

/// Arrows / Home / End: SS3 under `DECCKM`, CSI otherwise; `CSI 1;<m><final>`
/// when modifiers are held (xterm ignores DECCKM for modified keys).
fn cursor_key(final_byte: u8, ctx: &KeyContext, plain: bool) -> Option<Vec<u8>> {
    if plain {
        Some(if ctx.app_cursor {
            vec![0x1b, b'O', final_byte]
        } else {
            vec![0x1b, b'[', final_byte]
        })
    } else {
        Some(vec![0x1b, b'[', b'1', b';', b'0' + ctx.modifier_param(), final_byte])
    }
}

/// F1–F4: SS3 when unmodified, `CSI 1;<m><final>` when modified.
fn function_key(final_byte: u8, mods: u8) -> Vec<u8> {
    if mods == 1 {
        vec![0x1b, b'O', final_byte]
    } else {
        vec![0x1b, b'[', b'1', b';', b'0' + mods, final_byte]
    }
}

/// `CSI <n>~` numbered keys, or `CSI <n>;<m>~` when modified.
///
/// The number is written without padding (`CSI 3~`, never `CSI 03~`), which
/// is what xterm and alacritty emit.
fn numbered(number: u8, mods: u8) -> Vec<u8> {
    let mut out = vec![0x1b, b'['];
    if number >= 10 {
        out.push(b'0' + number / 10);
    }
    out.push(b'0' + number % 10);
    if mods != 1 {
        out.push(b';');
        out.push(b'0' + mods);
    }
    out.push(b'~');
    out
}

/// Text-producing keys: characters, Ctrl/Alt chords, numpad in `DECKPAM`.
fn text_sequence(input: &KeyInput<'_>, ctx: &KeyContext) -> Option<Vec<u8>> {
    let text = match input.text {
        Some(t) if !t.is_empty() => t,
        // Some layouts omit `text` for Ctrl-chords; fall back to the logical
        // key so Ctrl+C still works everywhere.
        _ => match input.key {
            Key::Character(ch) => ch.as_str(),
            _ => return None,
        },
    };

    let mut out = Vec::with_capacity(text.len() + 1);

    // Application keypad mode prefixes SS3 when no modifiers are held.
    let ss3 = ctx.app_keypad && input.location == KeyLocation::Numpad && ctx.plain();
    if ss3 {
        out.push(0x1b);
        out.push(b'O');
    }

    for ch in text.chars() {
        push_char(&mut out, ch, ctx);
    }

    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn push_char(out: &mut Vec<u8>, ch: char, ctx: &KeyContext) {
    let ctrl = ctx.mods.control_key();
    let alt = ctx.mods.alt_key();

    if ctrl {
        // Alt+Ctrl prefixes the ESC, matching xterm.
        if alt {
            out.push(0x1b);
        }
        if let Some(byte) = control_byte(ch) {
            out.push(byte);
        }
        return;
    }

    if alt {
        out.push(0x1b);
    }
    let mut buf = [0u8; 4];
    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
}

/// Ctrl+<char> → C0 control byte. `None` means "no terminal input" (e.g.
/// Ctrl+1, which xterm does not translate).
fn control_byte(ch: char) -> Option<u8> {
    Some(match ch {
        'a'..='z' => ch as u8 - b'a' + 1,
        'A'..='Z' => ch as u8 - b'A' + 1,
        ' ' | '@' | '2' => 0x00,
        '[' | '3' | '\u{1b}' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '7' | '/' => 0x1f,
        '8' | '?' => 0x7f,
        // Ctrl+1, Ctrl+0, … have no VT translation; pass nothing through.
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::SmolStr;

    macro_rules! input {
        ($key:expr) => {
            KeyInput {
                key: &$key,
                text: None,
                location: KeyLocation::Standard,
                pressed: true,
            }
        };
        ($key:expr, $text:expr) => {
            KeyInput {
                key: &$key,
                text: Some($text),
                location: KeyLocation::Standard,
                pressed: true,
            }
        };
        ($key:expr, $text:expr, $loc:expr) => {
            KeyInput {
                key: &$key,
                text: Some($text),
                location: $loc,
                pressed: true,
            }
        };
    }

    fn plain_ctx() -> KeyContext {
        KeyContext::default()
    }

    #[test]
    fn enter_tab_backspace_escape() {
        for (key, expect) in [
            (NamedKey::Enter, vec![b'\r']),
            (NamedKey::Tab, vec![b'\t']),
            (NamedKey::Backspace, vec![0x7f]),
            (NamedKey::Escape, vec![0x1b]),
        ] {
            let inp = input!(Key::Named(key));
            assert_eq!(translate_input(&inp, &plain_ctx()), Some(expect), "{key:?}");
        }
    }

    #[test]
    fn arrows_honour_application_cursor_mode() {
        let inp = input!(Key::Named(NamedKey::ArrowUp));
        assert_eq!(translate_input(&inp, &plain_ctx()), Some(b"\x1b[A".to_vec()));

        let mut ctx = plain_ctx();
        ctx.app_cursor = true;
        assert_eq!(translate_input(&inp, &ctx), Some(b"\x1bOA".to_vec()));
    }

    #[test]
    fn modified_arrows_use_xterm_encoding() {
        let inp = input!(Key::Named(NamedKey::ArrowUp));
        let mut ctx = plain_ctx();
        ctx.mods = ModifiersState::CONTROL | ModifiersState::SHIFT;
        // 1 + shift(1) + ctrl(4) = 6
        assert_eq!(translate_input(&inp, &ctx), Some(b"\x1b[1;6A".to_vec()));
    }

    #[test]
    fn function_keys() {
        assert_eq!(
            translate_input(&input!(Key::Named(NamedKey::F1)), &plain_ctx()),
            Some(b"\x1bOP".to_vec())
        );
        assert_eq!(
            translate_input(&input!(Key::Named(NamedKey::F5)), &plain_ctx()),
            Some(b"\x1b[15~".to_vec())
        );
        assert_eq!(
            translate_input(&input!(Key::Named(NamedKey::F12)), &plain_ctx()),
            Some(b"\x1b[24~".to_vec())
        );
        assert_eq!(
            translate_input(&input!(Key::Named(NamedKey::F11)), &plain_ctx()),
            Some(b"\x1b[23~".to_vec())
        );
    }

    #[test]
    fn plain_text_and_alt_prefix() {
        let inp = input!(Key::Character(SmolStr::new("h")), "h");
        assert_eq!(translate_input(&inp, &plain_ctx()), Some(b"h".to_vec()));

        let mut ctx = plain_ctx();
        ctx.mods = ModifiersState::ALT;
        assert_eq!(translate_input(&inp, &ctx), Some(b"\x1bh".to_vec()));
    }

    #[test]
    fn ctrl_chords_produce_control_bytes() {
        let mut ctx = plain_ctx();
        ctx.mods = ModifiersState::CONTROL;

        assert_eq!(
            translate_input(&input!(Key::Character(SmolStr::new("c")), "c"), &ctx),
            Some(vec![0x03])
        );
        assert_eq!(
            translate_input(&input!(Key::Character(SmolStr::new("C")), "C"), &ctx),
            Some(vec![0x03])
        );
        assert_eq!(
            translate_input(&input!(Key::Character(SmolStr::new(" ")), " "), &ctx),
            Some(vec![0x00])
        );
        // Ctrl+1 has no VT translation.
        assert_eq!(
            translate_input(&input!(Key::Character(SmolStr::new("1")), "1"), &ctx),
            None
        );
        // Ctrl without platform text still works via the logical key.
        assert_eq!(
            translate_input(&input!(Key::Character(SmolStr::new("z"))), &ctx),
            Some(vec![0x1a])
        );
    }

    #[test]
    fn releases_and_bare_modifiers_are_ignored() {
        let mut inp = input!(Key::Character(SmolStr::new("a")), "a");
        inp.pressed = false;
        assert_eq!(translate_input(&inp, &plain_ctx()), None);

        let shift = input!(Key::Named(NamedKey::Shift));
        assert_eq!(translate_input(&shift, &plain_ctx()), None);
    }

    #[test]
    fn navigation_keys() {
        assert_eq!(
            translate_input(&input!(Key::Named(NamedKey::Delete)), &plain_ctx()),
            Some(b"\x1b[3~".to_vec())
        );
        assert_eq!(
            translate_input(&input!(Key::Named(NamedKey::PageDown)), &plain_ctx()),
            Some(b"\x1b[6~".to_vec())
        );
        assert_eq!(
            translate_input(&input!(Key::Named(NamedKey::Home)), &plain_ctx()),
            Some(b"\x1b[H".to_vec())
        );

        let mut ctx = plain_ctx();
        ctx.app_cursor = true;
        assert_eq!(
            translate_input(&input!(Key::Named(NamedKey::Home)), &ctx),
            Some(b"\x1bOH".to_vec())
        );
        assert_eq!(
            translate_input(&input!(Key::Named(NamedKey::End)), &ctx),
            Some(b"\x1bOF".to_vec())
        );
    }

    #[test]
    fn application_keypad_prefixes_ss3() {
        let mut ctx = plain_ctx();
        ctx.app_keypad = true;
        let inp = KeyInput {
            key: &Key::Character(SmolStr::new("7")),
            text: Some("7"),
            location: KeyLocation::Numpad,
            pressed: true,
        };
        assert_eq!(translate_input(&inp, &ctx), Some(b"\x1bO7".to_vec()));

        // With a modifier held DECKPAM does not apply; Ctrl+7 → US (0x1f).
        ctx.mods = ModifiersState::CONTROL;
        assert_eq!(translate_input(&inp, &ctx), Some(vec![0x1f]));
    }

    #[test]
    fn alt_ctrl_combines_esc_with_control_byte() {
        let mut ctx = plain_ctx();
        ctx.mods = ModifiersState::CONTROL | ModifiersState::ALT;
        let inp = input!(Key::Character(SmolStr::new("c")), "c");
        assert_eq!(translate_input(&inp, &ctx), Some(vec![0x1b, 0x03]));
    }
}
