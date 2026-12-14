//! Developer tool: behaves like the tablet (TLS, pairing, UDP reassembly,
//! NACK, stats) to test the daemon end to end on one machine.
//!
//!   padwing --test-client [host] [seconds]
//! env: LOSS=0.02 (simulated packet loss), DUMP=file (write the stream),
//!      MOVE=1 (move the pointer on the tablet screen to create damage),
//!      SIZE=1920x1200

use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use padwing_proto::control::{codec_mask, FrameDecoder};
use padwing_proto::video::{Reassembler, RxEvent};
use padwing_proto::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn now_us() -> u64 {
    padwing_display::capture::monotonic_us()
}

fn client_identity() -> Result<(Vec<u8>, Vec<u8>)> {
    let dir = crate::config::data_dir().join("test-client");
    std::fs::create_dir_all(&dir)?;
    let (c, k) = (dir.join("cert.der"), dir.join("key.der"));
    if let (Ok(cert), Ok(key)) = (std::fs::read(&c), std::fs::read(&k)) {
        return Ok((cert, key));
    }
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
    let params = rcgen::CertificateParams::new(vec!["tablet".into()])?;
    let cert = params.self_signed(&key)?;
    std::fs::write(&c, cert.der())?;
    std::fs::write(&k, key.serialize_der())?;
    Ok((cert.der().to_vec(), key.serialize_der()))
}

