# Padwing protocol v1

Normative. Host = Linux PC (`padwing daemon`). Client = Android tablet or Samsung TV (Tizen app).
All integers little-endian. `str` = `u16 length` + UTF-8 bytes.
Code that changes the wire format must change this file and `docs/test-vectors/` in the same commit.

## 1. Ports and discovery

| Purpose | Transport | Port |
|---|---|---|
| Control | TCP + TLS 1.3 | 47800 |
| Video, audio, NACK, probe, LAN discovery | UDP | 47801 |
| Discovery | mDNS / DNS-SD | 5353 |

Service type `_padwing._tcp.local.`, port 47800. TXT records:

| key | value |
|---|---|
| `v` | protocol version (`1`) |
| `id` | host id (UUID, stable) |
| `name` | host display name |
| `fp` | first 16 hex chars of SHA-256 of the host certificate (DER) |

Clients without mDNS (the TV) broadcast a UDP `DISCOVER` to port 47801 (§5.5); hosts answer with `ANNOUNCE`.
Clients may also connect to a manually typed IP address.

## 2. TLS and identity

- Both sides own a long-lived self-signed ECDSA P-256 certificate.
- TLS 1.3 only. Host requests a client certificate (mandatory).
- Neither side validates the chain: identity = SHA-256 of the peer certificate DER ("fingerprint").
- Client keeps `host id → fingerprint` after pairing; mismatch = hard error ("identity changed").
- Host keeps the list of paired client fingerprints.

## 3. Control channel framing

```
u32 length      // bytes that follow (type + payload), max 1 MiB
u8  type
... payload
```

Unknown types are ignored (forward compatibility). TCP_NODELAY on both sides.

### 3.1 Client → host

| type | name | payload |
|---|---|---|
| 0x01 | Hello | `u16 version`, `str device_name`, `str model`, `u32 width`, `u32 height`, `u16 dpi`, `u16 refresh_hz`, `u8 codec_mask` (bit0 H.264, bit1 HEVC, bit2 AV1 — hardware decoders only), `u8 profile`, optional extension: `u8 client_kind` (0 tablet, 1 TV), `u8 caps` (bit0 PCM audio, bit1 game controllers). Absent extension = 0, 0; readers ignore further trailing bytes. |
| 0x03 | PairProof | `[32] hmac` |
| 0x05 | RequestIdr | — |
| 0x06 | Stats | `u32 frames_received`, `u32 frames_dropped`, `u32 packets_received`, `u32 packets_recovered`, `u16 decode_us_avg/10`, `u16 latency_ms` (estimated capture→display, 0 if unknown). All counters are **deltas for the interval since the previous Stats** (sent every second), not running totals. |
| 0x07 | Input | `u8 count`, then `count` × (`u8 kind`, `u8 id`, `u16 x`, `u16 y`). kind: 0 down, 1 move, 2 up, 3 cancel. x,y normalized 0..65535 over the video area. Host emits one touch frame per message. |
| 0x0A | SetProfile | `u8 profile` (0 auto, 1 sharp, 2 smooth) |
| 0x0D | DisplayChanged | `u32 width`, `u32 height` (rotation) |
| 0x10 | GamepadAttach | `u8 index` (0..3), `u8 present` (1 connected, 0 gone), `str name`. Only if `caps` bit1. |
| 0x11 | GamepadState | `u8 index`, `u32 buttons` (bit *i* = W3C "standard" gamepad button *i*, 0..16), 6 × `i16` axes: left x, left y, right x, right y (−32767..32767, y grows downward), left trigger, right trigger (0..32767); `u64 client_time_us`. Full state, sent on every change and at least every 100 ms while anything is held. The host keeps one virtual Xbox 360 controller per index and releases everything when the session ends. |

### 3.2 Host → client

| type | name | payload |
|---|---|---|
| 0x81 | Welcome | `u16 version`, `str host_name`, `str host_id`, `u8 paired` (1 = client already trusted), `[16] pair_nonce` |
| 0x82 | PairResult | `u8 ok`, `u8 attempts_left` |
| 0x83 | StreamConfig | `u16 generation`, `u8 codec` (0 H.264, 1 HEVC, 2 AV1), `u32 width`, `u32 height`, `u16 fps`, `u32 max_bitrate`, `[32] video_key`, `u32 session_id` |
| 0x84 | Status | `u8 code`, `str message` (human readable, already localized) |
| 0x85 | AudioConfig | `u16 generation`, `u8 codec` (0 PCM S16LE interleaved), `u32 sample_rate`, `u8 channels`, `u16 frame_samples` (per channel, per packet), `[32] audio_key`. Sent only if `caps` bit0, before `StreamConfig`. |

### 3.3 Both directions

| type | name | payload |
|---|---|---|
| 0x08 | Ping | `u64 sender_time_us` |
| 0x09 | Pong | `u64 echoed_time_us`, `u64 responder_time_us` |
| 0x0B | Bye | `u8 reason`, `str message` |

Ping every 1 s. No traffic for 4 s = dead session.
Bye reasons: 0 normal, 1 pairing failed, 2 busy (another client connected), 3 error, 4 version mismatch, 5 rejected by user.
Status codes: 0 info, 1 virtual display failed, 2 encoder failed, 3 paused.

## 4. Session flow

