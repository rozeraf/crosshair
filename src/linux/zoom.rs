//! Center zoom: captures the focused window (not the whole output, so our own overlay
//! never ends up in the picture) through niri's Mutter-compatible ScreenCast D-Bus API
//! and PipeWire, and hands center crops to the overlay.

use std::{
    collections::HashMap,
    error::Error,
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    thread,
};

use pipewire as pw;
use pw::spa::{
    self,
    buffer::DataType,
    param::video::{VideoFormat, VideoInfoRaw},
    pod::Pod,
};
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::{OwnedObjectPath, Value},
};

const DEST: &str = "org.gnome.Mutter.ScreenCast";

pub enum Event {
    /// Square center crop, `size` x `size`, ARGB8888 little-endian (B, G, R, A).
    Frame {
        generation: u32,
        size: u32,
        data: Vec<u8>,
    },
    Stopped {
        generation: u32,
        error: Option<String>,
    },
}

/// A running capture; dropping it stops the stream.
pub struct Capture {
    stop: pw::channel::Sender<()>,
}

impl Capture {
    /// `offset`: crosshair position relative to the output center, in logical pixels.
    pub fn start(
        generation: u32,
        size: Arc<AtomicU32>,
        offset: (i32, i32),
        tx: Sender<Event>,
    ) -> Self {
        let (stop, stop_rx) = pw::channel::channel();
        thread::spawn(move || {
            let error = run(generation, &size, offset, &tx, stop_rx)
                .err()
                .map(|e| e.to_string());
            let _ = tx.send(Event::Stopped { generation, error });
        });
        Self { stop }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

/// Sends a request without arguments to niri and returns its JSON reply.
pub fn niri(request: &str) -> Result<String, Box<dyn Error>> {
    let path = std::env::var_os("NIRI_SOCKET").ok_or("NIRI_SOCKET is not set (zoom needs niri)")?;
    let mut sock = UnixStream::connect(path)?;
    sock.write_all(format!("\"{request}\"\n").as_bytes())?;
    sock.shutdown(Shutdown::Write)?;
    let mut reply = String::new();
    sock.read_to_string(&mut reply)?;
    Ok(reply)
}

/// Number or array of numbers after `"key":`. Keys can't be faked by window titles:
/// quotes inside JSON strings are escaped, so `key":` never matches there.
fn numbers(json: &str, key: &str) -> Option<Vec<f64>> {
    let rest = json.split_once(&format!("\"{key}\":"))?.1;
    let list = match rest.strip_prefix('[') {
        Some(r) => r.split_once(']')?.0,
        None => rest.split([',', '}']).next()?,
    };
    list.split(',').map(|v| v.trim().parse().ok()).collect()
}

/// Where the crosshair is relative to the focused window.
struct Target {
    window: u64,
    /// Window size in logical pixels.
    size: (f64, f64),
    /// Crosshair position relative to the window center, in logical pixels.
    delta: (f64, f64),
}

fn target(offset: (i32, i32)) -> Result<Target, Box<dyn Error>> {
    let win = niri("FocusedWindow")?;
    let window = *numbers(&win, "id")
        .ok_or("no focused window")?
        .first()
        .ok_or("bad id")?;
    let size = match numbers(&win, "window_size").as_deref() {
        Some(&[w, h]) => (w, h),
        _ => return Err("no window size".into()),
    };
    let (ox, oy) = (f64::from(offset.0), f64::from(offset.1));
    // niri reports positions only for floating windows; tiled and fullscreen ones are
    // assumed to be centered on the output (true for fullscreen games).
    let output = niri("FocusedOutput")?;
    let logical = output.split_once("\"logical\":").map(|(_, l)| l);
    let delta = match (
        numbers(&win, "tile_pos_in_workspace_view").as_deref(),
        numbers(&win, "window_offset_in_tile").as_deref(),
        logical.and_then(|l| numbers(l, "width")).as_deref(),
        logical.and_then(|l| numbers(l, "height")).as_deref(),
    ) {
        (Some(&[tx, ty]), Some(&[wx, wy]), Some(&[ow]), Some(&[oh])) => (
            ow / 2.0 + ox - (tx + wx + size.0 / 2.0),
            oh / 2.0 + oy - (ty + wy + size.1 / 2.0),
        ),
        _ => (ox, oy),
    };
    Ok(Target {
        window: window as u64,
        size,
        delta,
    })
}

fn run(
    generation: u32,
    size: &Arc<AtomicU32>,
    offset: (i32, i32),
    tx: &Sender<Event>,
    stop: pw::channel::Receiver<()>,
) -> Result<(), Box<dyn Error>> {
    let target = target(offset)?;
    let conn = Connection::session()?;
    let screencast = Proxy::new(&conn, DEST, "/org/gnome/Mutter/ScreenCast", DEST)?;
    let session_path: OwnedObjectPath =
        screencast.call("CreateSession", &(HashMap::<&str, Value>::new(),))?;
    let session = Proxy::new(
        &conn,
        DEST,
        session_path,
        "org.gnome.Mutter.ScreenCast.Session",
    )?;
    let props = HashMap::from([
        ("window-id", Value::U64(target.window)),
        // 0 = hidden: the game's own cursor/crosshair is inside the window anyway.
        ("cursor-mode", Value::U32(0)),
    ]);
    let stream_path: OwnedObjectPath = session.call("RecordWindow", &(props,))?;
    let stream = Proxy::new(
        &conn,
        DEST,
        stream_path,
        "org.gnome.Mutter.ScreenCast.Stream",
    )?;
    let mut added = stream.receive_signal("PipeWireStreamAdded")?;
    session.call::<_, _, ()>("Start", &())?;
    let node: u32 = added
        .next()
        .ok_or("screencast stream ended")?
        .body()
        .deserialize()?;

    let result = stream_frames(node, generation, size, &target, tx, stop);
    let _ = session.call::<_, _, ()>("Stop", &());
    result
}

fn stream_frames(
    node: u32,
    generation: u32,
    size: &Arc<AtomicU32>,
    target: &Target,
    tx: &Sender<Event>,
    stop: pw::channel::Receiver<()>,
) -> Result<(), Box<dyn Error>> {
    pw::init();
    let mainloop =
        pw::main_loop::MainLoopRc::new(None).map_err(|e| format!("pipewire main loop: {e}"))?;
    let context = pw::context::ContextRc::new(&mainloop, None)
        .map_err(|e| format!("pipewire context: {e}"))?;
    let core = context
        .connect_rc(None)
        .map_err(|e| format!("pipewire connect: {e}"))?;
    let _stop = stop.attach(mainloop.loop_(), {
        let mainloop = mainloop.clone();
        move |_| mainloop.quit()
    });

    let stream = pw::stream::StreamBox::new(
        &core,
        "crosshair-zoom",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )?;

    let size = size.clone();
    let tx = tx.clone();
    let (window_w, delta) = (target.size.0, target.delta);
    let mut maps = Maps::default();
    let _listener = stream
        .add_local_listener_with_user_data(VideoInfoRaw::default())
        .state_changed({
            let mainloop = mainloop.clone();
            move |_, _, _, new| {
                if matches!(
                    new,
                    pw::stream::StreamState::Error(_) | pw::stream::StreamState::Unconnected
                ) {
                    mainloop.quit();
                }
            }
        })
        .param_changed(|_, format, id, param| {
            if let Some(param) = param
                && id == spa::param::ParamType::Format.as_raw()
            {
                let _ = format.parse(param);
            }
        })
        .process(move |stream, format| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(d) = buffer.datas_mut().first_mut() else {
                return;
            };
            if d.chunk().size() == 0 {
                return;
            }
            let (width, height) = (format.size().width, format.size().height);
            // Logical to buffer pixels (the window may be scaled).
            let scale = f64::from(width) / window_w.max(1.0);
            let crop = Crop {
                offset: d.chunk().offset() as usize,
                stride: d.chunk().stride() as usize,
                width: width as usize,
                height: height as usize,
                center: (
                    (f64::from(width) / 2.0 + delta.0 * scale).max(0.0) as usize,
                    (f64::from(height) / 2.0 + delta.1 * scale).max(0.0) as usize,
                ),
                n: size.load(Ordering::Relaxed) as usize,
                swap: matches!(format.format(), VideoFormat::RGBx | VideoFormat::RGBA),
            };
            let raw = *d.as_raw();
            let frame = if d.type_() == DataType::DmaBuf {
                maps.read(raw.fd as i32, |src| crop.apply(src)).flatten()
            } else {
                d.data().and_then(|src| crop.apply(src))
            };
            if let Some((n, data)) = frame {
                let _ = tx.send(Event::Frame {
                    generation,
                    size: n as u32,
                    data,
                });
            }
        })
        .register()?;

    let mut obj = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamFormat,
        spa::param::ParamType::EnumFormat,
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaType,
            Id,
            spa::param::format::MediaType::Video
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaSubtype,
            Id,
            spa::param::format::MediaSubtype::Raw
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            spa::utils::Rectangle {
                width: 1920,
                height: 1080
            },
            spa::utils::Rectangle {
                width: 1,
                height: 1
            },
            spa::utils::Rectangle {
                width: 16384,
                height: 16384
            }
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            spa::utils::Fraction { num: 60, denom: 1 },
            spa::utils::Fraction { num: 0, denom: 1 },
            spa::utils::Fraction {
                num: 1000,
                denom: 1
            }
        ),
    );
    // niri only offers DMA-BUFs; LINEAR is the modifier we can read back with a plain mmap.
    obj.properties.push(spa::pod::Property {
        key: spa::param::format::FormatProperties::VideoModifier.as_raw(),
        flags: spa::pod::PropertyFlags::MANDATORY,
        value: spa::pod::Value::Choice(spa::pod::ChoiceValue::Long(spa::utils::Choice(
            spa::utils::ChoiceFlags::empty(),
            spa::utils::ChoiceEnum::Enum {
                default: 0,
                alternatives: vec![0],
            },
        ))),
    });
    let bytes = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(obj),
    )?
    .0
    .into_inner();
    let mut params = [Pod::from_bytes(&bytes).ok_or("bad format pod")?];
    stream.connect(
        spa::utils::Direction::Input,
        Some(node),
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;

    mainloop.run();
    Ok(())
}

