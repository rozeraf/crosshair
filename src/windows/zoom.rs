//! Center zoom: reads the square under the crosshair from the monitor with DXGI Desktop
//! Duplication, or with GDI where duplication is unavailable (rotated monitors, some
//! hybrid-graphics laptops), and hands it to the overlay.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::Duration,
};

use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dwm::DwmFlush,
            Dxgi::{
                Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT,
                DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1,
                IDXGIOutputDuplication,
            },
            Gdi::*,
        },
    },
    core::{Error, Interface, Result},
};

use crate::overlay::{Target, WM_ZOOM_FRAME, WM_ZOOM_STOPPED};

/// Side length and its B, G, R, A pixels.
type Frame = (u32, Vec<u8>);

/// A running capture; dropping it stops the thread.
pub struct Capture {
    stop: Arc<AtomicBool>,
    /// Newest frame not drawn yet; older ones are overwritten.
    slot: Arc<Mutex<Option<Frame>>>,
}

impl Capture {
    /// `center`: crosshair position on the virtual desktop.
    pub fn start(
        generation: u32,
        size: Arc<AtomicU32>,
        monitor: HMONITOR,
        center: (i32, i32),
        target: Target,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let slot = Arc::new(Mutex::new(None));
        let sink = Sink {
            generation,
            size,
            stop: stop.clone(),
            slot: slot.clone(),
            target,
        };
        let monitor = monitor.0 as isize;
        thread::spawn(move || {
            let monitor = HMONITOR(monitor as _);
            let result = duplicate(monitor, center, &sink).or_else(|e| {
                eprintln!("crosshair overlay: zoom: no desktop duplication ({e}), using GDI");
                gdi(monitor, center, &sink)
            });
            if let Err(e) = result {
                eprintln!("crosshair overlay: zoom: {e}");
            }
            sink.target.post(WM_ZOOM_STOPPED, generation as usize);
        });
        Self { stop, slot }
    }

    pub fn take_frame(&self) -> Option<Frame> {
        self.slot.lock().ok()?.take()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Sink {
    generation: u32,
    size: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    slot: Arc<Mutex<Option<Frame>>>,
    target: Target,
}

impl Sink {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Hands over a frame unless it equals `last`: our own redraws also produce desktop
    /// frames, so without this check a still picture would keep us busy forever.
    fn send(&self, last: &mut Frame, frame: Frame) {
        if frame == *last {
            return;
        }
        last.clone_from(&frame);
        // One message per waiting frame is enough.
        let waiting = (self.slot.lock()).is_ok_and(|mut slot| slot.replace(frame).is_some());
        if !waiting {
            self.target.post(WM_ZOOM_FRAME, self.generation as usize);
        }
    }
}

/// Square of side `n` around `center` inside a `width` x `height` area, pushed inside near
/// the edges: (x, y, side).
fn crop(center: (i32, i32), n: u32, width: u32, height: u32) -> (u32, u32, u32) {
    let n = n.min(width).min(height);
    let at = |c: i32, len: u32| (c - (n / 2) as i32).clamp(0, (len - n) as i32) as u32;
    (at(center.0, width), at(center.1, height), n)
}

fn monitor_origin(monitor: HMONITOR) -> (i32, i32, u32, u32) {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is sized as the API requires.
    let _ = unsafe { GetMonitorInfoW(monitor, &mut info) };
    let r = info.rcMonitor;
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    (r.left, r.top, w as u32, h as u32)
}

/// The adapter and output that drive `monitor`.
fn find_output(monitor: HMONITOR) -> Result<(IDXGIAdapter1, IDXGIOutput1)> {
    // SAFETY: plain COM enumeration.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for a in 0.. {
            let adapter = factory.EnumAdapters1(a)?;
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else {
                    break;
                };
                let desc = output.GetDesc()?;
                if desc.Monitor == monitor {
                    if desc.Rotation.0 > 1 {
                        return Err(Error::new(
                            windows::Win32::Foundation::E_NOTIMPL,
                            "rotated monitor",
                        ));
                    }
                    return Ok((adapter, output.cast()?));
                }
            }
        }
    }
    unreachable!("EnumAdapters1 fails after the last adapter")
}

/// Runs until stopped. Errs only if the capture never started.
fn duplicate(monitor: HMONITOR, center: (i32, i32), sink: &Sink) -> Result<()> {
    let (adapter, output) = find_output(monitor)?;
    let (mut device, mut context) = (None, None);
    // SAFETY: the out-pointers are live locals.
    unsafe {
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    let (Some(device), Some(context)) = (device, context) else {
        return Err(Error::empty());
    };
    // SAFETY: device and output belong to the same adapter.
    let mut duplication = unsafe { output.DuplicateOutput(&device) }?;
    let mut staging: Option<(u32, ID3D11Texture2D)> = None;
    let mut last = Frame::default();
    while !sink.stopped() {
        match next_frame(
            &duplication,
            &device,
            &context,
            &mut staging,
            center,
            monitor,
            sink,
        ) {
            Ok(Some(frame)) => sink.send(&mut last, frame),
            Ok(None) => {}
            // Mode switches, fullscreen changes and UAC prompts end a duplication.
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                loop {
                    if sink.stopped() {
                        return Ok(());
                    }
                    // SAFETY: as above.
                    match unsafe { output.DuplicateOutput(&device) } {
                        Ok(d) => {
                            duplication = d;
                            break;
                        }
                        Err(_) => thread::sleep(Duration::from_millis(50)),
                    }
                }
            }
            Err(e) => {
                eprintln!("crosshair overlay: zoom: {e}");
                return Ok(());
            }
        }
    }
    Ok(())
}

