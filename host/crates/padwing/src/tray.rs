//! System tray icon (StatusNotifierItem). Lives in the daemon so the user
//! always sees whether the tablet screen is active.

use std::sync::Arc;

use ksni::menu::{MenuItem, StandardItem};
use ksni::{Icon, ToolTip, TrayMethods};

use crate::daemon::{Daemon, UiState};

struct PadwingTray {
    d: Arc<Daemon>,
    st: UiState,
}

/// Icon drawn at runtime (no theme dependency): a pad with three wing
/// feathers; the pad carries the state color.
fn draw_icon(size: i32, accent: [u8; 3], dim: bool) -> Icon {
    let s = size as f32;
    let mut data = vec![0u8; (size * size * 4) as usize];
    let fg = if dim { [0x9A, 0xA5, 0xB1] } else { [0xE8, 0xEC, 0xF1] };
    // (x0, y0, x1, y1) in 0..1, stroke width (0 = filled), color, alpha
    let shapes: [(f32, f32, f32, f32, f32, [u8; 3], u8); 5] = [
        (0.04, 0.18, 0.52, 0.32, 0.0, fg, 255),            // long feather
        (0.16, 0.42, 0.52, 0.56, 0.0, fg, 255),            // middle feather
        (0.28, 0.66, 0.52, 0.80, 0.0, fg, 255),            // short feather
        (0.58, 0.08, 0.96, 0.92, 0.0, accent, 255),        // pad
        (0.71, 0.82, 0.83, 0.86, 0.0, [0x0B, 0x0D, 0x10], 255), // home bar
    ];
    for (x0, y0, x1, y1, stroke, c, a) in shapes {
        let (x0, y0, x1, y1, st) = (x0 * s, y0 * s, x1 * s, y1 * s, stroke * s);
        for y in 0..size {
            for x in 0..size {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                if fx < x0 || fx > x1 || fy < y0 || fy > y1 {
                    continue;
                }
                let edge = (fx - x0).min(x1 - fx).min(fy - y0).min(y1 - fy);
                if st == 0.0 || edge < st.max(1.0) {
                    let i = ((y * size + x) * 4) as usize;
                    data[i] = a;
                    data[i + 1] = c[0];
                    data[i + 2] = c[1];
                    data[i + 3] = c[2];
                }
            }
        }
    }
    Icon { width: size, height: size, data }
}

impl ksni::Tray for PadwingTray {
    fn id(&self) -> String {
        "br.com.padwing".into()
    }
    fn title(&self) -> String {
        "Padwing".into()
    }
    fn icon_name(&self) -> String {
        String::new()
    }
    fn icon_pixmap(&self) -> Vec<Icon> {
        let (accent, dim) = match self.st.phase.as_str() {
            "connected" => ([0x3D, 0xD6, 0x8C], false),
            "pairing" | "connecting" | "lingering" => ([0xF5, 0xB8, 0x3D], false),
            "disabled" => ([0x55, 0x5E, 0x68], true),
            _ => ([0x4C, 0x9F, 0xFF], true),
        };
        [16, 22, 32, 48].iter().map(|&s| draw_icon(s, accent, dim)).collect()
    }
    fn status(&self) -> ksni::Status {
        match self.st.phase.as_str() {
            "pairing" => ksni::Status::NeedsAttention,
            "connected" | "connecting" | "lingering" => ksni::Status::Active,
            _ => ksni::Status::Passive,
        }
    }
    fn tool_tip(&self) -> ToolTip {
        ToolTip { title: "Padwing".into(), description: status_line(&self.st), ..Default::default() }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        open_window();
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut v: Vec<MenuItem<Self>> = vec![
            StandardItem { label: status_line(&self.st), enabled: false, ..Default::default() }.into(),
            MenuItem::Separator,
            StandardItem {
                label: "Abrir o Padwing".into(),
                icon_name: "window-new".into(),
                activate: Box::new(|_: &mut Self| open_window()),
                ..Default::default()
            }
            .into(),
        ];
        if matches!(self.st.phase.as_str(), "connected" | "connecting" | "pairing" | "lingering") {
            v.push(
                StandardItem {
                    label: "Desconectar o aparelho".into(),
                    icon_name: "network-disconnect".into(),
                    activate: Box::new(|t: &mut Self| t.d.disconnect()),
                    ..Default::default()
                }
                .into(),
            );
        }
        v.push(
            StandardItem {
                label: "Configurações de tela…".into(),
                icon_name: "preferences-desktop-display".into(),
                activate: Box::new(|_: &mut Self| open_display_settings()),
                ..Default::default()
            }
            .into(),
        );
        v.push(MenuItem::Separator);
        v.push(
            StandardItem {
                label: "Sair".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|t: &mut Self| t.d.quit.notify_one()),
                ..Default::default()
            }
            .into(),
        );
        v
    }
}

pub fn status_line(s: &UiState) -> String {
    match s.phase.as_str() {
        "connected" => format!("Conectado a {}", s.device),
        "connecting" => format!("Conectando {}…", s.device),
        "pairing" => format!("Código de pareamento: {} {}", s.pin.get(..3).unwrap_or(""), s.pin.get(3..).unwrap_or("")),
        "lingering" => "Aguardando o aparelho voltar…".into(),
        "disabled" => "Desativado".into(),
        _ => "Aguardando um aparelho".into(),
    }
}

pub fn open_window() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

pub fn open_display_settings() {
    for (cmd, args) in [("systemsettings", vec!["kcm_kscreen"]), ("kcmshell6", vec!["kcm_kscreen"])] {
        if std::process::Command::new(cmd)
            .args(&args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .is_ok()
        {
            return;
        }
    }
}

pub async fn spawn(d: Arc<Daemon>) {
    let st = d.ui.borrow().clone();
    let tray = PadwingTray { d: d.clone(), st };
    let handle = match tray.spawn().await {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!("bandeja indisponível: {e}");
            return;
        }
    };
    let mut rx = d.ui.subscribe();
    tokio::spawn(async move {
        let mut shown = (String::new(), String::new(), String::new());
        while rx.changed().await.is_ok() {
            let st = rx.borrow_and_update().clone();
            // Only refresh for what the tray shows (not the 1 Hz stats).
            let key = (st.phase.clone(), st.device.clone(), st.pin.clone());
            if key == shown {
                continue;
            }
            shown = key;
            handle.update(move |t| t.st = st).await;
        }
    });
}
