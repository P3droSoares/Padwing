// Client-side video reassembly (protocol §5.1). Port of the tablet's
// Reassembler (android/.../proto/Video.kt), which mirrors the Rust reference
// in host/crates/padwing-proto/src/video.rs. Single-threaded: the UDP thread.
// Times are microseconds.
#pragma once

#include <algorithm>
#include <atomic>
#include <cstdint>
#include <cstring>
#include <vector>

#include "proto.h"

namespace pw {

struct FrameSlot {
  int64_t frame_id = -1;
  int count = 0;  // 0 = unknown (no packet of this frame yet)
  int got = 0;
  std::vector<uint8_t> received = std::vector<uint8_t>(64);
  std::vector<uint8_t> data = std::vector<uint8_t>(64 * kMaxFragment);
  size_t last_len = 0;
  uint8_t flags = 0;
  uint32_t capture_us = 0;
  int64_t first_seen = 0, last_rx = 0, last_nack = 0;
  int nacks = 0;

  bool complete() const { return count > 0 && got == count; }
  size_t length() const { return size_t(count - 1) * kMaxFragment + last_len; }
  bool keyframe() const { return flags & 1; }

  void reset(int64_t id, int64_t now) {
    frame_id = id;
    count = got = 0;
    last_len = 0;
    flags = 0;
    capture_us = 0;
    first_seen = last_rx = now;
    last_nack = 0;
    nacks = 0;
  }
  void init(int c, uint8_t f, uint32_t cap) {
    count = c;
    flags = f;
    capture_us = cap;
    if (received.size() < size_t(c)) received.resize(c);
    std::fill(received.begin(), received.begin() + c, 0);
    size_t need = size_t(c) * kMaxFragment;
    if (data.size() < need) data.resize(need);
  }
};

class Reassembler {
 public:
  struct Sink {
    virtual ~Sink() = default;
    // Decrypt + decode. Return false if the frame could not be used.
    virtual bool on_frame(FrameSlot& s) = 0;
    virtual void send_nack(uint32_t frame_id, const uint16_t* missing, size_t n) = 0;
    virtual void request_idr() = 0;
  };

  static constexpr int kRing = 128;
  static constexpr int64_t kNackDelayUs = 4000;
  static constexpr int kMaxNacks = 3;

  Reassembler(uint16_t generation, Sink* sink) : generation_(generation), sink_(sink), ring_(kRing) {}

  int64_t rtt_us = 5000;
  std::atomic<bool> force_keyframe{false};
  // Stats, reset by the reader every second.
  uint32_t stat_packets = 0, stat_recovered = 0, stat_dropped = 0, stat_frames = 0;

  void push(const uint8_t* b, size_t len, int64_t now) {
    Header h;
    if (!Header::parse(b, len, &h) || h.kind != kind::kVideo || h.generation != generation_) return;
    if (h.frag_count == 0 || h.frag_index >= h.frag_count) return;
    int64_t id = h.frame_id;
    if (id < next_id_ || id >= next_id_ + kRing) return;
    stat_packets++;
    FrameSlot& s = slot(id);
    if (s.frame_id != id) s.reset(id, now);
    if (s.count == 0) s.init(h.frag_count, h.flags, h.capture_us);
    if (s.count != h.frag_count || s.received[h.frag_index]) return;
    size_t payload = len - kHeaderLen;
    bool last = h.frag_index + 1 == h.frag_count;
    if ((!last && payload != kMaxFragment) || payload > kMaxFragment) return;
    if (s.nacks > 0) stat_recovered++;
    s.received[h.frag_index] = 1;
    s.got++;
    s.last_rx = now;
    memcpy(s.data.data() + size_t(h.frag_index) * kMaxFragment, b + kHeaderLen, payload);
    if (last) s.last_len = payload;
    if (id > highest_) highest_ = id;
    nack_older(id, now);
    deliver(now);
  }