fn next_frame(
    duplication: &IDXGIOutputDuplication,
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    staging: &mut Option<(u32, ID3D11Texture2D)>,
    center: (i32, i32),
    monitor: HMONITOR,
    sink: &Sink,
) -> Result<Option<Frame>> {
    // SAFETY: every acquired frame is released, every mapped texture unmapped, and rows are
    // read within the mapped n x n texture.
    unsafe {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        match duplication.AcquireNextFrame(100, &mut info, &mut resource) {
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
            r => r?,
        }
        // 0: only the mouse pointer moved.
        let copied = if info.LastPresentTime == 0 {
            Ok(None)
        } else {
            resource
                .ok_or_else(Error::empty)
                .and_then(|r| r.cast::<ID3D11Texture2D>())
                .and_then(|desktop| {
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    desktop.GetDesc(&mut desc);
                    let (left, top, ..) = monitor_origin(monitor);
                    let center = (center.0 - left, center.1 - top);
                    let n = sink.size.load(Ordering::Relaxed);
                    let (x, y, n) = crop(center, n, desc.Width, desc.Height);
                    let texture = match staging {
                        Some((side, t)) if *side == n => t.clone(),
                        _ => {
                            let t = staging_texture(device, n)?;
                            *staging = Some((n, t.clone()));
                            t
                        }
                    };
                    let area = D3D11_BOX {
                        left: x,
                        top: y,
                        front: 0,
                        right: x + n,
                        bottom: y + n,
                        back: 1,
                    };
                    context.CopySubresourceRegion(&texture, 0, 0, 0, 0, &desktop, 0, Some(&area));
                    Ok(Some((n, texture)))
                })
        };
        // Released before the slow read-back, so the compositor never waits for us.
        let released = duplication.ReleaseFrame();
        let Some((n, texture)) = copied? else {
            released?;
            return Ok(None);
        };
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&texture, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let row = n as usize * 4;
        let mut data = Vec::with_capacity(row * n as usize);
        for y in 0..n as usize {
            let src = map.pData.cast::<u8>().add(y * map.RowPitch as usize);
            data.extend_from_slice(std::slice::from_raw_parts(src, row));
        }
        context.Unmap(&texture, 0);
        opaque(&mut data);
        released?;
        Ok(Some((n, data)))
    }
}

fn staging_texture(device: &ID3D11Device, n: u32) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: n,
        Height: n,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        ..Default::default()
    };
    let mut texture = None;
    // SAFETY: `desc` is valid and the out-pointer a live local.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }?;
    texture.ok_or_else(Error::empty)
}

/// Captured alpha is meaningless, but the overlay window would blend with it.
fn opaque(data: &mut [u8]) {
    for px in data.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
}

/// Fallback: copies from the screen DC once per composed frame.
fn gdi(monitor: HMONITOR, center: (i32, i32), sink: &Sink) -> Result<()> {
    let (left, top, width, height) = monitor_origin(monitor);
    let mut last = Frame::default();
    while !sink.stopped() {
        let n = sink.size.load(Ordering::Relaxed);
        let (x, y, n) = crop((center.0 - left, center.1 - top), n, width, height);
        if n == 0 {
            return Err(Error::empty());
        }
        let frame = gdi_frame(left + x as i32, top + y as i32, n)?;
        sink.send(&mut last, (n, frame));
        // SAFETY: waits for the next composition; without DWM it fails at once.
        if unsafe { DwmFlush() }.is_err() {
            thread::sleep(Duration::from_millis(16));
        }
    }
    Ok(())
}

fn gdi_frame(x: i32, y: i32, n: u32) -> Result<Vec<u8>> {
    let side = n as i32;
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            biHeight: -side,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut data = vec![0u8; (n * n * 4) as usize];
    // SAFETY: `data` holds the n x n 32-bit bitmap `info` describes; all handles are freed.
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, side, side);
        let previous = SelectObject(dc, bitmap.into());
        let copied = BitBlt(dc, 0, 0, side, side, Some(screen), x, y, SRCCOPY);
        SelectObject(dc, previous);
        let bits = Some(data.as_mut_ptr().cast());
        let lines = GetDIBits(dc, bitmap, 0, n, bits, &mut info, DIB_RGB_COLORS);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        copied?;
        if lines == 0 {
            return Err(Error::empty());
        }
    }
    opaque(&mut data);
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_follows_center_and_stays_inside() {
        assert_eq!(crop((960, 540), 150, 1920, 1080), (885, 465, 150));
        assert_eq!(crop((0, 2000), 100, 1920, 1080), (0, 980, 100));
        assert_eq!(crop((50, 50), 600, 100, 200), (0, 0, 100));
    }

    #[test]
    fn gdi_reads_opaque_pixels() {
        let data = gdi_frame(0, 0, 32).unwrap();
        assert_eq!(data.len(), 32 * 32 * 4);
        assert!(data.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
    }
}
