## Layout

- `src/linux/`, `src/windows/` — the same modules (`hold`, `overlay`, `settings`, `tray`, `zoom`) per platform, picked in `main.rs`; everything else is shared
- `src/windows/games.rs` — game detection for "Only in games" (Linux relies on `--game on|off` hooks); its list is the `games` file next to the config
- Key codes in the config are evdev numbers on both platforms

## Scripts

- `scripts/install.sh` — Linux: build and install binary, launcher entry, icon (`--udev`: mouse rule); restarts the overlay
- `scripts/install.ps1` — Windows: build and install binary, Start menu shortcut (`-Autostart`: run at logon); restarts the overlay
