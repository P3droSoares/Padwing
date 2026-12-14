//! Low-latency video encoders.
//!
//! Order of preference (picked at runtime): NVENC through the embedded static
//! FFmpeg (NVIDIA driver libraries are dlopen'ed by FFmpeg itself), then the
//! embedded OpenH264 software encoder. Output is always Annex B, one access
//! unit per call, no B-frames, infinite GOP with IDR on demand.

mod nvenc;
mod soft;

use anyhow::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
}

impl Codec {
    pub fn id(self) -> u8 {
        match self {
            Codec::H264 => 0,
            Codec::Hevc => 1,
            Codec::Av1 => 2,
        }
    }
    pub fn from_id(v: u8) -> Option<Self> {
        Some(match v {
            0 => Codec::H264,
            1 => Codec::Hevc,
            2 => Codec::Av1,
            _ => return None,
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::Hevc => "HEVC",
            Codec::Av1 => "AV1",
        }
    }
}

/// Packed 32-bit pixel layouts KWin hands us (byte order in memory).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawFormat {
    Bgrx,
    Bgra,
    Rgbx,
    Rgba,
}

pub struct RawFrame<'a> {
    pub data: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: RawFormat,
}

#[derive(Debug, Clone)]
pub struct EncoderConfig {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Bitrate ceiling (bits/s).
    pub bitrate: u32,
    /// Constant-quality target, 1 (best) ..= 51.
    pub quality: u8,
    pub format: RawFormat,
    /// Spend more GPU time per frame for detail (TV, games). Costs ~1 ms of
    /// encode latency on NVENC; ignored by the software encoder.
    pub high_quality: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct EncodedInfo {
    pub keyframe: bool,
}

pub trait VideoEncoder: Send {
    /// Encodes one frame, appending the Annex B access unit to `out`.
    /// Returns `None` if the encoder produced nothing for this frame.
    fn encode(&mut self, frame: &RawFrame, force_idr: bool, out: &mut Vec<u8>) -> Result<Option<EncodedInfo>>;
    fn set_bitrate(&mut self, bps: u32);
    fn name(&self) -> &'static str;
    fn codec(&self) -> Codec;
    fn is_hardware(&self) -> bool;
}

/// Which codecs the embedded encoders can produce on this machine,
/// in order of preference. Probing NVENC opens a tiny session once.
pub fn available_codecs() -> Vec<(Codec, bool)> {
    let mut v = Vec::new();
    for c in [Codec::Av1, Codec::Hevc, Codec::H264] {
        if nvenc::probe(c) {
            v.push((c, true));
        }
    }
    if !v.iter().any(|(c, _)| *c == Codec::H264) {
        v.push((Codec::H264, false));
    }
    v
}

pub enum Backend {
    Auto,
    Hardware,
    Software,
}

/// Creates the best encoder for `cfg` (hardware first unless told otherwise).
pub fn create(cfg: &EncoderConfig, backend: Backend) -> Result<Box<dyn VideoEncoder>> {
    if !matches!(backend, Backend::Software) {
        match nvenc::NvencEncoder::new(cfg) {
            Ok(e) => return Ok(Box::new(e)),
            Err(e) => {
                if matches!(backend, Backend::Hardware) {
                    return Err(e);
                }
                tracing::warn!("NVENC indisponível ({e:#}); usando codificador de software");
            }
        }
    }
    if cfg.codec != Codec::H264 {
        anyhow::bail!("codificador de software só gera H.264");
    }
    Ok(Box::new(soft::SoftH264::new(cfg)?))
}
