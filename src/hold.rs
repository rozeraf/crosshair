//! Hold-to-zoom: niri binds only fire on press, so the mouse button is read straight
//! from evdev. Needs read access to the mouse (assets/70-crosshair-mouse.rules).

use std::{
    collections::HashSet,
    fs::{self, File},
    io::Read,
    os::fd::AsRawFd,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use smithay_client_toolkit::reexports::calloop::channel::Sender;

/// Mouse5 / "forward" side button (niri calls it MouseForward).
const BTN_EXTRA: u16 = 0x114;
const EV_KEY: u16 = 1;
/// Bytes needed for a KEY_MAX (0x2ff) bitmap.
const KEY_BITS: usize = 0x300 / 8;
/// EVIOCGBIT(EV_KEY, KEY_BITS) = _IOC(_IOC_READ, 'E', 0x20 + EV_KEY, KEY_BITS)
const EVIOCGBIT_KEY: u64 = (2 << 30) | ((KEY_BITS as u64) << 16) | (0x45 << 8) | 0x21;
/// struct input_event on 64-bit: timeval (16) + type (2) + code (2) + value (4).
const EVENT_SIZE: usize = 24;

/// Watches all mice with a Mouse5 button; sends `true` on press, `false` on release.
pub fn watch(tx: Sender<bool>) {
    thread::spawn(move || {
        let open: Arc<Mutex<HashSet<PathBuf>>> = Arc::default();
        let mut warned = false;
        loop {
            let mut found = false;
            let mut denied = false;
            for entry in fs::read_dir("/dev/input").into_iter().flatten().flatten() {
                let path = entry.path();
                if !path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("event"))
                {
                    continue;
                }
                if open.lock().is_ok_and(|o| o.contains(&path)) {
                    found = true;
                    continue;
                }
                let file = match File::open(&path) {
                    Ok(f) => f,
                    Err(e) => {
                        denied |= e.kind() == std::io::ErrorKind::PermissionDenied;
                        continue;
                    }
                };
                if !has_button(&file) {
                    continue;
                }
                found = true;
                if let Ok(mut o) = open.lock() {
                    o.insert(path.clone());
                }
                let (tx, open) = (tx.clone(), open.clone());
                thread::spawn(move || {
                    read_button(file, &tx);
                    // Device gone (e.g. wireless mouse reconnecting); the scan reopens it.
                    if let Ok(mut o) = open.lock() {
                        o.remove(&path);
                    }
                });
            }
            if !found && denied && !warned {
                warned = true;
                eprintln!(
                    "crosshair overlay: hold-to-zoom disabled: no access to the mouse (install assets/70-crosshair-mouse.rules)"
                );
            }
            thread::sleep(Duration::from_secs(3));
        }
    });
}

fn has_button(file: &File) -> bool {
    let mut bits = [0u8; KEY_BITS];
    // SAFETY: EVIOCGBIT writes at most KEY_BITS bytes into `bits`, which is that long.
    let n = unsafe { libc::ioctl(file.as_raw_fd(), EVIOCGBIT_KEY as _, bits.as_mut_ptr()) };
    let byte = (BTN_EXTRA / 8) as usize;
    n > byte as i32 && bits[byte] & (1 << (BTN_EXTRA % 8)) != 0
}

fn read_button(mut file: File, tx: &Sender<bool>) {
    let mut buf = [0u8; EVENT_SIZE * 64];
    while let Ok(n) = file.read(&mut buf) {
        if n == 0 {
            return;
        }
        for ev in buf[..n].as_chunks::<EVENT_SIZE>().0 {
            let kind = u16::from_ne_bytes([ev[16], ev[17]]);
            let code = u16::from_ne_bytes([ev[18], ev[19]]);
            let value = i32::from_ne_bytes([ev[20], ev[21], ev[22], ev[23]]);
            // value 2 is autorepeat, which mouse buttons don't send anyway.
            if kind == EV_KEY && code == BTN_EXTRA && value != 2 && tx.send(value == 1).is_err() {
                return;
            }
        }
    }
}
