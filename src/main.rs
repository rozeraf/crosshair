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
        Some("-h" | "--help") => {
            println!("crosshair            open settings window (starts overlay if needed)");
            println!("crosshair --overlay  run only the overlay (for compositor autostart)");
            println!(
                "crosshair --zoom     toggle center zoom of the focused window (bind it in niri)"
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
