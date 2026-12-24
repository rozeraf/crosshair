//! Tray icon and its menu.

use std::{
    process::{Child, Command, Stdio},
    sync::Mutex,
};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Shell::{
                NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
                Shell_NotifyIconW,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

use crate::{
    config::Config,
    overlay::{self, WM_TRAY},
};

const SETTINGS: usize = 1;
const CROSSHAIR: usize = 2;
const ZOOM: usize = 3;
const QUIT: usize = 4;

/// The settings window we opened.
static GUI: Mutex<Option<Child>> = Mutex::new(None);

pub struct Tray {
    hwnd: HWND,
    icon: HICON,
    /// Broadcast when Explorer (re)starts and has lost our icon.
    pub taskbar_created: u32,
}

impl Tray {
    pub fn new(hwnd: HWND) -> Self {
        // SAFETY: plain calls; resource 1 is the icon build.rs embeds.
        let tray = unsafe {
            let icon = GetModuleHandleW(None).and_then(|module| {
                let (w, h) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
                let id = PCWSTR(1 as _);
                LoadImageW(Some(module.into()), id, IMAGE_ICON, w, h, LR_DEFAULTCOLOR)
            });
            Self {
                hwnd,
                icon: match icon {
                    Ok(icon) => HICON(icon.0),
                    Err(_) => LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
                },
                taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            }
        };
        tray.add();
        tray
    }

    fn data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        for (to, from) in data.szTip.iter_mut().zip("Crosshair".encode_utf16()) {
            *to = from;
        }
        data
    }

    /// Fails while Explorer is not up yet; TaskbarCreated then brings us back here.
    pub fn add(&self) {
        // SAFETY: `data` is a valid structure for the call.
        let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &self.data()) };
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // SAFETY: `data` is a valid structure for the call.
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &self.data()) };
    }
}

pub fn on_message(hwnd: HWND, lparam: LPARAM) {
    match lparam.0 as u32 {
        WM_LBUTTONUP => open_settings(),
        WM_RBUTTONUP => match menu(hwnd) {
            SETTINGS => open_settings(),
            CROSSHAIR => update_config(|c| c.enabled = !c.enabled),
            ZOOM => update_config(|c| c.zoom_enabled = !c.zoom_enabled),
            QUIT => {
                if let Ok(mut gui) = GUI.lock()
                    && let Some(child) = gui.as_mut()
                {
                    let _ = child.kill();
                }
                if let Err(e) = overlay::request_quit() {
                    eprintln!("crosshair: failed to quit: {e}");
                }
            }
            _ => {}
        },
        _ => {}
    }
}

/// Shows the menu at the pointer; returns the chosen item or 0.
fn menu(hwnd: HWND) -> usize {
    let c = Config::load();
    let check = |on| if on { MF_CHECKED } else { MF_UNCHECKED };
    // SAFETY: the menu is created, used and destroyed here; hwnd is our window.
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return 0;
        };
        let _ = AppendMenuW(menu, MF_STRING, SETTINGS, w!("Settings"));
        let _ = AppendMenuW(menu, check(c.enabled), CROSSHAIR, w!("Crosshair"));
        let _ = AppendMenuW(menu, check(c.zoom_enabled), ZOOM, w!("Zoom"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, QUIT, w!("Quit"));
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // Without the foreground the menu would not close on a click elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        let chosen = TrackPopupMenu(menu, flags, at.x, at.y, None, hwnd, None);
        let _ = DestroyMenu(menu);
        chosen.0 as usize
    }
}

fn open_settings() {
    let Ok(mut gui) = GUI.lock() else { return };
    if let Some(child) = gui.as_mut()
        && matches!(child.try_wait(), Ok(None))
    {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    match Command::new(exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
    {
        Ok(child) => *gui = Some(child),
        Err(e) => eprintln!("crosshair: failed to open settings: {e}"),
    }
}

fn update_config(f: impl FnOnce(&mut Config)) {
    let mut c = Config::load();
    f(&mut c);
    if let Err(e) = c.save() {
        eprintln!("crosshair: failed to save config: {e}");
    }
}
