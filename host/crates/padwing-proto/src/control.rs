//! Control channel messages (TLS stream), §3 of the protocol.

use crate::wire::{Reader, Writer};
use crate::{ProtoError, Result};

pub const MAX_FRAME: usize = 1 << 20;

pub mod codec_mask {
    pub const H264: u8 = 1;
    pub const HEVC: u8 = 2;
    pub const AV1: u8 = 4;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputEvent {
    /// 0 down, 1 move, 2 up, 3 cancel
    pub kind: u8,
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

pub mod input_kind {
    pub const DOWN: u8 = 0;
    pub const MOVE: u8 = 1;
    pub const UP: u8 = 2;
    pub const CANCEL: u8 = 3;
}

pub mod bye {
    pub const NORMAL: u8 = 0;
    pub const PAIRING_FAILED: u8 = 1;
    pub const BUSY: u8 = 2;
    pub const ERROR: u8 = 3;
    pub const VERSION: u8 = 4;
    pub const REJECTED: u8 = 5;
}

/// Client kinds and capability bits of the `Hello` extension.
pub mod caps {
    pub const KIND_TABLET: u8 = 0;
    pub const KIND_TV: u8 = 1;
    pub const AUDIO_PCM: u8 = 1;
    pub const GAMEPAD: u8 = 2;
}

pub mod audio_codec {
    pub const PCM_S16LE: u8 = 0;
}

pub mod status {
    pub const INFO: u8 = 0;
    pub const DISPLAY_FAILED: u8 = 1;
    pub const ENCODER_FAILED: u8 = 2;
    pub const PAUSED: u8 = 3;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    // client -> host
    Hello {
        version: u16,
        device_name: String,
        model: String,
        width: u32,
        height: u32,
        dpi: u16,
        refresh_hz: u16,
        codec_mask: u8,
        profile: u8,
        /// Optional extension (§3.1): 0 tablet, 1 TV. Absent = 0.
        client_kind: u8,
        /// Optional extension (§3.1): `caps::*` bits. Absent = 0.
        caps: u8,
    },
    PairProof { hmac: [u8; 32] },
    RequestIdr,
    Stats {
        frames_received: u32,
        frames_dropped: u32,
        packets_received: u32,
        packets_recovered: u32,
        decode_us_div10: u16,
        latency_ms: u16,
    },
    Input(Vec<InputEvent>),
    SetProfile(u8),
    DisplayChanged { width: u32, height: u32 },
    /// A controller appeared (`present = true`) or went away on the client.
    GamepadAttach { index: u8, present: bool, name: String },
    /// Full state of one controller (§3.4).
    GamepadState { index: u8, buttons: u32, axes: [i16; 6], time_us: u64 },
    // host -> client
    Welcome { version: u16, host_name: String, host_id: String, paired: bool, pair_nonce: [u8; 16] },
    PairResult { ok: bool, attempts_left: u8 },
    StreamConfig {
        generation: u16,
        codec: u8,
        width: u32,
        height: u32,
        fps: u16,
        max_bitrate: u32,
        video_key: [u8; 32],
        session_id: u32,
    },
    Status { code: u8, message: String },
    /// Sent before `StreamConfig` when the client asked for audio (§3.2, §5.4).
    AudioConfig { generation: u16, codec: u8, sample_rate: u32, channels: u8, frame_samples: u16, audio_key: [u8; 32] },
    // both
    Ping(u64),
    Pong { echoed: u64, responder: u64 },
    Bye { reason: u8, message: String },
    /// Unknown type, kept for forward compatibility.
    Unknown(u8),
}

impl Message {
    pub fn type_id(&self) -> u8 {
        match self {
            Message::Hello { .. } => 0x01,
            Message::PairProof { .. } => 0x03,
            Message::RequestIdr => 0x05,
            Message::Stats { .. } => 0x06,
            Message::Input(_) => 0x07,
            Message::Ping(_) => 0x08,
            Message::Pong { .. } => 0x09,
            Message::SetProfile(_) => 0x0A,
            Message::Bye { .. } => 0x0B,
            Message::DisplayChanged { .. } => 0x0D,
            Message::GamepadAttach { .. } => 0x10,
            Message::GamepadState { .. } => 0x11,
            Message::AudioConfig { .. } => 0x85,
            Message::Welcome { .. } => 0x81,
            Message::PairResult { .. } => 0x82,
            Message::StreamConfig { .. } => 0x83,
            Message::Status { .. } => 0x84,
            Message::Unknown(t) => *t,
        }
    }

    /// Appends the framed message (length + type + payload) to `out`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        let start = out.len();
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.push(self.type_id());
        let mut w = Writer(out);
        match self {
            Message::Hello {
                version,
                device_name,
                model,
                width,
                height,
                dpi,
                refresh_hz,
                codec_mask,
                profile,
                client_kind,
                caps,
            } => {
                w.u16(*version)
                    .str(device_name)
                    .str(model)
                    .u32(*width)
                    .u32(*height)
                    .u16(*dpi)
                    .u16(*refresh_hz)
                    .u8(*codec_mask)
                    .u8(*profile);
                // The extension is written only when used, so tablet bytes stay as before.
                if *client_kind != 0 || *caps != 0 {
                    w.u8(*client_kind).u8(*caps);
                }
            }
            Message::GamepadAttach { index, present, name } => {
                w.u8(*index).u8(*present as u8).str(name);
            }
            Message::GamepadState { index, buttons, axes, time_us } => {
                w.u8(*index).u32(*buttons);
                for a in axes {
                    w.u16(*a as u16);
                }
                w.u64(*time_us);
            }
            Message::AudioConfig { generation, codec, sample_rate, channels, frame_samples, audio_key } => {
                w.u16(*generation).u8(*codec).u32(*sample_rate).u8(*channels).u16(*frame_samples).bytes(audio_key);
            }
            Message::PairProof { hmac } => {
                w.bytes(hmac);
            }
            Message::RequestIdr | Message::Unknown(_) => {}
            Message::Stats {
                frames_received,
                frames_dropped,
                packets_received,
                packets_recovered,
                decode_us_div10,
                latency_ms,
            } => {
                w.u32(*frames_received)
                    .u32(*frames_dropped)
                    .u32(*packets_received)
                    .u32(*packets_recovered)
                    .u16(*decode_us_div10)
                    .u16(*latency_ms);
            }
            Message::Input(ev) => {
                let n = ev.len().min(255);
                w.u8(n as u8);
                for e in &ev[..n] {
                    w.u8(e.kind).u8(e.id).u16(e.x).u16(e.y);
                }
            }
            Message::SetProfile(p) => {
                w.u8(*p);
            }
            Message::DisplayChanged { width, height } => {
                w.u32(*width).u32(*height);
            }
            Message::Welcome { version, host_name, host_id, paired, pair_nonce } => {
                w.u16(*version).str(host_name).str(host_id).u8(*paired as u8).bytes(pair_nonce);
            }
            Message::PairResult { ok, attempts_left } => {
                w.u8(*ok as u8).u8(*attempts_left);
            }
            Message::StreamConfig { generation, codec, width, height, fps, max_bitrate, video_key, session_id } => {
                w.u16(*generation)
                    .u8(*codec)
                    .u32(*width)
                    .u32(*height)
                    .u16(*fps)
                    .u32(*max_bitrate)
                    .bytes(video_key)
                    .u32(*session_id);
            }
            Message::Status { code, message } => {
                w.u8(*code).str(message);
            }
            Message::Ping(t) => {
                w.u64(*t);
            }
            Message::Pong { echoed, responder } => {
                w.u64(*echoed).u64(*responder);
            }
            Message::Bye { reason, message } => {
                w.u8(*reason).str(message);
            }
        }
        let len = (out.len() - start - 4) as u32;
        out[start..start + 4].copy_from_slice(&len.to_le_bytes());
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(64);
        self.encode(&mut v);
        v
    }

    /// Decodes one message body (type + payload, without the length prefix).
    pub fn decode(body: &[u8]) -> Result<Message> {
        let mut r = Reader::new(body);
        let t = r.u8()?;
        Ok(match t {
            0x01 => Message::Hello {
                version: r.u16()?,
                device_name: r.str()?,
                model: r.str()?,
                width: r.u32()?,
                height: r.u32()?,
                dpi: r.u16()?,
                refresh_hz: r.u16()?,
                codec_mask: r.u8()?,
                profile: r.u8().unwrap_or(0),
                client_kind: r.u8().unwrap_or(0),
                caps: r.u8().unwrap_or(0),
            },
            0x03 => Message::PairProof { hmac: r.arr()? },
            0x05 => Message::RequestIdr,
            0x06 => Message::Stats {
                frames_received: r.u32()?,
                frames_dropped: r.u32()?,
                packets_received: r.u32()?,
                packets_recovered: r.u32()?,
                decode_us_div10: r.u16()?,
                latency_ms: r.u16()?,
            },
            0x07 => {
                let n = r.u8()? as usize;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(InputEvent { kind: r.u8()?, id: r.u8()?, x: r.u16()?, y: r.u16()? });
                }
                Message::Input(v)
            }
            0x08 => Message::Ping(r.u64()?),
            0x09 => Message::Pong { echoed: r.u64()?, responder: r.u64()? },
            0x0A => Message::SetProfile(r.u8()?),
            0x0B => Message::Bye { reason: r.u8()?, message: r.str()? },
            0x0D => Message::DisplayChanged { width: r.u32()?, height: r.u32()? },
            0x10 => Message::GamepadAttach { index: r.u8()?, present: r.u8()? != 0, name: r.str()? },
            0x11 => {
                let index = r.u8()?;
                let buttons = r.u32()?;
                let mut axes = [0i16; 6];
                for a in axes.iter_mut() {
                    *a = r.u16()? as i16;
                }
                Message::GamepadState { index, buttons, axes, time_us: r.u64()? }
            }
            0x85 => Message::AudioConfig {
                generation: r.u16()?,
                codec: r.u8()?,
                sample_rate: r.u32()?,
                channels: r.u8()?,
                frame_samples: r.u16()?,
                audio_key: r.arr()?,
            },
            0x81 => Message::Welcome {
                version: r.u16()?,
                host_name: r.str()?,
                host_id: r.str()?,
                paired: r.u8()? != 0,
                pair_nonce: r.arr()?,
            },
            0x82 => Message::PairResult { ok: r.u8()? != 0, attempts_left: r.u8()? },
            0x83 => Message::StreamConfig {
                generation: r.u16()?,
                codec: r.u8()?,
                width: r.u32()?,
                height: r.u32()?,
                fps: r.u16()?,
                max_bitrate: r.u32()?,
                video_key: r.arr()?,
                session_id: r.u32()?,
            },
            0x84 => Message::Status { code: r.u8()?, message: r.str()? },
            other => Message::Unknown(other),
        })
    }
}

