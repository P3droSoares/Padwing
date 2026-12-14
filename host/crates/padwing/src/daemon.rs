//! The background service: accepts tablets, runs one session at a time.

use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use padwing_display::Compositor;
use padwing_encode::Codec;
use padwing_proto::control::{bye, codec_mask, input_kind, status, FrameDecoder, InputEvent};
use padwing_proto::video;
use padwing_proto::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Notify};
use tokio_rustls::server::TlsStream;
use tracing::{debug, info, warn};

use crate::config::{profile_params, Config};
use crate::identity::{Identity, PairedStore};
use crate::pipeline::{PipelineParams, VideoPipeline};
use crate::sender::{Route, SendMsg};

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
pub struct UiState {
    /// idle | pairing | connecting | connected | lingering | disabled | error
    pub phase: String,
    pub host_name: String,
    pub addresses: Vec<String>,
    pub port: u16,
    pub device: String,
    pub model: String,
    pub pin: String,
    pub pin_seconds_left: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: String,
    pub encoder: String,
    pub latency_ms: u32,
    pub mbps: f32,
    pub fps_now: f32,
    pub profile: u8,
    pub message: String,
    pub has_input: bool,
    pub enabled: bool,
    pub position: String,
    pub paired_count: usize,
}

/// What the UDP thread needs to route packets of the active session.
struct UdpBinding {
    session_id: u32,
    peer_ip: IpAddr,
    route: Arc<Route>,
    tx: std::sync::mpsc::SyncSender<SendMsg>,
    first_probe: Arc<Notify>,
}

struct Lingering {
    pipeline: VideoPipeline,
    client_fp: String,
    token: u64,
}

struct Active {
    client_fp: String,
    kill: Arc<Notify>,
}

pub struct Daemon {
    pub cfg: Mutex<Config>,
    pub id: Identity,
    pub paired: Mutex<PairedStore>,
    comp: Mutex<Option<Arc<Compositor>>>,
    socket: Arc<UdpSocket>,
    codecs: Vec<(Codec, bool)>,
    pub ui: watch::Sender<UiState>,
    binding: Mutex<Option<UdpBinding>>,
    active: Mutex<Option<Active>>,
    lingering: Mutex<Option<Lingering>>,
    linger_seq: Mutex<u64>,
    pub host_name: String,
    pub quit: Notify,
}

fn now_us() -> u64 {
    padwing_display::capture::monotonic_us()
}

impl Daemon {
    pub fn new(cfg: Config) -> Result<Arc<Self>> {
        let id = Identity::load_or_create()?;
        let socket = UdpSocket::bind(("0.0.0.0", cfg.video_port))
            .with_context(|| format!("porta UDP {} ocupada (outro Padwing rodando?)", cfg.video_port))?;
        socket.set_read_timeout(Some(Duration::from_millis(500)))?;
        set_buffers(&socket, 4 << 20);
        let codecs = padwing_encode::available_codecs();
        info!(?codecs, "codificadores disponíveis");
        let host_name = crate::config::hostname();
        let paired = PairedStore::load();
        let ui = UiState {
            phase: if cfg.enabled { "idle" } else { "disabled" }.into(),
            host_name: host_name.clone(),
            addresses: crate::mdns::lan_addresses().iter().map(|a| a.to_string()).collect(),
            port: cfg.control_port,
            profile: cfg.profile,
            enabled: cfg.enabled,
            position: format!("{:?}", cfg.position).to_lowercase(),
            paired_count: paired.devices.len(),
            ..Default::default()
        };
        let (ui_tx, _) = watch::channel(ui);
        Ok(Arc::new(Self {
            cfg: Mutex::new(cfg),
            id,
            paired: Mutex::new(paired),
            comp: Mutex::new(None),
            socket: Arc::new(socket),
            codecs,
            ui: ui_tx,
            binding: Mutex::new(None),
            active: Mutex::new(None),
            lingering: Mutex::new(None),
            linger_seq: Mutex::new(0),
            host_name,
            quit: Notify::new(),
        }))
    }

    pub fn update_ui(&self, f: impl FnOnce(&mut UiState)) {
        self.ui.send_if_modified(|s| {
            let before = s.clone();
            f(s);
            *s != before
        });
    }

    fn set_idle(&self, message: &str) {
        let enabled = self.cfg.lock().unwrap().enabled;
        let n = self.paired.lock().unwrap().devices.len();
        self.update_ui(|s| {
            s.phase = if !enabled {
                "disabled".into()
            } else if self.lingering.lock().unwrap().is_some() {
                "lingering".into()
            } else {
                "idle".into()
            };
            s.pin.clear();
            s.latency_ms = 0;
            s.mbps = 0.0;
            s.fps_now = 0.0;
            s.message = message.into();
            s.paired_count = n;
        });
    }

