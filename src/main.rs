// No console window next to the overlay and settings.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg_attr(windows, path = "windows/autostart.rs")]
#[cfg_attr(not(windows), path = "linux/autostart.rs")]
mod autostart;
mod config;
#[cfg_attr(windows, path = "windows/detect.rs")]
#[cfg_attr(not(windows), path = "linux/detect.rs")]
mod detect;
mod games;
mod gui;
#[cfg_attr(windows, path = "windows/hold.rs")]
#[cfg_attr(not(windows), path = "linux/hold.rs")]
mod hold;
mod keys;
#[cfg_attr(windows, path = "windows/overlay.rs")]
#[cfg_attr(not(windows), path = "linux/overlay.rs")]
mod overlay;
mod paint;
mod settings;
#[cfg_attr(windows, path = "windows/tray.rs")]
#[cfg_attr(not(windows), path = "linux/tray.rs")]
mod tray;
#[cfg_attr(windows, path = "windows/zoom.rs")]
#[cfg_attr(not(windows), path = "linux/zoom.rs")]
mod zoom;

fn main() {
    #[cfg(windows)]
    overlay::attach_console();
    match std::env::args().nth(1).as_deref() {
        Some("--overlay") => {
            if let Err(e) = overlay::run() {
                eprintln!("crosshair overlay: {e}");
                std::process::exit(1);
            }
        }
        Some("--zoom") => {
            if !overlay::is_running() {
                eprintln!("crosshair: overlay is not running");
                std::process::exit(1);
            }
            if let Err(e) = overlay::request_zoom_toggle() {
                eprintln!("crosshair: {e}");
                std::process::exit(1);
            }
        }
        Some("--game") => {
            let on = match std::env::args().nth(2).as_deref() {
                Some("on") => true,
                Some("off") => false,
                _ => {
                    eprintln!("usage: crosshair --game on|off");
                    std::process::exit(2);
                }
            };
            if let Err(e) = overlay::set_hold(on) {
                eprintln!("crosshair: {e}");
                std::process::exit(1);
            }
            if on && let Err(e) = overlay::spawn() {
                eprintln!("crosshair: {e}");
                std::process::exit(1);
            }
        }
        Some("-h" | "--help") => {
            println!("crosshair            open settings window (starts overlay if needed)");
            println!("crosshair --overlay  run only the overlay (for autostart)");
            println!("crosshair --zoom     toggle center zoom (bind it to a hotkey)");
            println!(
                "crosshair --game on|off  game launch hooks: start overlay, allow \"Only in games\" zoom"
            );
            println!("config: {}", config::path().display());
        }
        _ => {
            if let Err(e) = gui::run() {
                eprintln!("crosshair: {e}");
                std::process::exit(1);
            }
        }
    }
}
