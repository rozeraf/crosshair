//! Hold-to-zoom input through Raw Input: works while a game has the focus, needs no
//! permissions and, unlike a low-level hook, adds no delay to anybody's input.

use std::{sync::mpsc, thread};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM},
        UI::{
            Input::{
                GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
                RIDEV_INPUTSINK, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE, RegisterRawInputDevices,
            },
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

use crate::keys::{Access, BTN_EXTRA, BTN_LEFT, KEY_ESC};

/// Sends WM_INPUT for every keyboard and mouse to `hwnd`, focused or not.
pub fn register(hwnd: HWND) -> windows::core::Result<()> {
    // Generic desktop page: mouse and keyboard.
    let devices = [2, 6].map(|usage| RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: usage,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: hwnd,
    });
    // SAFETY: hwnd is a live window of this process.
    unsafe { RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32) }
}

/// Key and button changes in a WM_INPUT message: (evdev code, pressed).
pub fn events(lparam: LPARAM) -> Vec<(u16, bool)> {
    let mut input = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    // SAFETY: `input` is `size` bytes long and the largest mouse or keyboard packet fits;
    // the union field read is the one the header names.
    unsafe {
        let n = GetRawInputData(
            HRAWINPUT(lparam.0 as _),
            RID_INPUT,
            Some((&raw mut input).cast()),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        );
        if n == 0 || n == u32::MAX {
            return Vec::new();
        }
        if input.header.dwType == RIM_TYPEMOUSE.0 {
            let m = input.data.mouse.Anonymous.Anonymous;
            mouse_events(m.usButtonFlags, m.usButtonData)
        } else if input.header.dwType == RIM_TYPEKEYBOARD.0 {
            let k = input.data.keyboard;
            key_code(k.MakeCode, k.Flags)
                .map(|code| (code, k.Flags & RI_KEY_BREAK as u16 == 0))
                .into_iter()
                .collect()
        } else {
            Vec::new()
        }
    }
}

fn mouse_events(flags: u16, data: u16) -> Vec<(u16, bool)> {
    let x_button = if data == XBUTTON1 { 0x113 } else { BTN_EXTRA };
    [
        (RI_MOUSE_LEFT_BUTTON_DOWN, BTN_LEFT, true),
        (RI_MOUSE_LEFT_BUTTON_UP, BTN_LEFT, false),
        (RI_MOUSE_RIGHT_BUTTON_DOWN, 0x111, true),
        (RI_MOUSE_RIGHT_BUTTON_UP, 0x111, false),
        (RI_MOUSE_MIDDLE_BUTTON_DOWN, 0x112, true),
        (RI_MOUSE_MIDDLE_BUTTON_UP, 0x112, false),
        (RI_MOUSE_BUTTON_4_DOWN, x_button, true),
        (RI_MOUSE_BUTTON_4_UP, x_button, false),
    ]
    .into_iter()
    .filter(|(flag, ..)| u32::from(flags) & flag != 0)
    .map(|(_, code, pressed)| (code, pressed))
    .collect()
}

/// evdev code of a scan code: the same number for the main block, remapped for E0 keys.
fn key_code(scan: u16, flags: u16) -> Option<u16> {
    if u32::from(flags) & RI_KEY_E1 != 0 {
        return None; // Pause sends a fake Ctrl with this prefix.
    }
    if u32::from(flags) & RI_KEY_E0 == 0 {
        return (1..=0x58).contains(&scan).then_some(scan);
    }
    Some(match scan {
        0x1c => 96,                       // numpad Enter
        0x1d => 97,                       // right Ctrl
        0x35 => 98,                       // numpad /
        0x37 => 99,                       // Print Screen
        0x38 => 100,                      // right Alt
        0x47..=0x49 => 102 + scan - 0x47, // Home, Up, Page Up
        0x4b => 105,                      // Left
        0x4d => 106,                      // Right
        0x4f..=0x53 => 107 + scan - 0x4f, // End, Down, Page Down, Insert, Delete
        0x5b => 125,                      // left Win
        0x5c => 126,                      // right Win
        0x5d => 127,                      // Menu
        _ => return None,                 // 0x2a: fake Shift around navigation keys
    })
}

/// Calls `done` once with the code of the next key or button pressed, or None for Esc /
/// left click (cancel).
pub fn capture(done: impl Fn(Option<u16>) + Send + Sync + 'static) -> Result<(), String> {
    let (ready_tx, ready_rx) = mpsc::channel();
    thread::spawn(move || {
        // SAFETY: a message-only window of a system class, used by this thread alone.
        unsafe {
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
            .and_then(|hwnd| register(hwnd).map(|()| hwnd));
            let _ = ready_tx.send(window.as_ref().map(drop).map_err(|e| e.to_string()));
            let Ok(hwnd) = window else { return };
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let pressed = (msg.message == WM_INPUT)
                    .then(|| events(msg.lParam))
                    .and_then(|e| e.into_iter().find(|&(_, pressed)| pressed));
                DispatchMessageW(&msg);
                if let Some((code, _)) = pressed {
                    let _ = DestroyWindow(hwnd);
                    done((code != KEY_ESC && code != BTN_LEFT).then_some(code));
                    return;
                }
            }
        }
    });
    ready_rx
        .recv()
        .unwrap_or_else(|_| Err("input thread died".into()))
        .map_err(|e| format!("can't read input devices: {e}"))
}

pub fn access(_code: u16) -> Access {
    Access::Ready
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_match_evdev() {
        let (e0, up) = (RI_KEY_E0 as u16, RI_KEY_BREAK as u16);
        assert_eq!(key_code(0x1e, 0), Some(30)); // A
        assert_eq!(key_code(0x1e, up), Some(30));
        assert_eq!(key_code(0x58, 0), Some(88)); // F12
        assert_eq!(key_code(0x1d, e0), Some(97)); // right Ctrl
        assert_eq!(key_code(0x49, e0), Some(104)); // Page Up
        assert_eq!(key_code(0x53, e0 | up), Some(111)); // Delete
        assert_eq!(key_code(0x2a, e0), None);
        assert_eq!(key_code(0x1d, RI_KEY_E1 as u16), None);
    }

    #[test]
    fn mouse_buttons() {
        let down = RI_MOUSE_BUTTON_4_DOWN as u16;
        assert_eq!(mouse_events(down, XBUTTON1), [(0x113, true)]);
        assert_eq!(mouse_events(down, XBUTTON2), [(BTN_EXTRA, true)]);
        assert_eq!(mouse_events(0, 0), []);
    }
}
