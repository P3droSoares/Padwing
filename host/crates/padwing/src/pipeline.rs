//! Virtual output → PipeWire capture → encoder → UDP sender.

use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use padwing_display::capture::{Capture, CaptureEvent, PixelFormat};
use padwing_display::{Compositor, VirtualOutput};
use padwing_encode::{Backend, Codec, EncoderConfig, RawFormat, RawFrame, VideoEncoder};
use tracing::{info, warn};

use crate::config::Position;
use crate::sender::{EncodedFrame, SendMsg, SenderHandle};

#[derive(Debug, Clone)]
pub struct PipelineParams {
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub fps: u32,
    pub codec: Codec,
    pub quality: u8,
    pub max_bitrate: u32,
    pub backend: String,
    pub description: String,
    pub position: Position,
    pub high_quality: bool,
}

#[derive(Default)]
pub struct EncodeControl {
    pub force_idr: AtomicBool,
    pub bitrate: AtomicU32,
    pub quality: AtomicU8,
    pub paused: AtomicBool,
    pub failed: Mutex<Option<String>>,
    pub encoder_name: Mutex<String>,
    pub enc_us_total: AtomicU64,
    pub frames: AtomicU64,
    pub ended: AtomicBool,
}

pub struct VideoPipeline {
    // Field order = drop order: stop capture before removing the output.
    capture: Option<Capture>,
    pub sender: SenderHandle,
    pub output: VirtualOutput,
    pub ctl: Arc<EncodeControl>,
    pub params: PipelineParams,
    generation: u16,
}

fn raw(f: PixelFormat) -> RawFormat {
    match f {
        PixelFormat::Bgrx => RawFormat::Bgrx,
        PixelFormat::Bgra => RawFormat::Bgra,
        PixelFormat::Rgbx => RawFormat::Rgbx,
        PixelFormat::Rgba => RawFormat::Rgba,
    }
}