    pub fn compositor(&self) -> Result<Arc<Compositor>> {
        let mut g = self.comp.lock().unwrap();
        if let Some(c) = g.as_ref() {
            if c.is_alive() {
                return Ok(c.clone());
            }
        }
        let c = Compositor::connect()?;
        self.update_ui(|s| s.has_input = c.has_input());
        *g = Some(c.clone());
        Ok(c)
    }

    /// Ends the current session (UI "Disconnect").
    pub fn disconnect(&self) {
        if let Some(a) = self.active.lock().unwrap().as_ref() {
            a.kill.notify_one();
        }
        if let Some(l) = self.lingering.lock().unwrap().take() {
            std::thread::spawn(move || drop(l));
        }
        self.set_idle("");
    }

    pub fn set_enabled(&self, on: bool) {
        {
            let mut c = self.cfg.lock().unwrap();
            c.enabled = on;
            let _ = c.save();
        }
        self.update_ui(|s| s.enabled = on);
        if !on {
            self.disconnect();
        }
        self.set_idle("");
    }

    /// Moves the tablet screen now (if it exists).
    pub fn apply_position_now(&self, pos: crate::config::Position) {
        if let Ok(comp) = self.compositor() {
            std::thread::spawn(move || crate::pipeline::apply_position(&comp, "Virtual-Padwing", pos));
        }
    }

    pub fn forget(&self, fp: &str) {
        let mut p = self.paired.lock().unwrap();
        if fp == "*" {
            p.devices.clear();
        } else {
            p.devices.remove(fp);
        }
        let _ = p.save();
        let n = p.devices.len();
        self.update_ui(|s| s.paired_count = n);
    }

    pub fn paired_json(&self) -> String {
        serde_json::to_string(&self.paired.lock().unwrap().devices).unwrap_or_else(|_| "{}".into())
    }

    // ---------------- UDP ----------------

