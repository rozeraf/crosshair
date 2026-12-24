use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use eframe::egui::{self, Color32, RichText};

use crate::{
    config::Config,
    hold,
    keys::{self, Access},
    overlay,
    settings::{HAS_APP_TAB, Settings},
};

const SIZE: [f32; 2] = [360.0, 640.0];
const PREVIEW_H: f32 = 150.0;
pub const OK: Color32 = Color32::from_rgb(90, 200, 120);
pub const WARN: Color32 = Color32::from_rgb(230, 180, 60);
const BAD: Color32 = Color32::from_rgb(235, 90, 80);

pub fn run() -> eframe::Result {
    let cfg = Config::load();
    let viewport = egui::ViewportBuilder::default();
    // Wayland takes the icon from the desktop entry instead.
    #[cfg(windows)]
    let viewport =
        match eframe::icon_data::from_png_bytes(include_bytes!("../assets/crosshair.png")) {
            Ok(icon) => viewport.with_icon(icon),
            Err(_) => viewport,
        };
    let options = eframe::NativeOptions {
        viewport: viewport
            .with_title("Crosshair")
            .with_app_id("crosshair")
            // Fixed size (min == max) makes niri and most tiling WMs open it floating.
            .with_inner_size(SIZE)
            .with_resizable(false),
        ..Default::default()
    };
    eframe::run_native(
        "crosshair",
        options,
        Box::new(move |_| {
            let error = overlay::spawn().err();
            Ok(Box::new(App {
                cfg,
                original: cfg,
                error,
                captured: Arc::default(),
                capturing: false,
                background: Background::Dark,
                zoom_highlighted: false,
                access: None,
                tab: Tab::Crosshair,
                settings: Settings::new(),
            }))
        }),
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Background {
    Dark,
    Light,
    Busy,
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Crosshair,
    Zoom,
    Games,
    App,
}

struct App {
    cfg: Config,
    /// Settings when the window opened, for Cancel.
    original: Config,
    error: Option<String>,
    /// Filled by the key-capture threads: Some(None) means cancelled.
    captured: Arc<Mutex<Option<Option<u16>>>>,
    capturing: bool,
    background: Background,
    /// Zoom tab open last frame: the preview then highlights the zoom area.
    zoom_highlighted: bool,
    /// Last device access check (it opens every input device, so not every frame).
    access: Option<(Instant, u16, Access)>,
    tab: Tab,
    settings: Settings,
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let before = self.cfg;
        if let Some(key) = self.captured.lock().ok().and_then(|mut c| c.take()) {
            self.capturing = false;
            if let Some(key) = key {
                self.cfg.zoom_key = key;
            }
        }
        let key = self.cfg.zoom_key;
        if self
            .access
            .as_ref()
            .is_none_or(|(t, k, _)| *k != key || t.elapsed() > Duration::from_secs(2))
        {
            self.access = Some((Instant::now(), key, hold::access(key)));
        }
        // Device access and the launch hook change outside this window.
        ui.ctx().request_repaint_after(Duration::from_secs(2));
        self.settings.refresh(ui.ctx());

        egui::CentralPanel::default().show(ui, |ui| {
            ui.spacing_mut().slider_width = 140.0;
            let c = &mut self.cfg;
            ui.horizontal(|ui| {
                toggle(ui, &mut c.enabled, "Crosshair");
                ui.add_space(24.0);
                toggle(ui, &mut c.zoom_enabled, "Zoom");
            });
            ui.add_space(4.0);
            preview(ui, c, &mut self.background, self.zoom_highlighted);
            ui.add_space(4.0);

            ui.horizontal(|ui| {
                for (tab, name) in [
                    (Tab::Crosshair, "Crosshair"),
                    (Tab::Zoom, "Zoom"),
                    (Tab::Games, "Games"),
                    (Tab::App, "App"),
                ] {
                    if tab != Tab::App || HAS_APP_TAB {
                        let text = RichText::new(name).size(15.0);
                        ui.selectable_value(&mut self.tab, tab, text);
                    }
                }
            });
            ui.separator();
            let mut result = Ok(());
            match self.tab {
                Tab::Crosshair => {
                    section(ui, "Shape", true, |ui| {
                        row(
                            ui,
                            "Length",
                            egui::Slider::new(&mut c.length, 0..=100).suffix(" px"),
                        );
                        row(
                            ui,
                            "Thickness",
                            egui::Slider::new(&mut c.thickness, 1..=20).suffix(" px"),
                        );
                        row(
                            ui,
                            "Gap",
                            egui::Slider::new(&mut c.gap, 0..=50).suffix(" px"),
                        );
                        ui.label("Center dot");
                        ui.checkbox(&mut c.dot, "");
                        ui.end_row();
                        ui.add_enabled(c.dot, egui::Label::new("Dot size"));
                        ui.add_enabled(
                            c.dot,
                            egui::Slider::new(&mut c.dot_size, 1..=20).suffix(" px"),
                        );
                        ui.end_row();
                    });
                    section(ui, "Look", true, |ui| {
                        color_row(ui, "Color", &mut c.color, true);
                        ui.label("Outline");
                        ui.checkbox(&mut c.outline, "");
                        ui.end_row();
                        ui.add_enabled(c.outline, egui::Label::new("Outline width"));
                        ui.add_enabled(
                            c.outline,
                            egui::Slider::new(&mut c.outline_width, 1..=5).suffix(" px"),
                        );
                        ui.end_row();
                        color_row(ui, "Outline color", &mut c.outline_color, c.outline);
                    });
                    section(ui, "Position", true, |ui| {
                        offset_row(ui, "Offset X", &mut c.offset_x);
                        offset_row(ui, "Offset Y", &mut c.offset_y);
                    });
                }
                Tab::Zoom => {
                    section(ui, "Zoom", c.zoom_enabled, |ui| {
                        ui.label("Key");
                        ui.horizontal(|ui| {
                            let text = if self.capturing {
                                "Press a key… (Esc cancels)".into()
                            } else if c.zoom_key == 0 {
                                "Not set — click to set".into()
                            } else {
                                keys::key_name(c.zoom_key)
                            };
                            let set = ui
                                .button(text)
                                .on_hover_text("Click, then press a key or mouse button");
                            if set.clicked() && !self.capturing {
                                let (captured, ctx) = (self.captured.clone(), ui.ctx().clone());
                                match hold::capture(move |key| {
                                    if let Ok(mut c) = captured.lock() {
                                        *c = Some(key);
                                    }
                                    ctx.request_repaint();
                                }) {
                                    Ok(()) => self.capturing = true,
                                    Err(e) => self.error = Some(e),
                                }
                            }
                            if c.zoom_key != 0 && ui.small_button("Clear").clicked() {
                                c.zoom_key = 0;
                            }
                        });
                        ui.end_row();
                        ui.label("Zoom in");
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut c.zoom_toggle, false, "while held");
                            ui.radio_value(&mut c.zoom_toggle, true, "press on / off");
                        });
                        ui.end_row();
                        row(
                            ui,
                            "Area",
                            egui::Slider::new(&mut c.zoom_size, 50..=400).suffix(" px"),
                        );
                        row(
                            ui,
                            "Magnify",
                            egui::Slider::new(&mut c.zoom_factor, 1.5..=8.0)
                                .step_by(0.5)
                                .fixed_decimals(1)
                                .suffix("×"),
                        );
                        ui.label("");
                        ui.weak(format!(
                            "Circle on screen: {} px",
                            (c.zoom_size as f32 * c.zoom_factor) as u32
                        ));
                        ui.end_row();
                    });
                    if c.zoom_enabled {
                        let waits = self.settings.waits_for_game(c);
                        let (color, text) =
                            zoom_status(c, self.access.as_ref().map(|a| &a.2), waits);
                        ui.colored_label(color, text);
                    } else {
                        ui.weak("Zoom is off: use the switch above.");
                    }
                }
                Tab::Games => result = self.settings.games_tab(ui, c),
                Tab::App => result = self.settings.app_tab(ui),
            }
            self.zoom_highlighted = self.tab == Tab::Zoom;

            // Pinned to the bottom, so the buttons stay put when tabs change.
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .button("Reset to defaults")
                        .on_hover_text("Cancel undoes this")
                        .clicked()
                    {
                        *c = Config {
                            enabled: c.enabled,
                            zoom_enabled: c.zoom_enabled,
                            ..Config::default()
                        };
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Settings apply live, so Done just closes; Cancel restores the old ones.
                        if ui.button("  Done  ").clicked() {
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if ui
                            .button("Cancel")
                            .on_hover_text("Restore the settings from when this window opened")
                            .clicked()
                        {
                            *c = self.original;
                            result = self.settings.cancel();
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                });
                if let Some(e) = &self.error {
                    ui.colored_label(BAD, e);
                } else if let Some(reason) = self.settings.hidden_reason(c) {
                    ui.colored_label(WARN, reason);
                }
            });
            if let Err(e) = result {
                self.error = Some(e);
            }
        });
        if self.cfg != before {
            if let Err(e) = self.cfg.save() {
                self.error = Some(format!("failed to save config: {e}"));
            }
            let on = |c: &Config| c.enabled || c.zoom_enabled;
            if on(&self.cfg) && !on(&before) {
                self.error = overlay::spawn().err();
            }
        }
    }

    // Closing with everything off quits entirely instead of staying in the tray.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if !self.cfg.enabled
            && !self.cfg.zoom_enabled
            && overlay::is_running()
            && let Err(e) = overlay::request_quit()
        {
            eprintln!("crosshair: failed to stop overlay: {e}");
        }
    }
}

