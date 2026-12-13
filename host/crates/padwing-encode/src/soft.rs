//! Embedded software fallback: OpenH264 (BSD), compiled from source into the
//! binary. Used only when no hardware encoder is available.

use anyhow::{anyhow, Result};
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig as OhConfig, FrameRate, FrameType, IntraFramePeriod,
    RateControlMode, SpsPpsStrategy, UsageType,
};
use openh264::formats::YUVSlices;
use openh264::OpenH264API;

use crate::{Codec, EncodedInfo, EncoderConfig, RawFormat, RawFrame, VideoEncoder};

pub struct SoftH264 {
    enc: Encoder,
    cfg: EncoderConfig,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
    pending_bitrate: Option<u32>,
    force_next: bool,
}

fn build(cfg: &EncoderConfig) -> Result<Encoder> {
    let threads = std::thread::available_parallelism().map(|n| n.get().min(4)).unwrap_or(2) as u16;
    let oc = OhConfig::new()
        .bitrate(BitRate::from_bps(cfg.bitrate))
        .max_frame_rate(FrameRate::from_hz(cfg.fps as f32))
        .usage_type(UsageType::ScreenContentRealTime)
        .rate_control_mode(RateControlMode::Bitrate)
        .skip_frames(false)
        .complexity(Complexity::Low)
        .intra_frame_period(IntraFramePeriod::from_num_frames(0))
        .sps_pps_strategy(SpsPpsStrategy::ConstantId)
        .scene_change_detect(false)
        .num_threads(threads);
    Encoder::with_api_config(OpenH264API::from_source(), oc).map_err(|e| anyhow!("openh264: {e}"))
}

impl SoftH264 {
    pub fn new(cfg: &EncoderConfig) -> Result<Self> {
        let w = (cfg.width & !1) as usize;
        let h = (cfg.height & !1) as usize;
        tracing::info!(cfg.width, cfg.height, cfg.fps, cfg.bitrate, "OpenH264 (software) aberto");
        Ok(Self {
            enc: build(cfg)?,
            cfg: cfg.clone(),
            y: vec![0; w * h],
            u: vec![0; w * h / 4],
            v: vec![0; w * h / 4],
            pending_bitrate: None,
            force_next: false,
        })
    }
}

/// Packed 32-bit RGB → I420 (BT.601 limited range), 2x2 chroma average.
/// Rows are split across a few threads; the inner loop works on whole pixel
/// pairs so the compiler can drop bounds checks.
fn to_i420(f: &RawFrame, y: &mut [u8], u: &mut [u8], v: &mut [u8]) {
    let w = (f.width & !1) as usize;
    let h = (f.height & !1) as usize;
    let (ri, gi, bi) = match f.format {
        RawFormat::Bgrx | RawFormat::Bgra => (2, 1, 0),
        RawFormat::Rgbx | RawFormat::Rgba => (0, 1, 2),
    };
    let stride = f.stride as usize;
    let cw = w / 2;
    let pairs = h / 2;
    let threads = std::thread::available_parallelism().map(|n| n.get().min(4)).unwrap_or(1).max(1);
    let per = pairs.div_ceil(threads);
    let data = f.data;
    std::thread::scope(|sc| {
        let mut y_rest = &mut y[..w * h];
        let mut u_rest = &mut u[..cw * pairs];
        let mut v_rest = &mut v[..cw * pairs];
        let mut first = 0usize;
        while first < pairs {
            let n = per.min(pairs - first);
            let (yc, yr) = std::mem::take(&mut y_rest).split_at_mut(n * 2 * w);
            let (uc, ur) = std::mem::take(&mut u_rest).split_at_mut(n * cw);
            let (vc, vr) = std::mem::take(&mut v_rest).split_at_mut(n * cw);
            y_rest = yr;
            u_rest = ur;
            v_rest = vr;
            let start = first;
            sc.spawn(move || {
                for i in 0..n {
                    let row = (start + i) * 2;
                    let l0 = &data[row * stride..row * stride + w * 4];
                    let l1 = &data[(row + 1) * stride..(row + 1) * stride + w * 4];
                    let (y0, y1) = yc[i * 2 * w..(i * 2 + 2) * w].split_at_mut(w);
                    let ur = &mut uc[i * cw..(i + 1) * cw];
                    let vr = &mut vc[i * cw..(i + 1) * cw];
                    for ((((a, b), ya), yb), (uo, vo)) in l0
                        .chunks_exact(8)
                        .zip(l1.chunks_exact(8))
                        .zip(y0.chunks_exact_mut(2))
                        .zip(y1.chunks_exact_mut(2))
                        .zip(ur.iter_mut().zip(vr.iter_mut()))
                    {
                        let px = |p: &[u8]| (p[ri] as i32, p[gi] as i32, p[bi] as i32);
                        let luma = |(r, g, b): (i32, i32, i32)| (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
                        let p00 = px(&a[0..4]);
                        let p01 = px(&a[4..8]);
                        let p10 = px(&b[0..4]);
                        let p11 = px(&b[4..8]);
                        ya[0] = luma(p00);
                        ya[1] = luma(p01);
                        yb[0] = luma(p10);
                        yb[1] = luma(p11);
                        let r = (p00.0 + p01.0 + p10.0 + p11.0) >> 2;
                        let g = (p00.1 + p01.1 + p10.1 + p11.1) >> 2;
                        let bb = (p00.2 + p01.2 + p10.2 + p11.2) >> 2;
                        *uo = (((-38 * r - 74 * g + 112 * bb + 128) >> 8) + 128) as u8;
                        *vo = (((112 * r - 94 * g - 18 * bb + 128) >> 8) + 128) as u8;
                    }
                }
            });
            first += n;
        }
    });
}

impl VideoEncoder for SoftH264 {
    fn encode(&mut self, f: &RawFrame, force_idr: bool, out: &mut Vec<u8>) -> Result<Option<EncodedInfo>> {
        if let Some(b) = self.pending_bitrate.take() {
            self.cfg.bitrate = b;
            self.enc = build(&self.cfg)?;
            self.force_next = true;
        }
        let w = (f.width & !1) as usize;
        let h = (f.height & !1) as usize;
        if f.width != self.cfg.width || f.height != self.cfg.height {
            anyhow::bail!("frame mudou de tamanho; recrie o encoder");
        }
        to_i420(f, &mut self.y, &mut self.u, &mut self.v);
        if force_idr || self.force_next {
            self.enc.force_intra_frame();
            self.force_next = false;
        }
        let src = YUVSlices::new((&self.y, &self.u, &self.v), (w, h), (w, w / 2, w / 2));
        let bs = self.enc.encode(&src).map_err(|e| anyhow!("openh264 encode: {e}"))?;
        let ft = bs.frame_type();
        if matches!(ft, FrameType::Skip | FrameType::Invalid) {
            return Ok(None);
        }
        bs.write_vec(out);
        Ok(Some(EncodedInfo { keyframe: matches!(ft, FrameType::IDR | FrameType::I) }))
    }

    fn set_bitrate(&mut self, bps: u32) {
        // OpenH264's safe API cannot retune live; rebuild only on big changes.
        let cur = self.cfg.bitrate as f64;
        if (bps as f64 - cur).abs() / cur > 0.3 {
            self.pending_bitrate = Some(bps);
        }
    }
    fn name(&self) -> &'static str {
        "OpenH264"
    }
    fn codec(&self) -> Codec {
        Codec::H264
    }
    fn is_hardware(&self) -> bool {
        false
    }
}