    pub fn spawn_udp_thread(self: &Arc<Self>) {
        let d = self.clone();
        std::thread::Builder::new()
            .name("padwing-udp-rx".into())
            .spawn(move || {
                let mut buf = [0u8; 2048];
                // DISCOVER replies: at most 20 per second.
                let mut window = std::time::Instant::now();
                let mut replies = 0u32;
                loop {
                    let (n, src) = match d.socket.recv_from(&mut buf) {
                        Ok(v) => v,
                        Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                            continue
                        }
                        Err(e) => {
                            debug!("udp recv: {e}");
                            continue;
                        }
                    };
                    let pkt = &buf[..n];
                    if video::is_discover(pkt) {
                        if window.elapsed() >= std::time::Duration::from_secs(1) {
                            window = std::time::Instant::now();
                            replies = 0;
                        }
                        if replies < 20 && d.cfg.lock().unwrap().enabled {
                            replies += 1;
                            let a = video::Announce {
                                id: d.id.host_id.clone(),
                                name: d.host_name.clone(),
                                fp: d.id.short_fp(),
                                port: d.cfg.lock().unwrap().control_port,
                            };
                            let _ = d.socket.send_to(&video::encode_announce(&a), src);
                        }
                        continue;
                    }
                    let Ok(h) = video::Header::parse(pkt) else { continue };
                    let b = d.binding.lock().unwrap();
                    let Some(bind) = b.as_ref() else { continue };
                    match h.kind {
                        video::kind::PROBE => {
                            if video::decode_probe(pkt).ok() == Some(bind.session_id) && src.ip() == bind.peer_ip {
                                let mut t = bind.route.target.lock().unwrap();
                                if *t != Some(src) {
                                    info!(%src, "destino do vídeo");
                                    *t = Some(src);
                                    bind.first_probe.notify_one();
                                }
                            }
                        }
                        video::kind::NACK => {
                            if *bind.route.target.lock().unwrap() != Some(src) {
                                continue;
                            }
                            if let Ok((h, missing)) = video::decode_nack(pkt) {
                                let _ = bind.tx.try_send(SendMsg::Nack {
                                    generation: h.generation,
                                    frame_id: h.frame_id,
                                    missing,
                                });
                            }
                        }
                        _ => {}
                    }
                }
            })
            .expect("udp thread");
    }

    // ---------------- TCP ----------------

    pub async fn serve(self: Arc<Self>) -> Result<()> {
        let port = self.cfg.lock().unwrap().control_port;
        let listener = TcpListener::bind(("0.0.0.0", port))
            .await
            .with_context(|| format!("porta TCP {port} ocupada (outro Padwing rodando?)"))?;
        let acceptor = tokio_rustls::TlsAcceptor::from(crate::tls::server_config(&self.id)?);
        // A previous run that crashed may have left the TV sound output as default.
        if padwing_audio::AudioStream::available() {
            tokio::task::spawn_blocking(padwing_audio::cleanup_stale);
        }
        info!(port, "aguardando aparelhos");
        loop {
            let (tcp, peer) = listener.accept().await?;
            let _ = tcp.set_nodelay(true);
            let d = self.clone();
            let acc = acceptor.clone();
            tokio::spawn(async move {
                let tls = match tokio::time::timeout(Duration::from_secs(10), acc.accept(tcp)).await {
                    Ok(Ok(t)) => t,
                    Ok(Err(e)) => {
                        warn!(%peer, "TLS: {e}");
                        return;
                    }
                    Err(_) => return,
                };
                if let Err(e) = d.clone().session(tls, peer).await {
                    warn!(%peer, "sessão encerrada: {e:#}");
                }
            });
        }
    }

    async fn session(self: Arc<Self>, tls: TlsStream<TcpStream>, peer: SocketAddr) -> Result<()> {
        let client_fp_raw = {
            let (_, conn) = tls.get_ref();
            let certs = conn.peer_certificates().ok_or_else(|| anyhow!("aparelho sem certificado"))?;
            padwing_proto::crypto::fingerprint(certs.first().ok_or_else(|| anyhow!("certificado vazio"))?.as_ref())
        };
        let client_fp = padwing_proto::crypto::fingerprint_hex(&client_fp_raw);
        let (rd, wr) = tokio::io::split(tls);
        let mut rx = MsgReader::new(rd);
        let mut tx = MsgWriter { wr };

        let hello = tokio::time::timeout(Duration::from_secs(10), rx.next()).await.context("Hello não chegou")??;
        let Message::Hello {
            version,
            device_name,
            model,
            width,
            height,
            dpi,
            refresh_hz,
            codec_mask: mask,
            profile,
            client_kind,
            caps,
        } = hello
        else {
            bail!("primeira mensagem não é Hello");
        };
        info!(%peer, device_name, model, width, height, dpi, refresh_hz, mask, client_kind, caps, "aparelho conectando");
        if version != padwing_proto::PROTOCOL_VERSION {
            tx.bye(bye::VERSION, "Versões diferentes do Padwing no PC e neste aparelho. Atualize os dois.").await;
            bail!("versão {version}");
        }
        if !self.cfg.lock().unwrap().enabled {
            tx.bye(bye::REJECTED, "O Padwing está desativado no computador.").await;
            return Ok(());
        }
        // One tablet at a time; the same tablet reconnecting replaces itself.
        let kill = Arc::new(Notify::new());
        let busy = {
            let mut a = self.active.lock().unwrap();
            match a.as_ref() {
                Some(cur) if cur.client_fp != client_fp => true,
                cur => {
                    if let Some(cur) = cur {
                        cur.kill.notify_one();
                    }
                    *a = Some(Active { client_fp: client_fp.clone(), kill: kill.clone() });
                    false
                }
            }
        };
        if busy {
            tx.bye(bye::BUSY, "O computador já está transmitindo para outro aparelho.").await;
            return Ok(());
        }
        let r = self.clone().session_inner(&mut rx, &mut tx, peer, &client_fp, &client_fp_raw, kill.clone(),
            (device_name.clone(), model.clone(), width, height, dpi, refresh_hz, mask, profile), caps, client_kind == padwing_proto::control::caps::KIND_TV).await;
        {
            let mut a = self.active.lock().unwrap();
            if a.as_ref().is_some_and(|x| Arc::ptr_eq(&x.kill, &kill)) {
                *a = None;
            }
        }
        r
    }

    #[allow(clippy::too_many_arguments)]
    async fn session_inner(
        self: Arc<Self>,
        rx: &mut MsgReader,
        tx: &mut MsgWriter,
        peer: SocketAddr,
        client_fp: &str,
        client_fp_raw: &[u8; 32],
        kill: Arc<Notify>,
        hello: (String, String, u32, u32, u16, u16, u8, u8),
        caps: u8,
        tv: bool,
    ) -> Result<()> {
        let (device_name, model, mut width, mut height, dpi, refresh_hz, mask, mut profile) = hello;
        let paired = self.paired.lock().unwrap().contains(client_fp);
        let nonce = padwing_proto::crypto::random_bytes::<16>();
        tx.send(&Message::Welcome {
            version: padwing_proto::PROTOCOL_VERSION,
            host_name: self.host_name.clone(),
            host_id: self.id.host_id.clone(),
            paired,
            pair_nonce: nonce,
        })
        .await?;
        self.update_ui(|s| {
            s.phase = "connecting".into();
            s.device = device_name.clone();
            s.model = model.clone();
            s.message.clear();
        });

        if !paired {
            if !self.pair(rx, tx, client_fp, client_fp_raw, &nonce, &device_name, &model).await? {
                self.set_idle("Pareamento não concluído.");
                return Ok(());
            }
            self.update_ui(|s| s.phase = "connecting".into());
        } else {
            let mut p = self.paired.lock().unwrap();
            p.touch(client_fp);
            let _ = p.save();
        }

        // ---- video ----
        let mut pipeline = match self.clone().make_pipeline(client_fp, &device_name, width, height, dpi, refresh_hz, mask, profile, tv).await {
            Ok(p) => p,
            Err(e) => {
                let msg = format!("Não foi possível criar a tela virtual: {e:#}");
                warn!("{msg}");
                tx.send(&Message::Status { code: status::DISPLAY_FAILED, message: msg.clone() }).await.ok();
                tx.bye(bye::ERROR, &msg).await;
                self.set_idle(&msg);
                return Ok(());
            }
        };
        let session_id = u32::from_le_bytes(padwing_proto::crypto::random_bytes::<4>());
        let first_probe = Arc::new(Notify::new());
        let send_config = |pl: &mut VideoPipeline| -> Message {
            let (generation, key) = pl.new_stream();
            *self.binding.lock().unwrap() = Some(UdpBinding {
                session_id,
                peer_ip: peer.ip(),
                route: pl.sender.route.clone(),
                tx: pl.sender.tx.clone(),
                first_probe: first_probe.clone(),
            });
            Message::StreamConfig {
                generation,
                codec: pl.params.codec.id(),
                width: pl.params.width,
                height: pl.params.height,
                fps: pl.params.fps as u16,
                max_bitrate: pl.params.max_bitrate,
                video_key: key,
                session_id,
            }
        };
        let cfg_msg = send_config(&mut pipeline);
        // Sound first: the client sets up both tracks of its player at once.
        let mut audio: Option<padwing_audio::AudioStream> = None;
        if caps & padwing_proto::control::caps::AUDIO_PCM != 0 && padwing_audio::AudioStream::available() {
            let acfg = padwing_audio::AudioConfig {
                generation: 1,
                key: padwing_proto::crypto::random_bytes::<32>(),
            };
            let socket = self.socket.clone();
            let route = pipeline.sender.route.clone();
            let target = Arc::new(std::sync::Mutex::new(None));
            // Follow the video destination (set by the client's probe).
            {
                let t = target.clone();
                let r = route.clone();
                std::thread::Builder::new().name("padwing-audio-route".into()).spawn(move || {
                    while Arc::strong_count(&t) > 1 {
                        let v = *r.target.lock().unwrap();
                        *t.lock().unwrap() = v;
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }).ok();
            }
            let desc = format!("Padwing — {device_name}");
            let key = acfg.key;
            match tokio::task::spawn_blocking(move || padwing_audio::AudioStream::start(&acfg, socket, target, &desc, true)).await? {
                Ok(a) => {
                    tx.send(&Message::AudioConfig {
                        generation: 1,
                        codec: padwing_proto::control::audio_codec::PCM_S16LE,
                        sample_rate: padwing_audio::SAMPLE_RATE,
                        channels: padwing_audio::CHANNELS,
                        frame_samples: padwing_audio::FRAME_SAMPLES,
                        audio_key: key,
                    })
                    .await?;
                    audio = Some(a);
                }
                Err(e) => warn!("som para o aparelho indisponível: {e:#}"),
            }
        }
        tx.send(&cfg_msg).await?;
        let mut pads: std::collections::HashMap<u8, padwing_input::VirtualPad> = std::collections::HashMap::new();
        let pads_allowed = caps & padwing_proto::control::caps::GAMEPAD != 0;
        let mut pads_failed = false;
        let enc_name = pipeline.ctl.encoder_name.lock().unwrap().clone();
        self.update_ui(|s| {
            s.phase = "connected".into();
            s.width = pipeline.params.width;
            s.height = pipeline.params.height;
            s.fps = pipeline.params.fps;
            s.codec = pipeline.params.codec.name().into();
            s.encoder = enc_name;
            s.profile = profile;
            s.pin.clear();
        });
        info!(device_name, w = pipeline.params.width, h = pipeline.params.height, codec = pipeline.params.codec.name(), "transmitindo");

        let mut abr = Abr::new(pipeline.params.max_bitrate);
        let mut last_rx = Instant::now();
        let mut last_idr = Instant::now() - Duration::from_secs(1);
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut last_stats = (0u64, 0u64, Instant::now());
        let comp = self.compositor().ok();
        let mut touches = Touches::default();
        let mut linger = true;
        let mut end_msg = String::new();

        loop {
            tokio::select! {
                m = rx.next() => {
                    let m = match m {
                        Ok(m) => m,
                        Err(e) => { debug!("leitura: {e:#}"); end_msg = "Conexão com o aparelho perdida.".into(); break; }
                    };
                    last_rx = Instant::now();
                    match m {
                        Message::Ping(t) => { tx.send(&Message::Pong { echoed: t, responder: now_us() }).await?; }
                        Message::Pong { echoed, .. } => { abr.rtt_us = now_us().saturating_sub(echoed); }
                        Message::RequestIdr => {
                            if last_idr.elapsed() >= Duration::from_millis(250) {
                                last_idr = Instant::now();
                                pipeline.request_idr();
                            }
                        }
                        Message::Stats { frames_received, frames_dropped, packets_received, packets_recovered, latency_ms, .. } => {
                            if let Some(b) = abr.update(packets_received, packets_recovered, frames_dropped) {
                                pipeline.ctl.bitrate.store(b, Ordering::Relaxed);
                                debug!(bitrate = b, "ABR");
                            }
                            let _ = frames_received;
                            self.update_ui(|s| s.latency_ms = latency_ms as u32);
                        }
                        Message::Input(evs) => {
                            if let Some(c) = &comp { touches.inject(c, &pipeline, &evs); }
                        }
                        Message::SetProfile(p) => {
                            profile = p.min(2);
                            let pp = profile_params(profile, pipeline.params.width, pipeline.params.height, pipeline.params.fps, tv);
                            pipeline.ctl.quality.store(pp.cq, Ordering::Relaxed);
                            pipeline.params.max_bitrate = pp.max_bitrate;
                            abr = Abr::new(pp.max_bitrate);
                            pipeline.ctl.bitrate.store(pp.max_bitrate, Ordering::Relaxed);
                            pipeline.request_idr();
                            self.update_ui(|s| s.profile = profile);
                            let mut c = self.cfg.lock().unwrap(); c.profile = profile; let _ = c.save();
                        }
                        Message::DisplayChanged { width: w, height: h } => {
                            if (w, h) != (width, height) && w >= 320 && h >= 320 {
                                width = w; height = h;
                                info!(w, h, "tablet girou: recriando a tela virtual");
                                *self.binding.lock().unwrap() = None;
                                let old = std::mem::replace(&mut pipeline,
                                    match self.clone().make_pipeline(client_fp, &device_name, w, h, dpi, refresh_hz, mask, profile, tv).await {
                                        Ok(p) => p,
                                        Err(e) => { end_msg = format!("Falha ao recriar a tela: {e:#}"); linger = false; break; }
                                    });
                                tokio::task::spawn_blocking(move || drop(old));
                                let msg = send_config(&mut pipeline);
                                tx.send(&msg).await?;
                                abr = Abr::new(pipeline.params.max_bitrate);
                                self.update_ui(|s| { s.width = pipeline.params.width; s.height = pipeline.params.height; });
                            }
                        }
                        Message::GamepadAttach { index, present, name } if pads_allowed && index < 4 => {
                            if present {
                                if let std::collections::hash_map::Entry::Vacant(e) = pads.entry(index) {
                                    match padwing_input::VirtualPad::new(&format!("Padwing {name}")) {
                                        Ok(p) => { info!(index, name, "controle conectado"); e.insert(p); }
                                        Err(err) => warn!("controle virtual: {err:#}"),
                                    }
                                }
                            } else if pads.remove(&index).is_some() {
                                info!(index, "controle desconectado");
                            }
                        }
                        Message::GamepadState { index, buttons, axes, .. } if pads_allowed && index < 4 => {
                            if !pads.contains_key(&index) && !pads_failed {
                                match padwing_input::VirtualPad::new("Padwing Gamepad") {
                                    Ok(p) => { pads.insert(index, p); }
                                    // Do not retry on every state message (several per second).
                                    Err(err) => { warn!("controle virtual: {err:#}"); pads_failed = true; }
                                }
                            }
                            if let Some(p) = pads.get_mut(&index) { p.update(buttons, axes); }
                        }
                        Message::Bye { message, .. } => { info!("aparelho desconectou: {message}"); linger = false; break; }
                        _ => {}
                    }
                }
                _ = first_probe.notified() => { pipeline.request_idr(); }
                _ = kill.notified() => {
                    tx.bye(bye::NORMAL, "Desconectado pelo computador.").await;
                    linger = false;
                    break;
                }
                _ = tick.tick() => {
                    if last_rx.elapsed() > Duration::from_secs(4) { end_msg = "O aparelho parou de responder.".into(); break; }
                    if !pipeline.is_healthy() {
                        let why = pipeline.ctl.failed.lock().unwrap().clone().unwrap_or_else(|| "a tela virtual foi fechada".into());
                        tx.send(&Message::Status { code: status::DISPLAY_FAILED, message: why.clone() }).await.ok();
                        tx.bye(bye::ERROR, &why).await;
                        end_msg = why; linger = false; break;
                    }
                    tx.send(&Message::Ping(now_us())).await?;
                    let st = &pipeline.sender.stats;
                    let (b, f) = (st.bytes.load(Ordering::Relaxed), st.frames.load(Ordering::Relaxed));
                    let dt = last_stats.2.elapsed().as_secs_f32().max(0.001);
                    let mbps = (b - last_stats.0) as f32 * 8.0 / 1e6 / dt;
                    let fps = (f - last_stats.1) as f32 / dt;
                    last_stats = (b, f, Instant::now());
                    let enc = pipeline.ctl.encoder_name.lock().unwrap().clone();
                    self.update_ui(|s| { s.mbps = mbps; s.fps_now = fps; s.encoder = enc; });
                }
            }
        }

        // ---- teardown ----
        if let Some(c) = &comp {
            touches.release_all(c);
        }
        pads.clear();
        if let Some(a) = audio.take() {
            tokio::task::spawn_blocking(move || drop(a)).await.ok();
        }
        {
            let mut b = self.binding.lock().unwrap();
            if b.as_ref().is_some_and(|x| x.session_id == session_id) {
                *b = None;
            }
        }
        let linger_secs = self.cfg.lock().unwrap().linger_secs;
        if linger && linger_secs > 0 && pipeline.is_healthy() {
            pipeline.pause();
            let token = {
                let mut s = self.linger_seq.lock().unwrap();
                *s += 1;
                *s
            };
            let old = self.lingering.lock().unwrap().replace(Lingering { pipeline, client_fp: client_fp.to_string(), token });
            if let Some(o) = old {
                tokio::task::spawn_blocking(move || drop(o));
            }
            info!(linger_secs, "aparelho sumiu: mantendo a tela virtual por alguns segundos");
            let d = self.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(linger_secs)).await;
                let l = {
                    let mut g = d.lingering.lock().unwrap();
                    if g.as_ref().is_some_and(|l| l.token == token) { g.take() } else { None }
                };
                if let Some(l) = l {
                    info!("padwing virtual removida após espera");
                    tokio::task::spawn_blocking(move || drop(l)).await.ok();
                    if d.active.lock().unwrap().is_none() {
                        d.set_idle("");
                    }
                }
            });
            self.update_ui(|s| { s.phase = "lingering".into(); s.message = end_msg.clone(); s.mbps = 0.0; s.fps_now = 0.0; });
        } else {
            tokio::task::spawn_blocking(move || drop(pipeline)).await.ok();
            self.set_idle(&end_msg);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn make_pipeline(
        self: Arc<Self>,
        client_fp: &str,
        device_name: &str,
        width: u32,
        height: u32,
        dpi: u16,
        refresh_hz: u16,
        mask: u8,
        profile: u8,
        tv: bool,
    ) -> Result<VideoPipeline> {
        let cfg = self.cfg.lock().unwrap().clone();
        let width = width.clamp(320, 7680) & !1;
        let height = height.clamp(240, 4320) & !1;
        // Reuse the lingering screen of the same tablet (windows stay put).
        let reuse = {
            let mut g = self.lingering.lock().unwrap();
            match g.as_ref() {
                Some(l) if l.client_fp == client_fp && l.pipeline.params.width == width && l.pipeline.params.height == height && l.pipeline.is_healthy() => g.take(),
                _ => None,
            }
        };
        if let Some(l) = reuse {
            info!("reaproveitando a tela virtual");
            return Ok(l.pipeline);
        }
        let stale = self.lingering.lock().unwrap().take();
        if let Some(l) = stale {
            tokio::task::spawn_blocking(move || drop(l)).await.ok();
        }
        let comp = self.compositor()?;
        let codec = pick_codec(&self.codecs, mask, &cfg.codec, &cfg.encoder);
        let mut fps = cfg.max_fps.min(refresh_hz.max(30) as u32).clamp(15, 120);
        // Software encoding (no usable GPU encoder): 30 fps keeps the CPU cost sane.
        let hardware = cfg.encoder != "software" && self.codecs.iter().any(|(c, hw)| *c == codec && *hw);
        if !hardware {
            fps = fps.min(30);
        }
        let pp = profile_params(profile, width, height, fps, tv);
        let scale = if cfg.scale > 0.0 {
            cfg.scale
        } else {
            ((dpi as f64 / 160.0) * 4.0).round().clamp(4.0, 12.0) / 4.0
        };
        let params = PipelineParams {
            width,
            height,
            scale,
            fps,
            codec,
            quality: pp.cq,
            max_bitrate: pp.max_bitrate,
            backend: cfg.encoder.clone(),
            description: format!("Padwing — {device_name}"),
            position: cfg.position,
            high_quality: tv,
        };
        let socket = self.socket.clone();
        tokio::task::spawn_blocking(move || VideoPipeline::start(&comp, socket, params)).await?
    }

    #[allow(clippy::too_many_arguments)]
    async fn pair(
        &self,
        rx: &mut MsgReader,
        tx: &mut MsgWriter,
        client_fp: &str,
        client_fp_raw: &[u8; 32],
        nonce: &[u8; 16],
        device_name: &str,
        model: &str,
    ) -> Result<bool> {
        let pin = padwing_proto::crypto::random_pin();
        let deadline = Instant::now() + Duration::from_secs(60);
        info!(device_name, "pareamento solicitado");
        self.update_ui(|s| {
            s.phase = "pairing".into();
            s.pin = pin.clone();
            s.pin_seconds_left = 60;
        });
        crate::notify::send(
            "Parear aparelho",
            &format!("Digite {} {} em “{}”.", &pin[..3], &pin[3..], device_name),
            true,
        );
        let expected = padwing_proto::crypto::pair_proof(&pin, nonce, &self.id.fingerprint, client_fp_raw);
        let mut left = 3u8;
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                m = rx.next() => {
                    match m? {
                        Message::PairProof { hmac } => {
                            if padwing_proto::crypto::proof_matches(&hmac, &expected) {
                                {
                                    let mut p = self.paired.lock().unwrap();
                                    p.add(client_fp, device_name, model);
                                    p.save()?;
                                }
                                tx.send(&Message::PairResult { ok: true, attempts_left: left }).await?;
                                info!(device_name, "aparelho pareado");
                                crate::notify::close_pairing();
                                return Ok(true);
                            }
                            left -= 1;
                            tx.send(&Message::PairResult { ok: false, attempts_left: left }).await?;
                            if left == 0 {
                                tx.bye(bye::PAIRING_FAILED, "Código incorreto três vezes.").await;
                                crate::notify::close_pairing();
                                return Ok(false);
                            }
                        }
                        Message::Ping(t) => tx.send(&Message::Pong { echoed: t, responder: now_us() }).await?,
                        Message::Bye { .. } => { crate::notify::close_pairing(); return Ok(false); }
                        _ => {}
                    }
                }
                _ = tick.tick() => {
                    let left_s = deadline.saturating_duration_since(Instant::now()).as_secs() as u32;
                    self.update_ui(|s| s.pin_seconds_left = left_s);
                    if left_s == 0 {
                        tx.bye(bye::PAIRING_FAILED, "O código expirou. Tente conectar de novo.").await;
                        crate::notify::close_pairing();
                        return Ok(false);
                    }
                    if self.active.lock().unwrap().as_ref().map(|a| a.client_fp.as_str()) != Some(client_fp) {
                        return Ok(false);
                    }
                }
            }
        }
    }
}

