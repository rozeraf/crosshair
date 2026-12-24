use std::{fs, io, path::PathBuf};

#[derive(Clone, Copy, PartialEq)]
pub struct Config {
    pub enabled: bool,
    pub length: u32,
    pub thickness: u32,
    pub gap: u32,
    pub dot: bool,
    pub dot_size: u32,
    pub outline: bool,
    pub outline_width: u32,
    pub outline_color: [u8; 4],
    pub color: [u8; 4],
    pub offset_x: i32,
    pub offset_y: i32,
    /// Side of the captured center square, in screen pixels.
    pub zoom_size: u32,
    pub zoom_factor: f32,
    pub zoom_enabled: bool,
    /// Crosshair and zoom work only while a game's launch hook has run `crosshair --game on`.
    pub games_only: bool,
    /// evdev key code held to zoom; 0 = none.
    pub zoom_key: u16,
    /// The key switches zoom on and off instead of being held.
    pub zoom_toggle: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            length: 8,
            thickness: 2,
            gap: 4,
            dot: false,
            dot_size: 2,
            outline: true,
            outline_width: 1,
            outline_color: [0, 0, 0, 255],
            color: [0, 255, 0, 255],
            offset_x: 0,
            offset_y: 0,
            zoom_size: 150,
            zoom_factor: 3.0,
            zoom_enabled: true,
            games_only: false,
            zoom_key: crate::keys::BTN_EXTRA,
            zoom_toggle: false,
        }
    }
}

/// `#rrggbbaa`
pub fn parse_color(v: &str) -> Option<[u8; 4]> {
    let hex = v.trim().trim_start_matches('#');
    (hex.len() == 8)
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
        .map(u32::to_be_bytes)
}

#[cfg(windows)]
pub fn path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
    base.join("crosshair").join("config")
}

#[cfg(not(windows))]
pub fn path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("crosshair").join("config")
}

impl Config {
    pub fn load() -> Self {
        fs::read_to_string(path()).map_or_else(|_| Self::default(), |t| Self::parse(&t))
    }

