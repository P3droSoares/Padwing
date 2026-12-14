//! UDP video packets (§5): header, fragmentation, NACK, probe and the
//! reference client-side reassembler (mirrored by the Android app).

use std::collections::BTreeMap;

use crate::crypto::VideoCipher;
use crate::wire::{Reader, Writer};
use crate::{ProtoError, Result};

pub const MAX_DATAGRAM: usize = 1200;
pub const HEADER_LEN: usize = 24;
pub const MAX_FRAGMENT: usize = MAX_DATAGRAM - HEADER_LEN;

pub mod kind {
    pub const VIDEO: u8 = 0;
    pub const NACK: u8 = 1;
    pub const PROBE: u8 = 3;
    /// Unauthenticated "who is there" broadcast (client → host), padded to DISCOVER_LEN.
    pub const DISCOVER: u8 = 4;
    /// Reply to DISCOVER (host → client): the same public data mDNS announces.
    pub const ANNOUNCE: u8 = 5;
    /// One encrypted audio frame (host → client), §5.4.
    pub const AUDIO: u8 = 6;
}

/// Most PCM bytes one audio datagram may carry (room for header and tag).
pub const MAX_AUDIO_PAYLOAD: usize = MAX_DATAGRAM - HEADER_LEN - crate::crypto::TAG_LEN;

/// Builds an audio datagram: header (`frame_id` = sequence) + sealed PCM.
pub fn encode_audio(cipher: &crate::crypto::AudioCipher, generation: u16, seq: u32, capture_us: u32, pcm: &[u8]) -> Vec<u8> {
    assert!(pcm.len() <= MAX_AUDIO_PAYLOAD);
    let mut sealed = pcm.to_vec();
    cipher.seal(generation, seq, &mut sealed);
    let mut v = vec![0u8; HEADER_LEN];
    Header { kind: kind::AUDIO, generation, frag_count: 1, frame_id: seq, capture_us, ..Default::default() }.write(&mut v);
    v.extend_from_slice(&sealed);
    v
}

/// Decodes an audio datagram in place; returns the header and the PCM length.
pub fn decode_audio(cipher: &crate::crypto::AudioCipher, b: &mut [u8]) -> Result<(Header, usize)> {
    let h = Header::parse(b)?;
    if h.kind != kind::AUDIO {
        return Err(ProtoError::BadPacket);
    }
    let n = cipher.open(h.generation, h.frame_id, &mut b[HEADER_LEN..])?;
    Ok((h, n))
}

/// DISCOVER must be at least this long, and ANNOUNCE is never longer, so a
/// spoofed source cannot use the host as a traffic amplifier.
pub const DISCOVER_LEN: usize = 256;

pub const FLAG_KEYFRAME: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Header {
    pub kind: u8,
    pub flags: u8,
    pub generation: u16,
    pub frag_index: u16,
    pub frag_count: u16,
    pub frame_id: u32,
    pub capture_us: u32,
}

impl Header {
    pub fn write(&self, out: &mut [u8]) {
        out[0] = self.kind;
        out[1] = self.flags;
        out[2..4].copy_from_slice(&self.generation.to_le_bytes());
        out[4..6].copy_from_slice(&self.frag_index.to_le_bytes());
        out[6..8].copy_from_slice(&self.frag_count.to_le_bytes());
        out[8..12].copy_from_slice(&self.frame_id.to_le_bytes());
        out[12..16].copy_from_slice(&self.capture_us.to_le_bytes());
        out[16..24].fill(0);
    }

    pub fn parse(b: &[u8]) -> Result<Header> {
        if b.len() < HEADER_LEN {
            return Err(ProtoError::BadPacket);
        }
        Ok(Header {
            kind: b[0],
            flags: b[1],
            generation: u16::from_le_bytes([b[2], b[3]]),
            frag_index: u16::from_le_bytes([b[4], b[5]]),
            frag_count: u16::from_le_bytes([b[6], b[7]]),
            frame_id: u32::from_le_bytes(b[8..12].try_into().unwrap()),
            capture_us: u32::from_le_bytes(b[12..16].try_into().unwrap()),
        })
    }
}

/// Number of fragments for a sealed frame of `len` bytes.
pub fn fragment_count(len: usize) -> usize {
    len.div_ceil(MAX_FRAGMENT).max(1)
}