/// Codec choice: what the tablet decodes in hardware ∩ what we encode.
fn pick_codec(avail: &[(Codec, bool)], mask: u8, pref: &str, backend: &str) -> Codec {
    let hw_ok = backend != "software";
    let has = |c: Codec, m: u8| mask & m != 0 && avail.iter().any(|(a, hw)| *a == c && (*hw && hw_ok));
    match pref {
        "h264" => return Codec::H264,
        "hevc" if has(Codec::Hevc, codec_mask::HEVC) => return Codec::Hevc,
        _ => {}
    }
    if has(Codec::Hevc, codec_mask::HEVC) {
        Codec::Hevc
    } else {
        Codec::H264
    }
}

/// Touch points the compositor currently believes are down, so none is left
/// pressed. A point left down makes Plasma treat every mouse move on that
/// screen as a drag (rubber-band selection from where the touch landed).
#[derive(Default)]
struct Touches {
    held: u32,
}

impl Touches {
    /// wl_touch.cancel is not enough: Qt keeps the mouse press it synthesized
    /// from the touch. Every point that goes away is lifted with touch_up.
    fn inject(&mut self, c: &Compositor, p: &VideoPipeline, evs: &[InputEvent]) {
        let Some(g) = p.output.geometry() else { return };
        let map = |x: u16, y: u16| {
            (
                g.x as f64 + x as f64 / 65535.0 * g.width as f64,
                g.y as f64 + y as f64 / 65535.0 * g.height as f64,
            )
        };
        let mut any = false;
        for e in evs {
            let id = e.id as u32;
            if id >= 32 {
                continue;
            }
            let bit = 1u32 << id;
            let (x, y) = map(e.x, e.y);
            match e.kind {
                input_kind::DOWN => {
                    if self.held & bit != 0 {
                        c.touch_up(id);
                    }
                    c.touch_down(id, x, y);
                    self.held |= bit;
                }
                input_kind::MOVE if self.held & bit != 0 => c.touch_motion(id, x, y),
                input_kind::UP | input_kind::CANCEL if self.held & bit != 0 => {
                    c.touch_motion(id, x, y);
                    c.touch_up(id);
                    self.held &= !bit;
                }
                _ => continue,
            }
            any = true;
        }
        if any {
            c.touch_frame();
        }
    }

