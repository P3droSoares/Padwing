// Padwing protocol v1 for the TV client (docs/protocol.md is the source of
// truth). Little-endian, no allocation on the UDP path.
#pragma once

#include <cstdint>
#include <cstring>
#include <string>
#include <vector>

namespace pw {

constexpr uint16_t kVersion = 1;
constexpr uint16_t kControlPort = 47800;
constexpr uint16_t kVideoPort = 47801;
constexpr size_t kMaxFrame = 1 << 20;

constexpr size_t kMaxDatagram = 1200;
constexpr size_t kHeaderLen = 24;
constexpr size_t kMaxFragment = kMaxDatagram - kHeaderLen;
constexpr size_t kDiscoverLen = 256;

namespace kind {
constexpr uint8_t kVideo = 0, kNack = 1, kProbe = 3, kDiscover = 4, kAnnounce = 5, kAudio = 6;
}
namespace msg {
// client -> host
constexpr uint8_t kHello = 0x01, kPairProof = 0x03, kRequestIdr = 0x05, kStats = 0x06,
                  kSetProfile = 0x0A, kGamepadAttach = 0x10, kGamepadState = 0x11;
// host -> client
constexpr uint8_t kWelcome = 0x81, kPairResult = 0x82, kStreamConfig = 0x83, kStatus = 0x84,
                  kAudioConfig = 0x85;
// both
constexpr uint8_t kPing = 0x08, kPong = 0x09, kBye = 0x0B;
}  // namespace msg
namespace bye {
constexpr uint8_t kNormal = 0, kPairingFailed = 1, kBusy = 2, kError = 3, kVersion = 4, kRejected = 5;
}
namespace caps {
// Hello extension (protocol §3.1): client kind and capabilities.
constexpr uint8_t kKindTablet = 0, kKindTv = 1;
constexpr uint8_t kAudioPcm = 1, kGamepad = 2;
}  // namespace caps

inline uint16_t rd16(const uint8_t* p) { return uint16_t(p[0] | p[1] << 8); }
inline uint32_t rd32(const uint8_t* p) { return uint32_t(p[0]) | uint32_t(p[1]) << 8 | uint32_t(p[2]) << 16 | uint32_t(p[3]) << 24; }
inline uint64_t rd64(const uint8_t* p) { return uint64_t(rd32(p)) | uint64_t(rd32(p + 4)) << 32; }
inline void wr16(uint8_t* p, uint16_t v) { p[0] = uint8_t(v); p[1] = uint8_t(v >> 8); }
inline void wr32(uint8_t* p, uint32_t v) { wr16(p, uint16_t(v)); wr16(p + 2, uint16_t(v >> 16)); }

// Builds one framed control message: u32 length | u8 type | payload.
class Writer {
 public:
  explicit Writer(uint8_t type) { b_.resize(4); b_.push_back(type); }
  Writer& u8(uint8_t v) { b_.push_back(v); return *this; }
  Writer& u16(uint16_t v) { u8(uint8_t(v)); return u8(uint8_t(v >> 8)); }
  Writer& u32(uint32_t v) { u16(uint16_t(v)); return u16(uint16_t(v >> 16)); }
  Writer& u64(uint64_t v) { u32(uint32_t(v)); return u32(uint32_t(v >> 32)); }
  Writer& i16(int16_t v) { return u16(uint16_t(v)); }
  Writer& bytes(const void* p, size_t n) { b_.insert(b_.end(), (const uint8_t*)p, (const uint8_t*)p + n); return *this; }
  Writer& str(const std::string& s) {
    size_t n = s.size() > 65535 ? 65535 : s.size();
    u16(uint16_t(n));
    return bytes(s.data(), n);
  }
  std::vector<uint8_t> done() {
    wr32(b_.data(), uint32_t(b_.size() - 4));
    return std::move(b_);
  }