  // Timers: tail-loss NACKs and the deadline of the oldest frame. Call every few ms.
  void poll(int64_t now) {
    for (int64_t id = next_id_; id <= highest_; id++) {
      FrameSlot* s = live(id);
      if (s && !s->complete()) {
        int64_t silent = now - s->last_rx;
        if ((s->nacks == 0 && silent >= kNackDelayUs) ||
            (s->nacks > 0 && s->nacks < kMaxNacks && now - s->last_nack > std::max<int64_t>(rtt_us, 10000))) {
          s->nacks++;
          s->last_nack = now;
          sink_->send_nack(uint32_t(id), missing_, missing_of(*s));
        }
      }
    }
    FrameSlot* head = live(next_id_);
    if (head && !head->complete() && now - head->first_seen > deadline_us()) {
      head->frame_id = -1;
      next_id_++;
      stat_dropped++;
      mark_need_keyframe(now);
      deliver(now);
    }
    if (need_keyframe_ && last_idr_request_ != 0 && now - last_idr_request_ > 250000) {
      last_idr_request_ = now;
      sink_->request_idr();
    }
  }

 private:
  FrameSlot& slot(int64_t id) { return ring_[size_t(id % kRing)]; }
  FrameSlot* live(int64_t id) {
    FrameSlot& s = slot(id);
    return s.frame_id == id ? &s : nullptr;
  }
  int64_t deadline_us() const { return std::max<int64_t>(3 * rtt_us, 60000); }

  size_t missing_of(const FrameSlot& s) {
    size_t n = 0;
    for (int i = 0; i < s.count && n < 256; i++)
      if (!s.received[i]) missing_[n++] = uint16_t(i);
    return n;
  }

  void nack_older(int64_t newest, int64_t now) {
    for (int64_t id = next_id_; id < newest; id++) {
      FrameSlot& s = slot(id);
      if (s.frame_id != id) s.reset(id, now);
      if (s.complete()) continue;
      if (s.nacks == 0 || (s.nacks < kMaxNacks && now - s.last_nack > std::max<int64_t>(rtt_us, 10000))) {
        s.nacks++;
        s.last_nack = now;
        sink_->send_nack(uint32_t(id), missing_, missing_of(s));
      }
    }
  }

  void mark_need_keyframe(int64_t now) {
    if (!need_keyframe_ || now - last_idr_request_ > 250000) {
      sink_->request_idr();
      last_idr_request_ = std::max<int64_t>(now, 1);
    }
    need_keyframe_ = true;
  }

  void deliver(int64_t now) {
    if (force_keyframe.exchange(false)) need_keyframe_ = true;
    for (;;) {
      FrameSlot* s = live(next_id_);
      if (!s || !s->complete()) {
        if (need_keyframe_) {
          // Jump to a later complete keyframe if there is one.
          int64_t found = -1;
          for (int64_t k = next_id_ + 1; k <= highest_; k++) {
            FrameSlot* c = live(k);
            if (c && c->complete() && c->keyframe()) { found = k; break; }
          }
          if (found > 0) {
            for (int64_t j = next_id_; j < found; j++)
              if (FrameSlot* d = live(j)) d->frame_id = -1;
            next_id_ = found;
            continue;
          }
        }
        return;
      }
      next_id_++;
      if (need_keyframe_ && !s->keyframe()) { s->frame_id = -1; continue; }
      bool ok = sink_->on_frame(*s);
      s->frame_id = -1;
      if (ok) {
        stat_frames++;
        if (s->keyframe()) need_keyframe_ = false;
      } else {
        stat_dropped++;
        mark_need_keyframe(now);
      }
    }
  }

  uint16_t generation_;
  Sink* sink_;
  std::vector<FrameSlot> ring_;
  int64_t next_id_ = 1, highest_ = 0;
  bool need_keyframe_ = true;
  int64_t last_idr_request_ = 0;
  uint16_t missing_[256];
};

}  // namespace pw
