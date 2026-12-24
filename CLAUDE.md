## Layout

- `src/linux/`, `src/windows/` — the same four modules (`hold`, `overlay`, `tray`, `zoom`) per platform, picked in `main.rs`; everything else is shared
- Key codes in the config are evdev numbers on both platforms

## Scripts

- `scripts/install.sh` — Linux: build and install binary, launcher entry, icon (`--udev`: mouse rule); restarts the overlay
- `scripts/install.ps1` — Windows: build and install binary, Start menu shortcut (`-Autostart`: run at logon); restarts the overlay
