//! Shared test vectors (docs/test-vectors/v1.json), checked by the Rust and
//! Kotlin test suites. Regenerate with PADWING_WRITE_VECTORS=1 cargo test -p padwing-proto.

use serde_json::{json, Value};
use padwing_proto::control::InputEvent;
use padwing_proto::crypto::{pair_proof, AudioCipher, VideoCipher};
use padwing_proto::video::{fragment_count, write_fragment, Header, FLAG_KEYFRAME, MAX_DATAGRAM};
use padwing_proto::Message;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn messages() -> Vec<(&'static str, Message)> {
    vec![
        (
            "hello",
            Message::Hello {
                version: 1,
                device_name: "Tablet ção".into(),
                model: "SM-X710".into(),
                width: 2560,
                height: 1600,
                dpi: 320,
                refresh_hz: 120,
                codec_mask: 3,
                profile: 1,
                client_kind: 0,
                caps: 0,
            },
        ),
        (
            "hello_tv",
            Message::Hello {
                version: 1,
                device_name: "TV Samsung".into(),
                model: "QN55QN83BAGXZD".into(),
                width: 1920,
                height: 1080,
                dpi: 160,
                refresh_hz: 60,
                codec_mask: 3,
                profile: 0,
                client_kind: padwing_proto::control::caps::KIND_TV,
                caps: padwing_proto::control::caps::AUDIO_PCM | padwing_proto::control::caps::GAMEPAD,
            },
        ),
        ("gamepad_attach", Message::GamepadAttach { index: 0, present: true, name: "Xbox Wireless Controller".into() }),
        (
            "gamepad_state",
            Message::GamepadState { index: 0, buttons: 0x0000_9001, axes: [-32767, 0, 1234, -1234, 32767, 0], time_us: 1_000_000 },
        ),
        (
            "audio_config",
            Message::AudioConfig {
                generation: 2,
                codec: padwing_proto::control::audio_codec::PCM_S16LE,
                sample_rate: 48_000,
                channels: 2,
                frame_samples: 240,
                audio_key: [0x22; 32],
            },
        ),
        ("pair_proof", Message::PairProof { hmac: [0xab; 32] }),
        ("request_idr", Message::RequestIdr),
        (
            "stats",
            Message::Stats {
                frames_received: 60,
                frames_dropped: 1,
                packets_received: 900,
                packets_recovered: 12,
                decode_us_div10: 250,
                latency_ms: 31,
            },
        ),
        (
            "input",
            Message::Input(vec![
                InputEvent { kind: 0, id: 0, x: 0, y: 65535 },
                InputEvent { kind: 1, id: 1, x: 32768, y: 100 },
            ]),
        ),
        ("set_profile", Message::SetProfile(2)),
        ("display_changed", Message::DisplayChanged { width: 1600, height: 2560 }),
        (
            "welcome",
            Message::Welcome {
                version: 1,
                host_name: "archpc".into(),
                host_id: "1191d2c8-d4d9-4646-bbb5-f4d85cd04871".into(),
                paired: false,
                pair_nonce: [7; 16],
            },
        ),
        ("pair_result", Message::PairResult { ok: false, attempts_left: 2 }),
        (
            "stream_config",
            Message::StreamConfig {
                generation: 3,
                codec: 1,
                width: 2560,
                height: 1600,
                fps: 60,
                max_bitrate: 24_000_000,
                video_key: [0x11; 32],
                session_id: 0xdeadbeef,
            },
        ),
        ("status", Message::Status { code: 1, message: "Falha na tela".into() }),
        ("ping", Message::Ping(1_234_567_890_123)),
        ("pong", Message::Pong { echoed: 1, responder: 2 }),
        ("bye", Message::Bye { reason: 2, message: "ocupado".into() }),
    ]
}

fn build() -> Value {
    let msgs: Vec<Value> = messages().into_iter().map(|(n, m)| json!({"name": n, "hex": hex(&m.to_bytes())})).collect();

    // Video: one keyframe of 3000 bytes split into fragments.
    let key = [0x42u8; 32];
    let gen = 5u16;
    let frame_id = 9u32;
    let plain: Vec<u8> = (0..3000u32).map(|i| (i * 31 % 251) as u8).collect();
    let mut sealed = plain.clone();
    VideoCipher::new(&key).seal(gen, frame_id, FLAG_KEYFRAME, &mut sealed);
    let base = Header { generation: gen, frame_id, flags: FLAG_KEYFRAME, capture_us: 777, ..Default::default() };
    let mut buf = [0u8; MAX_DATAGRAM];
    let packets: Vec<String> = (0..fragment_count(sealed.len()))
        .map(|i| {
            let n = write_fragment(&base, &sealed, i, &mut buf);
            hex(&buf[..n])
        })
        .collect();

    // Audio: one 5 ms PCM frame.
    let akey = [0x33u8; 32];
    let pcm: Vec<u8> = (0..960u32).map(|i| (i * 7 % 256) as u8).collect();
    let audio_packet = padwing_proto::video::encode_audio(&AudioCipher::new(&akey), 2, 77, 4321, &pcm);

    let proof = pair_proof("123456", &[1; 16], &[2; 32], &[3; 32]);
    json!({
        "version": 1,
        "messages": msgs,
        "video": {
            "key": hex(&key),
            "generation": gen,
            "frame_id": frame_id,
            "plaintext": hex(&plain),
            "packets": packets,
            "probe_session_1234": hex(&padwing_proto::video::encode_probe(1234)),
            "nack_gen5_frame9_1_3": hex(&padwing_proto::video::encode_nack(5, 9, &[1, 3])),
            "discover": hex(&padwing_proto::video::encode_discover()),
            "announce": hex(&padwing_proto::video::encode_announce(&padwing_proto::video::Announce {
                id: "1191d2c8-d4d9-4646-bbb5-f4d85cd04871".into(),
                name: "archpc ção".into(),
                fp: "0123456789abcdef".into(),
                port: 47800,
            })),
        },
        "audio": {"key": hex(&akey), "generation": 2, "seq": 77, "capture_us": 4321, "plaintext": hex(&pcm), "packet": hex(&audio_packet)},
        "pairing": {"pin": "123456", "nonce": hex(&[1; 16]), "host_fp": hex(&[2; 32]), "client_fp": hex(&[3; 32]), "proof": hex(&proof)},
    })
}

#[test]
fn vectors_match_file() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../docs/test-vectors/v1.json");
    let v = build();
    if std::env::var("PADWING_WRITE_VECTORS").is_ok() {
        std::fs::create_dir_all(std::path::Path::new(path).parent().unwrap()).unwrap();
        std::fs::write(path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
    }
    let on_disk: Value = serde_json::from_str(&std::fs::read_to_string(path).expect("rode com PADWING_WRITE_VECTORS=1")).unwrap();
    assert_eq!(on_disk, v, "wire format changed: regenerate the vectors and update docs/protocol.md");
}
