use std::{
    error::Error,
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
    time::SystemTime,
};

use ksni::blocking::TrayMethods;

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::EventLoop,
        calloop_wayland_source::WaylandSource,
        client::{
            Connection, QueueHandle,
            globals::registry_queue_init,
            protocol::{wl_output, wl_shm, wl_surface},
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        WaylandSurface,
        wlr_layer::{
            KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};

use crate::{
    config::{self, Config},
    tray::Tray,
};

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

fn pid_path() -> PathBuf {
    runtime_dir().join("crosshair.pid")
}

fn quit_path() -> PathBuf {
    runtime_dir().join("crosshair.quit")
}

/// Ask a running overlay to exit; it polls for this file in its main loop.
pub fn request_quit() -> std::io::Result<()> {
    fs::write(quit_path(), "")
}

pub fn is_running() -> bool {
    fs::read_to_string(pid_path())
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .is_some_and(|pid| {
            fs::read_to_string(format!("/proc/{pid}/cmdline"))
                .is_ok_and(|c| c.contains("--overlay"))
        })
}

fn mtime() -> Option<SystemTime> {
    fs::metadata(config::path()).and_then(|m| m.modified()).ok()
}

pub fn run() -> Result<(), Box<dyn Error>> {
    if is_running() {
        return Err("already running".into());
    }
    fs::write(pid_path(), std::process::id().to_string())?;
    let _ = fs::remove_file(quit_path());

    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init(&conn)?;
    let qh = queue.handle();
    let mut event_loop: EventLoop<State> = EventLoop::try_new()?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| e.error)?;

    let compositor = CompositorState::bind(&globals, &qh)?;
    let layer_shell = LayerShell::bind(&globals, &qh)
        .map_err(|_| "compositor has no wlr-layer-shell (GNOME is not supported)")?;
    let shm = Shm::bind(&globals, &qh)?;

    let surface = compositor.create_surface(&qh);
    // Empty input region: all clicks pass through to whatever is below.
    let region = Region::new(&compositor)?;
    surface.set_input_region(Some(region.wl_region()));

    let layer =
        layer_shell.create_layer_surface(&qh, surface, Layer::Overlay, Some("crosshair"), None);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    // No anchors: the compositor centers the surface on the output.
    layer.set_exclusive_zone(-1);

    let cfg = Config::load();
    let (w, h) = surface_size(&cfg);
    layer.set_size(w, h);
    layer.commit();

    let pool = SlotPool::new((w * h * 4) as usize, &shm)?;
    let mut state = State {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        shm,
        pool,
        layer,
        cfg,
        size: (w, h),
        scale: 1,
        configured: false,
        exit: false,
    };

    let quit = Arc::new(AtomicBool::new(false));
    let tray = Tray::new(quit.clone())
        .spawn()
        .map_err(|e| eprintln!("crosshair overlay: tray unavailable: {e}"))
        .ok();

    let mut last = mtime();
    while !state.exit && !quit.load(Ordering::Relaxed) {
        event_loop.dispatch(Duration::from_millis(200), &mut state)?;
        if fs::remove_file(quit_path()).is_ok() {
            break;
        }
        let now = mtime();
        if now != last {
            last = now;
            let cfg = Config::load();
            if cfg != state.cfg {
                if let Some(tray) = &tray {
                    // Refresh the "Show crosshair" checkmark.
                    tray.update(|_| {});
                }
                state.cfg = cfg;
                let size = surface_size(&cfg);
                if size != state.size {
                    // Redraw happens in the configure that answers this.
                    state.size = size;
                    state.layer.set_size(size.0, size.1);
                    state.layer.commit();
                } else {
                    state.draw();
                }
            }
        }
    }
    let _ = fs::remove_file(pid_path());
    Ok(())
}

/// Logical surface size: big enough for the crosshair plus its offset from the center.
fn surface_size(c: &Config) -> (u32, u32) {
    let ext = (c.gap + c.length).max(c.dot_size).max(c.thickness) + 2;
    (
        2 * (ext + c.offset_x.unsigned_abs()),
        2 * (ext + c.offset_y.unsigned_abs()),
    )
}

struct State {
    registry: RegistryState,
    outputs: OutputState,
    shm: Shm,
    pool: SlotPool,
    layer: LayerSurface,
    cfg: Config,
    size: (u32, u32),
    scale: i32,
    configured: bool,
    exit: bool,
}

impl State {
    fn draw(&mut self) {
        if !self.configured {
            return;
        }
        let s = self.scale.max(1);
        let w = self.size.0 as i32 * s;
        let h = self.size.1 as i32 * s;
        let Ok((buffer, canvas)) = self
            .pool
            .create_buffer(w, h, w * 4, wl_shm::Format::Argb8888)
        else {
            eprintln!("crosshair overlay: failed to allocate buffer");
            return;
        };
        canvas.fill(0);

        let c = &self.cfg;
        if c.enabled {
            let cx = (self.size.0 as i32 / 2 + c.offset_x) * s;
            let cy = (self.size.1 as i32 / 2 + c.offset_y) * s;
            let rects = c.rects(cx, cy, s);

            let [r, gr, b, a] = c.color;
            let pm = |v: u8| (v as u32 * a as u32 / 255) as u8;
            let fill = [pm(b), pm(gr), pm(r), a];
            let black = [0, 0, 0, a];
            let mut put = |(x0, y0, x1, y1): (i32, i32, i32, i32), px: [u8; 4]| {
                for y in y0.max(0)..y1.min(h) {
                    for x in x0.max(0)..x1.min(w) {
                        let i = ((y * w + x) * 4) as usize;
                        canvas[i..i + 4].copy_from_slice(&px);
                    }
                }
            };
            if c.outline {
                for &(x0, y0, x1, y1) in &rects {
                    put((x0 - s, y0 - s, x1 + s, y1 + s), black);
                }
            }
            for &rect in &rects {
                put(rect, fill);
            }
        }

        let surface = self.layer.wl_surface();
        surface.set_buffer_scale(s);
        surface.damage_buffer(0, 0, w, h);
        if buffer.attach_to(surface).is_err() {
            eprintln!("crosshair overlay: failed to attach buffer");
            return;
        }
        self.layer.commit();
    }
}

impl CompositorHandler for State {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        factor: i32,
    ) {
        if factor != self.scale {
            self.scale = factor;
            self.draw();
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for State {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for State {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.exit = true;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        _: LayerSurfaceConfigure,
        _: u32,
    ) {
        self.configured = true;
        self.draw();
    }
}

impl ShmHandler for State {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_registry!(State);
smithay_client_toolkit::delegate_dispatch2!(State);