/// Where the square under the crosshair lives inside a frame.
struct Crop {
    offset: usize,
    stride: usize,
    width: usize,
    height: usize,
    /// Crosshair position in frame pixels.
    center: (usize, usize),
    n: usize,
    /// Source is RGB order instead of BGR.
    swap: bool,
}

impl Crop {
    /// Returns the side length and B, G, R, A pixels of the square around `center`,
    /// pushed inside the frame near its edges.
    fn apply(&self, src: &[u8]) -> Option<(usize, Vec<u8>)> {
        let n = self.n.min(self.width).min(self.height);
        if n == 0 {
            return None;
        }
        let x0 = self.center.0.saturating_sub(n / 2).min(self.width - n);
        let y0 = self.center.1.saturating_sub(n / 2).min(self.height - n);
        if self.offset + (y0 + n - 1) * self.stride + (x0 + n) * 4 > src.len() {
            return None;
        }
        let mut data = Vec::with_capacity(n * n * 4);
        // DMA-BUF mappings are uncached: byte-sized reads each cross the bus (~36 ms for
        // 150x150), so copy whole rows with memcpy first and convert from cached memory.
        let mut row = vec![0; n * 4];
        for y in 0..n {
            let start = self.offset + (y0 + y) * self.stride + x0 * 4;
            copy_uncached(&src[start..start + n * 4], &mut row);
            for px in row.as_chunks::<4>().0 {
                let (r, b) = if self.swap {
                    (px[0], px[2])
                } else {
                    (px[2], px[0])
                };
                data.extend_from_slice(&[b, px[1], r, 255]);
            }
        }
        Some((n, data))
    }
}