/// Writes datagram `index` of a sealed frame into `out`; returns its length.
pub fn write_fragment(base: &Header, sealed: &[u8], index: usize, out: &mut [u8; MAX_DATAGRAM]) -> usize {
    let count = fragment_count(sealed.len());
    let start = index * MAX_FRAGMENT;
    let end = (start + MAX_FRAGMENT).min(sealed.len());
    let h = Header { kind: kind::VIDEO, frag_index: index as u16, frag_count: count as u16, ..*base };
    h.write(&mut out[..HEADER_LEN]);
    out[HEADER_LEN..HEADER_LEN + (end - start)].copy_from_slice(&sealed[start..end]);
    HEADER_LEN + end - start
}

/// NACK body: count == 0 means "resend the whole frame".
pub fn encode_nack(generation: u16, frame_id: u32, missing: &[u16]) -> Vec<u8> {
    let mut v = vec![0u8; HEADER_LEN];
    Header { kind: kind::NACK, generation, frame_id, ..Default::default() }.write(&mut v);
    let n = missing.len().min(256);
    let mut w = Writer(&mut v);
    w.u16(n as u16);
    for m in &missing[..n] {
        w.u16(*m);
    }
    v
}

pub fn decode_nack(b: &[u8]) -> Result<(Header, Vec<u16>)> {
    let h = Header::parse(b)?;
    if h.kind != kind::NACK {
        return Err(ProtoError::BadPacket);
    }
    let mut r = Reader::new(&b[HEADER_LEN..]);
    let n = r.u16()? as usize;
    if n > 256 {
        return Err(ProtoError::BadPacket);
    }
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        v.push(r.u16()?);
    }
    Ok((h, v))
}

pub fn encode_probe(session_id: u32) -> Vec<u8> {
    let mut v = vec![0u8; HEADER_LEN + 4];
    Header { kind: kind::PROBE, ..Default::default() }.write(&mut v);
    v[HEADER_LEN..].copy_from_slice(&session_id.to_le_bytes());
    v
}

pub fn decode_probe(b: &[u8]) -> Result<u32> {
    let h = Header::parse(b)?;
    if h.kind != kind::PROBE || b.len() < HEADER_LEN + 4 {
        return Err(ProtoError::BadPacket);
    }
    Ok(u32::from_le_bytes(b[HEADER_LEN..HEADER_LEN + 4].try_into().unwrap()))
}

pub fn encode_discover() -> Vec<u8> {
    let mut v = vec![0u8; DISCOVER_LEN];
    Header { kind: kind::DISCOVER, ..Default::default() }.write(&mut v);
    v
}

pub fn is_discover(b: &[u8]) -> bool {
    b.len() >= DISCOVER_LEN && b[0] == kind::DISCOVER
}

/// Public host data, as in the mDNS TXT record (docs/protocol.md §1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announce {
    pub id: String,
    pub name: String,
    pub fp: String,
    pub port: u16,
}

/// `header ‖ "v=1\nid=…\nname=…\nfp=…\nport=…"` (UTF-8), at most DISCOVER_LEN bytes.
pub fn encode_announce(a: &Announce) -> Vec<u8> {
    let mut v = vec![0u8; HEADER_LEN];
    Header { kind: kind::ANNOUNCE, ..Default::default() }.write(&mut v);
    let head = format!("v=1\nid={}\nfp={}\nport={}\nname=", a.id, a.fp, a.port);
    v.extend_from_slice(head.as_bytes());
    let room = DISCOVER_LEN.saturating_sub(v.len());
    let mut name = a.name.as_str();
    while name.len() > room {
        let mut cut = name.len() - 1;
        while !name.is_char_boundary(cut) {
            cut -= 1;
        }
        name = &name[..cut];
    }
    v.extend_from_slice(name.as_bytes());
    v
}

pub fn decode_announce(b: &[u8]) -> Result<Announce> {
    if b.len() < HEADER_LEN || b[0] != kind::ANNOUNCE {
        return Err(ProtoError::BadPacket);
    }
    let text = std::str::from_utf8(&b[HEADER_LEN..]).map_err(|_| ProtoError::BadPacket)?;
    let mut a = Announce { id: String::new(), name: String::new(), fp: String::new(), port: 0 };
    let mut version_ok = false;
    for line in text.split('\n') {
        match line.split_once('=') {
            Some(("v", v)) => version_ok = v == "1",
            Some(("id", v)) => a.id = v.into(),
            Some(("name", v)) => a.name = v.into(),
            Some(("fp", v)) => a.fp = v.into(),
            Some(("port", v)) => a.port = v.parse().map_err(|_| ProtoError::BadPacket)?,
            _ => {}
        }
    }
    if !version_ok || a.id.is_empty() || a.port == 0 {
        return Err(ProtoError::BadPacket);
    }
    Ok(a)
}

