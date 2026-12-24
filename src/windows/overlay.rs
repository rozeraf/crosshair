//! The overlay: a click-through, always-on-top layered window in the center of the monitor
//! that has the focused window. Other crosshair processes find it by its class name and
//! talk to it with window messages.

use std::{
    cell::RefCell,
    error::Error,
    fs, io,
    os::windows::{ffi::OsStrExt, process::CommandExt},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    thread,
};

use windows::{
    Win32::{
        Foundation::{
            COLORREF, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, HWND, LPARAM,
            LRESULT, POINT, RECT, SIZE, WAIT_OBJECT_0, WPARAM,
        },
        Graphics::{
            Dwm::DwmFlush,
            Gdi::{
                AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
                CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
                GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTOPRIMARY,
                MONITORINFO, MonitorFromWindow, SelectObject,
            },
        },
        Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
            FindFirstChangeNotificationW, FindNextChangeNotification,
        },
        System::{
            Console::{ATTACH_PARENT_PROCESS, AttachConsole},
            LibraryLoader::GetModuleHandleW,
            Registry::{
                HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_VOLATILE, RegCloseKey,
                RegCreateKeyExW, RegDeleteKeyW, RegOpenKeyExW,
            },
            Threading::{
                CREATE_BREAKAWAY_FROM_JOB, CreateMutexW, DETACHED_PROCESS, INFINITE,
                WaitForSingleObject,
            },
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook},
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

use crate::{
    config::{self, Config},
    detect,
    games::Games,
    hold,
    paint::{paint_crosshair, paint_zoom},
    tray,
    zoom::Capture,
};

const CLASS: PCWSTR = w!("CrosshairOverlay");
/// Exists between a game's pre- and post-launch commands. Volatile: gone after a logoff.
const HOOK_KEY: PCWSTR = w!("Software\\CrosshairGameRunning");

const WM_QUIT_REQUEST: u32 = WM_APP;
const WM_ZOOM_TOGGLE: u32 = WM_APP + 1;
/// The config or the game hook changed.
const WM_RELOAD: u32 = WM_APP + 2;
pub const WM_TRAY: u32 = WM_APP + 3;
/// A frame is waiting in the capture (wparam: generation).
pub const WM_ZOOM_FRAME: u32 = WM_APP + 4;
/// The capture ended on its own (wparam: generation).
pub const WM_ZOOM_STOPPED: u32 = WM_APP + 5;
/// The focused window or its monitor may have changed.
const WM_FOLLOW: u32 = WM_APP + 6;

/// Window handle that can cross threads; only used to post messages.
#[derive(Clone, Copy)]
pub struct Target(isize);

impl Target {
    pub fn new(hwnd: HWND) -> Self {
        Self(hwnd.0 as isize)
    }

    /// False once the window is gone.
    pub fn post(self, msg: u32, wparam: usize) -> bool {
        // SAFETY: posting to a stale handle fails without side effects.
        unsafe { PostMessageW(Some(HWND(self.0 as _)), msg, WPARAM(wparam), LPARAM(0)) }.is_ok()
    }
}

/// A windows-subsystem program has no console of its own: print to the caller's.
pub fn attach_console() {
    // SAFETY: plain call; fails harmlessly when the parent has no console.
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

fn find() -> Option<HWND> {
    // SAFETY: both strings are static and NUL-terminated.
    unsafe { FindWindowW(CLASS, PCWSTR::null()) }.ok()
}

fn request(msg: u32) -> io::Result<()> {
    if let Some(hwnd) = find() {
        // SAFETY: posting to a stale handle fails without side effects.
        unsafe { PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0)) }?;
    }
    Ok(())
}

pub fn is_running() -> bool {
    find().is_some()
}

pub fn request_quit() -> io::Result<()> {
    request(WM_QUIT_REQUEST)
}

pub fn request_zoom_toggle() -> io::Result<()> {
    request(WM_ZOOM_TOGGLE)
}

pub fn hook_active() -> bool {
    let mut key = HKEY::default();
    // SAFETY: HOOK_KEY is static; `key` is closed when it was opened.
    unsafe {
        let open = RegOpenKeyExW(HKEY_CURRENT_USER, HOOK_KEY, None, KEY_READ, &mut key).is_ok();
        if open {
            let _ = RegCloseKey(key);
        }
        open
    }
}