    fn parse(text: &str) -> Self {
        let mut c = Self::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let v = v.trim();
            let b = v == "true";
            let n = v.parse::<i64>().ok();
            match (k.trim(), n) {
                ("enabled", _) => c.enabled = b,
                ("dot", _) => c.dot = b,
                ("outline", _) => c.outline = b,
                ("zoom_enabled", _) => c.zoom_enabled = b,
                ("games_only", _) => c.games_only = b,
                ("zoom_toggle", _) => c.zoom_toggle = b,
                ("outline_width", Some(n)) => c.outline_width = n.clamp(1, 10) as u32,
                ("length", Some(n)) => c.length = n.clamp(0, 500) as u32,
                ("thickness", Some(n)) => c.thickness = n.clamp(1, 100) as u32,
                ("gap", Some(n)) => c.gap = n.clamp(0, 500) as u32,
                ("dot_size", Some(n)) => c.dot_size = n.clamp(1, 100) as u32,
                ("offset_x", Some(n)) => c.offset_x = n.clamp(-2000, 2000) as i32,
                ("offset_y", Some(n)) => c.offset_y = n.clamp(-2000, 2000) as i32,
                ("zoom_size", Some(n)) => c.zoom_size = n.clamp(20, 600) as u32,
                ("zoom_key", Some(n)) => {
                    c.zoom_key = n.clamp(0, crate::keys::KEY_MAX.into()) as u16
                }
                ("zoom_factor", _) => {
                    if let Ok(f) = v.parse::<f32>() {
                        c.zoom_factor = f.clamp(1.0, 10.0);
                    }
                }
                ("color", _) => c.color = parse_color(v).unwrap_or(c.color),
                ("outline_color", _) => c.outline_color = parse_color(v).unwrap_or(c.outline_color),
                _ => {}
            }
        }
        c
    }

    /// Whether a press or release of the zoom key switches the zoom. `allowed`: zoom may
    /// start now; ending it is always possible.
    pub fn key_switches_zoom(&self, pressed: bool, zoomed: bool, allowed: bool) -> bool {
        if self.zoom_toggle {
            pressed && (zoomed || allowed)
        } else if pressed {
            !zoomed && allowed
        } else {
            zoomed
        }
    }

    /// Crosshair rectangles (x0, y0, x1, y1) around center (cx, cy) at integer scale s.
    pub fn rects(&self, cx: i32, cy: i32, s: i32) -> Vec<(i32, i32, i32, i32)> {
        let t = self.thickness as i32 * s;
        let g = self.gap as i32 * s;
        let l = (self.gap + self.length) as i32 * s;
        let d = self.dot_size as i32 * s;

        let mut rects = Vec::new();
        if self.length > 0 {
            let (ty, tx) = (cy - t / 2, cx - t / 2);
            rects.push((cx - l, ty, cx - g, ty + t));
            rects.push((cx + g, ty, cx + l, ty + t));
            rects.push((tx, cy - l, tx + t, cy - g));
            rects.push((tx, cy + g, tx + t, cy + l));
        }
        if self.dot {
            rects.push((cx - d / 2, cy - d / 2, cx - d / 2 + d, cy - d / 2 + d));
        }
        rects
    }

    pub fn save(&self) -> io::Result<()> {
        let p = path();
        if let Some(dir) = p.parent() {
            fs::create_dir_all(dir)?;
        }
        // Write-then-rename so the overlay never reads a half-written file.
        let tmp = p.with_extension("tmp");
        fs::write(&tmp, self.to_text())?;
        fs::rename(tmp, p)
    }

    fn to_text(self) -> String {
        let hex = |[r, g, b, a]: [u8; 4]| format!("#{r:02x}{g:02x}{b:02x}{a:02x}");
        format!(
            "enabled={}\nlength={}\nthickness={}\ngap={}\ndot={}\ndot_size={}\noutline={}\noutline_width={}\noutline_color={}\ncolor={}\noffset_x={}\noffset_y={}\ngames_only={}\nzoom_enabled={}\nzoom_size={}\nzoom_factor={}\nzoom_key={}\nzoom_toggle={}\n",
            self.enabled,
            self.length,
            self.thickness,
            self.gap,
            self.dot,
            self.dot_size,
            self.outline,
            self.outline_width,
            hex(self.outline_color),
            hex(self.color),
            self.offset_x,
            self.offset_y,
            self.games_only,
            self.zoom_enabled,
            self.zoom_size,
            self.zoom_factor,
            self.zoom_key,
            self.zoom_toggle,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trip() {
        let c = Config {
            enabled: false,
            length: 12,
            dot: true,
            color: [1, 2, 3, 4],
            offset_x: -7,
            zoom_factor: 2.5,
            zoom_key: 42,
            zoom_toggle: true,
            zoom_enabled: false,
            games_only: true,
            outline_width: 3,
            outline_color: [9, 8, 7, 6],
            ..Config::default()
        };
        assert!(Config::parse(&c.to_text()) == c);
        assert!(Config::parse(&Config::default().to_text()) == Config::default());
    }

    #[test]
    fn zoom_key_modes() {
        let hold = Config::default();
        assert!(hold.key_switches_zoom(true, false, true));
        assert!(!hold.key_switches_zoom(true, false, false));
        assert!(!hold.key_switches_zoom(true, true, true));
        assert!(hold.key_switches_zoom(false, true, false));
        let toggle = Config {
            zoom_toggle: true,
            ..hold
        };
        assert!(toggle.key_switches_zoom(true, false, true));
        assert!(!toggle.key_switches_zoom(true, false, false));
        assert!(!toggle.key_switches_zoom(false, true, true));
        assert!(toggle.key_switches_zoom(true, true, false));
    }

    #[test]
    fn parse_clamps_and_skips_junk() {
        let c = Config::parse("thickness=0\nzoom_size=9999\nzoom_factor=abc\ngarbage\ngap = 3\n");
        assert_eq!(c.thickness, 1);
        assert_eq!(c.zoom_size, 600);
        assert_eq!(c.zoom_factor, Config::default().zoom_factor);
        assert_eq!(c.gap, 3);
    }

    #[test]
    fn rects_are_symmetric_and_scaled() {
        let c = Config::default(); // length 8, thickness 2, gap 4, no dot
        assert_eq!(
            c.rects(0, 0, 1),
            [
                (-12, -1, -4, 1),
                (4, -1, 12, 1),
                (-1, -12, 1, -4),
                (-1, 4, 1, 12)
            ]
        );
        assert_eq!(c.rects(10, 10, 2)[1], (18, 8, 34, 12));
        let dot_only = Config {
            length: 0,
            dot: true,
            dot_size: 3,
            ..c
        };
        assert_eq!(dot_only.rects(0, 0, 1), [(-1, -1, 2, 2)]);
    }
}
