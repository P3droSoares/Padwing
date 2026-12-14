//! Video encryption (AES-256-GCM per access unit), pairing proof and
//! certificate fingerprints.

use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::{digest, hmac};

use crate::{ProtoError, Result};

pub const TAG_LEN: usize = 16;

pub fn fingerprint(cert_der: &[u8]) -> [u8; 32] {
    digest::digest(&digest::SHA256, cert_der).as_ref().try_into().unwrap()
}

pub fn fingerprint_hex(fp: &[u8; 32]) -> String {
    fp.iter().map(|b| format!("{b:02x}")).collect()
}

/// `HMAC-SHA256(PIN, "padwing-pair-v1" ‖ nonce ‖ host_fp ‖ client_fp)`
pub fn pair_proof(pin: &str, nonce: &[u8; 16], host_fp: &[u8; 32], client_fp: &[u8; 32]) -> [u8; 32] {
    let key = hmac::Key::new(hmac::HMAC_SHA256, pin.as_bytes());
    let mut ctx = hmac::Context::with_key(&key);
    ctx.update(b"padwing-pair-v1");
    ctx.update(nonce);
    ctx.update(host_fp);
    ctx.update(client_fp);
    ctx.sign().as_ref().try_into().unwrap()
}

/// Constant-time comparison.
pub fn proof_matches(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn nonce(frame_id: u32) -> Nonce {
    let mut n = [0u8; 12];
    n[8..].copy_from_slice(&frame_id.to_le_bytes());
    Nonce::assume_unique_for_key(n)
}

pub fn aad(generation: u16, frame_id: u32, flags: u8) -> [u8; 14] {
    let mut a = [0u8; 14];
    a[..7].copy_from_slice(b"padw-v1");
    a[7..9].copy_from_slice(&generation.to_le_bytes());
    a[9..13].copy_from_slice(&frame_id.to_le_bytes());
    a[13] = flags;
    a
}

pub struct VideoCipher {
    key: LessSafeKey,
}

impl VideoCipher {
    pub fn new(key: &[u8; 32]) -> Self {
        Self { key: LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).unwrap()) }
    }

    /// Encrypts `buf` in place and appends the tag.
    pub fn seal(&self, generation: u16, frame_id: u32, flags: u8, buf: &mut Vec<u8>) {
        self.key
            .seal_in_place_append_tag(nonce(frame_id), Aad::from(aad(generation, frame_id, flags)), buf)
            .expect("seal");
    }

    /// Decrypts in place; returns the plaintext length.
    pub fn open(&self, generation: u16, frame_id: u32, flags: u8, buf: &mut [u8]) -> Result<usize> {
        let p = self
            .key
            .open_in_place(nonce(frame_id), Aad::from(aad(generation, frame_id, flags)), buf)
            .map_err(|_| ProtoError::AuthFailed)?;
        Ok(p.len())
    }
}

/// `"padw-a1" ‖ generation ‖ seq` (§5.4). Audio has its own key, so its
/// nonces never collide with video nonces.
pub fn audio_aad(generation: u16, seq: u32) -> [u8; 13] {
    let mut a = [0u8; 13];
    a[..7].copy_from_slice(b"padw-a1");
    a[7..9].copy_from_slice(&generation.to_le_bytes());
    a[9..13].copy_from_slice(&seq.to_le_bytes());
    a
}

pub struct AudioCipher {
    key: LessSafeKey,
}

impl AudioCipher {
    pub fn new(key: &[u8; 32]) -> Self {
        Self { key: LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).unwrap()) }
    }

    pub fn seal(&self, generation: u16, seq: u32, buf: &mut Vec<u8>) {
        self.key.seal_in_place_append_tag(nonce(seq), Aad::from(audio_aad(generation, seq)), buf).expect("seal");
    }

    pub fn open(&self, generation: u16, seq: u32, buf: &mut [u8]) -> Result<usize> {
        let p = self
            .key
            .open_in_place(nonce(seq), Aad::from(audio_aad(generation, seq)), buf)
            .map_err(|_| ProtoError::AuthFailed)?;
        Ok(p.len())
    }
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    use ring::rand::SecureRandom;
    let mut b = [0u8; N];
    ring::rand::SystemRandom::new().fill(&mut b).expect("rng");
    b
}

/// Uniform 6-digit PIN.
pub fn random_pin() -> String {
    loop {
        let v = u32::from_le_bytes(random_bytes::<4>());
        // rejection sampling to avoid modulo bias
        if v < u32::MAX - (u32::MAX % 1_000_000) {
            return format!("{:06}", v % 1_000_000);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_open() {
        let c = VideoCipher::new(&[3; 32]);
        let mut b = b"hello frame".to_vec();
        c.seal(1, 5, 1, &mut b);
        assert_eq!(b.len(), 11 + TAG_LEN);
        let n = c.open(1, 5, 1, &mut b).unwrap();
        assert_eq!(&b[..n], b"hello frame");
    }

    #[test]
    fn tamper_fails() {
        let c = VideoCipher::new(&[3; 32]);
        let mut b = b"hello frame".to_vec();
        c.seal(1, 5, 1, &mut b);
        assert!(c.clone_open_with_flags(&b, 0).is_err());
        b[0] ^= 1;
        assert!(c.open(1, 5, 1, &mut b).is_err());
    }

    impl VideoCipher {
        fn clone_open_with_flags(&self, b: &[u8], flags: u8) -> Result<usize> {
            let mut v = b.to_vec();
            self.open(1, 5, flags, &mut v)
        }
    }

    #[test]
    fn pin_format() {
        for _ in 0..100 {
            let p = random_pin();
            assert_eq!(p.len(), 6);
            assert!(p.chars().all(|c| c.is_ascii_digit()));
        }
    }
}
