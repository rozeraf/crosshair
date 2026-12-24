//! Linux-only parts of the settings window: games are announced by their launch hooks.

use eframe::egui;

use crate::{config::Config, gui::WARN, overlay};

pub const HAS_APP_TAB: bool = false;

const HOOK_HELP: &str = "Crosshair and zoom then work only between a game's \
launch hooks (use the full path to crosshair). Pre-launch:\n    crosshair --game on\n\
(also starts the overlay if needed). Post-launch:\n    crosshair --game off";

pub struct Settings;

impl Settings {
    pub fn new() -> Self {
        Self
    }

    pub fn refresh(&mut self, _: &egui::Context) {}

    pub fn hidden_reason(&self, c: &Config) -> Option<&'static str> {
        self.waits_for_game(c).then_some("No game now: hidden")
    }

    pub fn waits_for_game(&self, c: &Config) -> bool {
        c.games_only && !overlay::hook_active()
    }

    pub fn cancel(&mut self) -> Result<(), String> {
        Ok(())
    }

    pub fn games_tab(&mut self, ui: &mut egui::Ui, c: &mut Config) -> Result<(), String> {
        ui.checkbox(&mut c.games_only, "Only while a game runs");
        if self.waits_for_game(c) {
            ui.colored_label(WARN, "No game now: hidden");
        }
        ui.add_space(4.0);
        ui.label(HOOK_HELP);
        Ok(())
    }

    pub fn app_tab(&mut self, _: &mut egui::Ui) -> Result<(), String> {
        Ok(())
    }
}
