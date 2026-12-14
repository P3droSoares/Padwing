//! PipeWire capture of the virtual output.
//!
//! KWin only produces a buffer when the output content changed (damage
//! driven), so an idle desktop costs nothing here. Buffers are memfd
//! (we do not offer DMA-BUF modifiers), mapped once by PipeWire and handed
//! to the sink by reference: no copy in this module.
//!
//! The newest buffer is held (not returned to KWin) until the next one
//! arrives, so an IDR can be produced on request even when the screen is
//! static, without keeping a copy of every frame.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{anyhow, Result};
use pipewire as pw;
use pw::properties::properties;
use pw::spa;
use spa::pod::{Pod, Value};
use tracing::{debug, info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Bgrx,
    Bgra,
    Rgbx,
    Rgba,
}

/// A captured frame, valid only during the sink callback.
pub struct Frame<'a> {
    pub data: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: PixelFormat,
    /// CLOCK_MONOTONIC microseconds when the buffer was dequeued.
    pub capture_us: u64,
    /// true when this is a re-delivery of the held frame (no new content).
    pub repeat: bool,
}

pub fn monotonic_us() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1000
}

#[derive(Debug)]
pub enum CaptureEvent {
    Streaming,
    Error(String),
    Ended,
}

enum Cmd {
    Quit,
    Repeat,
}

/// Running capture. Stops on drop.
pub struct Capture {
    cmd: Option<pw::channel::Sender<Cmd>>,
    thread: Option<JoinHandle<()>>,
    pub running: Arc<AtomicBool>,
}

