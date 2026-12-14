//! Spike: virtual output -> PipeWire -> encoder. Prints fps, bitrate, encode time.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use padwing_display::capture::{Capture, CaptureEvent, PixelFormat};
use padwing_encode::*;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter("info").init();
    let soft = std::env::args().any(|a| a == "--soft");
    let secs: u64 = std::env::var("SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(8);
    println!("codecs: {:?}", available_codecs());
    padwing_display::install_desktop_authorization(&std::env::current_exe()?)?;
    let comp = padwing_display::Compositor::connect()?;
    let vo = comp.create_virtual_output("Padwing", "Padwing test", 1920, 1200, 1.0)?;
    let geo = vo.wait_geometry(Duration::from_secs(2)).unwrap();
    println!("geometry {geo:?}");
    let frames = Arc::new(AtomicU64::new(0));
    let bytes = Arc::new(AtomicU64::new(0));
    let enc_us = Arc::new(AtomicU64::new(0));
    let enc: Arc<Mutex<Option<Box<dyn VideoEncoder>>>> = Arc::new(Mutex::new(None));
    let (f2, b2, e2, enc2) = (frames.clone(), bytes.clone(), enc_us.clone(), enc.clone());
    let mut out = Vec::with_capacity(1 << 20);
    let mut first = true;
    let mut dump = std::env::var("DUMP").ok().map(|p| std::fs::File::create(p).unwrap());
    let _cap = Capture::start(
        vo.pipewire_target(),
        (1920, 1200),
        60,
        move |fr| {
            let mut g = enc2.lock().unwrap();
            if g.is_none() {
                let fmt = match fr.format { PixelFormat::Bgrx => RawFormat::Bgrx, PixelFormat::Bgra => RawFormat::Bgra, PixelFormat::Rgbx => RawFormat::Rgbx, PixelFormat::Rgba => RawFormat::Rgba };
                let cfg = EncoderConfig { codec: if soft { Codec::H264 } else { Codec::Hevc }, width: fr.width, height: fr.height, fps: 60, bitrate: 15_000_000, quality: 24, format: fmt, high_quality: false };
                *g = Some(create(&cfg, if soft { Backend::Software } else { Backend::Auto }).unwrap());
            }
            if let Ok(t) = std::env::var("REBR_AT") { let n: u64 = t.parse().unwrap(); if f2.load(Ordering::Relaxed) == n { println!("-> set_bitrate"); g.as_mut().unwrap().set_bitrate(14_000_000); } }
            let t = Instant::now();
            out.clear();
            let raw = RawFrame { data: fr.data, width: fr.width, height: fr.height, stride: fr.stride, format: match fr.format { PixelFormat::Bgrx => RawFormat::Bgrx, PixelFormat::Bgra => RawFormat::Bgra, PixelFormat::Rgbx => RawFormat::Rgbx, PixelFormat::Rgba => RawFormat::Rgba } };
            let r = g.as_mut().unwrap().encode(&raw, first, &mut out).unwrap();
            first = false;
            e2.fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
            if let Some(info) = r { if info.keyframe { println!("keyframe {} bytes", out.len()); } }
            if let Some(d) = dump.as_mut() { use std::io::Write; d.write_all(&out).unwrap(); }
            f2.fetch_add(1, Ordering::Relaxed);
            b2.fetch_add(out.len() as u64, Ordering::Relaxed);
        },
        |ev| match ev { CaptureEvent::Streaming => println!("streaming"), CaptureEvent::Error(e) => println!("error {e}"), CaptureEvent::Ended => println!("ended") },
    )?;
    // generate damage: move the cursor in circles on the virtual output
    let start = Instant::now();
    let mut last = Instant::now();
    let mut lastf = 0;
    let mut lastb = 0;
    let mut laste = 0;
    while start.elapsed() < Duration::from_secs(secs) {
        let t = start.elapsed().as_secs_f64();
        if std::env::var("MOVE").is_ok() {
            comp.pointer_absolute(geo.x as f64 + 960.0 + 400.0 * t.cos() * 1.0, geo.y as f64 + 600.0 + 300.0 * (t * 1.3).sin());
            comp.flush();
        }
        std::thread::sleep(Duration::from_millis(8));
        if last.elapsed() >= Duration::from_secs(1) {
            let f = frames.load(Ordering::Relaxed); let b = bytes.load(Ordering::Relaxed); let e = enc_us.load(Ordering::Relaxed);
            let df = f - lastf;
            println!("fps {df} | {:.2} Mbit/s | encode avg {:.2} ms", (b - lastb) as f64 * 8.0 / 1e6, if df > 0 { (e - laste) as f64 / df as f64 / 1000.0 } else { 0.0 });
            lastf = f; lastb = b; laste = e; last = Instant::now();
        }
    }
    Ok(())
}
