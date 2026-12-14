//! NVENC through the embedded static libavcodec.

#![allow(non_upper_case_globals, non_camel_case_types, non_snake_case, dead_code, clippy::all)]

use std::ffi::{c_void, CStr, CString};
use std::ptr;
use std::sync::Once;

use anyhow::{anyhow, bail, Result};
use tracing::info;

use crate::{Codec, EncodedInfo, EncoderConfig, RawFormat, RawFrame, VideoEncoder};

mod ffi {
    include!(concat!(env!("OUT_DIR"), "/ffi.rs"));
}
use ffi::*;

const EAGAIN: i32 = 11;
const fn fferrtag(a: u8, b: u8, c: u8, d: u8) -> i32 {
    -((a as i32) | ((b as i32) << 8) | ((c as i32) << 16) | ((d as i32) << 24))
}
const AVERROR_EOF_: i32 = fferrtag(b'E', b'O', b'F', b' ');

static LOG_INIT: Once = Once::new();

fn init_log() {
    LOG_INIT.call_once(|| unsafe { av_log_set_level(AV_LOG_ERROR as i32) });
}

fn err_str(code: i32) -> String {
    let mut buf = [0i8; 128];
    unsafe { av_strerror(code, buf.as_mut_ptr() as *mut _, buf.len()) };
    unsafe { CStr::from_ptr(buf.as_ptr() as *const _) }.to_string_lossy().into_owned()
}

fn encoder_name(c: Codec) -> &'static CStr {
    match c {
        Codec::H264 => c"h264_nvenc",
        Codec::Hevc => c"hevc_nvenc",
        Codec::Av1 => c"av1_nvenc",
    }
}

fn pix_fmt(f: RawFormat) -> AVPixelFormat {
    match f {
        RawFormat::Bgrx => AVPixelFormat_AV_PIX_FMT_BGR0,
        RawFormat::Bgra => AVPixelFormat_AV_PIX_FMT_BGRA,
        RawFormat::Rgbx => AVPixelFormat_AV_PIX_FMT_RGB0,
        RawFormat::Rgba => AVPixelFormat_AV_PIX_FMT_RGBA,
    }
}

unsafe fn set_opt(obj: *mut c_void, key: &str, val: &str) {
    let k = CString::new(key).unwrap();
    let v = CString::new(val).unwrap();
    // Unknown options are ignored on purpose (they vary across FFmpeg versions).
    av_opt_set(obj, k.as_ptr(), v.as_ptr(), 0);
}

pub(crate) fn probe(codec: Codec) -> bool {
    init_log();
    unsafe { av_log_set_level(AV_LOG_QUIET as i32) };
    let cfg = EncoderConfig {
        codec,
        width: 640,
        height: 480,
        fps: 30,
        bitrate: 1_000_000,
        quality: 26,
        format: RawFormat::Bgrx,
        high_quality: false,
    };
    let ok = NvencEncoder::new(&cfg).is_ok();
    unsafe { av_log_set_level(AV_LOG_ERROR as i32) };
    ok
}

pub struct NvencEncoder {
    ctx: *mut AVCodecContext,
    frame: *mut AVFrame,
    pkt: *mut AVPacket,
    codec: Codec,
    pts: i64,
    fps: u32,
    width: u32,
    height: u32,
    format: RawFormat,
}

// The FFmpeg context is only touched from the owning thread.
unsafe impl Send for NvencEncoder {}

unsafe extern "C" fn no_free(_opaque: *mut c_void, _data: *mut u8) {}

