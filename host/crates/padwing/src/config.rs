//! Persistent settings and file locations.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub fn config_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("padwing")
}

pub fn data_dir() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share").join("padwing")
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(fallback))
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/tmp".into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Position {
    Keep,
    Left,
    Right,
    Above,
    Below,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 0 automatic, 1 sharp, 2 smooth
    pub profile: u8,
    pub max_fps: u32,
    /// Paired tablets connect without any confirmation.
    pub auto_accept_paired: bool,
    /// Accept connections at all.
    pub enabled: bool,
    pub position: Position,
    /// "auto", "hardware" or "software"
    pub encoder: String,
    /// "auto", "hevc", "h264"
    pub codec: String,
    /// 0 = derive from tablet density
    pub scale: f64,
    pub control_port: u16,
    pub video_port: u16,
    /// Keep the virtual screen this long after an unexpected disconnect,
    /// so windows do not jump back to the main monitor on a Wi-Fi hiccup.
    pub linger_secs: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            profile: 0,
            max_fps: 60,
            auto_accept_paired: true,
            enabled: true,
            position: Position::Keep,
            encoder: "auto".into(),
            codec: "auto".into(),
            scale: 0.0,
            control_port: padwing_proto::CONTROL_PORT,
            video_port: padwing_proto::VIDEO_PORT,
            linger_secs: 20,
        }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        config_dir().join("config.json")
    }

    pub fn load() -> Self {
        std::fs::read(Self::path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        std::fs::create_dir_all(config_dir())?;
        let tmp = Self::path().with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, Self::path())?;
        Ok(())
    }
}

/// Encoder tuning for a quality profile.
pub struct ProfileParams {
    /// constant-quality target (lower = sharper)
    pub cq: u8,
    pub max_bitrate: u32,
}

pub fn profile_params(profile: u8, width: u32, height: u32, fps: u32, tv: bool) -> ProfileParams {
    // Bits per pixel at the cap for "automatic": tablets show mostly desktop
    // content up close (~0.12); a TV shows games full screen on a big panel,
    // where motion needs about twice as much.
    let (bpp, top) = if tv { (0.2, 60e6) } else { (0.12, 40e6) };
    let base = (width as f64 * height as f64 * fps as f64 * bpp).clamp(6e6, top);
    match profile {
        1 => ProfileParams { cq: 20, max_bitrate: (base * 1.5).min(if tv { 80e6 } else { 60e6 }) as u32 },
        2 => ProfileParams { cq: 28, max_bitrate: (base * 0.7) as u32 },
        _ => ProfileParams { cq: 24, max_bitrate: base as u32 },
    }
}

pub fn hostname() -> String {
    let mut buf = [0u8; 256];
    let r = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    if r == 0 {
        let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        if let Ok(s) = std::str::from_utf8(&buf[..n]) {
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    "linux".into()
}
