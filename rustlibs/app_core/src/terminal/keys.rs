#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Character(char),
    Up,
    Down,
    Right,
    Left,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    Function(u8),
    Enter,
    Escape,
    Tab,
    Backspace,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

pub(super) fn encode(key: Key, mods: Modifiers, application_cursor: bool, out: &mut Vec<u8>) {
    let parameter = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.ctrl);
    let final_byte = match key {
        Key::Up => b'A',
        Key::Down => b'B',
        Key::Right => b'C',
        Key::Left => b'D',
        Key::Home => b'H',
        Key::End => b'F',
        Key::Function(n @ 1..=4) => b'P' + n - 1,
        _ => 0,
    };
    if final_byte != 0 {
        if parameter != 1 {
            out.extend_from_slice(&[0x1b, b'[', b'1', b';', b'0' + parameter]);
        } else if application_cursor || matches!(key, Key::Function(_)) {
            out.extend_from_slice(b"\x1bO");
        } else {
            out.extend_from_slice(b"\x1b[");
        }
        out.push(final_byte);
        return;
    }

    let tilde: &[u8] = match key {
        Key::Insert => b"2",
        Key::Delete => b"3",
        Key::PageUp => b"5",
        Key::PageDown => b"6",
        Key::Function(n @ 5..=12) => {
            [b"15", b"17", b"18", b"19", b"20", b"21", b"23", b"24"][(n - 5) as usize]
        }
        _ => b"",
    };
    if !tilde.is_empty() {
        out.extend_from_slice(b"\x1b[");
        out.extend_from_slice(tilde);
        if parameter != 1 {
            out.extend_from_slice(&[b';', b'0' + parameter]);
        }
        out.push(b'~');
        return;
    }

    let mut utf8 = [0; 4];
    let control;
    let bytes: &[u8] = match key {
        Key::Enter => b"\r",
        Key::Escape => b"\x1b",
        Key::Tab if mods.shift => b"\x1b[Z",
        Key::Tab => b"\t",
        Key::Backspace => b"\x7f",
        Key::Character(c) if mods.ctrl => {
            let byte = match c.to_ascii_uppercase() {
                ' ' | '@' | '2' => 0,
                'A'..='Z' | '['..='_' => (c.to_ascii_uppercase() as u8) & 31,
                '3'..='7' => 27 + (c as u8 - b'3'),
                '?' | '8' => 127,
                _ => return,
            };
            control = [byte];
            &control
        }
        Key::Character(c) if mods.alt => c.encode_utf8(&mut utf8).as_bytes(),
        _ => return,
    };
    if mods.alt {
        out.push(0x1b);
    }
    out.extend_from_slice(bytes);
}

#[test]
fn terminal_xterm_keys_preserve_modifiers_and_application_mode() {
    let mut bytes = Vec::new();
    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    encode(Key::Character('c'), ctrl, false, &mut bytes);
    encode(Key::Left, ctrl, true, &mut bytes);
    encode(Key::Right, Modifiers::default(), true, &mut bytes);
    encode(Key::Function(12), Modifiers::default(), false, &mut bytes);
    encode(
        Key::Character('é'),
        Modifiers {
            alt: true,
            ..Modifiers::default()
        },
        false,
        &mut bytes,
    );
    assert!(bytes == b"\x03\x1b[1;5D\x1bOC\x1b[24~\x1b\xc3\xa9");
}
