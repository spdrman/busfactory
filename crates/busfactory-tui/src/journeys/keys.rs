use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

fn control(c: char) -> Option<u8> {
    match c.to_ascii_lowercase() {
        c @ 'a'..='z' => Some(c as u8 - b'a' + 1),
        '@' | ' ' | '2' => Some(0),
        '[' | '3' => Some(27),
        '\\' | '4' => Some(28),
        ']' | '5' => Some(29),
        '^' | '6' => Some(30),
        '_' | '7' => Some(31),
        '?' | '8' => Some(127),
        _ => None,
    }
}

pub fn encode(key: KeyEvent) -> Option<Vec<u8>> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    let mods = key.modifiers;
    let (shift, alt, ctrl) = (
        mods.contains(KeyModifiers::SHIFT),
        mods.contains(KeyModifiers::ALT),
        mods.contains(KeyModifiers::CONTROL),
    );
    let level = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
    let arrow = |letter: char| {
        if level > 1 {
            format!("\x1b[1;{level}{letter}").into_bytes()
        } else {
            format!("\x1b[{letter}").into_bytes()
        }
    };
    let tilde = |number: u8| {
        if level > 1 {
            format!("\x1b[{number};{level}~").into_bytes()
        } else {
            format!("\x1b[{number}~").into_bytes()
        }
    };
    let typed = |bytes: Vec<u8>| {
        if alt {
            [vec![0x1b], bytes].concat()
        } else {
            bytes
        }
    };
    match key.code {
        KeyCode::Char(c) if ctrl => control(c).map(|b| typed(vec![b])),
        KeyCode::Char(c) => Some(typed(c.to_string().into_bytes())),
        KeyCode::Enter => Some(typed(vec![b'\r'])),
        KeyCode::Tab => Some(typed(vec![b'\t'])),
        KeyCode::BackTab => Some(b"\x1b[Z".to_vec()),
        KeyCode::Backspace => Some(typed(vec![127])),
        KeyCode::Esc => Some(typed(vec![27])),
        KeyCode::Up => Some(arrow('A')),
        KeyCode::Down => Some(arrow('B')),
        KeyCode::Right => Some(arrow('C')),
        KeyCode::Left => Some(arrow('D')),
        KeyCode::Home => Some(arrow('H')),
        KeyCode::End => Some(arrow('F')),
        KeyCode::Insert => Some(tilde(2)),
        KeyCode::Delete => Some(tilde(3)),
        KeyCode::PageUp => Some(tilde(5)),
        KeyCode::PageDown => Some(tilde(6)),
        KeyCode::F(n @ 1..=4) => {
            let letter = ['P', 'Q', 'R', 'S'][usize::from(n) - 1];
            Some(if level > 1 {
                format!("\x1b[1;{level}{letter}").into_bytes()
            } else {
                format!("\x1bO{letter}").into_bytes()
            })
        }
        KeyCode::F(n @ 5..=12) => {
            let number = [15, 17, 18, 19, 20, 21, 23, 24][usize::from(n) - 5];
            Some(tilde(number))
        }
        _ => None,
    }
}