/// memcpy, but with SSE4.1 streaming loads where available: they pull whole cache lines
/// from write-combined memory instead of one bus read per load.
fn copy_uncached(src: &[u8], dst: &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("sse4.1") {
        // SAFETY: the CPU feature was checked just above.
        unsafe { stream_copy(src, dst) };
        return;
    }
    dst.copy_from_slice(src);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.1")]
fn stream_copy(src: &[u8], dst: &mut [u8]) {
    use std::arch::x86_64::{__m128i, _mm_storeu_si128, _mm_stream_load_si128};
    let len = src.len().min(dst.len());
    // Unaligned head and tail go through plain copies, the middle in aligned 16-byte loads.
    let head = src.as_ptr().align_offset(16).min(len);
    dst[..head].copy_from_slice(&src[..head]);
    let mut i = head;
    while i + 16 <= len {
        // SAFETY: i..i + 16 is in bounds of both slices and src + i is 16-byte aligned.
        unsafe {
            let v = _mm_stream_load_si128(src.as_ptr().add(i).cast::<__m128i>());
            _mm_storeu_si128(dst.as_mut_ptr().add(i).cast::<__m128i>(), v);
        }
        i += 16;
    }
    dst[i..len].copy_from_slice(&src[i..len]);
}

/// _IOW('b', 0, struct dma_buf_sync { u64 flags })
const DMA_BUF_IOCTL_SYNC: u64 = 0x4008_6200;
const DMA_BUF_SYNC_READ: u64 = 1;
const DMA_BUF_SYNC_START: u64 = 0;
const DMA_BUF_SYNC_END: u64 = 4;

/// Read-only mappings of the stream's LINEAR DMA-BUFs, by inode. PipeWire cycles through
/// a few buffers; keeping them mapped saves re-faulting every page on every frame.
#[derive(Default)]
struct Maps(HashMap<u64, (usize, usize)>);

impl Maps {
    fn read<R>(&mut self, fd: i32, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
        // SAFETY: PipeWire keeps the fd open while the buffer is dequeued. Mappings are
        // read-only, sized by the kernel (niri reports maxsize=1 for DMA-BUFs), keep the
        // buffer alive on their own, and are unmapped only in Drop.
        unsafe {
            let mut st: libc::stat = std::mem::zeroed();
            if libc::fstat(fd, &mut st) != 0 {
                return None;
            }
            let (ptr, len) = match self.0.get(&st.st_ino) {
                Some(&m) => m,
                None => {
                    let len = usize::try_from(libc::lseek(fd, 0, libc::SEEK_END)).ok()?;
                    if len == 0 {
                        return None;
                    }
                    let ptr = libc::mmap(
                        std::ptr::null_mut(),
                        len,
                        libc::PROT_READ,
                        libc::MAP_SHARED,
                        fd,
                        0,
                    );
                    if ptr == libc::MAP_FAILED {
                        return None;
                    }
                    self.0.insert(st.st_ino, (ptr as usize, len));
                    (ptr as usize, len)
                }
            };
            let sync = |flags: u64| libc::ioctl(fd, DMA_BUF_IOCTL_SYNC as _, &flags);
            sync(DMA_BUF_SYNC_START | DMA_BUF_SYNC_READ);
            let result = f(std::slice::from_raw_parts(ptr as *const u8, len));
            sync(DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ);
            Some(result)
        }
    }
}

impl Drop for Maps {
    fn drop(&mut self) {
        for &(ptr, len) in self.0.values() {
            // SAFETY: each entry is a live mapping created in `read`.
            unsafe { libc::munmap(ptr as *mut libc::c_void, len) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN: &str = r#"{"Ok":{"FocusedWindow":{"id":42,"title":"a \"window_size\":[1,2]","layout":{"tile_size":[828.0,1000.0],"window_size":[828,1000],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[0.0,0.0]}}}}"#;

    #[test]
    fn numbers_parse_values_lists_and_null() {
        assert_eq!(numbers(WIN, "id"), Some(vec![42.0]));
        assert_eq!(numbers(WIN, "window_size"), Some(vec![828.0, 1000.0]));
        assert_eq!(numbers(WIN, "tile_pos_in_workspace_view"), None);
        assert_eq!(numbers(WIN, "missing"), None);
    }

    fn crop(center: (usize, usize)) -> Crop {
        Crop {
            offset: 0,
            stride: 16,
            width: 4,
            height: 4,
            center,
            n: 2,
            swap: false,
        }
    }

    /// 4x4 frame where pixel (x, y) has blue = x and green = y.
    fn frame() -> Vec<u8> {
        (0..16u8).flat_map(|i| [i % 4, i / 4, 0, 0]).collect()
    }

    #[test]
    fn crop_follows_center_and_stays_inside() {
        let first = |c: Crop| c.apply(&frame()).map(|(n, d)| (n, d[0], d[1]));
        assert_eq!(first(crop((2, 2))), Some((2, 1, 1)));
        assert_eq!(first(crop((3, 1))), Some((2, 2, 0)));
        assert_eq!(first(crop((100, 100))), Some((2, 2, 2)));
    }
}
