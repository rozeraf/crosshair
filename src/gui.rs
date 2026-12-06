use std::{
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};

use eframe::egui;

use crate::{config::Config, hold, overlay};

const SIZE: [f32; 2] = [340.0, 704.0];
const PREVIEW_H: f32 = 150.0;

pub fn run() -> eframe::Result {
    let cfg = Config::load();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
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
            let error = ensure_overlay().err();
            Ok(Box::new(App {
                cfg,
                error,
                captured: Arc::default(),
                capturing: false,
            }))
        }),
    )
}

fn ensure_overlay() -> Result<(), String> {
    if overlay::is_running() {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    use std::os::unix::process::CommandExt;
    Command::new(exe)
        .arg("--overlay")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        // Own process group: the overlay outlives this window and its terminal.
        .process_group(0)
        .spawn()
        .map(drop)
        .map_err(|e| format!("failed to start overlay: {e}"))
}

struct App {
    cfg: Config,
    error: Option<String>,
    /// Filled by the key-capture threads: Some(None) means cancelled.
    captured: Arc<Mutex<Option<Option<u16>>>>,
    capturing: bool,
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
        let c = &mut self.cfg;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.spacing_mut().slider_width = 150.0;
            ui.horizontal(|ui| {
                toggle(ui, &mut c.enabled);
                ui.strong("Show crosshair");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Reset").clicked() {
                        *c = Config {
                            enabled: c.enabled,
                            ..Config::default()
                        };
                    }
                });
            });
            ui.add_space(6.0);
            preview(ui, c);
            ui.add_space(8.0);

            section(ui, "Shape", |ui| {
                row(ui, "Length", egui::Slider::new(&mut c.length, 0..=100));
                row(ui, "Thickness", egui::Slider::new(&mut c.thickness, 1..=20));
                row(ui, "Gap", egui::Slider::new(&mut c.gap, 0..=50));
                ui.checkbox(&mut c.dot, "Center dot");
                ui.add_enabled(c.dot, egui::Slider::new(&mut c.dot_size, 1..=20));
                ui.end_row();
            });
            section(ui, "Look", |ui| {
                ui.label("Color");
                ui.color_edit_button_srgba_unmultiplied(&mut c.color);
                ui.end_row();
                ui.label("Outline");
                ui.checkbox(&mut c.outline, "");
                ui.end_row();
            });
            section(ui, "Position", |ui| {
                row(
                    ui,
                    "Offset X",
                    egui::Slider::new(&mut c.offset_x, -200..=200),
                );
                row(
                    ui,
                    "Offset Y",
                    egui::Slider::new(&mut c.offset_y, -200..=200),
                );
            });
            section(ui, "Zoom", |ui| {
                row(ui, "Area", egui::Slider::new(&mut c.zoom_size, 50..=400));
                row(
                    ui,
                    "Magnify",
                    egui::Slider::new(&mut c.zoom_factor, 1.5..=8.0).step_by(0.5),
                );
                ui.label("Circle");
                ui.label(format!(
                    "{} px on screen",
                    (c.zoom_size as f32 * c.zoom_factor) as u32
                ));
                ui.end_row();
                ui.label("Hold key");
                let text = if self.capturing {
                    "Press a key… (Esc cancels)".into()
                } else {
                    hold::key_name(c.zoom_key)
                };
                if ui.button(text).clicked() && !self.capturing {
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
                ui.end_row();
            });
            ui.label(
                egui::RichText::new(
                    "Hold the key to zoom after `crosshair --hold on`\n(game pre-launch hook; `--hold off` post-launch).\n`crosshair --zoom` toggles it.",
                )
                .small()
                .weak(),
            );

            if let Some(e) = &self.error {
                ui.colored_label(egui::Color32::RED, e);
            }
            // Settings are saved on every change, so Done only closes the window.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("  Done  ").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        });
        if self.cfg != before {
            if let Err(e) = self.cfg.save() {
                self.error = Some(format!("failed to save config: {e}"));
            }
            if self.cfg.enabled && !before.enabled {
                self.error = ensure_overlay().err();
            }
        }
    }

    // Closing with the crosshair off quits entirely instead of staying in the tray.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if !self.cfg.enabled
            && overlay::is_running()
            && let Err(e) = overlay::request_quit()
        {
            eprintln!("crosshair: failed to stop overlay: {e}");
        }
    }
}

fn section(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    ui.label(egui::RichText::new(title).small().weak());
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::Grid::new(title)
            .num_columns(2)
            .spacing([12.0, 6.0])
            .min_col_width(84.0)
            .show(ui, body);
    });
    ui.add_space(4.0);
}

fn row(ui: &mut egui::Ui, label: &str, slider: egui::Slider) {
    ui.label(label);
    ui.add(slider);
    ui.end_row();
}

fn toggle(ui: &mut egui::Ui, on: &mut bool) {
    let size = egui::vec2(36.0, 20.0);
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
}

/// Same rectangles as the overlay, 1 point = 1 logical pixel.
fn preview(ui: &mut egui::Ui, c: &Config) {
    let size = egui::vec2(ui.available_width(), PREVIEW_H);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, egui::Color32::from_gray(40));
    let center = rect.center();
    let to_rect = |(x0, y0, x1, y1): (i32, i32, i32, i32), grow: f32| {
        egui::Rect::from_min_max(
            center + egui::vec2(x0 as f32, y0 as f32),
            center + egui::vec2(x1 as f32, y1 as f32),
        )
        .expand(grow)
    };
    // Faint ring: the area that gets magnified, at the same 1:1 scale.
    painter.circle_stroke(
        center + egui::vec2(c.offset_x as f32, c.offset_y as f32),
        c.zoom_size as f32 / 2.0,
        egui::Stroke::new(1.0, egui::Color32::from_gray(70)),
    );
    let rects = c.rects(c.offset_x, c.offset_y, 1);
    let [r, g, b, a] = c.color;
    if c.outline {
        for &q in &rects {
            painter.rect_filled(to_rect(q, 1.0), 0.0, egui::Color32::from_black_alpha(a));
        }
    }
    let color = egui::Color32::from_rgba_unmultiplied(r, g, b, a);
    for &q in &rects {
        painter.rect_filled(to_rect(q, 0.0), 0.0, color);
    }
    if !c.enabled {
        painter.text(
            rect.left_bottom() + egui::vec2(8.0, -8.0),
            egui::Align2::LEFT_BOTTOM,
            "hidden",
            egui::FontId::proportional(12.0),
            egui::Color32::GRAY,
        );
    }
}
