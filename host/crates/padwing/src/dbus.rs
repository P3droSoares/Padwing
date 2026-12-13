//! `org.padwing.Daemon` on the session bus: the desktop window talks to the
//! daemon only through this interface.

use std::sync::Arc;

use zbus::object_server::SignalEmitter;
use zbus::{connection, interface};

use crate::config::Position;
use crate::daemon::Daemon;

pub const BUS_NAME: &str = "org.padwing.Daemon";
pub const OBJ_PATH: &str = "/org/padwing/Daemon";

struct Iface {
    d: Arc<Daemon>,
}

#[interface(name = "org.padwing.Daemon")]
impl Iface {
    /// Full state as JSON (see `daemon::UiState`).
    fn state(&self) -> String {
        serde_json::to_string(&*self.d.ui.borrow()).unwrap_or_default()
    }
    fn config(&self) -> String {
        serde_json::to_string(&*self.d.cfg.lock().unwrap()).unwrap_or_default()
    }
    fn paired_devices(&self) -> String {
        self.d.paired_json()
    }
    fn disconnect(&self) {
        self.d.disconnect();
    }
    fn set_enabled(&self, on: bool) {
        self.d.set_enabled(on);
    }
    fn forget_device(&self, fingerprint: &str) {
        self.d.forget(fingerprint);
    }
    /// 0 automatic, 1 sharp, 2 smooth (applies to the next connection).
    fn set_profile(&self, profile: u8) {
        let mut c = self.d.cfg.lock().unwrap();
        c.profile = profile.min(2);
        let _ = c.save();
        drop(c);
        self.d.update_ui(|s| s.profile = profile.min(2));
    }
    /// keep | left | right | above | below
    fn set_position(&self, position: &str) {
        let pos = match position {
            "left" => Position::Left,
            "right" => Position::Right,
            "above" => Position::Above,
            "below" => Position::Below,
            _ => Position::Keep,
        };
        let mut c = self.d.cfg.lock().unwrap();
        c.position = pos;
        let _ = c.save();
        drop(c);
        self.d.apply_position_now(pos);
        self.d.update_ui(|s| s.position = position.to_string());
    }
    fn set_option(&self, key: &str, value: &str) -> bool {
        let mut c = self.d.cfg.lock().unwrap();
        let ok = match key {
            "encoder" if ["auto", "hardware", "software"].contains(&value) => {
                c.encoder = value.into();
                true
            }
            "codec" if ["auto", "hevc", "h264"].contains(&value) => {
                c.codec = value.into();
                true
            }
            "max_fps" => value.parse().map(|v: u32| c.max_fps = v.clamp(15, 120)).is_ok(),
            "auto_accept_paired" => value.parse().map(|v| c.auto_accept_paired = v).is_ok(),
            "linger_secs" => value.parse().map(|v: u64| c.linger_secs = v.min(600)).is_ok(),
            "scale" => value.parse().map(|v: f64| c.scale = v.clamp(0.0, 4.0)).is_ok(),
            _ => false,
        };
        if ok {
            let _ = c.save();
        }
        ok
    }
    fn quit(&self) {
        self.d.quit.notify_one();
    }

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>, state: &str) -> zbus::Result<()>;
}

/// Registers the service; fails if another daemon owns the name.
pub async fn serve(d: Arc<Daemon>) -> anyhow::Result<zbus::Connection> {
    let conn = connection::Builder::session()?
        .name(BUS_NAME)?
        .serve_at(OBJ_PATH, Iface { d: d.clone() })?
        .build()
        .await?;
    // Forward state changes as signals.
    let c2 = conn.clone();
    let mut rx = d.ui.subscribe();
    tokio::spawn(async move {
        while rx.changed().await.is_ok() {
            let json = serde_json::to_string(&*rx.borrow_and_update()).unwrap_or_default();
            if let Ok(iface) = c2.object_server().interface::<_, Iface>(OBJ_PATH).await {
                let _ = Iface::changed(iface.signal_emitter(), &json).await;
            }
        }
    });
    Ok(conn)
}

/// Client proxy used by the window process.
#[zbus::proxy(interface = "org.padwing.Daemon", default_service = "org.padwing.Daemon", default_path = "/org/padwing/Daemon")]
pub trait Daemon {
    fn state(&self) -> zbus::Result<String>;
    fn config(&self) -> zbus::Result<String>;
    fn paired_devices(&self) -> zbus::Result<String>;
    fn disconnect(&self) -> zbus::Result<()>;
    fn set_enabled(&self, on: bool) -> zbus::Result<()>;
    fn forget_device(&self, fingerprint: &str) -> zbus::Result<()>;
    fn set_profile(&self, profile: u8) -> zbus::Result<()>;
    fn set_position(&self, position: &str) -> zbus::Result<()>;
    fn set_option(&self, key: &str, value: &str) -> zbus::Result<bool>;
    fn quit(&self) -> zbus::Result<()>;
    #[zbus(signal)]
    fn changed(&self, state: &str) -> zbus::Result<()>;
}