async fn pin_from_daemon() -> Result<String> {
    let conn = zbus::Connection::session().await?;
    let p = crate::dbus::DaemonProxy::new(&conn).await?;
    for _ in 0..50 {
        let st: serde_json::Value = serde_json::from_str(&p.state().await?)?;
        if let Some(pin) = st["pin"].as_str() {
            if pin.len() == 6 {
                return Ok(pin.to_string());
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("PIN não apareceu no D-Bus")
}

pub fn run(args: &[String]) -> Result<()> {
    let host = args.first().cloned().unwrap_or_else(|| "127.0.0.1".into());
    let secs: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(10);
    let loss: f64 = std::env::var("LOSS").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let (w, h) = std::env::var("SIZE")
        .ok()
        .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))))
        .unwrap_or((1920u32, 1200u32));
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    rt.block_on(async move {
        let (cert, key) = client_identity()?;
        let my_fp = padwing_proto::crypto::fingerprint(&cert);
        let cfg = crate::tls::client_config(cert, key)?;
        let addr: SocketAddr = format!("{host}:{}", padwing_proto::CONTROL_PORT).parse()?;
        let tcp = tokio::net::TcpStream::connect(addr).await.context("conectar")?;
        tcp.set_nodelay(true)?;
        let conn = tokio_rustls::TlsConnector::from(cfg);
        let tls = conn.connect(rustls::pki_types::ServerName::try_from("padwing.local")?.to_owned(), tcp).await?;
        let host_fp = {
            let (_, c) = tls.get_ref();
            padwing_proto::crypto::fingerprint(c.peer_certificates().unwrap()[0].as_ref())
        };
        let (mut rd, mut wr) = tokio::io::split(tls);
        let mut dec = FrameDecoder::default();
        let mut buf = vec![0u8; 16384];
        macro_rules! send {
            ($m:expr) => {{
                wr.write_all(&$m.to_bytes()).await?;
                wr.flush().await?;
            }};
        }
        macro_rules! recv {
            () => {{
                loop {
                    if let Some(m) = dec.next()? {
                        break m;
                    }
                    let n = rd.read(&mut buf).await?;
                    if n == 0 {
                        bail!("conexão fechada");
                    }
                    dec.push(&buf[..n]);
                }
            }};
        }
        let t0 = Instant::now();
        send!(Message::Hello {
            client_kind: 0,
            caps: 0,
            version: 1,
            device_name: "Tablet de teste".into(),
            model: "test-client".into(),
            width: w,
            height: h,
            dpi: 240,
            refresh_hz: 60,
            codec_mask: codec_mask::H264 | codec_mask::HEVC,
            profile: 0,
        });
        let m = recv!();
        let Message::Welcome { paired, pair_nonce, host_name, .. } = m else { bail!("esperava Welcome: {m:?}") };
        println!("Welcome de {host_name}, pareado={paired}");
        if !paired {
            let pin = match std::env::var("PIN") {
                Ok(p) => p,
                Err(_) => pin_from_daemon().await?,
            };
            println!("enviando PIN {pin}");
            send!(Message::PairProof { hmac: padwing_proto::crypto::pair_proof(&pin, &pair_nonce, &host_fp, &my_fp) });
            let m = recv!();
            println!("{m:?}");
            if !matches!(m, Message::PairResult { ok: true, .. }) {
                bail!("pareamento falhou");
            }
        }
        let m = recv!();
        let Message::StreamConfig { generation, codec, width, height, fps, video_key, session_id, max_bitrate } = m else {
            bail!("esperava StreamConfig: {m:?}")
        };
        println!("StreamConfig gen={generation} codec={codec} {width}x{height}@{fps} max={max_bitrate} ({:?})", t0.elapsed());

        let udp = Arc::new(UdpSocket::bind("0.0.0.0:0")?);
        udp.set_read_timeout(Some(Duration::from_millis(5)))?;
        let host_udp: SocketAddr = format!("{host}:{}", padwing_proto::VIDEO_PORT).parse()?;
        let probe = padwing_proto::video::encode_probe(session_id);
        udp.send_to(&probe, host_udp)?;

        // UDP on a blocking thread, events back through a channel.
        let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel::<RxEvent>();
        let u2 = udp.clone();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop2 = stop.clone();
        let stats = Arc::new(std::sync::Mutex::new((0u32, 0u32, 0u32, 0u32, 0u64, 0u64)));
        let st2 = stats.clone();
        let mut dump = std::env::var("DUMP").ok().map(|p| std::fs::File::create(p).unwrap());
        let rx_thread = std::thread::spawn(move || {
            let mut r = Reassembler::new(&video_key, generation);
            let mut b = [0u8; 2048];
            let mut evs = Vec::new();
            let mut got_video = false;
            let mut last_probe = Instant::now();
            let mut seed = 0x1234_5678_u64;
            while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
                if !got_video && last_probe.elapsed() > Duration::from_millis(250) {
                    let _ = u2.send_to(&probe, host_udp);
                    last_probe = Instant::now();
                }
                match u2.recv_from(&mut b) {
                    Ok((n, _)) => {
                        got_video = true;
                        seed ^= seed << 13;
                        seed ^= seed >> 7;
                        seed ^= seed << 17;
                        if loss > 0.0 && (seed % 10_000) as f64 / 10_000.0 < loss {
                            continue;
                        }
                        r.push(&b[..n], now_us(), &mut evs);
                    }
                    Err(_) => {}
                }
                r.poll(now_us(), &mut evs);
                for e in evs.drain(..) {
                    match &e {
                        RxEvent::Nack { frame_id, missing } => {
                            let _ = u2.send_to(&padwing_proto::video::encode_nack(generation, *frame_id, missing), host_udp);
                        }
                        RxEvent::Frame { data, capture_us, keyframe, .. } => {
                            if let Some(d) = dump.as_mut() {
                                use std::io::Write;
                                let _ = d.write_all(data);
                            }
                            let lat = (now_us() as u32).wrapping_sub(*capture_us) as u64;
                            let mut s = st2.lock().unwrap();
                            s.0 += 1;
                            s.4 += lat;
                            s.5 += data.len() as u64;
                            if *keyframe {
                                println!("  IDR {} bytes, latência captura→remontagem {:.1} ms", data.len(), lat as f64 / 1000.0);
                            }
                        }
                        RxEvent::RequestIdr => {}
                    }
                    let _ = ev_tx.send(e);
                }
                let mut s = st2.lock().unwrap();
                s.1 = r.stats_dropped;
                s.2 = r.stats_packets;
                s.3 = r.stats_recovered;
            }
        });

        // Optional pointer motion to generate damage.
        let mover = if std::env::var("MOVE").is_ok() {
            let comp = padwing_display::Compositor::connect()?;
            let stop3 = stop.clone();
            Some(std::thread::spawn(move || {
                let start = Instant::now();
                std::thread::sleep(Duration::from_millis(300));
                let geo = comp
                    .outputs()
                    .into_iter()
                    .find(|(n, _)| n == "Virtual-Padwing")
                    .map(|(_, g)| g);
                let Some(g) = geo else { return };
                while !stop3.load(std::sync::atomic::Ordering::Relaxed) {
                    let t = start.elapsed().as_secs_f64();
                    comp.pointer_absolute(
                        g.x as f64 + g.width as f64 * (0.5 + 0.35 * t.cos()),
                        g.y as f64 + g.height as f64 * (0.5 + 0.35 * (1.3 * t).sin()),
                    );
                    comp.flush();
                    std::thread::sleep(Duration::from_millis(8));
                }
            }))
        } else {
            None
        };

        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let end = Instant::now() + Duration::from_secs(secs);
        let mut last = (0u32, 0u32, 0u32, 0u32, 0u64, 0u64);
        let mut rtt_ms = 0.0;
        loop {
            tokio::select! {
                n = rd.read(&mut buf) => {
                    let n = n?;
                    if n == 0 { println!("host fechou"); break; }
                    dec.push(&buf[..n]);
                    while let Some(m) = dec.next()? {
                        match m {
                            Message::Ping(t) => send!(Message::Pong { echoed: t, responder: now_us() }),
                            Message::Pong { echoed, .. } => rtt_ms = (now_us() - echoed) as f64 / 1000.0,
                            Message::Bye { message, .. } => { println!("Bye: {message}"); stop.store(true, std::sync::atomic::Ordering::Relaxed); }
                            other => println!("<- {other:?}"),
                        }
                    }
                }
                Some(e) = ev_rx.recv() => {
                    if matches!(e, RxEvent::RequestIdr) { println!("  pedindo IDR"); send!(Message::RequestIdr); }
                }
                _ = tick.tick() => {
                    if Instant::now() >= end { break; }
                    send!(Message::Ping(now_us()));
                    let s = *stats.lock().unwrap();
                    let frames = s.0 - last.0;
                    let lat = if frames > 0 { (s.4 - last.4) as f64 / frames as f64 / 1000.0 } else { 0.0 };
                    println!(
                        "quadros {:>3}/s | {:>6.2} Mbit/s | perdidos {} | pacotes {} recuperados {} | latência {:.1} ms | rtt {:.1} ms",
                        frames, (s.5 - last.5) as f64 * 8.0 / 1e6, s.1 - last.1, s.2 - last.2, s.3 - last.3, lat, rtt_ms
                    );
                    send!(Message::Stats {
                        frames_received: frames,
                        frames_dropped: s.1 - last.1,
                        packets_received: s.2 - last.2,
                        packets_recovered: s.3 - last.3,
                        decode_us_div10: 0,
                        latency_ms: lat as u16,
                    });
                    last = s;
                }
            }
            if stop.load(std::sync::atomic::Ordering::Relaxed) { break; }
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = send_bye(&mut wr).await;
        let _ = rx_thread.join();
        if let Some(m) = mover { let _ = m.join(); }
        let s = *stats.lock().unwrap();
        println!("total: {} quadros, {} perdidos, {} pacotes, {} recuperados", s.0, s.1, s.2, s.3);
        Ok(())
    })
}

async fn send_bye<W: AsyncWriteExt + Unpin>(wr: &mut W) -> Result<()> {
    wr.write_all(&Message::Bye { reason: 0, message: "fim do teste".into() }.to_bytes()).await?;
    wr.flush().await?;
    Ok(())
}
