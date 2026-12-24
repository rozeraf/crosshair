//! Which windows count as a game: programs the user picked, plus any full-screen one.

use std::{ffi::c_void, fs, io, path::PathBuf};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, RECT},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
        },
        System::Threading::{
            GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        },
        UI::WindowsAndMessaging::*,
    },
    core::{BOOL, PWSTR},
};

use crate::config;

/// Parts of Windows itself that own full-screen or ordinary-looking windows.
const SHELL: [&str; 8] = [
    "explorer.exe",
    "applicationframehost.exe",
    "lockapp.exe",
    "searchhost.exe",
    "shellexperiencehost.exe",
    "startmenuexperiencehost.exe",
    "systemsettings.exe",
    "textinputhost.exe",
];

#[derive(Clone, PartialEq, Debug)]
pub struct Games {
    /// Any full-screen window counts as a game.
    pub fullscreen: bool,
    /// Executable names, lower case.
    pub list: Vec<String>,
}

impl Default for Games {
    fn default() -> Self {
        Self {
            fullscreen: true,
            list: Vec::new(),
        }
    }
}

/// Next to the config, so the overlay's directory watch covers it too.
fn path() -> PathBuf {
    config::path().with_file_name("games")
}

impl Games {
    pub fn load() -> Self {
        fs::read_to_string(path()).map_or_else(|_| Self::default(), |t| Self::parse(&t))
    }

    fn parse(text: &str) -> Self {
        let mut games = Self::default();
        for (key, value) in text.lines().filter_map(|l| l.split_once('=')) {
            match key.trim() {
                "fullscreen" => games.fullscreen = value.trim() == "true",
                "game" => games.add(value),
                _ => {}
            }
        }
        games
    }

    fn to_text(&self) -> String {
        let mut text = format!("fullscreen={}\n", self.fullscreen);
        for game in &self.list {
            text += &format!("game={game}\n");
        }
        text
    }

    pub fn save(&self) -> io::Result<()> {
        let path = path();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, self.to_text())?;
        fs::rename(tmp, path)
    }

    /// Adds an executable by name or path.
    pub fn add(&mut self, exe: &str) {
        let name = exe_name(exe);
        if !name.is_empty() && !self.list.contains(&name) {
            self.list.push(name);
            self.list.sort();
        }
    }

    /// Whether the focused window is a game.
    pub fn focused(&self) -> bool {
        // SAFETY: plain query.
        let window = unsafe { GetForegroundWindow() };
        let Some(exe) = window_exe(window) else {
            // Some protected games hide even their name; their size still shows.
            return self.fullscreen && is_fullscreen(window);
        };
        self.list.contains(&exe)
            || (self.fullscreen && !SHELL.contains(&exe.as_str()) && is_fullscreen(window))
    }
}

fn exe_name(path: &str) -> String {
    let name = path.trim().rsplit(['\\', '/']).next().unwrap_or_default();
    name.to_lowercase()
}

fn window_process(window: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: `pid` is a live local.
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    pid
}

/// Lower-case executable name of the program that owns `window`.
fn window_exe(window: HWND) -> Option<String> {
    let pid = window_process(window);
    if pid == 0 {
        return None;
    }
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` holds `len` characters; the handle is closed.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result.ok()?;
    }
    Some(exe_name(&String::from_utf16_lossy(&buf[..len as usize])))
}

/// Covers its whole monitor and has no title bar. The latter tells games from maximized
/// windows, which cover everything too when the taskbar hides itself.
fn is_fullscreen(window: HWND) -> bool {
    let mut r = RECT::default();
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries into live locals sized as the API requires.
    unsafe {
        if window.is_invalid()
            || window_process(window) == GetCurrentProcessId()
            || GetWindowRect(window, &mut r).is_err()
        {
            return false;
        }
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return false;
        }
        let style = GetWindowLongW(window, GWL_STYLE) as u32;
        let m = info.rcMonitor;
        style & WS_CAPTION.0 != WS_CAPTION.0
            && r.left <= m.left
            && r.top <= m.top
            && r.right >= m.right
            && r.bottom >= m.bottom
    }
}

/// Programs with a window right now: (executable name, window title), one per program.
pub fn running() -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    // SAFETY: the callback gets a pointer to `found`, which outlives the call.
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&raw mut found as isize));
    }
    found.sort();
    found
}

unsafe extern "system" fn collect(window: HWND, found: LPARAM) -> BOOL {
    // SAFETY: `running` passes a pointer to its vector, which nothing else uses meanwhile.
    let found = unsafe { &mut *(found.0 as *mut Vec<(String, String)>) };
    let mut title = [0u16; 256];
    // SAFETY: plain queries into live locals.
    let len = unsafe {
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast::<c_void>(),
            size_of::<u32>() as u32,
        );
        let tool = GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0;
        if cloaked != 0
            || tool
            || !IsWindowVisible(window).as_bool()
            || window_process(window) == GetCurrentProcessId()
        {
            return true.into();
        }
        GetWindowTextW(window, &mut title)
    };
    if len > 0
        && let Some(exe) = window_exe(window)
        && !SHELL.contains(&exe.as_str())
        && !found.iter().any(|(e, _)| *e == exe)
    {
        found.push((exe, String::from_utf16_lossy(&title[..len as usize])));
    }
    true.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trip() {
        let mut games = Games {
            fullscreen: false,
            list: Vec::new(),
        };
        games.add(r"D:\Games\CS2\bin\CS2.exe");
        games.add("cs2.exe");
        games.add(" ");
        games.add("a game.exe");
        assert_eq!(games.list, ["a game.exe", "cs2.exe"]);
        assert_eq!(Games::parse(&games.to_text()), games);
        assert_eq!(Games::parse(""), Games::default());
    }
}
