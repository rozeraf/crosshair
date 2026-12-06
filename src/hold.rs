//! Hold-to-zoom: compositor binds usually fire only on press, so the zoom key is read
//! straight from evdev. Needs read access to the device (assets/70-crosshair-mouse.rules
//! covers mice; keyboard keys need the `input` group).

use std::{
    collections::HashSet,
    fs::{self, File},
    io::Read,
    os::fd::AsRawFd,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU16, Ordering},
    },
    thread,
    time::Duration,
};

use smithay_client_toolkit::reexports::calloop::channel::Sender;

/// Mouse5 / "forward" side button (niri calls it MouseForward).
pub const BTN_EXTRA: u16 = 0x114;
const BTN_LEFT: u16 = 0x110;
const KEY_ESC: u16 = 1;
const EV_KEY: u16 = 1;
/// Bytes needed for a KEY_MAX (0x2ff) bitmap.
const KEY_BITS: usize = 0x300 / 8;
pub const KEY_MAX: u16 = 0x2ff;
/// EVIOCGBIT(EV_KEY, KEY_BITS) = _IOC(_IOC_READ, 'E', 0x20 + EV_KEY, KEY_BITS)
const EVIOCGBIT_KEY: u64 = (2 << 30) | ((KEY_BITS as u64) << 16) | (0x45 << 8) | 0x21;
/// struct input_event on 64-bit: timeval (16) + type (2) + code (2) + value (4).
const EVENT_SIZE: usize = 24;

/// Watches all devices that have `key` (re-read on each rescan, so it can change at
/// runtime); sends `true` on press, `false` on release.
pub fn watch(tx: Sender<bool>, key: Arc<AtomicU16>) {
    thread::spawn(move || {
        let open: Arc<Mutex<HashSet<PathBuf>>> = Arc::default();
        let mut warned = false;
        loop {
            let code = key.load(Ordering::Relaxed);
            let mut found = false;
            let mut denied = false;
            for (path, file) in devices(&open, &mut denied) {
                if open.lock().is_ok_and(|o| o.contains(&path)) {
                    found = true;
                    continue;
                }
                let Some(file) = file else { continue };
                if !has_key(&file, code) {
                    continue;
                }
                found = true;
                if let Ok(mut o) = open.lock() {
                    o.insert(path.clone());
                }
                let (tx, open, key) = (tx.clone(), open.clone(), key.clone());
                thread::spawn(move || {
                    key_events(file, |c, value| {
                        // value 2 is autorepeat.
                        c != key.load(Ordering::Relaxed)
                            || value == 2
                            || tx.send(value == 1).is_ok()
                    });
                    // Device gone (e.g. wireless mouse reconnecting); the scan reopens it.
                    if let Ok(mut o) = open.lock() {
                        o.remove(&path);
                    }
                });
            }
            if !found && denied && !warned {
                warned = true;
                eprintln!(
                    "crosshair overlay: hold-to-zoom disabled: no access to the device with the zoom key (see assets/70-crosshair-mouse.rules)"
                );
            }
            thread::sleep(Duration::from_secs(3));
        }
    });
}

/// Calls `done` once with the code of the next key or button pressed on any readable
/// device, or None for Esc / left click (cancel). Errs if no device is readable.
pub fn capture(done: impl Fn(Option<u16>) + Send + Sync + 'static) -> Result<(), String> {
    let mut denied = false;
    let files: Vec<File> = devices(&Mutex::default(), &mut denied)
        .filter_map(|(_, f)| f)
        .collect();
    if files.is_empty() {
        return Err("no access to input devices (see assets/70-crosshair-mouse.rules)".into());
    }
    let done = Arc::new(done);
    let fired = Arc::new(AtomicBool::new(false));
    for file in files {
        let (done, fired) = (done.clone(), fired.clone());
        // Each thread ends at its device's next event once one of them has fired.
        thread::spawn(move || {
            key_events(file, |code, value| {
                if fired.load(Ordering::Relaxed) {
                    return false;
                }
                if value == 1 && !fired.swap(true, Ordering::Relaxed) {
                    done((code != KEY_ESC && code != BTN_LEFT).then_some(code));
                    return false;
                }
                true
            });
        });
    }
    Ok(())
}

/// /dev/input/event* paths, opened unless already in `open`.
fn devices<'a>(
    open: &'a Mutex<HashSet<PathBuf>>,
    denied: &'a mut bool,
) -> impl Iterator<Item = (PathBuf, Option<File>)> + 'a {
    fs::read_dir("/dev/input")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("event"))
        })
        .map(move |path| {
            if open.lock().is_ok_and(|o| o.contains(&path)) {
                return (path, None);
            }
            let file = File::open(&path)
                .map_err(|e| *denied |= e.kind() == std::io::ErrorKind::PermissionDenied)
                .ok();
            (path, file)
        })
}

fn has_key(file: &File, code: u16) -> bool {
    let mut bits = [0u8; KEY_BITS];
    // SAFETY: EVIOCGBIT writes at most KEY_BITS bytes into `bits`, which is that long.
    let n = unsafe { libc::ioctl(file.as_raw_fd(), EVIOCGBIT_KEY as _, bits.as_mut_ptr()) };
    let byte = (code / 8) as usize;
    n > byte as i32 && bits[byte] & (1 << (code % 8)) != 0
}

/// Feeds (code, value) of EV_KEY events to `f` until it returns false or the device fails.
fn key_events(mut file: File, mut f: impl FnMut(u16, i32) -> bool) {
    let mut buf = [0u8; EVENT_SIZE * 64];
    while let Ok(n) = file.read(&mut buf) {
        if n == 0 {
            return;
        }
        for ev in buf[..n].as_chunks::<EVENT_SIZE>().0 {
            let kind = u16::from_ne_bytes([ev[16], ev[17]]);
            let code = u16::from_ne_bytes([ev[18], ev[19]]);
            let value = i32::from_ne_bytes([ev[20], ev[21], ev[22], ev[23]]);
            if kind == EV_KEY && !f(code, value) {
                return;
            }
        }
    }
}

pub enum Access {
    Ready,
    /// Devices exist that we may not read.
    Denied,
    /// No readable device has the key.
    Missing,
}

/// Whether a device with `code` can be read right now.
pub fn access(code: u16) -> Access {
    let mut denied = false;
    let found = devices(&Mutex::default(), &mut denied)
        .filter_map(|(_, f)| f)
        .any(|f| has_key(&f, code));
    match (found, denied) {
        (true, _) => Access::Ready,
        (false, true) => Access::Denied,
        (false, false) => Access::Missing,
    }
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