/// What the zoom key will actually do right now, in plain words.
fn zoom_status(c: &Config, access: Option<&Access>, waits_for_game: bool) -> (Color32, String) {
    let key = keys::key_name(c.zoom_key);
    let verb = if c.zoom_toggle { "press" } else { "hold" };
    match access {
        _ if c.zoom_key == 0 => (WARN, "No zoom key set".into()),
        Some(Access::Denied) => (
            BAD,
            format!("Can't read the device with {key}: no permission"),
        ),
        Some(Access::Missing) => (WARN, format!("No connected device has {key}")),
        _ if waits_for_game => (WARN, format!("In a game, {verb} {key} to zoom")),
        _ => (OK, format!("Ready: {verb} {key} to zoom")),
    }
}

/// Bold heading and a two-column grid.
fn section(ui: &mut egui::Ui, title: &str, enabled: bool, body: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).strong().size(15.0));
    ui.add_enabled_ui(enabled, |ui| {
        egui::Grid::new(title)
            .num_columns(2)
            .spacing([12.0, 6.0])
            .min_col_width(96.0)
            .show(ui, body);
    });
}

fn row(ui: &mut egui::Ui, label: &str, slider: egui::Slider) {
    ui.label(label);
    ui.add(slider);
    ui.end_row();
}