// ---------------------------------------------------------------------------
// Reference reassembler (client side). Time is passed in, in microseconds.

#[derive(Debug, PartialEq, Eq)]
pub enum RxEvent {
    Frame { frame_id: u32, keyframe: bool, capture_us: u32, data: Vec<u8> },
    Nack { frame_id: u32, missing: Vec<u16> },
    RequestIdr,
}

struct Partial {
    count: Option<u16>,
    received: Vec<bool>,
    got: u16,
    data: Vec<u8>,
    last_len: usize,
    flags: u8,
    capture_us: u32,
    first_seen: u64,
    /// last packet received for this frame (tail-loss detection)
    last_rx: u64,
    last_nack: u64,
    nacks: u8,
}

impl Partial {
    fn new(now: u64) -> Self {
        Self {
            count: None,
            received: Vec::new(),
            got: 0,
            data: Vec::new(),
            last_len: 0,
            flags: 0,
            capture_us: 0,
            first_seen: now,
            last_rx: now,
            last_nack: 0,
            nacks: 0,
        }
    }
    fn complete(&self) -> bool {
        self.count.is_some_and(|c| self.got == c)
    }
    fn missing(&self) -> Vec<u16> {
        match self.count {
            None => Vec::new(),
            Some(c) => (0..c).filter(|i| !self.received[*i as usize]).collect(),
        }
    }
}

pub struct Reassembler {
    cipher: VideoCipher,
    generation: u16,
    next_id: u32,
    frames: BTreeMap<u32, Partial>,
    need_keyframe: bool,
    last_idr_request: u64,
    /// microseconds
    pub rtt_us: u64,
    pub stats_packets: u32,
    pub stats_recovered: u32,
    pub stats_dropped: u32,
}

const NACK_DELAY_US: u64 = 4_000;

impl Reassembler {
    pub fn new(key: &[u8; 32], generation: u16) -> Self {
        Self {
            cipher: VideoCipher::new(key),
            generation,
            next_id: 1,
            frames: BTreeMap::new(),
            need_keyframe: true,
            last_idr_request: 0,
            rtt_us: 5_000,
            stats_packets: 0,
            stats_recovered: 0,
            stats_dropped: 0,
        }
    }

    fn deadline_us(&self) -> u64 {
        (3 * self.rtt_us).max(60_000)
    }

    /// Feeds one datagram.
    pub fn push(&mut self, pkt: &[u8], now: u64, out: &mut Vec<RxEvent>) {
        let Ok(h) = Header::parse(pkt) else { return };
        if h.kind != kind::VIDEO || h.generation != self.generation || h.frag_count == 0 || h.frag_index >= h.frag_count
        {
            return;
        }
        if h.frame_id < self.next_id {
            return; // late duplicate
        }
        if h.frame_id > self.next_id + 4096 {
            return; // nonsense
        }
        self.stats_packets += 1;
        let payload = &pkt[HEADER_LEN..];
        let p = self.frames.entry(h.frame_id).or_insert_with(|| Partial::new(now));
        if p.count.is_none() {
            p.count = Some(h.frag_count);
            p.received = vec![false; h.frag_count as usize];
            p.data = vec![0; h.frag_count as usize * MAX_FRAGMENT];
            p.flags = h.flags;
            p.capture_us = h.capture_us;
        }
        if p.count != Some(h.frag_count) {
            return;
        }
        let i = h.frag_index as usize;
        if p.received[i] {
            return;
        }
        p.last_rx = now;
        let last = i + 1 == h.frag_count as usize;
        if (!last && payload.len() != MAX_FRAGMENT) || payload.len() > MAX_FRAGMENT {
            return;
        }
        if p.nacks > 0 {
            self.stats_recovered += 1;
        }
        p.received[i] = true;
        p.got += 1;
        p.data[i * MAX_FRAGMENT..i * MAX_FRAGMENT + payload.len()].copy_from_slice(payload);
        if last {
            p.last_len = payload.len();
        }
        // Frames older than this one with holes: NACK quickly.
        let fid = h.frame_id;
        self.nack_older(fid, now, out);
        self.deliver(now, out);
    }