 private:
  std::vector<uint8_t> b_;
};

// Reads a message body; any overrun sets ok = false and returns zeros.
class Reader {
 public:
  Reader(const uint8_t* p, size_t n) : p_(p), n_(n) {}
  bool ok = true;
  size_t left() const { return n_ - i_; }
  const uint8_t* take(size_t n) {
    if (!ok || i_ + n > n_) { ok = false; static const uint8_t z[64] = {}; return z; }
    const uint8_t* r = p_ + i_;
    i_ += n;
    return r;
  }
  uint8_t u8() { return *take(1); }
  uint16_t u16() { return rd16(take(2)); }
  uint32_t u32() { return rd32(take(4)); }
  uint64_t u64() { return rd64(take(8)); }
  std::string str() {
    uint16_t n = u16();
    if (!ok || i_ + n > n_) { ok = false; return std::string(); }
    std::string s((const char*)p_ + i_, n);
    i_ += n;
    return s;
  }

 private:
  const uint8_t* p_;
  size_t n_, i_ = 0;
};

// UDP header (protocol §5).
struct Header {
  uint8_t kind = 0, flags = 0;
  uint16_t generation = 0, frag_index = 0, frag_count = 0;
  uint32_t frame_id = 0, capture_us = 0;

  static bool parse(const uint8_t* b, size_t n, Header* h) {
    if (n < kHeaderLen) return false;
    h->kind = b[0];
    h->flags = b[1];
    h->generation = rd16(b + 2);
    h->frag_index = rd16(b + 4);
    h->frag_count = rd16(b + 6);
    h->frame_id = rd32(b + 8);
    h->capture_us = rd32(b + 12);
    return true;
  }
  void write(uint8_t* b) const {
    memset(b, 0, kHeaderLen);
    b[0] = kind;
    b[1] = flags;
    wr16(b + 2, generation);
    wr16(b + 4, frag_index);
    wr16(b + 6, frag_count);
    wr32(b + 8, frame_id);
    wr32(b + 12, capture_us);
  }
};

inline size_t encode_probe(uint8_t* out, uint32_t session_id) {
  Header h;
  h.kind = kind::kProbe;
  h.write(out);
  wr32(out + kHeaderLen, session_id);
  return kHeaderLen + 4;
}

// count = 0 means the whole frame never arrived.
inline size_t encode_nack(uint8_t* out, uint16_t generation, uint32_t frame_id, const uint16_t* missing, size_t n) {
  if (n > 256) n = 256;
  Header h;
  h.kind = kind::kNack;
  h.generation = generation;
  h.frame_id = frame_id;
  h.write(out);
  wr16(out + kHeaderLen, uint16_t(n));
  for (size_t i = 0; i < n; i++) wr16(out + kHeaderLen + 2 + i * 2, missing[i]);
  return kHeaderLen + 2 + n * 2;
}

inline void encode_discover(uint8_t* out) {
  memset(out, 0, kDiscoverLen);
  Header h;
  h.kind = kind::kDiscover;
  h.write(out);
}

struct Announce {
  std::string id, name, fp;
  uint16_t port = kControlPort;
};

inline bool decode_announce(const uint8_t* b, size_t n, Announce* a) {
  if (n < kHeaderLen || b[0] != kind::kAnnounce) return false;
  std::string text((const char*)b + kHeaderLen, n - kHeaderLen);
  bool v1 = false;
  size_t pos = 0;
  while (pos <= text.size()) {
    size_t e = text.find('\n', pos);
    if (e == std::string::npos) e = text.size();
    std::string line = text.substr(pos, e - pos);
    size_t eq = line.find('=');
    if (eq != std::string::npos) {
      std::string k = line.substr(0, eq), v = line.substr(eq + 1);
      if (k == "v") v1 = v == "1";
      else if (k == "id") a->id = v;
      else if (k == "name") a->name = v;
      else if (k == "fp") a->fp = v;
      else if (k == "port") a->port = uint16_t(atoi(v.c_str()));
    }
    pos = e + 1;
  }
  return v1 && !a->id.empty();
}

// AAD = "padw-v1" | generation u16 | frame_id u32 | flags u8 (video)
inline void video_aad(uint8_t out[14], uint16_t generation, uint32_t frame_id, uint8_t flags) {
  memcpy(out, "padw-v1", 7);
  wr16(out + 7, generation);
  wr32(out + 9, frame_id);
  out[13] = flags;
}

// AAD = "padw-a1" | generation u16 | seq u32 (audio, protocol §5.4)
inline void audio_aad(uint8_t out[13], uint16_t generation, uint32_t seq) {
  memcpy(out, "padw-a1", 7);
  wr16(out + 7, generation);
  wr32(out + 9, seq);
}

}  // namespace pw
