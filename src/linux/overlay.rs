use std::{
    error::Error,
    ffi::CString,
    fs::{self, File},
    io::{self, Read},
    os::{fd::FromRawFd, unix::ffi::OsStrExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU16, AtomicU32, Ordering},
    },
    time::SystemTime,
};

use ksni::blocking::TrayMethods;

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{EventLoop, Interest, Mode, PostAction, channel, generic::Generic},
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
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, SlotPool},
    },
};

use crate::{
    config::{self, Config},
    detect,
    games::{self, Games},
    hold,
    paint::{paint_crosshair, paint_zoom},
    tray::Tray,
    zoom::{self, Capture},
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

fn zoom_path() -> PathBuf {
    runtime_dir().join("crosshair.zoom")
}

/// Exists while hold-to-zoom is on (between a game's pre- and post-launch hooks).
fn hold_path() -> PathBuf {
    runtime_dir().join("crosshair.hold")
}

pub fn hook_active() -> bool {
    hold_path().exists()
}

pub fn set_hold(on: bool) -> io::Result<()> {
    match (on, fs::remove_file(hold_path())) {
        (true, _) => fs::write(hold_path(), ""),
        (false, Err(e)) if e.kind() != io::ErrorKind::NotFound => Err(e),
        (false, _) => Ok(()),
    }
}

/// Ask a running overlay to exit; it polls for this file in its main loop.
pub fn request_quit() -> std::io::Result<()> {
    fs::write(quit_path(), "")
}

/// Ask a running overlay to toggle the center zoom (same polling as quit).
pub fn request_zoom_toggle() -> std::io::Result<()> {
    fs::write(zoom_path(), "")
}

/// Starts the overlay in the background unless it runs already. Goes through systemd-run
/// when available so the overlay is not in the caller's process tree: game launchers
/// (Steam's reaper, for one) kill whatever a game left behind when it exits.
pub fn spawn() -> Result<(), String> {
    if is_running() {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut run = Command::new("systemd-run");
    run.args(["--user", "--quiet", "--collect"]);
    for var in [
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "XDG_CONFIG_HOME",
        "DBUS_SESSION_BUS_ADDRESS",
        "NIRI_SOCKET",
    ] {
        if std::env::var_os(var).is_some() {
            // NAME alone copies the value from our environment.
            run.arg(format!("--setenv={var}"));
        }
    }
    let quiet = |c: &mut Command| {
        c.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    };
    quiet(run.arg(&exe).arg("--overlay"));
    if run.status().is_ok_and(|s| s.success()) {
        return Ok(());
    }
    use std::os::unix::process::CommandExt;
    let mut direct = Command::new(exe);
    quiet(direct.arg("--overlay"));
    direct
        // Own process group: the overlay outlives the caller and its terminal.
        .process_group(0)
        .spawn()
        .map(drop)
        .map_err(|e| format!("failed to start overlay: {e}"))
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

/// inotify on the runtime dir (quit/zoom requests) and the config dir (saves), so the
/// loop sleeps until something happens instead of polling.
fn watch_files() -> io::Result<File> {
    // SAFETY: plain syscall; a non-negative result is a new fd we own.
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is valid and owned by nobody else.
    let file = unsafe { File::from_raw_fd(fd) };
    let config_dir = config::path().parent().map(Path::to_path_buf);
    for dir in [Some(runtime_dir()), config_dir].into_iter().flatten() {
        fs::create_dir_all(&dir)?;
        let dir = CString::new(dir.as_os_str().as_bytes())?;
        // SAFETY: fd is a live inotify fd and dir a NUL-terminated path.
        let wd = unsafe {
            libc::inotify_add_watch(
                fd,
                dir.as_ptr(),
                // IN_DELETE: `--game off` removes the hook file.
                libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_DELETE,
            )
        };
        if wd < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(file)
}

/// Of the config and the list of games.
fn mtimes() -> [Option<SystemTime>; 2] {
    [config::path(), games::path()].map(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
}

pub fn run() -> Result<(), Box<dyn Error>> {
    if is_running() {
        return Err("already running".into());
    }
    fs::write(pid_path(), std::process::id().to_string())?;
    let _ = fs::remove_file(quit_path());
    let _ = fs::remove_file(zoom_path());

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
    let (w, h) = surface_size(&cfg, 0);
    layer.set_size(w, h);
    layer.commit();

    let pool = SlotPool::new((w * h * 4) as usize, &shm)?;
    let (zoom_tx, zoom_rx) = channel::channel();
    event_loop
        .handle()
        .insert_source(zoom_rx, |event, _, state: &mut State| {
            if let channel::Event::Msg(event) = event {
                state.on_zoom(event);
            }
        })
        .map_err(|e| e.error)?;
    let (hold_tx, hold_rx) = channel::channel();
    event_loop
        .handle()
        .insert_source(hold_rx, |event, _, state: &mut State| {
            let channel::Event::Msg(pressed) = event else {
                return;
            };
            let zoomed = state.zoom.is_some();
            let allowed = state.cfg.zoom_enabled && state.active();
            if state.cfg.key_switches_zoom(pressed, zoomed, allowed) {
                state.toggle_zoom();
            }
        })
        .map_err(|e| e.error)?;
    let (focus_tx, focus_rx) = channel::channel();
    event_loop
        .handle()
        .insert_source(focus_rx, |event, _, state: &mut State| {
            if let channel::Event::Msg(()) = event {
                state.focus_changed = true;
            }
        })
        .map_err(|e| e.error)?;
    detect::watch(focus_tx);
    let zoom_key = Arc::new(AtomicU16::new(cfg.zoom_key));
    hold::watch(hold_tx, zoom_key.clone());
    event_loop
        .handle()
        .insert_source(
            Generic::new(watch_files()?, Interest::READ, Mode::Level),
            |_, file, _| {
                // Only the wakeup matters; the loop below re-checks the files.
                let mut buf = [0u8; 4096];
                while (&**file).read(&mut buf).is_ok_and(|n| n > 0) {}
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| e.error)?;
    let mut state = State {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        shm,
        pool,
        buffers: Vec::new(),
        layer,
        cfg,
        size: (w, h),
        scale: 1,
        configured: false,
        pending_resize: false,
        exit: false,
        zoom: None,
        zoom_generation: 0,
        hook: hook_active(),
        game: false,
        games: Games::load(),
        focus_changed: true,
        zoom_size: Arc::new(AtomicU32::new(cfg.zoom_size)),
        zoom_tx,
    };

    let tray = Tray::default()
        .spawn()
        .map_err(|e| eprintln!("crosshair overlay: tray unavailable: {e}"))
        .ok();

    let mut last = mtimes();
    while !state.exit {
        event_loop.dispatch(None, &mut state)?;
        if fs::remove_file(quit_path()).is_ok() {
            break;
        }
        let allowed = state.cfg.zoom_enabled && state.active();
        if fs::remove_file(zoom_path()).is_ok() && (allowed || state.zoom.is_some()) {
            state.toggle_zoom();
        }
        let now = mtimes();
        if now != last {
            last = now;
            state.games = Games::load();
            state.focus_changed = true;
            let cfg = Config::load();
            if cfg != state.cfg {
                if let Some(tray) = &tray {
                    // Refresh the checkmarks.
                    tray.update(|_| {});
                }
                state.cfg = cfg;
                if !(cfg.zoom_enabled && state.active()) && state.zoom.is_some() {
                    state.toggle_zoom();
                }
                state.zoom_size.store(cfg.zoom_size, Ordering::Relaxed);
                zoom_key.store(cfg.zoom_key, Ordering::Relaxed);
                state.apply();
            }
        }
        let hook = hook_active();
        let game = if std::mem::take(&mut state.focus_changed) {
            state.cfg.games_only && detect::focused(&state.games)
        } else {
            state.game
        };
        if (hook, game) != (state.hook, state.game) {
            (state.hook, state.game) = (hook, game);
            if !state.active() && state.zoom.is_some() {
                state.toggle_zoom();
            } else {
                state.apply();
            }
        }
    }
    let _ = fs::remove_file(pid_path());
    Ok(())
}

/// Logical surface size: big enough for the crosshair, or the zoom circle of diameter
/// `zoom` around it, plus its offset from the center.
fn surface_size(c: &Config, zoom: u32) -> (u32, u32) {
    let ext = (c.gap + c.length).max(c.dot_size).max(c.thickness) + c.outline_width + 1;
    let ext = ext.max(zoom.div_ceil(2) + 1);
    (
        2 * (ext + c.offset_x.unsigned_abs()),
        2 * (ext + c.offset_y.unsigned_abs()),
    )
}

struct Zoom {
    _capture: Capture,
    /// Latest center crop: side length and B, G, R, A pixels.
    frame: Option<(u32, Vec<u8>)>,
}

struct State {
    registry: RegistryState,
    outputs: OutputState,
    shm: Shm,
    pool: SlotPool,
    /// Buffers of the current size, reused once the compositor releases them.
    buffers: Vec<Buffer>,
    layer: LayerSurface,
    cfg: Config,
    size: (u32, u32),
    scale: i32,
    configured: bool,
    /// Waiting for the configure that answers a set_size.
    pending_resize: bool,
    exit: bool,
    zoom: Option<Zoom>,
    zoom_generation: u32,
    /// A game's launch hook is active (`crosshair --game on`).
    hook: bool,
    /// The focused window is a game. Looked up only for "Only in games".
    game: bool,
    games: Games,
    /// `game` may be out of date.
    focus_changed: bool,
    zoom_size: Arc<AtomicU32>,
    zoom_tx: channel::Sender<zoom::Event>,
}

impl State {
    /// False while "Only in games" waits for a game: nothing is shown then.
    fn active(&self) -> bool {
        !self.cfg.games_only || self.hook || self.game
    }

    /// Zoom circle diameter in buffer pixels, once the first frame has arrived.
    fn zoom_diameter(&self) -> Option<i32> {
        let (n, _) = self.zoom.as_ref()?.frame.as_ref()?;
        Some((*n as f32 * self.cfg.zoom_factor) as i32)
    }

    /// Resize the surface if needed, otherwise redraw right away.
    fn apply(&mut self) {
        let s = self.scale.max(1);
        let zoom = self.zoom_diameter().map_or(0, |d| (d + s - 1) / s);
        let size = surface_size(&self.cfg, zoom as u32);
        if size != self.size {
            // Redraw happens in the configure that answers this.
            self.size = size;
            self.pending_resize = true;
            self.layer.set_size(size.0, size.1);
            self.layer.commit();
        } else {
            self.draw();
        }
    }

    fn toggle_zoom(&mut self) {
        if self.zoom.take().is_none() {
            self.zoom_generation += 1;
            self.zoom = Some(Zoom {
                _capture: Capture::start(
                    self.zoom_generation,
                    self.zoom_size.clone(),
                    (self.cfg.offset_x, self.cfg.offset_y),
                    self.zoom_tx.clone(),
                ),
                frame: None,
            });
        }
        self.apply();
    }

    fn on_zoom(&mut self, event: zoom::Event) {
        match event {
            zoom::Event::Frame {
                generation,
                size,
                data,
            } if generation == self.zoom_generation => {
                if let Some(z) = &mut self.zoom {
                    z.frame = Some((size, data));
                    self.apply();
                }
            }
            zoom::Event::Stopped { generation, error } if generation == self.zoom_generation => {
                if let Some(e) = error {
                    eprintln!("crosshair overlay: zoom: {e}");
                }
                if self.zoom.take().is_some() {
                    self.apply();
                }
            }
            _ => {}
        }
    }

    fn draw(&mut self) {
        let active = self.active();
        if !self.configured || self.pending_resize {
            return;
        }
        let s = self.scale.max(1);
        let w = self.size.0 as i32 * s;
        let h = self.size.1 as i32 * s;
        // A new wl_buffer every frame would make the compositor set up a new texture each
        // time instead of updating an existing one.
        self.buffers
            .retain(|b| b.height() == h && b.stride() == w * 4);
        let free = (self.buffers.iter()).position(|b| b.canvas(&mut self.pool).is_some());
        let i = match free {
            Some(i) => i,
            None => match self
                .pool
                .create_buffer(w, h, w * 4, wl_shm::Format::Argb8888)
            {
                Ok((buffer, _)) => {
                    self.buffers.push(buffer);
                    self.buffers.len() - 1
                }
                Err(e) => {
                    eprintln!("crosshair overlay: failed to allocate buffer: {e}");
                    return;
                }
            },
        };
        let buffer = &self.buffers[i];
        let Some(canvas) = buffer.canvas(&mut self.pool) else {
            return;
        };
        canvas.fill(0);
        let c = &self.cfg;
        let cx = (self.size.0 as i32 / 2 + c.offset_x) * s;
        let cy = (self.size.1 as i32 / 2 + c.offset_y) * s;

        if let Some((n, data)) = self.zoom.as_ref().and_then(|z| z.frame.as_ref()) {
            let n = *n as i32;
            let d = (n as f32 * self.cfg.zoom_factor) as i32;
            paint_zoom(canvas, (w, h), (cx, cy), (n, data), d, 2.0 * s as f32);
        }

        if c.enabled && active {
            paint_crosshair(canvas, (w, h), (cx, cy), s, c);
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
        self.pending_resize = false;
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
