//! Padwing — use an Android tablet as a second monitor over Wi-Fi.
//!
//! One binary:
//!   padwing            open the window (starts the daemon if needed)
//!   padwing daemon     background service (tray, network, virtual screen)
//!   padwing --install  desktop integration (menu entry, autostart, KWin grant)

mod config;
mod daemon;
mod dbus;
mod identity;
mod install;
mod mdns;
mod notify;
mod pipeline;
mod sender;
mod testclient;
mod tls;
mod tray;
mod ui;

use std::sync::Arc;

use anyhow::Result;
use tracing::{error, info, warn};

fn init_log(default: &str) {
    let filter = tracing_subscriber::EnvFilter::try_from_env("PADWING_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default));
    tracing_subscriber::fmt().with_env_filter(filter).with_target(false).init();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("daemon") => run_daemon(),
        Some("--install") => install::install(true),
        Some("--uninstall") => install::uninstall(),
        Some("--test-client") => {
            init_log("info");
            testclient::run(&args[1..])
        }
        Some("--version" | "-V") => {
            println!("padwing {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("--help" | "-h") => {
            println!(
                "Padwing {} — tablet Android como segundo monitor pelo Wi-Fi\n\n\
                 Uso:\n  padwing              abre a janela (inicia o serviço se preciso)\n  \
                 padwing daemon       serviço em segundo plano\n  \
                 padwing --install    integra ao desktop (menu, início automático)\n  \
                 padwing --uninstall  remove a integração\n",
                env!("CARGO_PKG_VERSION")
            );
            Ok(())
        }
        Some(other) if other.starts_with('-') => {
            eprintln!("opção desconhecida: {other} (veja --help)");
            std::process::exit(2);
        }
        _ => {
            init_log("warn");
            ui::run()
        }
    };
    if let Err(e) = r {
        eprintln!("padwing: {e:#}");
        std::process::exit(1);
    }
}

fn run_daemon() -> Result<()> {
    init_log("info");
    // KWin grants its virtual-output / input protocols per executable.
    if let Ok(exe) = std::env::current_exe() {
        if let Err(e) = install::install(false) {
            warn!("integração com o desktop: {e:#}");
        }
        let _ = exe;
    }
    let cfg = config::Config::load();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    rt.block_on(async move {
        let d = daemon::Daemon::new(cfg)?;
        let _bus = match dbus::serve(d.clone()).await {
            Ok(c) => Some(c),
            Err(e) => {
                if e.to_string().contains("NameTaken") || e.to_string().contains("exists") {
                    info!("o serviço do Padwing já está em execução");
                    return Ok(());
                }
                warn!("D-Bus indisponível ({e:#}); a janela não vai conseguir falar com o serviço");
                None
            }
        };
        d.spawn_udp_thread();
        mdns::spawn(d.clone());
        tray::spawn(d.clone()).await;
        match d.compositor() {
            Ok(_) => {}
            Err(e) => {
                error!("{e:#}");
                d.update_ui(|s| s.message = format!("{e:#}"));
            }
        }
        let server = tokio::spawn(d.clone().serve());
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            r = server => { if let Ok(Err(e)) = r { error!("{e:#}"); d.update_ui(|s| s.message = format!("{e:#}")); return Err(e); } }
            _ = d.quit.notified() => info!("saindo"),
            _ = tokio::signal::ctrl_c() => info!("interrompido"),
            _ = term.recv() => info!("encerrado"),
        }
        d.disconnect();
        // Give the session a moment to say Bye and remove the screen.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        Ok::<_, anyhow::Error>(())
    })?;
    rt.shutdown_timeout(std::time::Duration::from_secs(2));
    Ok(())
}

#[allow(dead_code)]
fn _assert_send(d: Arc<daemon::Daemon>) {
    fn is_send<T: Send + Sync>(_: &T) {}
    is_send(&d);
}