/// Incremental decoder for a byte stream of framed messages.
#[derive(Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
}

impl FrameDecoder {
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Next complete message, if any.
    pub fn next(&mut self) -> Result<Option<Message>> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_le_bytes(self.buf[..4].try_into().unwrap()) as usize;
        if len == 0 || len > MAX_FRAME {
            return Err(ProtoError::TooLarge(len));
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let msg = Message::decode(&self.buf[4..4 + len]);
        self.buf.drain(..4 + len);
        msg.map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Message> {
        vec![
            Message::Hello {
                version: 1,
                device_name: "Galaxy Tab".into(),
                model: "SM-X710".into(),
                width: 2560,
                height: 1600,
                dpi: 320,
                refresh_hz: 120,
                codec_mask: 3,
                profile: 0,
                client_kind: 0,
                caps: 0,
            },
            Message::Hello {
                version: 1,
                device_name: "TV".into(),
                model: "QN55".into(),
                width: 1920,
                height: 1080,
                dpi: 160,
                refresh_hz: 60,
                codec_mask: 3,
                profile: 2,
                client_kind: caps::KIND_TV,
                caps: caps::AUDIO_PCM | caps::GAMEPAD,
            },
            Message::PairProof { hmac: [7; 32] },
            Message::RequestIdr,
            Message::Stats {
                frames_received: 1,
                frames_dropped: 2,
                packets_received: 3,
                packets_recovered: 4,
                decode_us_div10: 5,
                latency_ms: 6,
            },
            Message::Input(vec![InputEvent { kind: 0, id: 1, x: 100, y: 65535 }]),
            Message::SetProfile(2),
            Message::DisplayChanged { width: 1600, height: 2560 },
            Message::GamepadAttach { index: 1, present: true, name: "Xbox Wireless Controller".into() },
            Message::GamepadState { index: 0, buttons: 0x8001, axes: [-32767, 0, 100, -100, 32767, 0], time_us: 99 },
            Message::Welcome {
                version: 1,
                host_name: "pc".into(),
                host_id: "id".into(),
                paired: true,
                pair_nonce: [9; 16],
            },
            Message::PairResult { ok: false, attempts_left: 2 },
            Message::StreamConfig {
                generation: 3,
                codec: 1,
                width: 2560,
                height: 1600,
                fps: 60,
                max_bitrate: 20_000_000,
                video_key: [1; 32],
                session_id: 42,
            },
            Message::Status { code: 1, message: "falhou ção".into() },
            Message::AudioConfig {
                generation: 1,
                codec: audio_codec::PCM_S16LE,
                sample_rate: 48_000,
                channels: 2,
                frame_samples: 240,
                audio_key: [5; 32],
            },
            Message::Ping(123),
            Message::Pong { echoed: 1, responder: 2 },
            Message::Bye { reason: 0, message: String::new() },
        ]
    }

    #[test]
    fn roundtrip_stream() {
        let mut bytes = Vec::new();
        for m in all() {
            m.encode(&mut bytes);
        }
        let mut d = FrameDecoder::default();
        // feed byte by byte
        let mut out = Vec::new();
        for b in bytes {
            d.push(&[b]);
            while let Some(m) = d.next().unwrap() {
                out.push(m);
            }
        }
        assert_eq!(out, all());
    }

    #[test]
    fn unknown_is_kept() {
        let body = [0x7F, 1, 2, 3];
        assert_eq!(Message::decode(&body).unwrap(), Message::Unknown(0x7F));
    }

    #[test]
    fn rejects_huge() {
        let mut d = FrameDecoder::default();
        d.push(&(10u32 << 20).to_le_bytes());
        assert!(d.next().is_err());
    }
}
