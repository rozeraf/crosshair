//! Tells whether the focused window is a game, and lists programs to pick from.

use std::ffi::c_void;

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

use crate::games::Games;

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

/// Whether the focused window is a game.
pub fn focused(games: &Games) -> bool {
    // SAFETY: plain query.
    let window = unsafe { GetForegroundWindow() };
    let Some(exe) = window_exe(window) else {
        // Some protected games hide even their name; their size still shows.
        return games.fullscreen && is_fullscreen(window);
    };
    games.list.contains(&exe)
        || (games.fullscreen && !SHELL.contains(&exe.as_str()) && is_fullscreen(window))
}

/// Lower-case file name of an executable.
pub fn program_id(path: &str) -> String {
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
    Some(program_id(&String::from_utf16_lossy(&buf[..len as usize])))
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
    use super::program_id;

    #[test]
    fn ids_are_lower_case_file_names() {
        assert_eq!(program_id(r"D:\Games\CS2\bin\CS2.exe"), "cs2.exe");
        assert_eq!(program_id(" "), "");
    }
}
