//! UDP video sender: encrypts each access unit once, fragments it, paces
//! the fragments and answers NACKs from a short history.

use std::collections::VecDeque;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use padwing_proto::crypto::VideoCipher;
use padwing_proto::video::{self, Header, FLAG_KEYFRAME, MAX_DATAGRAM};
use tracing::{debug, warn};

pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub capture_us: u64,
}

pub enum SendMsg {
    Frame(EncodedFrame),
    Nack { generation: u16, frame_id: u32, missing: Vec<u16> },
    /// New stream: key, generation; resets frame ids and history.
    Reset { key: [u8; 32], generation: u16 },
    Stop,
}

/// Where packets go; set by the UDP receiver when a valid probe arrives.
#[derive(Default)]
pub struct Route {
    pub target: Mutex<Option<SocketAddr>>,
}

#[derive(Default)]
pub struct SendStats {
    pub bytes: AtomicU64,
    pub frames: AtomicU64,
    pub packets: AtomicU64,
    pub retransmits: AtomicU64,
}

struct Sent {
    frame_id: u32,
    base: Header,
    sealed: Vec<u8>,
    at: Instant,
}

pub struct SenderHandle {
    pub tx: SyncSender<SendMsg>,
    pub stats: Arc<SendStats>,
    pub route: Arc<Route>,
    pub alive: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SenderHandle {
    pub fn spawn(socket: Arc<UdpSocket>, fps: u32) -> Self {
        let (tx, rx) = std::sync::mpsc::sync_channel::<SendMsg>(64);
        let stats = Arc::new(SendStats::default());
        let route = Arc::new(Route::default());
        let alive = Arc::new(AtomicBool::new(true));
        let (s2, r2, a2) = (stats.clone(), route.clone(), alive.clone());
        let thread = std::thread::Builder::new()
            .name("padwing-send".into())
            .spawn(move || {
                run(socket, rx, s2, r2, fps);
                a2.store(false, Ordering::SeqCst);
            })
            .expect("spawn sender");
        Self { tx, stats, route, alive, thread: Some(thread) }
    }
}

impl Drop for SenderHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(SendMsg::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

const HISTORY: Duration = Duration::from_millis(300);

fn run(socket: Arc<UdpSocket>, rx: Receiver<SendMsg>, stats: Arc<SendStats>, route: Arc<Route>, fps: u32) {
    let mut cipher: Option<VideoCipher> = None;
    let mut generation = 0u16;
    let mut next_id = 1u32;
    let mut history: VecDeque<Sent> = VecDeque::new();
    let mut dump: Option<std::fs::File> = None;
    let mut buf = [0u8; MAX_DATAGRAM];
    let interval_us = 1_000_000 / fps.max(1) as u64;
    // Spread one frame's packets over a quarter of the frame interval.
    let budget_us = (interval_us / 4).clamp(1000, 6000);

    loop {
        let msg = match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(m) => m,
            Err(RecvTimeoutError::Timeout) => {
                while history.front().is_some_and(|s| s.at.elapsed() > HISTORY) {
                    history.pop_front();
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        match msg {
            SendMsg::Stop => return,
            SendMsg::Reset { key, generation: g } => {
                // Debug aid: PADWING_DUMP_VIDEO=<file> saves the stream exactly as
                // clients decode it (Annex B), to measure quality on the PC.
                dump = std::env::var_os("PADWING_DUMP_VIDEO").and_then(|p| std::fs::File::create(p).ok());
                cipher = Some(VideoCipher::new(&key));
                generation = g;
                next_id = 1;
                history.clear();
            }
            SendMsg::Frame(f) => {
                let Some(c) = &cipher else { continue };
                let Some(target) = *route.target.lock().unwrap() else { continue };
                let id = next_id;
                next_id = next_id.wrapping_add(1);
                let flags = if f.keyframe { FLAG_KEYFRAME } else { 0 };
                if let Some(d) = dump.as_mut() {
                    use std::io::Write;
                    let _ = d.write_all(&f.data);
                }
                let mut sealed = f.data;
                c.seal(generation, id, flags, &mut sealed);
                let base = Header {
                    generation,
                    frame_id: id,
                    flags,
                    capture_us: f.capture_us as u32,
                    ..Default::default()
                };
                let n = video::fragment_count(sealed.len());
                // Burst size so that gaps between bursts are >= ~150 µs.
                let bursts = (budget_us / 150).max(1) as usize;
                let burst = n.div_ceil(bursts).max(8);
                let gap = if n > burst {
                    Duration::from_micros(budget_us * burst as u64 / n as u64)
                } else {
                    Duration::ZERO
                };
                let mut sent_bytes = 0u64;
                for i in 0..n {
                    let len = video::write_fragment(&base, &sealed, i, &mut buf);
                    if let Err(e) = send(&socket, &buf[..len], target) {
                        debug!("send: {e}");
                    }
                    sent_bytes += len as u64;
                    if !gap.is_zero() && (i + 1) % burst == 0 && i + 1 < n {
                        spin_sleep(gap);
                    }
                }
                stats.bytes.fetch_add(sent_bytes, Ordering::Relaxed);
                stats.packets.fetch_add(n as u64, Ordering::Relaxed);
                stats.frames.fetch_add(1, Ordering::Relaxed);
                history.push_back(Sent { frame_id: id, base, sealed, at: Instant::now() });
                while history.front().is_some_and(|s| s.at.elapsed() > HISTORY) {
                    history.pop_front();
                }
            }
            SendMsg::Nack { generation: g, frame_id, missing } => {
                if g != generation {
                    continue;
                }
                let Some(target) = *route.target.lock().unwrap() else { continue };
                let Some(s) = history.iter().find(|s| s.frame_id == frame_id) else {
                    debug!(frame_id, "NACK para quadro fora do histórico");
                    continue;
                };
                let n = video::fragment_count(s.sealed.len());
                let list: Vec<usize> = if missing.is_empty() {
                    (0..n).collect()
                } else {
                    missing.iter().map(|&i| i as usize).filter(|&i| i < n).collect()
                };
                for (k, i) in list.iter().enumerate() {
                    let len = video::write_fragment(&s.base, &s.sealed, *i, &mut buf);
                    let _ = send(&socket, &buf[..len], target);
                    if k % 16 == 15 {
                        spin_sleep(Duration::from_micros(150));
                    }
                }
                stats.retransmits.fetch_add(list.len() as u64, Ordering::Relaxed);
            }
        }
    }
}

fn send(socket: &UdpSocket, data: &[u8], target: SocketAddr) -> std::io::Result<()> {
    loop {
        match socket.send_to(data, target) {
            Ok(_) => return Ok(()),
            // Kernel buffer full: give the NIC a moment.
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.raw_os_error() == Some(libc::ENOBUFS) => {
                std::thread::sleep(Duration::from_micros(200));
            }
            Err(e) => {
                warn!("udp send_to {target}: {e}");
                return Err(e);
            }
        }
    }
}

/// Sleeps `d` with ~10 µs precision (kernel sleep, then a short spin).
fn spin_sleep(d: Duration) {
    let end = Instant::now() + d;
    if d > Duration::from_micros(300) {
        std::thread::sleep(d - Duration::from_micros(200));
    }
    while Instant::now() < end {
        std::hint::spin_loop();
    }
}
