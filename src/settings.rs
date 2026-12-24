//! The Games and App tabs of the settings window.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use eframe::egui::{self, RichText};
#[cfg(windows)]
use windows::{
    Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OPENFILENAMEW,
    },
    core::{PWSTR, w},
};

use crate::{
    autostart,
    config::Config,
    detect,
    games::Games,
    gui::{OK, WARN},
    overlay,
};

#[cfg(windows)]
const AUTOSTART: &str = "Start with Windows";
#[cfg(not(windows))]
const AUTOSTART: &str = "Start at login";

#[cfg(not(windows))]
const HOOK_HELP: &str = "Pre-launch:\n    crosshair --game on\nPost-launch:\n    \
crosshair --game off\nUse the full path to crosshair. The first one also starts it if needed.";

pub struct Settings {
    games: Games,
    /// The list when the window opened, for Cancel.
    original: Games,
    /// Programs with a window, and when that was looked up.
    running: Vec<(String, String)>,
    checked: Option<Instant>,
    autostart: bool,
    overlay: bool,
    /// Filled by the file dialog's thread.
    picked: Arc<Mutex<Option<String>>>,
}

impl Settings {
    pub fn new() -> Self {
        let games = Games::load();
        Self {
            original: games.clone(),
            games,
            running: Vec::new(),
            checked: None,
            autostart: false,
            overlay: true,
            picked: Arc::default(),
        }
    }

    /// Called every frame; looks at the system at most once a second.
    pub fn refresh(&mut self, ctx: &egui::Context) {
        ctx.request_repaint_after(Duration::from_secs(1));
        if self
            .checked
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            self.checked = Some(Instant::now());
            self.running = detect::running();
            self.autostart = autostart::enabled();
            self.overlay = overlay::is_running();
        }
    }

    /// Short warning next to the switches, if something keeps the crosshair hidden.
    pub fn hidden_reason(&self, c: &Config) -> Option<&'static str> {
        if !self.overlay {
            Some("Not running: see the App tab")
        } else if self.waits_for_game(c) && !self.games.fullscreen && self.games.list.is_empty() {
            Some("No games chosen: always hidden")
        } else {
            None
        }
    }

    pub fn waits_for_game(&self, c: &Config) -> bool {
        c.games_only && !overlay::hook_active()
    }

    pub fn cancel(&mut self) -> Result<(), String> {
        self.change(|games, original| *games = original.clone())
    }

    /// Edits the list and saves it if that changed anything.
    fn change(&mut self, f: impl FnOnce(&mut Games, &Games)) -> Result<(), String> {
        let before = self.games.clone();
        f(&mut self.games, &self.original);
        if self.games == before {
            return Ok(());
        }
        (self.games.save()).map_err(|e| format!("failed to save games: {e}"))
    }

    pub fn games_tab(&mut self, ui: &mut egui::Ui, c: &mut Config) -> Result<(), String> {
        ui.label(RichText::new("Show crosshair and zoom").strong().size(15.0));
        ui.radio_value(&mut c.games_only, false, "Always");
        ui.radio_value(&mut c.games_only, true, "Only in games");
        ui.add_space(6.0);

        let picked = self.picked.lock().ok().and_then(|mut p| p.take());
        let mut fullscreen = self.games.fullscreen;
        let mut add = picked;
        let mut remove = None;
        ui.add_enabled_ui(c.games_only, |ui| {
            ui.label(RichText::new("What counts as a game").strong().size(15.0));
            ui.checkbox(&mut fullscreen, "Any full-screen window")
                .on_hover_text(
                    "Including borderless games, but also full-screen video. \
                     Turn it off to use only the list below.",
                );
            ui.add_space(4.0);
            ui.label("These programs, in any window size:");
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height(if cfg!(windows) { 150.0 } else { 110.0 })
                    .show(ui, |ui| {
                        if self.games.list.is_empty() {
                            ui.weak("Nothing here yet. Start a game and add it below.");
                        }
                        for game in &self.games.list {
                            ui.horizontal(|ui| {
                                if ui.small_button("Remove").clicked() {
                                    remove = Some(game.clone());
                                }
                                ui.add(egui::Label::new(game).truncate());
                                if self.running.iter().any(|(exe, _)| exe == game) {
                                    ui.colored_label(OK, "running");
                                }
                            });
                        }
                    });
            });
            ui.horizontal(|ui| {
                ui.menu_button("Add running program", |ui| {
                    ui.set_max_width(300.0);
                    let new = (self.running.iter())
                        .filter(|(exe, _)| !self.games.list.contains(exe))
                        .collect::<Vec<_>>();
                    if new.is_empty() {
                        ui.weak("No other programs with a window");
                    }
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .show(ui, |ui| {
                            for (exe, title) in new {
                                let button = egui::Button::new(exe.as_str()).truncate();
                                if ui.add(button).on_hover_text(title).clicked() {
                                    add = Some(exe.clone());
                                    ui.close();
                                }
                            }
                        });
                });
                #[cfg(windows)]
                if ui.button("Browse…").clicked() {
                    let (picked, ctx) = (self.picked.clone(), ui.ctx().clone());
                    // The dialog blocks until it is closed.
                    std::thread::spawn(move || {
                        if let Some(path) = open_dialog()
                            && let Ok(mut p) = picked.lock()
                        {
                            *p = Some(path);
                        }
                        ctx.request_repaint();
                    });
                }
            });
        });
        ui.add_space(4.0);
        if self.waits_for_game(c) {
            ui.colored_label(WARN, "Hidden until a game is the active window.");
        }
        #[cfg(not(windows))]
        {
            if !detect::available() {
                ui.colored_label(WARN, "Games are found automatically only under niri.");
            }
            ui.weak("Launcher hooks work too (hover for help)")
                .on_hover_text(HOOK_HELP);
        }
        self.change(|games, _| {
            games.fullscreen = fullscreen;
            if let Some(exe) = add {
                games.add(&exe);
            }
            if let Some(exe) = remove {
                games.list.retain(|g| *g != exe);
            }
        })
    }

    pub fn app_tab(&mut self, ui: &mut egui::Ui) -> Result<(), String> {
        let mut result = Ok(());
        let mut on = self.autostart;
        if ui.checkbox(&mut on, AUTOSTART).changed() {
            result = autostart::set(on).map_err(|e| format!("failed to change autostart: {e}"));
            self.checked = None;
        }
        ui.weak("Starts in the tray, without this window.");
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let (color, text, button) = if self.overlay {
                (OK, "Crosshair is running", "Stop")
            } else {
                (WARN, "Crosshair is stopped", "Start")
            };
            ui.colored_label(color, text);
            if ui.button(button).clicked() {
                result = if self.overlay {
                    overlay::request_quit().map_err(|e| format!("failed to stop: {e}"))
                } else {
                    overlay::spawn()
                };
                self.checked = None;
            }
        });
        ui.weak("Closing this window leaves it in the tray: click the icon there to come back.");
        result
    }
}

#[cfg(windows)]
fn open_dialog() -> Option<String> {
    let mut file = [0u16; 1024];
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: w!("Programs (*.exe)\0*.exe\0"),
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        lpstrTitle: w!("Choose the game's program"),
        Flags: OFN_FILEMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    // SAFETY: every pointer is to a static string or a buffer that outlives the call.
    if !unsafe { GetOpenFileNameW(&mut dialog) }.as_bool() {
        return None;
    }
    let len = file.iter().position(|&c| c == 0)?;
    Some(String::from_utf16_lossy(&file[..len]))
}
