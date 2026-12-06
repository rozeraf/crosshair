use std::process::{Child, Command, Stdio};

use ksni::{
    MenuItem,
    menu::{CheckmarkItem, StandardItem},
};

use crate::{config::Config, overlay};

#[derive(Default)]
pub struct Tray {
    gui: Option<Child>,
}

impl Tray {
    fn open_settings(&mut self) {
        if let Some(child) = &mut self.gui
            && matches!(child.try_wait(), Ok(None))
        {
            return;
        }
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        match Command::new(exe)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
        {
            Ok(child) => self.gui = Some(child),
            Err(e) => eprintln!("crosshair: failed to open settings: {e}"),
        }
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "crosshair".into()
    }

    fn title(&self) -> String {
        "Crosshair".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![icon()]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.open_settings();
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: "Settings".into(),
                activate: Box::new(|t: &mut Self| t.open_settings()),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Crosshair".into(),
                checked: Config::load().enabled,
                activate: Box::new(|_| update_config(|c| c.enabled = !c.enabled)),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Zoom".into(),
                checked: Config::load().zoom_enabled,
                activate: Box::new(|_| update_config(|c| c.zoom_enabled = !c.zoom_enabled)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|t: &mut Self| {
                    if let Some(child) = &mut t.gui {
                        let _ = child.kill();
                    }
                    // Goes through the file so the overlay's inotify wakes it up.
                    if let Err(e) = overlay::request_quit() {
                        eprintln!("crosshair: failed to quit: {e}");
                    }
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

fn update_config(f: impl FnOnce(&mut Config)) {
    let mut c = Config::load();
    f(&mut c);
    if let Err(e) = c.save() {
        eprintln!("crosshair: failed to save config: {e}");
    }
}

/// 32x32 white crosshair with a dark outline, ARGB32 big-endian as SNI expects.
fn icon() -> ksni::Icon {
    const N: i32 = 32;
    let on = |x: i32, y: i32, pad: i32| {
        let bar = |a: i32, b: i32| {
            (13 - pad..19 + pad).contains(&a)
                && ((2 - pad..11 + pad).contains(&b) || (21 - pad..30 + pad).contains(&b))
        };
        bar(x, y) || bar(y, x)
    };
    let mut data = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let px = if on(x, y, 0) {
                [255, 255, 255, 255]
            } else if on(x, y, 2) {
                [255, 0, 0, 0]
            } else {
                [0, 0, 0, 0]
            };
            data.extend_from_slice(&px);
        }
    }
    ksni::Icon {
        width: N,
        height: N,
        data,
    }
}
