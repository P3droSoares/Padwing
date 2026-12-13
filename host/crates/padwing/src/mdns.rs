//! DNS-SD advertisement (`_padwing._tcp`) on LAN interfaces only.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use tracing::{info, warn};

use crate::daemon::Daemon;

fn is_virtual(name: &str) -> bool {
    const SKIP: &[&str] = &["lo", "docker", "br-", "veth", "virbr", "vmnet", "vboxnet", "tailscale", "zt", "tun", "tap", "wg", "podman", "cni", "flannel", "kube"];
    SKIP.iter().any(|p| name.starts_with(p))
}

fn ifaces() -> Vec<(String, IpAddr)> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback() && !is_virtual(&i.name))
        .filter_map(|i| match i.ip() {
            IpAddr::V4(v4) if !v4.is_link_local() => Some((i.name.clone(), IpAddr::V4(v4))),
            _ => None,
        })
        .collect()
}

/// IPv4 addresses a tablet on the same network can reach.
pub fn lan_addresses() -> Vec<IpAddr> {
    ifaces().into_iter().map(|(_, a)| a).collect()
}

fn sanitize(h: &str) -> String {
    let s: String = h.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect();
    if s.is_empty() { "padwing-host".into() } else { s }
}

/// Keeps the service registered; re-registers when addresses change.
pub fn spawn(d: Arc<Daemon>) {
    std::thread::Builder::new()
        .name("padwing-mdns".into())
        .spawn(move || {
            let sd = match ServiceDaemon::new() {
                Ok(s) => s,
                Err(e) => {
                    warn!("mDNS indisponível: {e}");
                    return;
                }
            };
            let _ = sd.disable_interface(IfKind::IPv6);
            let mut disabled: Vec<String> = Vec::new();
            let mut current: Vec<IpAddr> = Vec::new();
            let mut registered: Option<String> = None;
            loop {
                // Keep virtual/bridge interfaces out of mDNS.
                for i in if_addrs::get_if_addrs().unwrap_or_default() {
                    if is_virtual(&i.name) && !disabled.contains(&i.name) {
                        let _ = sd.disable_interface(IfKind::Name(i.name.clone()));
                        disabled.push(i.name);
                    }
                }
                let addrs = lan_addresses();
                if addrs != current {
                    if let Some(full) = registered.take() {
                        let _ = sd.unregister(&full);
                    }
                    current = addrs.clone();
                    if !addrs.is_empty() {
                        let host = sanitize(&d.host_name);
                        let port = d.cfg.lock().unwrap().control_port;
                        let fp = d.id.short_fp();
                        let props = [
                            ("v", "1"),
                            ("id", d.id.host_id.as_str()),
                            ("name", d.host_name.as_str()),
                            ("fp", fp.as_str()),
                        ];
                        let ips: Vec<IpAddr> = addrs.clone();
                        match ServiceInfo::new(
                            padwing_proto::SERVICE_TYPE,
                            &d.host_name,
                            &format!("{host}.local."),
                            &ips[..],
                            port,
                            &props[..],
                        ) {
                            Ok(info) => {
                                let full = info.get_fullname().to_string();
                                match sd.register(info) {
                                    Ok(()) => {
                                        info!(?addrs, "anunciado na rede (mDNS)");
                                        registered = Some(full);
                                    }
                                    Err(e) => warn!("mDNS register: {e}"),
                                }
                            }
                            Err(e) => warn!("mDNS ServiceInfo: {e}"),
                        }
                    }
                    let shown: Vec<String> = current.iter().map(|a| a.to_string()).collect();
                    d.update_ui(|s| s.addresses = shown);
                }
                std::thread::sleep(Duration::from_secs(10));
            }
        })
        .expect("mdns thread");
}