    fn nack_older(&mut self, newest: u32, now: u64, out: &mut Vec<RxEvent>) {
        // Whole frames that never showed up.
        for id in self.next_id..newest {
            self.frames.entry(id).or_insert_with(|| Partial::new(now));
        }
        let rtt = self.rtt_us;
        for (&id, p) in self.frames.range_mut(..newest) {
            if !p.complete() && p.nacks == 0 {
                p.nacks = 1;
                p.last_nack = now;
                out.push(RxEvent::Nack { frame_id: id, missing: p.missing() });
            } else if !p.complete() && p.nacks == 1 && now.saturating_sub(p.last_nack) > rtt.max(10_000) {
                p.nacks = 2;
                p.last_nack = now;
                out.push(RxEvent::Nack { frame_id: id, missing: p.missing() });
            }
        }
    }

    /// Timers: tail-loss NACKs and deadlines. Call every few ms.
    pub fn poll(&mut self, now: u64, out: &mut Vec<RxEvent>) {
        let rtt = self.rtt_us;
        for (&id, p) in self.frames.iter_mut() {
            if p.complete() {
                continue;
            }
            // Tail loss: the frame stopped receiving packets (frames are paced, so a
            // large keyframe legitimately takes longer than NACK_DELAY to arrive).
            let silent = now.saturating_sub(p.last_rx);
            if (p.nacks == 0 && silent >= NACK_DELAY_US)
                || (p.nacks == 1 && now.saturating_sub(p.last_nack) > rtt.max(10_000))
            {
                p.nacks += 1;
                p.last_nack = now;
                out.push(RxEvent::Nack { frame_id: id, missing: p.missing() });
            }
        }
        // Deadline of the oldest pending frame.
        let deadline = self.deadline_us();
        if let Some((&id, p)) = self.frames.iter().next() {
            if id == self.next_id && !p.complete() && now.saturating_sub(p.first_seen) > deadline {
                self.frames.remove(&id);
                self.next_id = id + 1;
                self.stats_dropped += 1;
                self.mark_need_keyframe(now, out);
                self.deliver(now, out);
            }
        }
        if self.need_keyframe && now.saturating_sub(self.last_idr_request) > 250_000 && self.last_idr_request != 0 {
            self.last_idr_request = now;
            out.push(RxEvent::RequestIdr);
        }
    }

    fn mark_need_keyframe(&mut self, now: u64, out: &mut Vec<RxEvent>) {
        if !self.need_keyframe || now.saturating_sub(self.last_idr_request) > 250_000 {
            out.push(RxEvent::RequestIdr);
            self.last_idr_request = now.max(1);
        }
        self.need_keyframe = true;
    }