impl NvencEncoder {
    pub fn new(cfg: &EncoderConfig) -> Result<Self> {
        init_log();
        unsafe {
            let codec = avcodec_find_encoder_by_name(encoder_name(cfg.codec).as_ptr());
            if codec.is_null() {
                bail!("encoder {:?} não embutido", encoder_name(cfg.codec));
            }
            let ctx = avcodec_alloc_context3(codec);
            if ctx.is_null() {
                bail!("avcodec_alloc_context3");
            }
            let mut me = Self {
                ctx,
                frame: av_frame_alloc(),
                pkt: av_packet_alloc(),
                codec: cfg.codec,
                pts: 0,
                fps: cfg.fps.max(1),
                width: cfg.width,
                height: cfg.height,
                format: cfg.format,
            };
            let c = &mut *ctx;
            c.width = cfg.width as i32;
            c.height = cfg.height as i32;
            c.pix_fmt = pix_fmt(cfg.format);
            c.time_base = AVRational { num: 1, den: me.fps as i32 };
            c.framerate = AVRational { num: me.fps as i32, den: 1 };
            c.gop_size = i32::MAX; // infinite GOP, IDR only on request
            c.max_b_frames = 0;
            c.thread_count = 1;
            me.apply_bitrate(cfg.bitrate);

            let p = c.priv_data;
            set_opt(p, "preset", if cfg.high_quality { "p4" } else { "p1" });
            if cfg.high_quality {
                // Spatial AQ moves bits to flat areas, where blocking shows most.
                set_opt(p, "spatial-aq", "1");
            }
            set_opt(p, "tune", "ull");
            set_opt(p, "zerolatency", "1");
            set_opt(p, "delay", "0");
            // Constant quality with a bitrate ceiling (see apply_bitrate).
            set_opt(p, "rc", "vbr");
            set_opt(p, "cq", &cfg.quality.clamp(1, 51).to_string());
            set_opt(p, "rc-lookahead", "0");
            set_opt(p, "no-scenecut", "1");
            set_opt(p, "forced-idr", "1");
            set_opt(p, "multipass", "disabled");
            set_opt(p, "aud", "0");
            set_opt(p, "surfaces", "4");
            match cfg.codec {
                Codec::H264 => set_opt(p, "profile", "high"),
                Codec::Hevc => set_opt(p, "profile", "main"),
                Codec::Av1 => {}
            }

            let r = avcodec_open2(ctx, codec, ptr::null_mut());
            if r < 0 {
                bail!("avcodec_open2({}): {}", cfg.codec.name(), err_str(r));
            }
            if me.frame.is_null() || me.pkt.is_null() {
                bail!("sem memória");
            }
            info!(codec = cfg.codec.name(), cfg.width, cfg.height, cfg.fps, cfg.bitrate, "NVENC aberto");
            Ok(me)
        }
    }

    fn apply_bitrate(&mut self, bps: u32) {
        let c = unsafe { &mut *self.ctx };
        // Constant-quality VBR capped at `bps`: static content converges to
        // near-empty P-frames instead of burning the whole budget.
        // FFmpeg zeroes the VBV in CQ mode; setting rc_buffer_size here would
        // make NVENC drop CQ on the next reconfigure, so leave it alone.
        c.bit_rate = 0;
        c.rc_max_rate = bps as i64;
    }
}

impl VideoEncoder for NvencEncoder {
    fn encode(&mut self, f: &RawFrame, force_idr: bool, out: &mut Vec<u8>) -> Result<Option<EncodedInfo>> {
        if f.width != self.width || f.height != self.height || f.format != self.format {
            bail!("frame mudou de formato; recrie o encoder");
        }
        unsafe {
            let fr = &mut *self.frame;
            fr.format = pix_fmt(f.format) as i32;
            fr.width = f.width as i32;
            fr.height = f.height as i32;
            fr.data[0] = f.data.as_ptr() as *mut u8;
            fr.linesize[0] = f.stride as i32;
            fr.buf[0] = av_buffer_create(
                f.data.as_ptr() as *mut u8,
                f.data.len(),
                Some(no_free),
                ptr::null_mut(),
                AV_BUFFER_FLAG_READONLY as i32,
            );
            if fr.buf[0].is_null() {
                bail!("av_buffer_create");
            }
            fr.pts = self.pts;
            self.pts += 1;
            fr.pict_type = if force_idr { AVPictureType_AV_PICTURE_TYPE_I } else { AVPictureType_AV_PICTURE_TYPE_NONE };
            let r = avcodec_send_frame(self.ctx, self.frame);
            av_frame_unref(self.frame);
            if r < 0 && r != -EAGAIN {
                return Err(anyhow!("avcodec_send_frame: {}", err_str(r)));
            }
            let mut info: Option<EncodedInfo> = None;
            loop {
                let r = avcodec_receive_packet(self.ctx, self.pkt);
                if r == -EAGAIN || r == AVERROR_EOF_ {
                    break;
                }
                if r < 0 {
                    return Err(anyhow!("avcodec_receive_packet: {}", err_str(r)));
                }
                let p = &*self.pkt;
                out.extend_from_slice(std::slice::from_raw_parts(p.data, p.size as usize));
                let key = p.flags & AV_PKT_FLAG_KEY as i32 != 0;
                let e = info.get_or_insert_default();
                e.keyframe |= key;
                av_packet_unref(self.pkt);
            }
            Ok(info)
        }
    }

    fn set_bitrate(&mut self, bps: u32) {
        self.apply_bitrate(bps);
    }
    fn name(&self) -> &'static str {
        "NVENC"
    }
    fn codec(&self) -> Codec {
        self.codec
    }
    fn is_hardware(&self) -> bool {
        true
    }
}

impl Drop for NvencEncoder {
    fn drop(&mut self) {
        unsafe {
            av_packet_free(&mut self.pkt);
            av_frame_free(&mut self.frame);
            avcodec_free_context(&mut self.ctx);
        }
    }
}