    fn release_all(&mut self, c: &Compositor) {
        if self.held == 0 {
            return;
        }
        for id in 0..32 {
            if self.held & (1 << id) != 0 {
                c.touch_up(id);
            }
        }
        self.held = 0;
        c.touch_frame();
    }
}

/// Bitrate ceiling adaptation from client loss reports (§6).
struct Abr {
    cap: u32,
    max: u32,
    clean: u32,
    rtt_us: u64,
}

impl Abr {
    fn new(max: u32) -> Self {
        Self { cap: max, max, clean: 0, rtt_us: 5000 }
    }
    fn update(&mut self, received: u32, recovered: u32, dropped: u32) -> Option<u32> {
        let loss = if received > 0 { recovered as f64 / received as f64 } else { 0.0 };
        let old = self.cap;
        if loss > 0.02 || dropped > 0 {
            self.cap = ((self.cap as f64 * 0.85) as u32).max(3_000_000);
            self.clean = 0;
        } else {
            self.clean += 1;
            if self.clean >= 5 {
                self.cap = ((self.cap as f64 * 1.05) as u32).min(self.max);
            }
        }
        (self.cap != old).then_some(self.cap)
    }
}

pub struct MsgReader {
    rd: ReadHalf<TlsStream<TcpStream>>,
    dec: FrameDecoder,
    buf: Box<[u8; 16384]>,
}

