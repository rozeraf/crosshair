mod config;
mod gui;
mod overlay;
mod tray;

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--overlay") => {
            if let Err(e) = overlay::run() {
                eprintln!("crosshair overlay: {e}");
                std::process::exit(1);
            }
        }
        Some("-h" | "--help") => {
            println!("crosshair            open settings window (starts overlay if needed)");
            println!("crosshair --overlay  run only the overlay (for compositor autostart)");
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
