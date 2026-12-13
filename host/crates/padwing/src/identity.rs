//! Host identity (TLS certificate) and the list of paired tablets.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::config::data_dir;

pub struct Identity {
    pub host_id: String,
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub fingerprint: [u8; 32],
}

fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

impl Identity {
    pub fn load_or_create() -> Result<Self> {
        let dir = data_dir();
        std::fs::create_dir_all(&dir)?;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        let id_p = dir.join("host_id");
        let cert_p = dir.join("cert.der");
        let key_p = dir.join("key.der");
        if let (Ok(id), Ok(cert), Ok(key)) = (std::fs::read_to_string(&id_p), std::fs::read(&cert_p), std::fs::read(&key_p)) {
            if !id.trim().is_empty() && !cert.is_empty() && !key.is_empty() {
                let fingerprint = padwing_proto::crypto::fingerprint(&cert);
                return Ok(Self { host_id: id.trim().to_string(), cert_der: cert, key_der: key, fingerprint });
            }
        }
        let host_id = new_uuid();
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).context("gerar chave")?;
        let mut params = rcgen::CertificateParams::new(vec!["padwing.local".to_string()])?;
        params.distinguished_name.push(rcgen::DnType::CommonName, format!("Padwing {host_id}"));
        params.not_before = rcgen::date_time_ymd(2024, 1, 1);
        params.not_after = rcgen::date_time_ymd(2124, 1, 1);
        let cert = params.self_signed(&key)?;
        let cert_der = cert.der().to_vec();
        let key_der = key.serialize_der();
        write_private(&key_p, &key_der)?;
        write_private(&cert_p, &cert_der)?;
        write_private(&id_p, host_id.as_bytes())?;
        let fingerprint = padwing_proto::crypto::fingerprint(&cert_der);
        tracing::info!(host_id, "identidade criada");
        Ok(Self { host_id, cert_der, key_der, fingerprint })
    }

    pub fn short_fp(&self) -> String {
        padwing_proto::crypto::fingerprint_hex(&self.fingerprint)[..16].to_string()
    }
}

pub fn new_uuid() -> String {
    let mut b = padwing_proto::crypto::random_bytes::<16>();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairedDevice {
    pub name: String,
    pub model: String,
    pub paired_at: u64,
    pub last_seen: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct PairedStore {
    /// fingerprint hex -> device
    pub devices: BTreeMap<String, PairedDevice>,
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl PairedStore {
    fn path() -> std::path::PathBuf {
        data_dir().join("paired.json")
    }
    pub fn load() -> Self {
        std::fs::read(Self::path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn save(&self) -> Result<()> {
        std::fs::create_dir_all(data_dir())?;
        write_private(&Self::path(), &serde_json::to_vec_pretty(self)?)
    }
    pub fn contains(&self, fp: &str) -> bool {
        self.devices.contains_key(fp)
    }
    pub fn add(&mut self, fp: &str, name: &str, model: &str) {
        let now = now_secs();
        self.devices.insert(
            fp.to_string(),
            PairedDevice { name: name.into(), model: model.into(), paired_at: now, last_seen: now },
        );
    }
    pub fn touch(&mut self, fp: &str) {
        if let Some(d) = self.devices.get_mut(fp) {
            d.last_seen = now_secs();
        }
    }
}