1. Client: TLS connect, sends `Hello`.
2. Host: `Welcome`. Version mismatch → `Bye(4)`.
3. If `paired = 0`: host shows a 6-digit PIN for 60 s. Client sends
   `PairProof = HMAC-SHA256(key = PIN as 6 ASCII digits, msg = "padwing-pair-v1" ‖ pair_nonce ‖ host_fp ‖ client_fp)`
   (fingerprints are the 32-byte raw SHA-256 values as seen by the client). Host answers `PairResult`.
   Three failures or expiry → `Bye(1)`.
4. Host creates the virtual output (Hello size), picks the codec, sends `AudioConfig` (if asked for and available), then `StreamConfig`.
5. Client configures the decoder and sends UDP `Probe` every 250 ms until video arrives.
   The host sends video to the source address of the first valid probe (same IP as the TLS peer).
6. First frame is an IDR. Later IDRs only on `RequestIdr` (rate limited to 1 per 250 ms) or reconfiguration.
7. On `DisplayChanged` or profile change the host may send a new `StreamConfig` with `generation + 1`; clients drop packets of older generations.

## 5. UDP packets

Max 1200 bytes per datagram. Header, 24 bytes:

```
u8  kind          0 video, 1 nack, 3 probe, 4 discover, 5 announce, 6 audio
u8  flags         video: bit0 keyframe
u16 generation
u16 frag_index
u16 frag_count
u32 frame_id
u32 capture_us    host CLOCK_MONOTONIC µs, truncated to 32 bits
u64 reserved      0
```

### 5.1 Video (kind 0)

The host encrypts each encoded access unit (Annex B) once:

```
nonce      = [0u8; 8] ‖ frame_id (u32 LE)
aad        = "padw-v1" ‖ generation (u16) ‖ frame_id (u32) ‖ flags (u8)
ciphertext = AES-256-GCM(video_key, nonce, aad, access_unit)   // includes 16-byte tag at the end
```

The ciphertext is split into `frag_count` fragments of at most 1176 bytes (`1200 − 24`); all fragments except the last are exactly 1176 bytes. The header repeats in every fragment.
`frame_id` starts at 1 for every generation and increases by 1 per encoded frame.

Client reassembly:
- A frame is complete when all fragments arrived. Decrypt; authentication failure = drop the frame.
- Missing fragments: send `NACK` as soon as a packet of a **later frame** arrives while an earlier frame is incomplete.
- Tail loss: if an incomplete frame has received **no packet for 4 ms**, NACK its missing fragments. (Measure silence since the frame's last packet, not its age: frames are paced, and a large keyframe legitimately takes longer than 4 ms to arrive.)
- Repeat a NACK only after `max(RTT, 10 ms)`; at most 3 NACKs per frame (the reference Rust reassembler sends 2).
- A frame still incomplete `max(3 × RTT, 60 ms)` after its first packet is lost: send `RequestIdr` (at most every 250 ms), discard P-frames until the next keyframe, keep showing the last picture.

### 5.2 NACK (kind 1, client → host)

Header with `frame_id` and `generation`; body: `u16 count`, then `count` × `u16 frag_index` (max 256). `count = 0` means the whole frame never arrived: resend every fragment.
The host retransmits from a ~250 ms history.

### 5.3 Probe (kind 3, client → host)

Header (other fields 0) + `u32 session_id`. Opens the path through stateful firewalls and tells the host where to send.

### 5.4 Audio (kind 6, host → client)

One datagram per audio frame, never fragmented (`frag_index` 0, `frag_count` 1). `frame_id` = sequence number, starting at 1 and increasing by 1; `capture_us` uses the video clock, so the client can schedule sound and picture together.

```
nonce      = [0u8; 8] ‖ seq (u32 LE)
aad        = "padw-a1" ‖ generation (u16) ‖ seq (u32)
ciphertext = AES-256-GCM(audio_key, nonce, aad, pcm)   // 16-byte tag at the end
```

The reference host sends 48 kHz stereo frames of 240 samples (5 ms, 960 bytes). Lost frames are not retransmitted; the client plays silence for the gap.

### 5.5 Discover (kind 4) and Announce (kind 5)

`DISCOVER` (client → host, broadcast or unicast to 47801): header with every other field 0, zero-padded to at least 256 bytes, so it is never smaller than the answer.
`ANNOUNCE` (host → sender of a valid `DISCOVER`): header + UTF-8 text, `key=value` lines: `v`, `id`, `fp`, `port`, `name` — the same public data as the mDNS TXT record. Never longer than 256 bytes. Neither packet is authenticated: the fingerprint is checked again in TLS.

## 6. Bitrate adaptation (host)

Encoder: constant quality with a bitrate ceiling (static desktop costs almost nothing).
Every `Stats` (1 Hz): if `packets_recovered / packets_received > 2 %` or `frames_dropped > 0` → ceiling × 0.85 (min 3 Mbit/s).
Five consecutive clean reports → ceiling × 1.05 (up to the profile maximum).

## 7. Security notes

- Video is encrypted with a fresh random key per session, delivered inside TLS.
- Pairing with a 6-digit PIN protects against passive attackers and casual misuse. An active
  man-in-the-middle present *during pairing* could brute-force the PIN offline from the proof;
  after pairing, certificate pinning prevents it. A PAKE (SPAKE2) is the planned upgrade (v2).