    fn deliver(&mut self, now: u64, out: &mut Vec<RxEvent>) {
        loop {
            // If the next expected frame is missing but a later keyframe is
            // complete, jump to it.
            if !self.frames.get(&self.next_id).is_some_and(|p| p.complete()) {
                if self.need_keyframe {
                    let jump = self
                        .frames
                        .iter()
                        .find(|(_, p)| p.complete() && p.flags & FLAG_KEYFRAME != 0)
                        .map(|(id, _)| *id);
                    if let Some(k) = jump {
                        let skipped: Vec<u32> = self.frames.range(..k).map(|(id, _)| *id).collect();
                        for s in skipped {
                            self.frames.remove(&s);
                        }
                        self.next_id = k;
                        continue;
                    }
                }
                return;
            }
            let id = self.next_id;
            let mut p = self.frames.remove(&id).unwrap();
            self.next_id = id + 1;
            let keyframe = p.flags & FLAG_KEYFRAME != 0;
            if self.need_keyframe && !keyframe {
                continue; // undecodable until the next IDR
            }
            let len = (p.count.unwrap() as usize - 1) * MAX_FRAGMENT + p.last_len;
            p.data.truncate(len);
            match self.cipher.open(self.generation, id, p.flags, &mut p.data) {
                Ok(n) => {
                    p.data.truncate(n);
                    if keyframe {
                        self.need_keyframe = false;
                    }
                    out.push(RxEvent::Frame { frame_id: id, keyframe, capture_us: p.capture_us, data: p.data });
                }
                Err(_) => {
                    self.stats_dropped += 1;
                    self.mark_need_keyframe(now, out);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_frame(c: &VideoCipher, gen: u16, id: u32, key: bool, size: usize) -> (Vec<u8>, Vec<Vec<u8>>) {
        let plain: Vec<u8> = (0..size).map(|i| (i * 7 + id as usize) as u8).collect();
        let mut sealed = plain.clone();
        let flags = if key { FLAG_KEYFRAME } else { 0 };
        c.seal(gen, id, flags, &mut sealed);
        let base = Header { generation: gen, frame_id: id, flags, capture_us: id * 1000, ..Default::default() };
        let mut pkts = Vec::new();
        let mut buf = [0u8; MAX_DATAGRAM];
        for i in 0..fragment_count(sealed.len()) {
            let n = write_fragment(&base, &sealed, i, &mut buf);
            pkts.push(buf[..n].to_vec());
        }
        (plain, pkts)
    }

    #[test]
    fn in_order_delivery() {
        let key = [5u8; 32];
        let c = VideoCipher::new(&key);
        let mut r = Reassembler::new(&key, 1);
        let mut ev = Vec::new();
        let (p1, k1) = make_frame(&c, 1, 1, true, 5000);
        let (p2, k2) = make_frame(&c, 1, 2, false, 100);
        for p in k1.iter().chain(k2.iter()) {
            r.push(p, 0, &mut ev);
        }
        assert_eq!(ev.len(), 2);
        assert!(matches!(&ev[0], RxEvent::Frame { frame_id: 1, keyframe: true, data, .. } if *data == p1));
        assert!(matches!(&ev[1], RxEvent::Frame { frame_id: 2, data, .. } if *data == p2));
    }

    #[test]
    fn nack_and_recover() {
        let key = [5u8; 32];
        let c = VideoCipher::new(&key);
        let mut r = Reassembler::new(&key, 1);
        let mut ev = Vec::new();
        let (_, k1) = make_frame(&c, 1, 1, true, 5000);
        let (_, k2) = make_frame(&c, 1, 2, false, 100);
        // drop fragment 2 of frame 1
        for (i, p) in k1.iter().enumerate() {
            if i != 2 {
                r.push(p, 0, &mut ev);
            }
        }
        assert!(ev.is_empty());
        r.push(&k2[0], 10_000, &mut ev);
        assert_eq!(ev, vec![RxEvent::Nack { frame_id: 1, missing: vec![2] }]);
        ev.clear();
        r.push(&k1[2], 12_000, &mut ev);
        assert_eq!(ev.len(), 2);
        assert_eq!(r.stats_recovered, 1);
    }

    #[test]
    fn lost_frame_requests_idr_and_skips_to_keyframe() {
        let key = [5u8; 32];
        let c = VideoCipher::new(&key);
        let mut r = Reassembler::new(&key, 1);
        let mut ev = Vec::new();
        let (_, k1) = make_frame(&c, 1, 1, true, 100);
        let (_, k2) = make_frame(&c, 1, 2, false, 3000);
        let (_, k3) = make_frame(&c, 1, 3, false, 100);
        let (_, k4) = make_frame(&c, 1, 4, true, 100);
        r.push(&k1[0], 0, &mut ev);
        assert_eq!(ev.len(), 1);
        ev.clear();
        r.push(&k2[0], 1000, &mut ev); // frame 2 incomplete forever
        r.push(&k3[0], 2000, &mut ev);
        ev.clear();
        r.poll(200_000, &mut ev);
        assert!(ev.contains(&RxEvent::RequestIdr));
        ev.clear();
        r.push(&k4[0], 210_000, &mut ev);
        assert!(matches!(ev.last(), Some(RxEvent::Frame { frame_id: 4, keyframe: true, .. })));
        assert!(!ev.iter().any(|e| matches!(e, RxEvent::Frame { frame_id: 3, .. })));
    }

    #[test]
    fn whole_frame_missing_nacks_all() {
        let key = [5u8; 32];
        let c = VideoCipher::new(&key);
        let mut r = Reassembler::new(&key, 1);
        let mut ev = Vec::new();
        let (_, k1) = make_frame(&c, 1, 1, true, 100);
        let (_, k3) = make_frame(&c, 1, 3, false, 100);
        r.push(&k1[0], 0, &mut ev);
        ev.clear();
        r.push(&k3[0], 5000, &mut ev);
        assert_eq!(ev, vec![RxEvent::Nack { frame_id: 2, missing: vec![] }]);
    }

    #[test]
    fn nack_roundtrip() {
        let b = encode_nack(2, 77, &[1, 5, 9]);
        let (h, m) = decode_nack(&b).unwrap();
        assert_eq!(h.frame_id, 77);
        assert_eq!(h.generation, 2);
        assert_eq!(m, vec![1, 5, 9]);
        assert_eq!(decode_probe(&encode_probe(1234)).unwrap(), 1234);
    }
}