pub fn set_hold(on: bool) -> io::Result<()> {
    // SAFETY: HOOK_KEY is static; `key` is closed when it was created.
    let result = unsafe {
        if on {
            let mut key = HKEY::default();
            let result = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                HOOK_KEY,
                None,
                PCWSTR::null(),
                REG_OPTION_VOLATILE,
                KEY_WRITE,
                None,
                &mut key,
                None,
            );
            if result.is_ok() {
                let _ = RegCloseKey(key);
            }
            result
        } else {
            RegDeleteKeyW(HKEY_CURRENT_USER, HOOK_KEY)
        }
    };
    if on || result != ERROR_FILE_NOT_FOUND {
        result.ok()?;
    }
    request(WM_RELOAD)
}

/// Starts the overlay in the background unless it runs already, outside the caller's job
/// when that is allowed: launchers kill whatever a game left in theirs.
pub fn spawn() -> Result<(), String> {
    if is_running() {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let start = |flags| {
        Command::new(&exe)
            .arg("--overlay")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(flags)
            .spawn()
    };
    start(DETACHED_PROCESS.0 | CREATE_BREAKAWAY_FROM_JOB.0)
        .or_else(|_| start(DETACHED_PROCESS.0))
        .map(drop)
        .map_err(|e| format!("failed to start overlay: {e}"))
}

/// Posts WM_RELOAD whenever something in the config directory changes.
fn watch_config(target: Target) -> io::Result<()> {
    let path = config::path();
    let dir = path.parent().ok_or(io::ErrorKind::NotFound)?;
    fs::create_dir_all(dir)?;
    let dir: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `dir` is NUL-terminated.
    let handle = unsafe {
        FindFirstChangeNotificationW(
            PCWSTR(dir.as_ptr()),
            false,
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE,
        )
    }?;
    let handle = handle.0 as isize;
    thread::spawn(move || {
        let handle = windows::Win32::Foundation::HANDLE(handle as _);
        // SAFETY: the handle stays open for the life of this thread, which owns it.
        while unsafe { WaitForSingleObject(handle, INFINITE) } == WAIT_OBJECT_0 {
            // Re-arm before reloading, so a save in between is not missed.
            let armed = unsafe { FindNextChangeNotification(handle) }.is_ok();
            if !target.post(WM_RELOAD, 0) || !armed {
                return;
            }
        }
    });
    Ok(())
}

thread_local! {
    /// The window procedure and the event hook run on the thread that owns the window.
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub fn run() -> Result<(), Box<dyn Error>> {
    // SAFETY: plain Win32 setup calls with static strings and live handles.
    unsafe {
        let _mutex = CreateMutexW(None, false, w!("Local\\CrosshairOverlay"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Err("already running".into());
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(windows::core::Error::from_thread().into());
        }
        let hwnd = CreateWindowExW(
            // Layered + transparent: all clicks pass through to whatever is below.
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CLASS,
            w!("Crosshair overlay"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        let target = Target::new(hwnd);
        let cfg = Config::load();
        let mut state = State {
            hwnd,
            target,
            cfg,
            canvas: None,
            monitor: Monitor::focused(hwnd),
            zoom: None,
            zoom_generation: 0,
            hook: hook_active(),
            game: false,
            games: Games::load(),
            key_down: false,
            zoom_size: Arc::new(AtomicU32::new(cfg.zoom_size)),
            tray: tray::Tray::new(hwnd),
        };
        state.game = detect::focused(&state.games);
        state.draw();
        STATE.set(Some(state));

        hold::register(hwnd)?;
        watch_config(target)?;
        for event in [EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MOVESIZEEND] {
            let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
            let _ = SetWinEventHook(event, event, None, Some(on_win_event), 0, 0, flags);
        }
        // Games switch modes and raise themselves without any event we could wait for.
        SetTimer(Some(hwnd), 1, 1000, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
        // Stops the capture and removes the tray icon.
        drop(STATE.take());
    }
    Ok(())
}

unsafe extern "system" fn on_win_event(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    // Posted, not handled here: the hook may fire while the state is borrowed.
    let _ = request(WM_FOLLOW);
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_TRAY {
        // Runs its own message loop, so the state must not be borrowed here.
        tray::on_message(hwnd, lparam);
        return LRESULT(0);
    }
    if matches!(msg, WM_QUIT_REQUEST | WM_CLOSE | WM_ENDSESSION) {
        // SAFETY: ends this thread's message loop.
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    // Messages sent from inside our own calls find the state borrowed and get the default.
    let handled = STATE.with(|s| {
        s.try_borrow_mut()
            .ok()
            .and_then(|mut s| s.as_mut().map(|s| s.on_message(msg, wparam, lparam)))
    });
    if handled == Some(true) {
        return LRESULT(0);
    }
    // SAFETY: forwards the arguments we were called with. WM_INPUT needs this too.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

struct Zoom {
    capture: Capture,
    /// Latest center crop: side length and B, G, R, A pixels.
    frame: Option<(u32, Vec<u8>)>,
}

#[derive(Clone, Copy, PartialEq)]
struct Monitor {
    handle: HMONITOR,
    rect: RECT,
}

impl Monitor {
    /// The monitor of the focused window, or the primary one.
    fn focused(overlay: HWND) -> Self {
        // SAFETY: plain queries; `info` is sized as the API requires.
        unsafe {
            let window = GetForegroundWindow();
            let window = if window.is_invalid() { overlay } else { window };
            let handle = MonitorFromWindow(window, MONITOR_DEFAULTTOPRIMARY);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(handle, &mut info);
            Self {
                handle,
                rect: info.rcMonitor,
            }
        }
    }

    fn center(&self) -> (i32, i32) {
        let r = &self.rect;
        ((r.left + r.right) / 2, (r.top + r.bottom) / 2)
    }
}

struct State {
    hwnd: HWND,
    target: Target,
    cfg: Config,
    canvas: Option<Canvas>,
    monitor: Monitor,
    zoom: Option<Zoom>,
    zoom_generation: u32,
    /// A game's launch command is active (`crosshair --game on`).
    hook: bool,
    /// The focused window is a game.
    game: bool,
    games: Games,
    /// The zoom key is held.
    key_down: bool,
    zoom_size: Arc<AtomicU32>,
    tray: tray::Tray,
}

impl State {
    /// False while "Only in games" waits for a game: nothing is shown then.
    fn active(&self) -> bool {
        !self.cfg.games_only || self.hook || self.game
    }

    fn zoom_allowed(&self) -> bool {
        self.cfg.zoom_enabled && self.active()
    }

    fn on_message(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
        match msg {
            WM_INPUT => {
                for (code, pressed) in hold::events(lparam) {
                    if code != self.cfg.zoom_key || code == 0 {
                        continue;
                    }
                    // A held keyboard key repeats its presses.
                    let repeated = pressed && self.key_down;
                    self.key_down = pressed;
                    let (zoomed, allowed) = (self.zoom.is_some(), self.zoom_allowed());
                    if !repeated && self.cfg.key_switches_zoom(pressed, zoomed, allowed) {
                        self.toggle_zoom();
                    }
                }
                return false;
            }
            WM_ZOOM_TOGGLE => {
                if self.zoom_allowed() || self.zoom.is_some() {
                    self.toggle_zoom();
                }
            }
            WM_ZOOM_FRAME if wparam.0 == self.zoom_generation as usize => {
                if let Some(z) = &mut self.zoom
                    && let Some(frame) = z.capture.take_frame()
                {
                    z.frame = Some(frame);
                    self.draw();
                }
            }
            WM_ZOOM_STOPPED if wparam.0 == self.zoom_generation as usize && self.zoom.is_some() => {
                self.toggle_zoom();
            }
            WM_RELOAD => self.reload(),
            WM_FOLLOW | WM_TIMER | WM_DISPLAYCHANGE => self.follow(),
            _ if msg == self.tray.taskbar_created => self.tray.add(),
            _ => return false,
        }
        true
    }

    fn reload(&mut self) {
        let (cfg, hook, games) = (Config::load(), hook_active(), Games::load());
        if cfg == self.cfg && hook == self.hook && games == self.games {
            return;
        }
        if cfg.zoom_key != self.cfg.zoom_key {
            self.key_down = false;
        }
        (self.cfg, self.hook, self.games) = (cfg, hook, games);
        self.game = detect::focused(&self.games);
        self.zoom_size.store(cfg.zoom_size, Ordering::Relaxed);
        if self.zoom.is_some() && !self.zoom_allowed() {
            self.toggle_zoom();
        } else {
            self.draw();
        }
    }

    /// Catches up with the focused window: whether it is a game and which monitor it is on.
    /// Also moves back above other topmost windows.
    fn follow(&mut self) {
        let monitor = Monitor::focused(self.hwnd);
        let game = detect::focused(&self.games);
        if monitor != self.monitor || game != self.game {
            // The capture is tied to the old monitor.
            let stop_zoom = self.zoom.is_some() && monitor != self.monitor;
            (self.monitor, self.game) = (monitor, game);
            if stop_zoom || (self.zoom.is_some() && !self.zoom_allowed()) {
                self.toggle_zoom();
            }
            self.draw();
        }
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        // SAFETY: hwnd is our live window.
        let _ = unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags) };
    }

    fn toggle_zoom(&mut self) {
        if self.zoom.take().is_none() {
            // Keep ourselves out of the capture. Only while zooming, so that the crosshair
            // still shows up in screenshots and recordings.
            // SAFETY: hwnd is our live window.
            unsafe {
                if let Err(e) = SetWindowDisplayAffinity(self.hwnd, WDA_EXCLUDEFROMCAPTURE) {
                    eprintln!("crosshair overlay: zoom needs Windows 10 2004 or newer: {e}");
                    return;
                }
                let _ = DwmFlush();
            }
            self.zoom_generation += 1;
            let (x, y) = self.monitor.center();
            self.zoom = Some(Zoom {
                capture: Capture::start(
                    self.zoom_generation,
                    self.zoom_size.clone(),
                    self.monitor.handle,
                    (x + self.cfg.offset_x, y + self.cfg.offset_y),
                    self.target,
                ),
                frame: None,
            });
        } else {
            self.draw();
            // SAFETY: hwnd is our live window.
            let _ = unsafe { SetWindowDisplayAffinity(self.hwnd, WDA_NONE) };
        }
    }

    fn draw(&mut self) {
        let c = &self.cfg;
        let zoom = self.zoom.as_ref().and_then(|z| z.frame.as_ref());
        let crosshair = c.enabled && self.active();
        if !crosshair && zoom.is_none() {
            // SAFETY: hwnd is our live window.
            let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
            return;
        }
        let diameter = zoom.map_or(0, |(n, _)| (*n as f32 * c.zoom_factor) as i32);
        let ext = (c.gap + c.length).max(c.dot_size).max(c.thickness) + c.outline_width + 1;
        let ext = (ext as i32).max(diameter / 2 + 1);

        // Window around the crosshair, cut at the monitor's edges.
        let (x, y) = self.monitor.center();
        let (x, y) = (x + c.offset_x, y + c.offset_y);
        let m = &self.monitor.rect;
        let (left, top) = ((x - ext).max(m.left), (y - ext).max(m.top));
        let (w, h) = ((x + ext).min(m.right) - left, (y + ext).min(m.bottom) - top);
        if w <= 0 || h <= 0 {
            return;
        }
        if self.canvas.as_ref().is_none_or(|c| c.size != (w, h)) {
            self.canvas = Canvas::new(w, h)
                .map_err(|e| eprintln!("crosshair overlay: failed to allocate bitmap: {e}"))
                .ok();
        }
        let Some(canvas) = &mut self.canvas else {
            return;
        };
        let px = canvas.pixels();
        px.fill(0);
        let center = (x - left, y - top);
        if let Some((n, data)) = zoom {
            paint_zoom(px, (w, h), center, (*n as i32, data), diameter, 2.0);
        }
        if crosshair {
            paint_crosshair(px, (w, h), center, 1, c);
        }
        if let Err(e) = canvas.show(self.hwnd, left, top) {
            eprintln!("crosshair overlay: failed to draw: {e}");
        }
    }
}

/// Top-down 32-bit bitmap selected into a memory DC.
struct Canvas {
    size: (i32, i32),
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
}

impl Canvas {
    fn new(w: i32, h: i32) -> windows::core::Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: `info` describes a w x h bitmap; everything created here is freed in Drop.
        unsafe {
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            let previous = SelectObject(dc, bitmap.into());
            Ok(Self {
                size: (w, h),
                dc,
                bitmap,
                previous,
                bits: bits.cast(),
            })
        }
    }

    fn pixels(&mut self) -> &mut [u8] {
        let len = (self.size.0 * self.size.1 * 4) as usize;
        // SAFETY: the DIB section is `len` bytes long and lives as long as self.
        unsafe { std::slice::from_raw_parts_mut(self.bits, len) }
    }

    fn show(&self, hwnd: HWND, x: i32, y: i32) -> windows::core::Result<()> {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        let (w, h) = self.size;
        // SAFETY: all pointers are to locals that outlive the call.
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&POINT { x, y }),
                Some(&SIZE { cx: w, cy: h }),
                Some(self.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )?;
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(())
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: created together in `new` and owned by self.
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}
