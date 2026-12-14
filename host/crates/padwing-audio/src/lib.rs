//! Sends the PC sound to a client (§5.4 of the protocol).
//!
//! A virtual sink "Padwing TV" is created through PipeWire's PulseAudio
//! interface and becomes the default output while the session lasts, so
//! games play into it without touching the rest of the setup. Its monitor
//! is captured as 48 kHz stereo S16LE in 5 ms frames (960 bytes), each sent
//! encrypted in one datagram. No retransmission: a lost frame is 5 ms of
//! silence. PCM costs ~1.5 Mbit/s, little next to the video, and saves the
//! codec delay.

use std::io::Read;
use std::net::{SocketAddr, UdpSocket};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use anyhow::{bail, Context, Result};
use padwing_proto::crypto::AudioCipher;
use padwing_proto::video::encode_audio;
use tracing::{debug, info, warn};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u8 = 2;
/// 5 ms at 48 kHz.
pub const FRAME_SAMPLES: u16 = 240;
const FRAME_BYTES: usize = FRAME_SAMPLES as usize * CHANNELS as usize * 2;
const SINK_NAME: &str = "padwing_tv";

pub struct AudioConfig {
    pub generation: u16,
    pub key: [u8; 32],
}

#[derive(Default)]
pub struct AudioStats {
    pub frames: AtomicU64,
}

/// Virtual sink + capture + sender. Everything is undone on drop.
pub struct AudioStream {
    module: Option<String>,
    previous_default: Option<String>,
    child: Option<Child>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub stats: Arc<AudioStats>,
}

fn pactl(args: &[&str]) -> Result<String> {
    let out = Command::new("pactl").args(args).output().context("pactl não encontrado")?;
    if !out.status.success() {
        bail!("pactl {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Host CLOCK_MONOTONIC in µs, the clock of the video `capture_us`.
fn mono_us() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1000
}

/// Where the user's own default output is remembered while ours is the
/// default, so a crash of the daemon cannot leave the sound on the TV sink.
fn saved_default_path() -> std::path::PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    dir.join("padwing-audio-default")
}

/// Removes sinks left behind by a previous run that did not exit cleanly and
/// gives the default output back. Call at daemon start.
pub fn cleanup_stale() {
    if let Ok(list) = pactl(&["list", "short", "modules"]) {
        for line in list.lines() {
            if line.contains("module-null-sink") && line.contains(&format!("sink_name={SINK_NAME}")) {
                if let Some(id) = line.split_whitespace().next() {
                    let _ = pactl(&["unload-module", id]);
                    info!("saída de som virtual antiga removida");
                }
            }
        }
    }
    let path = saved_default_path();
    if let Ok(prev) = std::fs::read_to_string(&path) {
        let prev = prev.trim();
        if !prev.is_empty() && pactl(&["set-default-sink", prev]).is_ok() {
            info!(sink = prev, "saída de som padrão restaurada");
        }
        let _ = std::fs::remove_file(&path);
    }
}

impl AudioStream {
    /// True if the PulseAudio interface (pipewire-pulse) is reachable.
    pub fn available() -> bool {
        pactl(&["info"]).is_ok() && Command::new("parec").arg("--version").output().is_ok()
    }

    /// `target`: where the video goes (set by the client's probe).
    pub fn start(
        cfg: &AudioConfig,
        socket: Arc<UdpSocket>,
        target: Arc<Mutex<Option<SocketAddr>>>,
        description: &str,
        make_default: bool,
    ) -> Result<Self> {
        cleanup_stale();
        let previous_default = pactl(&["get-default-sink"]).ok().filter(|s| !s.is_empty() && s != SINK_NAME);
        if make_default {
            if let Some(p) = &previous_default {
                let _ = std::fs::write(saved_default_path(), p);
            }
        }
        let desc = description.replace(' ', "\\ ");
        let module = pactl(&[
            "load-module",
            "module-null-sink",
            &format!("sink_name={SINK_NAME}"),
            &format!("sink_properties=device.description={desc}"),
            &format!("rate={SAMPLE_RATE}"),
            &format!("channels={CHANNELS}"),
        ])
        .context("criar a saída de som virtual")?;
        let mut me = Self {
            module: Some(module),
            previous_default,
            child: None,
            stop: Arc::new(AtomicBool::new(false)),
            thread: None,
            stats: Arc::new(AudioStats::default()),
        };
        if make_default {
            pactl(&["set-default-sink", SINK_NAME]).context("tornar a saída virtual padrão")?;
        }
        let mut child = Command::new("parec")
            .args([
                &format!("--device={SINK_NAME}.monitor"),
                "--format=s16le",
                &format!("--rate={SAMPLE_RATE}"),
                &format!("--channels={CHANNELS}"),
                "--raw",
                "--latency-msec=10",
                "--process-time-msec=5",
                "--client-name=Padwing",
                "--stream-name=Padwing TV",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("iniciar a captura de som (parec)")?;
        let mut out = child.stdout.take().unwrap();
        me.child = Some(child);
        let cipher = AudioCipher::new(&cfg.key);
        let generation = cfg.generation;
        let stop = me.stop.clone();
        let stats = me.stats.clone();
        me.thread = Some(
            std::thread::Builder::new()
                .name("padwing-audio".into())
                .spawn(move || {
                    let mut buf = [0u8; FRAME_BYTES];
                    let mut seq: u32 = 1;
                    while !stop.load(Ordering::Relaxed) {
                        if out.read_exact(&mut buf).is_err() {
                            break;
                        }
                        // The frame's last sample was captured about now.
                        let cap = mono_us().saturating_sub(5_000) as u32;
                        let Some(dst) = *target.lock().unwrap() else { continue };
                        let pkt = encode_audio(&cipher, generation, seq, cap, &buf);
                        seq = seq.wrapping_add(1).max(1);
                        if let Err(e) = socket.send_to(&pkt, dst) {
                            debug!("áudio: envio: {e}");
                        }
                        stats.frames.fetch_add(1, Ordering::Relaxed);
                    }
                })
                .context("thread de áudio")?,
        );
        info!(make_default, "som do computador indo para o cliente");
        Ok(me)
    }
}

impl Drop for AudioStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Some(prev) = &self.previous_default {
            if let Err(e) = pactl(&["set-default-sink", prev]) {
                warn!("restaurar saída de som: {e:#}");
            }
            let _ = std::fs::remove_file(saved_default_path());
        }
        if let Some(m) = self.module.take() {
            if let Err(e) = pactl(&["unload-module", &m]) {
                warn!("remover saída de som virtual: {e:#}");
            }
        }
    }
}
