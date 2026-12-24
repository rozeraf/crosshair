//! "Start at login": an entry in the XDG autostart directory. niri and the desktop
//! environments run those through systemd's xdg-desktop-autostart.target.

use std::{fs, io, path::PathBuf};

use crate::config;

fn entry() -> io::Result<PathBuf> {
    let config = config::path();
    let base = config.ancestors().nth(2).ok_or(io::ErrorKind::NotFound)?;
    Ok(base.join("autostart").join("crosshair.desktop"))
}

pub fn enabled() -> bool {
    entry().is_ok_and(|p| p.exists())
}

pub fn set(on: bool) -> io::Result<()> {
    let path = entry()?;
    if !on {
        return fs::remove_file(path);
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let exe = std::env::current_exe()?;
    fs::write(path, desktop_entry(&exe.to_string_lossy()))
}

fn desktop_entry(exe: &str) -> String {
    // Quoted per the desktop entry spec: once for Exec, once more for the string itself.
    let mut quoted = String::new();
    for c in exe.chars() {
        match c {
            '\\' => quoted += r"\\\\",
            '"' | '`' | '$' => {
                quoted += r"\\";
                quoted.push(c);
            }
            '%' => quoted += "%%",
            _ => quoted.push(c),
        }
    }
    format!(
        "[Desktop Entry]\nType=Application\nName=Crosshair\nExec=\"{quoted}\" --overlay\nIcon=crosshair\nNoDisplay=true\n"
    )
}

#[cfg(test)]
mod tests {
    use super::desktop_entry;

    #[test]
    fn exec_is_quoted() {
        let exec = |exe| desktop_entry(exe).lines().nth(3).map(str::to_string);
        assert_eq!(
            exec("/home/a b/crosshair").as_deref(),
            Some(r#"Exec="/home/a b/crosshair" --overlay"#)
        );
        assert_eq!(
            exec("/50%/$x").as_deref(),
            Some(r#"Exec="/50%%/\\$x" --overlay"#)
        );
    }
}
