//! Desktop window: a thin view over the daemon's D-Bus interface.
//! The process exists only while the window is open.

use std::rc::Rc;
use std::time::Duration;

use anyhow::Result;
use serde_json::Value;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::dbus::DaemonProxy;

slint::include_modules!();

enum Cmd {
    Disconnect,
    SetEnabled(bool),
    SetProfile(u8),
    SetPosition(&'static str),
    Forget(String),
    SetOption(&'static str, String),
    StartDaemon,
}

fn fmt_ago(ts: u64) -> String {
    let now = crate::identity::now_secs();
    let d = now.saturating_sub(ts);
    match d {
        0..=59 => "agora".into(),
        60..=3599 => format!("há {} min", d / 60),
        3600..=86399 => format!("há {} h", d / 3600),
        _ => format!("há {} dias", d / 86400),
    }
}

fn spawn_daemon() {
    use std::os::unix::process::CommandExt;
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .arg("daemon")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn();
    }
}

fn apply_state(w: &MainWindow, v: &Value) {
    let s = |k: &str| SharedString::from(v[k].as_str().unwrap_or(""));
    w.set_phase(s("phase"));
    w.set_host_name(s("host_name"));
    let addrs: Vec<String> =
        v["addresses"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    w.set_addresses(addrs.join(", ").into());
    w.set_device(s("device"));
    w.set_device_model(s("model"));
    w.set_pin(s("pin"));
    let pin = v["pin"].as_str().unwrap_or("");
    w.set_pin_display(if pin.len() == 6 { format!("{} {}", &pin[..3], &pin[3..]) } else { pin.to_string() }.into());
    w.set_pin_seconds_left(v["pin_seconds_left"].as_i64().unwrap_or(0) as i32);
    w.set_resolution(
        format!(
            "{}×{} · {} Hz · {}",
            v["width"].as_u64().unwrap_or(0),
            v["height"].as_u64().unwrap_or(0),
            v["fps"].as_u64().unwrap_or(0),
            v["codec"].as_str().unwrap_or("")
        )
        .into(),
    );
    w.set_codec(s("codec"));
    w.set_encoder(s("encoder"));
    w.set_latency_ms(v["latency_ms"].as_i64().unwrap_or(0) as i32);
    w.set_mbps(v["mbps"].as_f64().unwrap_or(0.0) as f32);
    w.set_fps_now(v["fps_now"].as_f64().unwrap_or(0.0) as f32);
    w.set_message(s("message"));
    w.set_has_input(v["has_input"].as_bool().unwrap_or(true));
    w.set_enabled(v["enabled"].as_bool().unwrap_or(true));
    w.set_profile(v["profile"].as_i64().unwrap_or(0) as i32);
    w.set_position(match v["position"].as_str().unwrap_or("keep") {
        "left" => 1,
        "right" => 2,
        "above" => 3,
        "below" => 4,
        _ => 0,
    });
}

fn apply_devices(w: &MainWindow, json: &str) {
    let v: Value = serde_json::from_str(json).unwrap_or(Value::Null);
    let mut list = Vec::new();
    if let Some(map) = v.as_object() {
        for (fp, d) in map {
            list.push(Device {
                fingerprint: fp.into(),
                name: d["name"].as_str().unwrap_or("").into(),
                model: d["model"].as_str().unwrap_or("").into(),
                last_seen: format!("visto {}", fmt_ago(d["last_seen"].as_u64().unwrap_or(0))).into(),
            });
        }
    }
    w.set_devices(ModelRc::from(Rc::new(VecModel::from(list))));
}

fn apply_config(w: &MainWindow, v: &Value) {
    w.set_encoder_choice(match v["encoder"].as_str() {
        Some("hardware") => 1,
        Some("software") => 2,
        _ => 0,
    });
    w.set_codec_choice(match v["codec"].as_str() {
        Some("hevc") => 1,
        Some("h264") => 2,
        _ => 0,
    });
    w.set_fps_choice(if v["max_fps"].as_u64().unwrap_or(60) <= 30 { 0 } else { 1 });
}

pub fn run() -> Result<()> {
    let w = MainWindow::new()?;
    // Wayland app id = desktop file name, so KDE shows the right icon/name.
    // Needs the platform, which MainWindow::new() creates; must precede show().
    if let Err(e) = slint::set_xdg_app_id("br.com.padwing") {
        tracing::warn!("app id: {e}");
    }
    w.set_version(env!("CARGO_PKG_VERSION").into());
    w.set_autostart(crate::install::autostart_enabled());

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Cmd>();
    macro_rules! cb {
        ($setter:ident, |$($a:ident: $t:ty),*| $cmd:expr) => {{
            let tx = tx.clone();
            w.$setter(move |$($a: $t),*| { let _ = tx.send($cmd); });
        }};
    }
    cb!(on_disconnect, | | Cmd::Disconnect);
    cb!(on_set_enabled, |v: bool| Cmd::SetEnabled(v));
    cb!(on_set_profile, |p: i32| Cmd::SetProfile(p as u8));
    cb!(on_set_position, |p: i32| Cmd::SetPosition(match p {
        1 => "left",
        2 => "right",
        3 => "above",
        4 => "below",
        _ => "keep",
    }));
    cb!(on_forget, |fp: SharedString| Cmd::Forget(fp.to_string()));
    cb!(on_set_encoder, |i: i32| Cmd::SetOption("encoder", ["auto", "hardware", "software"][i.clamp(0, 2) as usize].into()));
    cb!(on_set_codec, |i: i32| Cmd::SetOption("codec", ["auto", "hevc", "h264"][i.clamp(0, 2) as usize].into()));
    cb!(on_set_fps, |i: i32| Cmd::SetOption("max_fps", if i == 0 { "30".into() } else { "60".into() }));
    cb!(on_start_daemon, | | Cmd::StartDaemon);
    w.on_open_display_settings(crate::tray::open_display_settings);
    w.on_set_autostart(|on| {
        if let Err(e) = crate::install::set_autostart(on) {
            eprintln!("autostart: {e:#}");
        }
    });

    // D-Bus worker thread.
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let set_phase = |p: &'static str| {
                let weak = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak.upgrade() {
                        w.set_phase(p.into());
                    }
                });
            };
            let Ok(conn) = zbus::Connection::session().await else {
                set_phase("nodaemon");
                return;
            };
            let dbus = zbus::fdo::DBusProxy::new(&conn).await.ok();
            let has_owner = |d: &Option<zbus::fdo::DBusProxy<'static>>| {
                let d = d.clone();
                async move {
                    match d {
                        Some(d) => d.name_has_owner(crate::dbus::BUS_NAME.try_into().unwrap()).await.unwrap_or(false),
                        None => false,
                    }
                }
            };
            if !has_owner(&dbus).await {
                spawn_daemon();
                let mut up = false;
                for _ in 0..40 {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    if has_owner(&dbus).await {
                        up = true;
                        break;
                    }
                }
                if !up {
                    set_phase("nodaemon");
                }
            }
            loop {
                let proxy = match DaemonProxy::new(&conn).await {
                    Ok(p) => p,
                    Err(_) => {
                        set_phase("nodaemon");
                        return;
                    }
                };
                let refresh = |proxy: DaemonProxy<'static>, weak: slint::Weak<MainWindow>| async move {
                    let st = proxy.state().await.ok();
                    let cfg = proxy.config().await.ok();
                    let dev = proxy.paired_devices().await.ok();
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(w) = weak.upgrade() else { return };
                        match st {
                            Some(st) => {
                                if let Ok(v) = serde_json::from_str::<Value>(&st) {
                                    apply_state(&w, &v);
                                }
                            }
                            None => w.set_phase("nodaemon".into()),
                        }
                        if let Some(c) = cfg.and_then(|c| serde_json::from_str::<Value>(&c).ok()) {
                            apply_config(&w, &c);
                        }
                        if let Some(d) = dev {
                            apply_devices(&w, &d);
                        }
                    });
                };
                refresh(proxy.clone(), weak.clone()).await;
                let mut changes = match proxy.receive_changed().await {
                    Ok(s) => s,
                    Err(_) => {
                        set_phase("nodaemon");
                        return;
                    }
                };
                use futures_util::StreamExt;
                loop {
                    tokio::select! {
                        sig = changes.next() => {
                            let Some(sig) = sig else { break };
                            if let Ok(args) = sig.args() {
                                let json = args.state().to_string();
                                let weak = weak.clone();
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let (Some(w), Ok(v)) = (weak.upgrade(), serde_json::from_str::<Value>(&json)) {
                                        apply_state(&w, &v);
                                    }
                                });
                            }
                        }
                        cmd = rx.recv() => {
                            let Some(cmd) = cmd else { return };
                            let r = match cmd {
                                Cmd::Disconnect => proxy.disconnect().await,
                                Cmd::SetEnabled(v) => proxy.set_enabled(v).await,
                                Cmd::SetProfile(p) => proxy.set_profile(p).await,
                                Cmd::SetPosition(p) => proxy.set_position(p).await,
                                Cmd::Forget(fp) => proxy.forget_device(&fp).await,
                                Cmd::SetOption(k, v) => proxy.set_option(k, &v).await.map(|_| ()),
                                Cmd::StartDaemon => {
                                    spawn_daemon();
                                    set_phase("starting");
                                    tokio::time::sleep(Duration::from_millis(1500)).await;
                                    Ok(())
                                }
                            };
                            if r.is_err() && !has_owner(&dbus).await {
                                set_phase("nodaemon");
                            }
                            refresh(proxy.clone(), weak.clone()).await;
                        }
                        // The daemon may restart; poll ownership slowly.
                        _ = tokio::time::sleep(Duration::from_secs(3)) => {
                            if !has_owner(&dbus).await { set_phase("nodaemon"); }
                        }
                    }
                }
            }
        });
    });

    w.run()?;
    Ok(())
}