/// Slider for the coarse move plus ± buttons for single pixels.
fn offset_row(ui: &mut egui::Ui, label: &str, v: &mut i32) {
    ui.label(label);
    ui.horizontal(|ui| {
        ui.spacing_mut().slider_width = 96.0;
        if ui.small_button("−").clicked() {
            *v -= 1;
        }
        ui.add(egui::Slider::new(v, -200..=200).suffix(" px"));
        if ui.small_button("+").clicked() {
            *v += 1;
        }
        *v = (*v).clamp(-200, 200);
    });
    ui.end_row();
}

fn color_row(ui: &mut egui::Ui, label: &str, color: &mut [u8; 4], enabled: bool) {
    ui.add_enabled(enabled, egui::Label::new(label));
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal(|ui| {
            ui.color_edit_button_srgba_unmultiplied(color)
                .on_hover_text("Click to pick a color");
            let [r, g, b, a] = *color;
            ui.monospace(format!("#{r:02x}{g:02x}{b:02x}{a:02x}"));
        });
    });
    ui.end_row();
}

fn toggle(ui: &mut egui::Ui, on: &mut bool, label: &str) {
    let size = egui::vec2(44.0, 24.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool(resp.id, *on);
    let visuals = ui.style().interact_selectable(&resp, *on);
    let r = rect.height() / 2.0;
    ui.painter().rect_filled(rect, r, visuals.bg_fill);
    let x = egui::lerp(rect.left() + r..=rect.right() - r, t);
    ui.painter().circle_filled(
        egui::pos2(x, rect.center().y),
        r - 3.0,
        visuals.fg_stroke.color,
    );
    let state = if *on { "on" } else { "off" };
    ui.label(
        RichText::new(format!("{label}: {state}"))
            .strong()
            .size(15.0),
    );
}

/// Same rectangles as the overlay, at their real size on screen.
fn preview(ui: &mut egui::Ui, c: &Config, background: &mut Background, zoom_highlighted: bool) {
    let size = egui::vec2(ui.available_width(), PREVIEW_H);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    match background {
        Background::Dark => {
            painter.rect_filled(rect, 6.0, Color32::from_gray(40));
        }
        Background::Light => {
            painter.rect_filled(rect, 6.0, Color32::from_rgb(205, 220, 235));
        }
        Background::Busy => {
            // Deterministic patchwork of greens, browns and sky, like a game scene.
            const TILE: f32 = 10.0;
            let palette = [
                (70, 110, 60),
                (140, 120, 90),
                (200, 210, 225),
                (40, 60, 40),
                (230, 230, 220),
                (100, 90, 70),
            ];
            for ty in 0..(rect.height() / TILE).ceil() as u32 {
                for tx in 0..(rect.width() / TILE).ceil() as u32 {
                    let (r, g, b) = palette[((tx * 7 + ty * 13 + tx * ty) % 6) as usize];
                    let min = rect.min + egui::vec2(tx as f32 * TILE, ty as f32 * TILE);
                    painter.rect_filled(
                        egui::Rect::from_min_size(min, egui::vec2(TILE, TILE)),
                        0.0,
                        Color32::from_rgb(r, g, b),
                    );
                }
            }
        }
    }
    let center = rect.center();
    // Points per overlay pixel: logical pixels on Wayland, physical ones on Windows.
    let k = if cfg!(windows) {
        1.0 / ui.ctx().pixels_per_point()
    } else {
        1.0
    };
    let to_rect = |(x0, y0, x1, y1): (i32, i32, i32, i32), grow: f32| {
        egui::Rect::from_min_max(
            center + egui::vec2(x0 as f32, y0 as f32) * k,
            center + egui::vec2(x1 as f32, y1 as f32) * k,
        )
        .expand(grow * k)
    };
    // Zoom area: faint whenever zoom is on, highlighted on its tab.
    if c.zoom_enabled {
        let at = center + egui::vec2(c.offset_x as f32, c.offset_y as f32) * k;
        let color = if zoom_highlighted {
            WARN
        } else {
            WARN.gamma_multiply(0.35)
        };
        let radius = c.zoom_size as f32 / 2.0 * k;
        painter.circle_stroke(at, radius, egui::Stroke::new(1.5, color));
        painter.text(
            at + egui::vec2(0.0, radius - 4.0),
            egui::Align2::CENTER_BOTTOM,
            "zoom area",
            egui::FontId::proportional(12.0),
            color,
        );
    }
    // A hidden crosshair is drawn faint so the preview never looks like "on".
    let fade = |col: Color32| {
        if c.enabled {
            col
        } else {
            col.gamma_multiply(0.3)
        }
    };
    let rects = c.rects(c.offset_x, c.offset_y, 1);
    if c.outline {
        let [r, g, b, a] = c.outline_color;
        let col = fade(Color32::from_rgba_unmultiplied(r, g, b, a));
        for &q in &rects {
            painter.rect_filled(to_rect(q, c.outline_width as f32), 0.0, col);
        }
    }
    let [r, g, b, a] = c.color;
    let color = fade(Color32::from_rgba_unmultiplied(r, g, b, a));
    for &q in &rects {
        painter.rect_filled(to_rect(q, 0.0), 0.0, color);
    }
    let label = |pos: egui::Pos2, align: egui::Align2, text: &str, color: Color32| {
        let galley = painter.layout_no_wrap(text.into(), egui::FontId::proportional(13.0), color);
        let r = align.anchor_size(pos, galley.size()).expand(3.0);
        painter.rect_filled(r, 3.0, Color32::from_black_alpha(170));
        painter.galley(r.min + egui::vec2(3.0, 3.0), galley, color);
    };
    if !c.enabled {
        label(
            rect.center_top() + egui::vec2(0.0, 8.0),
            egui::Align2::CENTER_TOP,
            "Crosshair is off: hidden in game",
            Color32::WHITE,
        );
    }
    label(
        rect.left_bottom() + egui::vec2(8.0, -8.0),
        egui::Align2::LEFT_BOTTOM,
        "1:1",
        Color32::LIGHT_GRAY,
    );
    // Background switcher, to check readability on light and busy scenes.
    let mut x = rect.right() - 8.0;
    for (bg, name) in [
        (Background::Busy, "Busy"),
        (Background::Light, "Light"),
        (Background::Dark, "Dark"),
    ] {
        let galley = painter.layout_no_wrap(
            name.into(),
            egui::FontId::proportional(12.0),
            Color32::WHITE,
        );
        let r = egui::Rect::from_min_max(
            egui::pos2(x - galley.size().x - 10.0, rect.bottom() - 26.0),
            egui::pos2(x, rect.bottom() - 6.0),
        );
        let resp = ui.interact(r, ui.make_persistent_id(name), egui::Sense::click());
        if resp.clicked() {
            *background = bg;
        }
        let fill = if *background == bg {
            Color32::from_rgb(60, 110, 170)
        } else if resp.hovered() {
            Color32::from_gray(90)
        } else {
            Color32::from_black_alpha(170)
        };
        painter.rect_filled(r, 4.0, fill);
        painter.galley(r.center() - galley.size() / 2.0, galley, Color32::WHITE);
        x = r.left() - 4.0;
    }
}
