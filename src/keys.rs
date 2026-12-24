//! Key codes shared by the config and every platform: Linux evdev numbers.

/// Mouse5 / "forward" side button (niri calls it MouseForward).
pub const BTN_EXTRA: u16 = 0x114;
pub const BTN_LEFT: u16 = 0x110;
pub const KEY_ESC: u16 = 1;
pub const KEY_MAX: u16 = 0x2ff;

/// Raw Input on Windows needs no permissions and cannot tell which keys a device has.
#[cfg_attr(windows, allow(dead_code))]
pub enum Access {
    Ready,
    /// Devices exist that we may not read.
    Denied,
    /// No readable device has the key.
    Missing,
}

/// Human-readable name for common evdev key codes.
pub fn key_name(code: u16) -> String {
    const ROWS: [(u16, &str); 4] = [
        (2, "1234567890"),
        (16, "QWERTYUIOP"),
        (30, "ASDFGHJKL"),
        (44, "ZXCVBNM"),
    ];
    for (start, keys) in ROWS {
        if let Some(c) = code
            .checked_sub(start)
            .and_then(|i| keys.chars().nth(i.into()))
        {
            return c.to_string();
        }
    }
    let name = match code {
        15 => "Tab",
        29 => "Left Ctrl",
        42 => "Left Shift",
        54 => "Right Shift",
        56 => "Left Alt",
        57 => "Space",
        58 => "Caps Lock",
        59..=68 => return format!("F{}", code - 58),
        87 => "F11",
        88 => "F12",
        97 => "Right Ctrl",
        100 => "Right Alt",
        96 => "Numpad Enter",
        102 => "Home",
        103 => "Up",
        104 => "Page Up",
        105 => "Left",
        106 => "Right",
        107 => "End",
        108 => "Down",
        109 => "Page Down",
        110 => "Insert",
        111 => "Delete",
        0x110 => "Left mouse",
        0x111 => "Right mouse",
        0x112 => "Middle mouse",
        0x113 => "Mouse4",
        BTN_EXTRA => "Mouse5",
        0x115 => "Mouse forward",
        0x116 => "Mouse back",
        _ => return format!("key {code}"),
    };
    name.into()
}

#[cfg(test)]
mod tests {
    use super::key_name;

    #[test]
    fn names() {
        assert_eq!(key_name(30), "A");
        assert_eq!(key_name(11), "0");
        assert_eq!(key_name(50), "M");
        assert_eq!(key_name(68), "F10");
        assert_eq!(key_name(0x114), "Mouse5");
        assert_eq!(key_name(999), "key 999");
    }
}
