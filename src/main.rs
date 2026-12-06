mod config;
mod gui;
mod hold;
mod overlay;
mod tray;
mod zoom;

fn main() {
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
            println!("crosshair --overlay  run only the overlay (for compositor autostart)");
            println!(
                "crosshair --zoom     toggle center zoom of the focused window (bind it in niri)"
            );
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