impl VideoPipeline {
    pub fn start(comp: &Arc<Compositor>, socket: Arc<UdpSocket>, p: PipelineParams) -> Result<Self> {
        let output = comp
            .create_virtual_output("Padwing", &p.description, p.width, p.height, p.scale)
            .context("criar a tela virtual")?;
        output.wait_geometry(Duration::from_secs(2));
        // KWin restores the scale it saved for "Virtual-Padwing" (shared by
        // every client), so set the one this client needs every time.
        kscreen(&format!("output.{}.scale.{}", output.output_name(), p.scale));
        if p.position != Position::Keep {
            apply_position(comp, &output.output_name(), p.position);
        }
        let ctl = Arc::new(EncodeControl::default());
        ctl.bitrate.store(p.max_bitrate, Ordering::Relaxed);
        ctl.quality.store(p.quality, Ordering::Relaxed);
        ctl.force_idr.store(true, Ordering::Relaxed);
        let sender = SenderHandle::spawn(socket, p.fps);

        let tx = sender.tx.clone();
        let c2 = ctl.clone();
        let c3 = ctl.clone();
        let params = p.clone();
        let mut enc: Option<Box<dyn VideoEncoder>> = None;
        let mut enc_key: (u32, u32, RawFormat, u8) = (0, 0, RawFormat::Bgrx, 0);
        let mut cur_bitrate = 0u32;
        let mut out = Vec::with_capacity(1 << 20);
        let on_frame = move |fr: &padwing_display::capture::Frame| {
            let ctl = &c2;
            if ctl.paused.load(Ordering::Relaxed) {
                return;
            }
            let q = ctl.quality.load(Ordering::Relaxed);
            let key = (fr.width, fr.height, raw(fr.format), q);
            let mut fresh = false;
            if enc.is_none() || enc_key != key {
                let backend = match params.backend.as_str() {
                    "hardware" => Backend::Hardware,
                    "software" => Backend::Software,
                    _ => Backend::Auto,
                };
                let cfg = EncoderConfig {
                    codec: params.codec,
                    width: fr.width,
                    height: fr.height,
                    fps: params.fps,
                    bitrate: ctl.bitrate.load(Ordering::Relaxed),
                    quality: q,
                    format: raw(fr.format),
                    high_quality: params.high_quality,
                };
                match padwing_encode::create(&cfg, backend) {
                    Ok(e) => {
                        *ctl.encoder_name.lock().unwrap() = format!("{} {}", e.name(), e.codec().name());
                        cur_bitrate = cfg.bitrate;
                        enc = Some(e);
                        enc_key = key;
                        fresh = true;
                    }
                    Err(e) => {
                        warn!("codificador: {e:#}");
                        *ctl.failed.lock().unwrap() = Some(format!("{e:#}"));
                        return;
                    }
                }
            }
            let e = enc.as_mut().unwrap();
            let br = ctl.bitrate.load(Ordering::Relaxed);
            if br != cur_bitrate {
                e.set_bitrate(br);
                cur_bitrate = br;
            }
            let idr = ctl.force_idr.swap(false, Ordering::AcqRel) || fresh;
            if fr.repeat && !idr {
                return;
            }
            let t = Instant::now();
            out.clear();
            let rf = RawFrame { data: fr.data, width: fr.width, height: fr.height, stride: fr.stride, format: raw(fr.format) };
            match e.encode(&rf, idr, &mut out) {
                Ok(Some(info)) => {
                    ctl.enc_us_total.fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
                    ctl.frames.fetch_add(1, Ordering::Relaxed);
                    let f = EncodedFrame { data: out.clone(), keyframe: info.keyframe, capture_us: fr.capture_us };
                    if tx.try_send(SendMsg::Frame(f)).is_err() {
                        // Sender is behind: this frame is lost, so the next must be an IDR.
                        ctl.force_idr.store(true, Ordering::Relaxed);
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    warn!("encode: {err:#}");
                    enc = None;
                    ctl.force_idr.store(true, Ordering::Relaxed);
                }
            }
        };
        let on_event = move |ev: CaptureEvent| match ev {
            CaptureEvent::Streaming => info!("captura ativa"),
            CaptureEvent::Error(e) => {
                warn!("captura: {e}");
                *c3.failed.lock().unwrap() = Some(e);
                c3.ended.store(true, Ordering::SeqCst);
            }
            CaptureEvent::Ended => c3.ended.store(true, Ordering::SeqCst),
        };
        let capture = Capture::start(output.pipewire_target(), (p.width, p.height), p.fps, on_frame, on_event)
            .context("iniciar captura PipeWire")?;
        Ok(Self { capture: Some(capture), sender, output, ctl, params: p, generation: 0 })
    }

    /// Starts a new stream generation for a (re)connected client.
    pub fn new_stream(&mut self) -> (u16, [u8; 32]) {
        self.generation = self.generation.wrapping_add(1);
        let key = padwing_proto::crypto::random_bytes::<32>();
        *self.sender.route.target.lock().unwrap() = None;
        let _ = self.sender.tx.send(SendMsg::Reset { key, generation: self.generation });
        self.ctl.paused.store(false, Ordering::SeqCst);
        self.request_idr();
        (self.generation, key)
    }

    pub fn request_idr(&self) {
        self.ctl.force_idr.store(true, Ordering::SeqCst);
        if let Some(c) = &self.capture {
            c.repeat_last();
        }
    }

    pub fn pause(&self) {
        self.ctl.paused.store(true, Ordering::SeqCst);
        *self.sender.route.target.lock().unwrap() = None;
    }

    pub fn is_healthy(&self) -> bool {
        !self.ctl.ended.load(Ordering::SeqCst) && !self.output.is_closed() && self.sender.alive.load(Ordering::SeqCst)
    }
}

/// Moves the virtual output next to the main monitor using kscreen-doctor.
pub fn apply_position(comp: &Arc<Compositor>, me: &str, pos: Position) {
    let outs = comp.outputs();
    let Some(my) = outs.iter().find(|(n, _)| n == me).map(|(_, g)| *g) else { return };
    // Main monitor: the non-virtual output closest to the origin.
    let Some((_, main)) = outs
        .iter()
        .filter(|(n, _)| n != me && !n.starts_with("Virtual-"))
        .min_by_key(|(_, g)| g.x.abs() + g.y.abs())
    else {
        return;
    };
    let (x, y) = match pos {
        Position::Keep => return,
        Position::Right => (main.x + main.width, main.y),
        Position::Left => (main.x - my.width, main.y),
        Position::Above => (main.x, main.y - my.height),
        Position::Below => (main.x, main.y + main.height),
    };
    kscreen(&format!("output.{me}.position.{x},{y}"));
}

fn kscreen(arg: &str) {
    match std::process::Command::new("kscreen-doctor")
        .arg(arg)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
    {
        Ok(s) if s.success() => info!(arg, "configuração de tela aplicada"),
        Ok(s) => warn!(arg, ?s, "kscreen-doctor falhou"),
        Err(e) => warn!("kscreen-doctor indisponível: {e}"),
    }
}
