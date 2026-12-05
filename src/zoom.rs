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
    pub fn start(generation: u32, size: Arc<AtomicU32>, tx: Sender<Event>) -> Self {
        let (stop, stop_rx) = pw::channel::channel();
        thread::spawn(move || {
            let error = run(generation, &size, &tx, stop_rx)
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

fn focused_window_id() -> Result<u64, Box<dyn Error>> {
    let path = std::env::var_os("NIRI_SOCKET").ok_or("NIRI_SOCKET is not set (zoom needs niri)")?;
    let mut sock = UnixStream::connect(path)?;
    sock.write_all(b"\"FocusedWindow\"\n")?;
    sock.shutdown(Shutdown::Write)?;
    let mut reply = String::new();
    sock.read_to_string(&mut reply)?;
    let rest = reply.split_once("\"id\":").ok_or("no focused window")?.1;
    let id: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Ok(id.parse()?)
}

fn run(
    generation: u32,
    size: &Arc<AtomicU32>,
    tx: &Sender<Event>,
    stop: pw::channel::Receiver<()>,
) -> Result<(), Box<dyn Error>> {
    let window = focused_window_id()?;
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
        ("window-id", Value::U64(window)),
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

    let result = stream_frames(node, generation, size, tx, stop);
    let _ = session.call::<_, _, ()>("Stop", &());
    result
}

fn stream_frames(
    node: u32,
    generation: u32,
    size: &Arc<AtomicU32>,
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
            let crop = Crop {
                offset: d.chunk().offset() as usize,
                stride: d.chunk().stride() as usize,
                width: format.size().width as usize,
                height: format.size().height as usize,
                n: size.load(Ordering::Relaxed) as usize,
                swap: matches!(format.format(), VideoFormat::RGBx | VideoFormat::RGBA),
            };
            let raw = *d.as_raw();
            let frame = if d.type_() == DataType::DmaBuf {
                read_dmabuf(raw.fd as i32, |src| crop.apply(src)).flatten()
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

/// Where the centered square lives inside a frame.
struct Crop {
    offset: usize,
    stride: usize,
    width: usize,
    height: usize,
    n: usize,
    /// Source is RGB order instead of BGR.
    swap: bool,
}

impl Crop {
    /// Returns the side length and B, G, R, A pixels of the center square.
    fn apply(&self, src: &[u8]) -> Option<(usize, Vec<u8>)> {
        let n = self.n.min(self.width).min(self.height);
        if n == 0 {
            return None;
        }
        let (x0, y0) = ((self.width - n) / 2, (self.height - n) / 2);
        if self.offset + (y0 + n - 1) * self.stride + (x0 + n) * 4 > src.len() {
            return None;
        }
        let mut data = Vec::with_capacity(n * n * 4);
        for y in 0..n {
            let start = self.offset + (y0 + y) * self.stride + x0 * 4;
            for px in src[start..start + n * 4].as_chunks::<4>().0 {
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

/// _IOW('b', 0, struct dma_buf_sync { u64 flags })
const DMA_BUF_IOCTL_SYNC: u64 = 0x4008_6200;
const DMA_BUF_SYNC_READ: u64 = 1;
const DMA_BUF_SYNC_START: u64 = 0;
const DMA_BUF_SYNC_END: u64 = 4;

/// Maps a LINEAR DMA-BUF read-only for the duration of `f`.
fn read_dmabuf<R>(fd: i32, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
    // SAFETY: PipeWire keeps the fd open while the buffer is dequeued; the mapping is
    // read-only, sized by the kernel (niri reports maxsize=1 for DMA-BUFs), and
    // unmapped before returning.
    unsafe {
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
        let sync = |flags: u64| libc::ioctl(fd, DMA_BUF_IOCTL_SYNC as _, &flags);
        sync(DMA_BUF_SYNC_START | DMA_BUF_SYNC_READ);
        let result = f(std::slice::from_raw_parts(ptr as *const u8, len));
        sync(DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ);
        libc::munmap(ptr, len);
        Some(result)
    }
}