impl MsgReader {
    fn new(rd: ReadHalf<TlsStream<TcpStream>>) -> Self {
        Self { rd, dec: FrameDecoder::default(), buf: Box::new([0; 16384]) }
    }
    /// Cancel-safe: partial data stays in the decoder.
    async fn next(&mut self) -> Result<Message> {
        loop {
            if let Some(m) = self.dec.next()? {
                return Ok(m);
            }
            let n = self.rd.read(&mut self.buf[..]).await?;
            if n == 0 {
                bail!("conexão fechada");
            }
            self.dec.push(&self.buf[..n]);
        }
    }
}

pub struct MsgWriter {
    wr: WriteHalf<TlsStream<TcpStream>>,
}

impl MsgWriter {
    async fn send(&mut self, m: &Message) -> Result<()> {
        let b = m.to_bytes();
        self.wr.write_all(&b).await?;
        self.wr.flush().await?;
        Ok(())
    }
    async fn bye(&mut self, reason: u8, message: &str) {
        let _ = tokio::time::timeout(
            Duration::from_secs(1),
            self.send(&Message::Bye { reason, message: message.to_string() }),
        )
        .await;
        let _ = self.wr.shutdown().await;
    }
}

fn set_buffers(s: &UdpSocket, size: i32) {
    use std::os::fd::AsRawFd;
    for opt in [libc::SO_SNDBUF, libc::SO_RCVBUF] {
        unsafe {
            libc::setsockopt(
                s.as_raw_fd(),
                libc::SOL_SOCKET,
                opt,
                &size as *const i32 as *const libc::c_void,
                std::mem::size_of::<i32>() as libc::socklen_t,
            );
        }
    }
    // Mark video packets as interactive video (DSCP AF41) for Wi-Fi WMM.
    let tos: i32 = 0x88;
    unsafe {
        libc::setsockopt(
            s.as_raw_fd(),
            libc::IPPROTO_IP,
            libc::IP_TOS,
            &tos as *const i32 as *const libc::c_void,
            std::mem::size_of::<i32>() as libc::socklen_t,
        );
    }
}