impl Capture {
    /// Starts capturing `target` (PipeWire object serial or node id).
    /// `on_frame` runs on the PipeWire thread for each new frame and must
    /// return quickly (encode + hand off packets).
    pub fn start<F, E>(target: String, size: (u32, u32), max_fps: u32, on_frame: F, on_event: E) -> Result<Self>
    where
        F: FnMut(&Frame) + Send + 'static,
        E: FnMut(CaptureEvent) + Send + 'static,
    {
        let (cmd_tx, cmd_rx) = pw::channel::channel::<Cmd>();
        let running = Arc::new(AtomicBool::new(true));
        let running_t = running.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
        let thread = std::thread::Builder::new().name("padwing-capture".into()).spawn(move || {
            let r = run(target, size, max_fps, on_frame, on_event, cmd_rx, &ready_tx);
            if let Err(e) = r {
                let _ = ready_tx.send(Err(e));
            }
            running_t.store(false, Ordering::SeqCst);
        })?;
        match ready_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(anyhow!("thread de captura terminou")),
        }
        Ok(Self { cmd: Some(cmd_tx), thread: Some(thread), running })
    }

    /// Re-delivers the last frame to `on_frame` (used to produce an IDR
    /// while the screen is static).
    pub fn repeat_last(&self) {
        if let Some(c) = &self.cmd {
            let _ = c.send(Cmd::Repeat);
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some(q) = self.cmd.take() {
            let _ = q.send(Cmd::Quit);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[derive(Clone, Copy)]
struct Fmt {
    width: u32,
    height: u32,
    format: PixelFormat,
}

struct Shared<F> {
    on_frame: F,
    fmt: Option<Fmt>,
    held: *mut pw::sys::pw_buffer,
}

impl<F: FnMut(&Frame)> Shared<F> {
    /// Calls the sink with buffer `b`. Returns false if the buffer has no usable data.
    unsafe fn deliver(&mut self, b: *mut pw::sys::pw_buffer, repeat: bool) -> bool {
        let Some(fmt) = self.fmt else { return false };
        let buf = (*b).buffer;
        if buf.is_null() || (*buf).n_datas == 0 {
            return false;
        }
        let d = &*(*buf).datas;
        if d.data.is_null() || d.chunk.is_null() {
            return false;
        }
        let chunk = &*d.chunk;
        if chunk.flags & spa::sys::SPA_CHUNK_FLAG_CORRUPTED as i32 != 0 || chunk.size == 0 {
            return false;
        }
        let offset = chunk.offset as usize % d.maxsize.max(1) as usize;
        let size = chunk.size as usize;
        if offset + size > d.maxsize as usize {
            return false;
        }
        let stride = if chunk.stride > 0 { chunk.stride as u32 } else { fmt.width * 4 };
        if (stride as usize) * (fmt.height as usize) > size {
            return false;
        }
        let data = std::slice::from_raw_parts((d.data as *const u8).add(offset), size);
        let frame = Frame {
            data,
            width: fmt.width,
            height: fmt.height,
            stride,
            format: fmt.format,
            capture_us: monotonic_us(),
            repeat,
        };
        (self.on_frame)(&frame);
        true
    }
}

fn run<F, E>(
    target: String,
    size: (u32, u32),
    max_fps: u32,
    on_frame: F,
    on_event: E,
    cmd_rx: pw::channel::Receiver<Cmd>,
    ready: &std::sync::mpsc::Sender<Result<()>>,
) -> Result<()>
where
    F: FnMut(&Frame) + Send + 'static,
    E: FnMut(CaptureEvent) + Send + 'static,
{
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context
        .connect_rc(None)
        .map_err(|e| anyhow!("PipeWire indisponível ({e}). O serviço pipewire está rodando?"))?;

    let shared = Rc::new(RefCell::new(Shared { on_frame, fmt: None, held: std::ptr::null_mut() }));

    let stream = pw::stream::StreamRc::new(
        core.clone(),
        "padwing-capture",
        properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
            "target.object" => target.as_str(),
            "node.latency" => "1/1000",
        },
    )?;

    let ml = mainloop.clone();
    let sh_cmd = shared.clone();
    let _cmd = cmd_rx.attach(mainloop.loop_(), move |cmd| match cmd {
        Cmd::Quit => ml.quit(),
        Cmd::Repeat => {
            let mut s = sh_cmd.borrow_mut();
            let h = s.held;
            if !h.is_null() {
                unsafe { s.deliver(h, true) };
            }
        }
    });

    let sh_param = shared.clone();
    let sh_proc = shared.clone();
    let sh_rm = shared.clone();
    let _listener = stream
        .add_local_listener_with_user_data(on_event)
        .state_changed(|_, on_event, old, new| {
            debug!(?old, ?new, "pipewire stream");
            match new {
                pw::stream::StreamState::Error(e) => on_event(CaptureEvent::Error(e)),
                pw::stream::StreamState::Unconnected => on_event(CaptureEvent::Ended),
                pw::stream::StreamState::Streaming => on_event(CaptureEvent::Streaming),
                _ => {}
            }
        })
        .param_changed(move |stream, _, id, param| {
            let Some(param) = param else { return };
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let mut info = spa::param::video::VideoInfoRaw::default();
            if info.parse(param).is_err() {
                return;
            }
            use spa::param::video::VideoFormat as VF;
            let format = match info.format() {
                VF::BGRx => PixelFormat::Bgrx,
                VF::BGRA => PixelFormat::Bgra,
                VF::RGBx => PixelFormat::Rgbx,
                VF::RGBA => PixelFormat::Rgba,
                other => {
                    warn!(?other, "formato de pixel inesperado");
                    return;
                }
            };
            sh_param.borrow_mut().fmt = Some(Fmt { width: info.size().width, height: info.size().height, format });
            info!(
                format = ?info.format(),
                width = info.size().width,
                height = info.size().height,
                fps = format!("{}/{}", info.max_framerate().num, info.max_framerate().denom),
                "formato negociado"
            );
            // CPU-mappable buffers only (memfd / shm).
            let mask = (1i32 << spa::sys::SPA_DATA_MemFd) | (1i32 << spa::sys::SPA_DATA_MemPtr);
            let buffers = spa::pod::Object {
                type_: spa::sys::SPA_TYPE_OBJECT_ParamBuffers,
                id: spa::sys::SPA_PARAM_Buffers,
                properties: vec![
                    prop(spa::sys::SPA_PARAM_BUFFERS_buffers, choice_range_int(4, 3, 8)),
                    prop(spa::sys::SPA_PARAM_BUFFERS_dataType, choice_flags_int(mask)),
                ],
            };
            let header = spa::pod::Object {
                type_: spa::sys::SPA_TYPE_OBJECT_ParamMeta,
                id: spa::sys::SPA_PARAM_Meta,
                properties: vec![
                    prop(spa::sys::SPA_PARAM_META_type, Value::Id(spa::utils::Id(spa::sys::SPA_META_Header))),
                    prop(
                        spa::sys::SPA_PARAM_META_size,
                        Value::Int(std::mem::size_of::<spa::sys::spa_meta_header>() as i32),
                    ),
                ],
            };
            let b1 = serialize(Value::Object(buffers));
            let b2 = serialize(Value::Object(header));
            let mut params = [Pod::from_bytes(&b1).unwrap(), Pod::from_bytes(&b2).unwrap()];
            if let Err(e) = stream.update_params(&mut params) {
                warn!("update_params: {e}");
            }
        })
        .remove_buffer(move |_, _, b| {
            let mut s = sh_rm.borrow_mut();
            if s.held == b {
                s.held = std::ptr::null_mut();
            }
        })
        .process(move |stream, _| unsafe {
            // Drain to the newest buffer: older ones are stale.
            let mut newest: *mut pw::sys::pw_buffer = std::ptr::null_mut();
            loop {
                let b = stream.dequeue_raw_buffer();
                if b.is_null() {
                    break;
                }
                if !newest.is_null() {
                    stream.queue_raw_buffer(newest);
                }
                newest = b;
            }
            if newest.is_null() {
                return;
            }
            let mut s = sh_proc.borrow_mut();
            if s.deliver(newest, false) {
                // Keep `newest` until the next frame; give back the previous.
                let old = std::mem::replace(&mut s.held, newest);
                if !old.is_null() {
                    stream.queue_raw_buffer(old);
                }
            } else {
                stream.queue_raw_buffer(newest);
            }
        })
        .register()?;

    use spa::param::video::VideoFormat as VF;
    let enum_format = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamFormat,
        spa::param::ParamType::EnumFormat,
        spa::pod::property!(spa::param::format::FormatProperties::MediaType, Id, spa::param::format::MediaType::Video),
        spa::pod::property!(spa::param::format::FormatProperties::MediaSubtype, Id, spa::param::format::MediaSubtype::Raw),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VF::BGRx,
            VF::BGRx,
            VF::BGRA,
            VF::RGBx,
            VF::RGBA
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            // Exactly the client's size: KWin resizes a virtual output to
            // whatever size the stream settles on, so a loose range can
            // shrink it (e.g. a 4K output streamed at 1080p).
            spa::utils::Rectangle { width: size.0, height: size.1 },
            spa::utils::Rectangle { width: size.0, height: size.1 },
            spa::utils::Rectangle { width: size.0, height: size.1 }
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            spa::utils::Fraction { num: max_fps, denom: 1 },
            spa::utils::Fraction { num: 0, denom: 1 },
            spa::utils::Fraction { num: 1000, denom: 1 }
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoMaxFramerate,
            Choice,
            Range,
            Fraction,
            spa::utils::Fraction { num: max_fps, denom: 1 },
            spa::utils::Fraction { num: 1, denom: 1 },
            spa::utils::Fraction { num: max_fps, denom: 1 }
        ),
    );
    let bytes = serialize(Value::Object(enum_format));
    let mut params = [Pod::from_bytes(&bytes).unwrap()];
    stream.connect(
        spa::utils::Direction::Input,
        None,
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;
    let _ = ready.send(Ok(()));
    mainloop.run();
    {
        let mut s = shared.borrow_mut();
        if !s.held.is_null() {
            unsafe { stream.queue_raw_buffer(s.held) };
            s.held = std::ptr::null_mut();
        }
    }
    let _ = stream.disconnect();
    Ok(())
}

fn prop(key: u32, value: Value) -> spa::pod::Property {
    spa::pod::Property { key, flags: spa::pod::PropertyFlags::empty(), value }
}

fn choice_range_int(def: i32, min: i32, max: i32) -> Value {
    Value::Choice(spa::pod::ChoiceValue::Int(spa::utils::Choice(
        spa::utils::ChoiceFlags::empty(),
        spa::utils::ChoiceEnum::Range { default: def, min, max },
    )))
}

fn choice_flags_int(mask: i32) -> Value {
    Value::Choice(spa::pod::ChoiceValue::Int(spa::utils::Choice(
        spa::utils::ChoiceFlags::empty(),
        spa::utils::ChoiceEnum::Flags { default: mask, flags: vec![mask] },
    )))
}

fn serialize(v: Value) -> Vec<u8> {
    spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &v)
        .expect("pod serialize")
        .0
        .into_inner()
}
