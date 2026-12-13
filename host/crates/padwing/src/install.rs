//! Desktop integration: menu entry (also KWin's protocol grant), icon,
//! autostart of the daemon. Everything goes to the user's home; no root.

use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::config::{config_dir, home};

pub const ICON_SVG: &str = include_str!("../assets/br.com.padwing.svg");

fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local/share"))
}

fn autostart_path() -> PathBuf {
    config_dir().parent().map(|p| p.join("autostart")).unwrap_or_else(|| home().join(".config/autostart")).join("br.com.padwing.daemon.desktop")
}

fn icon_path() -> PathBuf {
    data_home().join("icons/hicolor/scalable/apps/br.com.padwing.svg")
}

/// `verbose` = called by the user (`padwing --install`): also enables autostart.
pub fn install(verbose: bool) -> Result<()> {
    let exe = std::env::current_exe().context("executável")?.canonicalize()?;
    let changed = padwing_display::install_desktop_authorization(&exe)?;
    let icon = icon_path();
    if std::fs::read_to_string(&icon).ok().as_deref() != Some(ICON_SVG) {
        std::fs::create_dir_all(icon.parent().unwrap())?;
        std::fs::write(&icon, ICON_SVG)?;
    }
    if verbose {
        set_autostart(true)?;
        println!("Padwing integrado ao desktop:");
        println!("  menu:              {}", padwing_display::desktop_file_path().display());
        println!("  início automático: {}", autostart_path().display());
        println!("  ícone:             {}", icon.display());
        println!("\nAbra \"Padwing\" pelo menu de aplicativos ou rode: {}", exe.display());
        println!("Rede: libere TCP {} e UDP {} se houver firewall.", padwing_proto::CONTROL_PORT, padwing_proto::VIDEO_PORT);
    } else if changed {
        tracing::info!("autorização do KWin atualizada para {}", exe.display());
    }
    Ok(())
}

pub fn set_autostart(on: bool) -> Result<()> {
    let p = autostart_path();
    if on {
        let exe = std::env::current_exe()?.canonicalize()?;
        std::fs::create_dir_all(p.parent().unwrap())?;
        std::fs::write(
            &p,
            format!(
                "[Desktop Entry]\nType=Application\nName=Padwing (serviço)\nExec={} daemon\nIcon=br.com.padwing\n\
                 NoDisplay=true\nX-KDE-autostart-phase=2\nX-GNOME-Autostart-enabled=true\n",
                exe.display()
            ),
        )?;
    } else if p.exists() {
        std::fs::remove_file(&p)?;
    }
    Ok(())
}

pub fn autostart_enabled() -> bool {
    autostart_path().exists()
}

pub fn uninstall() -> Result<()> {
    for p in [padwing_display::desktop_file_path(), autostart_path(), icon_path()] {
        if p.exists() {
            std::fs::remove_file(&p)?;
            println!("removido {}", p.display());
        }
    }
    let _ = std::process::Command::new("kbuildsycoca6").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
    println!("Configurações e pareamentos continuam em ~/.config/padwing e ~/.local/share/padwing.");
    Ok(())
}
