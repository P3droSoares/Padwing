// Padwing TV client core: one session with a computer (control over TLS,
// video and audio over UDP), discovery, and the bridge to the UI (js/app.js).
//
// Threads:
//   main     JS, UI, and every Tizen WASM Player call that must run there
//            (creating the source, adding tracks, open/play).
//   control  TLS connection, pairing, ping, reconnection; the only thread
//            that touches the TLS context. Others queue messages for it.
//   media    UDP: probe, reassembly, NACK, decryption, AppendPacket.
//   discover DISCOVER broadcasts while the home screen is visible.
#include <arpa/inet.h>
#include <netinet/in.h>
#include <poll.h>
#include <pthread.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>

#include <atomic>
#include <cerrno>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include <emscripten.h>
#include <emscripten/threading.h>
#include <samsung/html/html_media_element.h>
#include <samsung/wasm/elementary_audio_track_config.h>
#include <samsung/wasm/elementary_media_packet.h>
#include <samsung/wasm/elementary_media_stream_source.h>
#include <samsung/wasm/elementary_media_stream_source_listener.h>
#include <samsung/wasm/elementary_media_track.h>
#include <samsung/wasm/elementary_media_track_listener.h>
#include <samsung/wasm/elementary_video_track_config.h>
#include <samsung/wasm/emss_version_info.h>

#include "crypto.h"
#include "proto.h"
#include "reassembler.h"

using namespace samsung;

namespace pw {
namespace {

// ------------------------------------------------------------------ utils

int64_t mono_us() { return int64_t(emscripten_get_now() * 1000.0); }

// Wall clock, identical in every thread (used to compare with the host clock).
int64_t wall_us() {
  timeval tv;
  gettimeofday(&tv, nullptr);
  return int64_t(tv.tv_sec) * 1000000 + tv.tv_usec;
}

std::string jstr(const std::string& s) {
  std::string o = "\"";
  for (unsigned char c : s) {
    switch (c) {
      case '"': o += "\\\""; break;
      case '\\': o += "\\\\"; break;
      case '\n': o += "\\n"; break;
      case '\r': o += "\\r"; break;
      case '\t': o += "\\t"; break;
      default:
        if (c < 0x20) {
          char b[8];
          snprintf(b, sizeof b, "\\u%04x", c);
          o += b;
        } else {
          o += char(c);
        }
    }
  }
  return o + "\"";
}

// Sends a JSON event to the UI (Module.onEvent), from any thread.
void emit(const std::string& json) {
  char* p = strdup(json.c_str());
  MAIN_THREAD_ASYNC_EM_ASM({
    var s = UTF8ToString($0);
    _free($0);
    if (Module.onEvent) Module.onEvent(s);
  }, p);
}

void log_line(const std::string& s) { emit("{\"t\":\"log\",\"msg\":" + jstr(s) + "}"); }

// ------------------------------------------------------------------ player
//
// Wraps the Tizen WASM Player: one <video id="video">, one source in
// ultra-low latency mode, a video track and an optional PCM audio track.
// Configuration runs on the main thread; appends come from the media thread
// under g_track_mu.

struct MediaConfig {
  uint8_t codec = 1;  // 0 H.264, 1 HEVC
  uint32_t width = 0, height = 0;
  uint16_t fps = 60;
  bool audio = false;
  uint32_t sample_rate = 48000;
  uint8_t channels = 2;
};

html::HTMLMediaElement* g_video = nullptr;
std::unique_ptr<wasm::ElementaryMediaStreamSource> g_source;
std::mutex g_track_mu;
wasm::ElementaryMediaTrack g_vtrack, g_atrack;
std::atomic<bool> g_vopen{false}, g_aopen{false};
std::atomic<uint32_t> g_vsession{0}, g_asession{0};
std::atomic<int> g_player_gen{0};       // bumped on every configure
std::atomic<bool> g_need_idr{false};    // video track (re)opened: ask for a keyframe
bool g_ultra_low = false;
MediaConfig g_mcfg;
bool g_attached = false, g_pending = false;

// pts base: host capture clock of the first frame after configure.
std::mutex g_pts_mu;
int64_t g_pts_base = -1, g_last_cap64 = 0;
uint32_t g_last_cap32 = 0;

double pts_of(uint32_t cap32) {
  std::lock_guard<std::mutex> l(g_pts_mu);
  if (g_pts_base < 0) {
    g_last_cap64 = cap32;
    g_last_cap32 = cap32;
    g_pts_base = cap32;
  } else {
    g_last_cap64 += int32_t(cap32 - g_last_cap32);
    g_last_cap32 = cap32;
  }
  double s = double(g_last_cap64 - g_pts_base) / 1e6;
  return s < 0 ? 0 : s;
}

struct TrackListener : wasm::ElementaryMediaTrackListener {
  bool video;
  explicit TrackListener(bool v) : video(v) {}
  void OnTrackOpen() override {
    (video ? g_vopen : g_aopen) = true;
    if (video) g_need_idr = true;
    log_line(std::string(video ? "video" : "audio") + " track open");
  }
  void OnTrackClosed(wasm::ElementaryMediaTrack::CloseReason r) override {
    (video ? g_vopen : g_aopen) = false;
    log_line(std::string(video ? "video" : "audio") + " track closed " + std::to_string(int(r)));
  }
  void OnSessionIdChanged(wasm::SessionId id) override {
    (video ? g_vsession : g_asession) = id;
    log_line(std::string(video ? "video" : "audio") + " session " + std::to_string(id));
  }
  void OnAppendError(wasm::OperationResult r) override {
    if (video) g_need_idr = true;
    log_line("append error " + std::to_string(int(r)));
  }
};
TrackListener g_vlistener(true), g_alistener(false);

void add_tracks();

struct SourceListener : wasm::ElementaryMediaStreamSourceListener {
  void OnSourceOpen() override { log_line("source open"); }
  void OnSourceClosed() override {
    log_line("source closed");
    // First "closed" = attached to the <video>: tracks can be added now.
    if (!g_attached) {
      g_attached = true;
      if (g_pending) add_tracks();
    }
  }
  void OnPipelineError(wasm::MediaPipelineError e, const char* m) override {
    emit("{\"t\":\"player_error\",\"code\":" + std::to_string(int(e)) + ",\"msg\":" + jstr(m ? m : "") + "}");
  }
};
SourceListener g_slistener;

// A fresh <video> element and player for every stream: reusing the element
// after its source was destroyed leaves the new source unable to play.
void fresh_video_element() {
  delete g_video;
  g_video = nullptr;
  EM_ASM({
    var old = document.getElementById('video');
    var v = document.createElement('video');
    v.id = 'video';
    v.autoplay = true;
    if (old) old.parentNode.replaceChild(v, old); else document.body.insertBefore(v, document.body.firstChild);
  });
  g_video = new html::HTMLMediaElement("video");
}

void reset_source() {
  {
    std::lock_guard<std::mutex> l(g_track_mu);
    g_vopen = g_aopen = false;
    g_vtrack = wasm::ElementaryMediaTrack();
    g_atrack = wasm::ElementaryMediaTrack();
  }
  g_source.reset();
  g_attached = false;
  fresh_video_element();
  g_source.reset(new wasm::ElementaryMediaStreamSource(
      g_ultra_low ? wasm::ElementaryMediaStreamSource::LatencyMode::kUltraLow
                  : wasm::ElementaryMediaStreamSource::LatencyMode::kLow,
      wasm::ElementaryMediaStreamSource::RenderingMode::kMediaElement));
  g_source->SetListener(&g_slistener);
  g_video->SetSrc(g_source.get());
  std::lock_guard<std::mutex> l(g_pts_mu);
  g_pts_base = -1;
}

void open_and_play() {
  g_source->Open([](wasm::OperationResult r) {
    if (r != wasm::OperationResult::kSuccess) {
      emit("{\"t\":\"player_error\",\"code\":" + std::to_string(int(r)) + ",\"msg\":\"open\"}");
      return;
    }
    g_video->Play([](wasm::OperationResult) {});
  });
}

void add_tracks() {
  g_pending = false;
  MediaConfig c = g_mcfg;
  std::string mime = c.codec == 0 ? "video/mp4; codecs=\"avc1.640033\"" : "video/mp4; codecs=\"hev1.1.6.L153.B0\"";
  wasm::ElementaryVideoTrackConfig vcfg(mime, {}, wasm::DecodingMode::kHardware, c.width, c.height, c.fps, 1);
  int gen = g_player_gen;
  g_source->AddTrack(vcfg, [c, gen](wasm::OperationResult r, wasm::ElementaryMediaTrack t) {
    if (gen != g_player_gen) return;
    if (r != wasm::OperationResult::kSuccess) {
      emit("{\"t\":\"player_error\",\"code\":" + std::to_string(int(r)) + ",\"msg\":\"video track\"}");
      return;
    }
    {
      std::lock_guard<std::mutex> l(g_track_mu);
      g_vtrack = std::move(t);
      g_vtrack.SetListener(&g_vlistener);
    }
    if (!c.audio) { open_and_play(); return; }
    wasm::ElementaryAudioTrackConfig acfg("audio/webm; codecs=\"pcm\"", {}, wasm::DecodingMode::kHardware, wasm::SampleFormat::kS16,
                                          c.channels == 1 ? wasm::ChannelLayout::kMono : wasm::ChannelLayout::kStereo,
                                          c.sample_rate);
    g_source->AddTrack(acfg, [gen](wasm::OperationResult r, wasm::ElementaryMediaTrack t) {
      if (gen != g_player_gen) return;
      if (r == wasm::OperationResult::kSuccess) {
        std::lock_guard<std::mutex> l(g_track_mu);
        g_atrack = std::move(t);
        g_atrack.SetListener(&g_alistener);
      } else {
        emit("{\"t\":\"player_error\",\"code\":" + std::to_string(int(r)) + ",\"msg\":\"audio track\"}");
      }
      open_and_play();
    });
  });
}

// Main thread.
void player_configure(MediaConfig* cp) {
  std::unique_ptr<MediaConfig> c(cp);
  g_player_gen++;
  g_mcfg = *c;
  reset_source();
  g_pending = true;
  if (g_attached) add_tracks();
}

void player_stop_main() {
  g_player_gen++;
  g_pending = false;
  {
    std::lock_guard<std::mutex> l(g_track_mu);
    g_vopen = g_aopen = false;
    g_vtrack = wasm::ElementaryMediaTrack();
    g_atrack = wasm::ElementaryMediaTrack();
  }
  g_source.reset();
  g_attached = false;
}

void player_configure_async(const MediaConfig& c) {
  emscripten_async_run_in_main_runtime_thread(EM_FUNC_SIG_VI, player_configure, new MediaConfig(c));
}

// Media thread. Returns false if the frame could not be used.
bool append_video(const uint8_t* data, size_t n, bool key, uint32_t cap) {
  std::lock_guard<std::mutex> l(g_track_mu);
  if (!g_vopen) return true;  // not ready yet: drop quietly, keyframe asked on open
  wasm::ElementaryMediaPacket p{};
  p.pts = wasm::Seconds(pts_of(cap));
  p.dts = p.pts;
  p.duration = wasm::Seconds(1.0 / (g_mcfg.fps ? g_mcfg.fps : 60));
  p.is_key_frame = key;
  p.data = data;
  p.data_size = n;
  p.width = g_mcfg.width;
  p.height = g_mcfg.height;
  p.framerate_num = g_mcfg.fps;
  p.framerate_den = 1;
  p.session_id = g_vsession;
  auto r = g_vtrack.AppendPacket(p);
  if (!r) {
    static int64_t last_log = 0;
    int64_t now = mono_us();
    if (now - last_log > 1000000) {
      last_log = now;
      log_line("video append failed " + std::to_string(int(r.operation_result)) + (key ? " (key)" : ""));
    }
  }
  return bool(r);
}

void append_audio(const uint8_t* data, size_t n, uint32_t cap) {
  std::lock_guard<std::mutex> l(g_track_mu);
  if (!g_aopen) return;
  {
    std::lock_guard<std::mutex> lp(g_pts_mu);
    if (g_pts_base < 0) return;  // align on the video timeline
  }
  size_t samples = n / (2 * (g_mcfg.channels ? g_mcfg.channels : 2));
  wasm::ElementaryMediaPacket p{};
  p.pts = wasm::Seconds(pts_of(cap));
  p.dts = p.pts;
  p.duration = wasm::Seconds(double(samples) / g_mcfg.sample_rate);
  p.is_key_frame = true;
  p.data = data;
  p.data_size = n;
  p.session_id = g_asession;
  g_atrack.AppendPacket(p);
}

// ------------------------------------------------------------------ session

struct ConnectParams {
  std::string ip;
  uint16_t port = kControlPort;
  std::string expected_fp;  // full hex fingerprint of a paired host, or ""
  std::string short_fp;     // first 16 hex chars from discovery, or ""
  uint32_t width = 1920, height = 1080;
  uint8_t profile = 0;
  bool audio = true;
};

Random* g_rng = nullptr;
Identity g_id;
std::string g_device_name = "TV", g_model = "Samsung TV";

class Session;
std::mutex g_session_mu;
std::shared_ptr<Session> g_session;

class Session : public std::enable_shared_from_this<Session> {
 public:
  explicit Session(const ConnectParams& p) : p_(p) {}

  void start() {
    auto self = shared_from_this();
    std::thread([self] { self->run_control(); }).detach();
  }

  void stop() {
    if (stopped_.exchange(true)) return;
    send(Writer(msg::kBye).u8(bye::kNormal).str("Desconectado na TV").done());
    {
      std::lock_guard<std::mutex> l(pin_mu_);
      pin_cv_.notify_all();
    }
  }

  void submit_pin(const std::string& pin) {
    std::lock_guard<std::mutex> l(pin_mu_);
    pin_ = pin;
    has_pin_ = true;
    pin_cv_.notify_all();
  }

  // Any thread.
  void send(std::vector<uint8_t> m) {
    std::lock_guard<std::mutex> l(out_mu_);
    out_.push_back(std::move(m));
  }

  void set_profile(uint8_t p) { send(Writer(msg::kSetProfile).u8(p).done()); }

 private:
  struct Fail {
    std::string code, msg;
    bool retry;
  };
  struct Retryable {
    std::string code;
    std::string why = "";
  };

  void state(const std::string& s, const std::string& extra = "") {
    emit("{\"t\":\"state\",\"s\":\"" + s + "\",\"host\":" + jstr(host_name_) + extra + "}");
  }

  void run_control() {
    host_name_ = p_.ip;
    bool ever_streamed = false;
    int64_t reconnect_since = 0;
    int backoff = 500;
    while (!stopped_) {
      try {
        run_once(reconnect_since != 0, [&] { ever_streamed = true; reconnect_since = 0; backoff = 500; });
        if (stopped_) break;
        throw Retryable{"dropped", "session ended"};
      } catch (const Fail& f) {
        if (!stopped_) state("failed", ",\"code\":" + jstr(f.code) + ",\"msg\":" + jstr(f.msg) + ",\"retry\":" + (f.retry ? "true" : "false"));
        break;
      } catch (const Retryable& r) {
        log_line("connection lost: " + r.code + (r.why.empty() ? "" : " (" + r.why + ")"));
        conn_.close();
        stop_media();
        if (stopped_) break;
        if (!ever_streamed) {
          state("failed", ",\"code\":" + jstr(r.code) + ",\"msg\":\"\",\"retry\":true");
          break;
        }
        if (!reconnect_since) reconnect_since = wall_us();
        state("reconnecting");
        for (int t = 0; t < backoff && !stopped_; t += 50) usleep(50000);
        backoff = backoff * 2 > 5000 ? 5000 : backoff * 2;
      }
    }
    // Flush the Bye if stop() queued one.
    flush();
    conn_.close();
    stop_media();
    emscripten_async_run_in_main_runtime_thread(EM_FUNC_SIG_V, player_stop_main);
    if (stopped_) state("ended");
  }

  bool flush() {
    std::deque<std::vector<uint8_t>> q;
    {
      std::lock_guard<std::mutex> l(out_mu_);
      q.swap(out_);
    }
    for (auto& m : q)
      if (!conn_.write(m.data(), m.size())) return false;
    return true;
  }

  // Reads the next message body into body_. Returns false on timeout.
  bool read_msg(int timeout_ms) {
    for (;;) {
      if (rx_.size() >= 4) {
        uint32_t len = rd32(rx_.data());
        if (len == 0 || len > kMaxFrame) throw Retryable{"dropped", "bad frame length"};
        if (rx_.size() >= 4 + len) {
          body_.assign(rx_.begin() + 4, rx_.begin() + 4 + len);
          rx_.erase(rx_.begin(), rx_.begin() + 4 + len);
          return true;
        }
      }
      uint8_t buf[16384];
      int n = conn_.read(buf, sizeof buf, timeout_ms);
      if (n < 0) throw Retryable{"dropped", "read: " + conn_.last_error()};
      if (n == 0) return false;
      rx_.insert(rx_.end(), buf, buf + n);
    }
  }

  // Waits for one message, answering pings; throws on Bye.
  uint8_t wait_msg(int timeout_ms) {
    int64_t end = mono_us() + int64_t(timeout_ms) * 1000;
    while (!stopped_) {
      if (!flush()) throw Retryable{"dropped", "write: " + conn_.last_error()};
      if (read_msg(50)) {
        uint8_t t = body_[0];
        if (t == msg::kBye) handle_bye();
        if (t == msg::kPing) {
          Reader r(body_.data() + 1, body_.size() - 1);
          uint64_t ts = r.u64();
          send(Writer(msg::kPong).u64(ts).u64(uint64_t(wall_us())).done());
          continue;
        }
        return t;
      }
      if (mono_us() > end) throw Retryable{"timeout"};
    }
    throw Retryable{"stopped"};
  }

  [[noreturn]] void handle_bye() {
    Reader r(body_.data() + 1, body_.size() - 1);
    uint8_t reason = r.u8();
    std::string m = r.str();
    switch (reason) {
      case bye::kVersion: throw Fail{"version", m, false};
      case bye::kPairingFailed: throw Fail{"pairing", m, true};
      case bye::kBusy: throw Fail{"busy", m, true};
      case bye::kRejected: throw Fail{"rejected", m, true};
      case bye::kNormal: throw Fail{"host_ended", m, true};
      default: throw Retryable{"dropped", "bye"};
    }
  }

  template <class F>
  void run_once(bool reconnecting, F on_streaming) {
    if (!reconnecting) state("connecting");
    rx_.clear();
    {
      std::lock_guard<std::mutex> l(out_mu_);
      out_.clear();
    }
    std::string err = conn_.connect(p_.ip, p_.port, g_id, *g_rng, 4000);
    if (!err.empty()) {
      log_line("connect: " + err);
      if (err == "refused") throw Retryable{"refused"};
      if (err == "timeout") throw Retryable{"timeout"};
      if (err.compare(0, 3, "tls") == 0) throw Retryable{"tls"};
      throw Retryable{"timeout"};
    }
    uint8_t caps = caps::kGamepad | (p_.audio ? caps::kAudioPcm : 0);
    // dpi picks the desktop scale on the host: 4K at 2x, 1440p at 1.5x, else 1x.
    uint16_t dpi = p_.height >= 2160 ? 320 : p_.height >= 1440 ? 240 : 160;
    send(Writer(msg::kHello)
             .u16(kVersion)
             .str(g_device_name)
             .str(g_model)
             .u32(p_.width)
             .u32(p_.height)
             .u16(dpi)
             .u16(60)
             .u8(1 | 2)  // H.264 | HEVC
             .u8(p_.profile)
             .u8(caps::kKindTv)
             .u8(caps)
             .done());
    if (wait_msg(10000) != msg::kWelcome) throw Retryable{"dropped", "no welcome"};
    Reader w(body_.data() + 1, body_.size() - 1);
    uint16_t version = w.u16();
    std::string host_name = w.str(), host_id = w.str();
    bool paired = w.u8() != 0;
    const uint8_t* np = w.take(16);
    uint8_t nonce[16];
    memcpy(nonce, np, 16);
    if (!w.ok || version != kVersion) throw Fail{"version", "", false};
    if (!host_name.empty()) host_name_ = host_name;
    std::string fp = hex(conn_.peer_fp(), 32);
    if ((!p_.expected_fp.empty() && p_.expected_fp != fp) ||
        (p_.expected_fp.empty() && !p_.short_fp.empty() && fp.compare(0, p_.short_fp.size(), p_.short_fp) != 0))
      throw Fail{"identity", host_name_, false};

    if (!paired) {
      int attempts = 3;
      bool wrong = false;
      for (;;) {
        state("pin", ",\"attempts\":" + std::to_string(attempts) + ",\"wrong\":" + (wrong ? "true" : "false"));
        std::string pin;
        {
          std::unique_lock<std::mutex> l(pin_mu_);
          has_pin_ = false;
          // Keep answering pings while the user types (up to 60 s on the host).
          while (!has_pin_ && !stopped_) {
            l.unlock();
            if (!flush()) throw Retryable{"dropped", "write: " + conn_.last_error()};
            if (read_msg(100)) {
              if (body_[0] == msg::kBye) handle_bye();
              if (body_[0] == msg::kPing) {
                Reader r(body_.data() + 1, body_.size() - 1);
                send(Writer(msg::kPong).u64(r.u64()).u64(uint64_t(wall_us())).done());
              }
            }
            l.lock();
          }
          pin = pin_;
        }
        if (stopped_) throw Retryable{"stopped"};
        uint8_t proof[32];
        pair_proof(pin, nonce, conn_.peer_fp(), g_id.fingerprint(), proof);
        send(Writer(msg::kPairProof).bytes(proof, 32).done());
        uint8_t t;
        while ((t = wait_msg(15000)) != msg::kPairResult) {}
        Reader r(body_.data() + 1, body_.size() - 1);
        bool ok = r.u8() != 0;
        attempts = r.u8();
        if (ok) break;
        wrong = true;
        if (attempts == 0) {
          try { wait_msg(2000); } catch (const Retryable&) {}
          throw Fail{"pin3x", "", true};
        }
      }
    }
    emit("{\"t\":\"paired\",\"id\":" + jstr(host_id) + ",\"name\":" + jstr(host_name_) + ",\"fp\":" + jstr(fp) +
         ",\"ip\":" + jstr(p_.ip) + ",\"port\":" + std::to_string(p_.port) + "}");
    if (!reconnecting) state("creating");

    // Stream configuration (audio config, if any, comes first).
    bool have_audio = false;
    for (;;) {
      uint8_t t = wait_msg(15000);
      if (t == msg::kAudioConfig) {
        Reader r(body_.data() + 1, body_.size() - 1);
        acfg_.generation = r.u16();
        acfg_.codec = r.u8();
        acfg_.rate = r.u32();
        acfg_.channels = r.u8();
        r.u16();  // frame samples (informative)
        memcpy(acfg_.key, r.take(32), 32);
        have_audio = r.ok && acfg_.codec == 0;
        continue;
      }
      if (t == msg::kStatus) {
        Reader r(body_.data() + 1, body_.size() - 1);
        uint8_t code = r.u8();
        std::string m = r.str();
        emit("{\"t\":\"status\",\"code\":" + std::to_string(code) + ",\"msg\":" + jstr(m) + "}");
        continue;
      }
      if (t == msg::kStreamConfig) break;
    }
    if (!reconnecting) state("starting");
    start_stream(have_audio);
    on_streaming();

    int64_t last_rx = mono_us(), last_ping = 0;
    while (!stopped_) {
      if (!flush()) throw Retryable{"dropped", "write: " + conn_.last_error()};
      bool got = read_msg(2);
      int64_t now = mono_us();
      if (got) {
        last_rx = now;
        uint8_t t = body_[0];
        Reader r(body_.data() + 1, body_.size() - 1);
        if (t == msg::kPing) {
          send(Writer(msg::kPong).u64(r.u64()).u64(uint64_t(wall_us())).done());
        } else if (t == msg::kPong) {
          int64_t echoed = int64_t(r.u64()), responder = int64_t(r.u64());
          int64_t t1 = wall_us();
          int64_t rtt = t1 - echoed;
          if (rtt < 0) rtt = 0;
          rtt_us_ = rtt;
          clock_offset_us_ = responder - (echoed + rtt / 2);
          have_offset_ = true;
        } else if (t == msg::kAudioConfig) {
          acfg_.generation = r.u16();
          acfg_.codec = r.u8();
          acfg_.rate = r.u32();
          acfg_.channels = r.u8();
          r.u16();
          memcpy(acfg_.key, r.take(32), 32);
          have_audio = r.ok && acfg_.codec == 0;
        } else if (t == msg::kStreamConfig) {
          start_stream(have_audio);
        } else if (t == msg::kStatus) {
          uint8_t code = r.u8();
          std::string m = r.str();
          emit("{\"t\":\"status\",\"code\":" + std::to_string(code) + ",\"msg\":" + jstr(m) + "}");
        } else if (t == msg::kBye) {
          handle_bye();
        }
      }
      if (now - last_rx > 4000000) throw Retryable{"dropped", "no message for 4 s"};
      if (now - last_ping >= 1000000) {
        last_ping = now;
        send(Writer(msg::kPing).u64(uint64_t(wall_us())).done());
      }
    }
  }

  // ---------------- media

  struct AudioCfg {
    uint16_t generation = 0;
    uint8_t codec = 0;
    uint32_t rate = 48000;
    uint8_t channels = 2;
    uint8_t key[32] = {};
  };

  struct VideoCfg {
    uint16_t generation;
    uint8_t codec;
    uint32_t width, height;
    uint16_t fps;
    uint32_t max_bitrate;
    uint8_t key[32];
    uint32_t session_id;
  };

  void start_stream(bool audio) {
    Reader r(body_.data() + 1, body_.size() - 1);
    VideoCfg v;
    v.generation = r.u16();
    v.codec = r.u8();
    v.width = r.u32();
    v.height = r.u32();
    v.fps = r.u16();
    v.max_bitrate = r.u32();
    memcpy(v.key, r.take(32), 32);
    v.session_id = r.u32();
    if (!r.ok) throw Retryable{"dropped", "bad message"};
    stop_media();
    MediaConfig mc;
    mc.codec = v.codec;
    mc.width = v.width;
    mc.height = v.height;
    mc.fps = v.fps;
    mc.audio = audio;
    mc.sample_rate = acfg_.rate;
    mc.channels = acfg_.channels;
    bool same = mcfg_valid_ && mc.codec == last_mc_.codec && mc.width == last_mc_.width &&
                mc.height == last_mc_.height && mc.audio == last_mc_.audio;
    if (!same) player_configure_async(mc);
    else g_need_idr = true;
    last_mc_ = mc;
    mcfg_valid_ = true;
    emit("{\"t\":\"config\",\"w\":" + std::to_string(v.width) + ",\"h\":" + std::to_string(v.height) +
         ",\"fps\":" + std::to_string(v.fps) + ",\"codec\":\"" + (v.codec == 0 ? "H.264" : v.codec == 1 ? "HEVC" : "AV1") +
         "\",\"audio\":" + (audio ? "true" : "false") + "}");
    state("streaming");
    media_stop_ = false;
    auto self = shared_from_this();
    AudioCfg a = acfg_;
    media_ = std::thread([self, v, a, audio] { self->run_media(v, a, audio); });
  }

  void stop_media() {
    media_stop_ = true;
    if (media_.joinable()) media_.join();
  }

  struct MediaSink : Reassembler::Sink {
    Session* s;
    StreamCipher* cipher;
    uint16_t generation;
    int fd;
    sockaddr_in host;
    uint32_t frames_appended = 0;
    int64_t lat_sum = 0;
    uint32_t lat_n = 0;
    bool on_frame(FrameSlot& f) override {
      uint8_t nonce[12] = {};
      wr32(nonce + 8, uint32_t(f.frame_id));
      uint8_t aad[14];
      video_aad(aad, generation, uint32_t(f.frame_id), f.flags);
      int n = cipher->open(nonce, aad, sizeof aad, f.data.data(), f.length());
      if (n < 0) return false;
      if (!append_video(f.data.data(), size_t(n), f.keyframe(), f.capture_us)) return false;
      frames_appended++;
      if (s->have_offset_) {
        uint32_t host_now = uint32_t(wall_us() + s->clock_offset_us_);
        uint32_t lat = host_now - f.capture_us;
        if (lat < 2000000) { lat_sum += lat; lat_n++; }
      }
      return true;
    }
    void send_nack(uint32_t frame_id, const uint16_t* missing, size_t n) override {
      uint8_t b[kMaxDatagram];
      size_t len = encode_nack(b, generation, frame_id, missing, n);
      sendto(fd, b, len, 0, (sockaddr*)&host, sizeof host);
    }
    void request_idr() override { s->send(Writer(msg::kRequestIdr).done()); }
  };

  void run_media(VideoCfg v, AudioCfg a, bool audio) {
    int fd = socket(AF_INET, SOCK_DGRAM, 0);
    int rcv = 8 << 20;
    setsockopt(fd, SOL_SOCKET, SO_RCVBUF, &rcv, sizeof rcv);
    sockaddr_in host{};
    host.sin_family = AF_INET;
    host.sin_port = htons(kVideoPort);
    host.sin_addr.s_addr = conn_.peer_ip();
    StreamCipher vc(v.key), ac(a.key);
    MediaSink sink;
    sink.s = this;
    sink.cipher = &vc;
    sink.generation = v.generation;
    sink.fd = fd;
    sink.host = host;
    Reassembler re(v.generation, &sink);
    re.rtt_us = rtt_us_ > 1000 ? rtt_us_.load() : 5000;
    uint8_t probe[64];
    size_t probe_len = encode_probe(probe, v.session_id);
    std::vector<uint8_t> buf(2048);
    bool got_video = false;
    int64_t last_probe = 0, last_stats = mono_us();
    uint64_t bytes = 0;
    uint32_t audio_lost = 0, audio_next = 0;
    while (!media_stop_ && !stopped_) {
      int64_t now = mono_us();
      if (now - last_probe > (got_video ? 5000000 : 250000)) {
        last_probe = now;
        sendto(fd, probe, probe_len, 0, (sockaddr*)&host, sizeof host);
      }
      if (g_need_idr.exchange(false)) {
        re.force_keyframe = true;
        send(Writer(msg::kRequestIdr).done());
      }
      pollfd p{fd, POLLIN, 0};
      if (poll(&p, 1, 4) > 0) {
        // Drain everything queued before running timers.
        for (int i = 0; i < 256; i++) {
          if (i > 0) {
            pollfd q{fd, POLLIN, 0};
            if (poll(&q, 1, 0) <= 0) break;
          }
          sockaddr_in src{};
          socklen_t sl = sizeof src;
          int n = recvfrom(fd, buf.data(), buf.size(), 0, (sockaddr*)&src, &sl);
          if (n <= 0) break;
          if (src.sin_addr.s_addr != host.sin_addr.s_addr) continue;
          bytes += size_t(n);
          int64_t t = mono_us();
          if (buf[0] == kind::kVideo) {
            got_video = true;
            re.push(buf.data(), size_t(n), t);
          } else if (buf[0] == kind::kAudio && audio && size_t(n) > kHeaderLen + 16) {
            Header h;
            Header::parse(buf.data(), size_t(n), &h);
            if (h.generation != a.generation) continue;
            if (audio_next && h.frame_id > audio_next) audio_lost += h.frame_id - audio_next;
            audio_next = h.frame_id + 1;
            uint8_t nonce[12] = {};
            wr32(nonce + 8, h.frame_id);
            uint8_t aad[13];
            audio_aad(aad, h.generation, h.frame_id);
            int m = ac.open(nonce, aad, sizeof aad, buf.data() + kHeaderLen, size_t(n) - kHeaderLen);
            if (m > 0) append_audio(buf.data() + kHeaderLen, size_t(m), h.capture_us);
          }
        }
      }
      re.rtt_us = rtt_us_ > 1000 ? rtt_us_.load() : 1000;
      re.poll(mono_us());
      now = mono_us();
      if (now - last_stats >= 1000000) {
        double dt = (now - last_stats) / 1e6;
        last_stats = now;
        uint32_t lat = sink.lat_n ? uint32_t(sink.lat_sum / sink.lat_n / 1000) : 0;
        double loss = re.stat_packets ? double(re.stat_recovered) / re.stat_packets : 0;
        int q = (re.stat_dropped > 0 || loss > 0.15) ? 0 : (loss > 0.03 || rtt_us_ > 30000) ? 1 : 2;
        send(Writer(msg::kStats)
                 .u32(re.stat_frames)
                 .u32(re.stat_dropped)
                 .u32(re.stat_packets)
                 .u32(re.stat_recovered)
                 .u16(0)
                 .u16(uint16_t(lat > 65535 ? 65535 : lat))
                 .done());
        char js[256];
        snprintf(js, sizeof js,
                 "{\"t\":\"stats\",\"fps\":%d,\"mbps\":%.1f,\"rtt\":%.1f,\"lat\":%u,\"drop\":%u,\"q\":%d,\"alost\":%u}",
                 int(sink.frames_appended / dt + 0.5), bytes * 8 / 1e6 / dt, rtt_us_ / 1000.0, lat, re.stat_dropped, q,
                 audio_lost);
        emit(js);
        sink.frames_appended = 0;
        sink.lat_sum = 0;
        sink.lat_n = 0;
        bytes = 0;
        audio_lost = 0;
        re.stat_frames = re.stat_dropped = re.stat_packets = re.stat_recovered = 0;
      }
    }
    close(fd);
  }

  ConnectParams p_;
  TlsConn conn_;
  std::atomic<bool> stopped_{false};
  std::string host_name_;
  std::vector<uint8_t> rx_, body_;
  std::mutex out_mu_;
  std::deque<std::vector<uint8_t>> out_;
  std::mutex pin_mu_;
  std::condition_variable pin_cv_;
  std::string pin_;
  bool has_pin_ = false;
  std::atomic<int64_t> rtt_us_{5000};
  std::atomic<int64_t> clock_offset_us_{0};
  std::atomic<bool> have_offset_{false};
  AudioCfg acfg_;
  MediaConfig last_mc_;
  bool mcfg_valid_ = false;
  std::thread media_;
  std::atomic<bool> media_stop_{false};
};

// ------------------------------------------------------------------ discovery

std::atomic<bool> g_discovering{false};
std::atomic<int> g_discover_gen{0};

void run_discovery(int gen) {
  int fd = socket(AF_INET, SOCK_DGRAM, 0);
  int one = 1;
  setsockopt(fd, SOL_SOCKET, SO_BROADCAST, &one, sizeof one);
  sockaddr_in bc{};
  bc.sin_family = AF_INET;
  bc.sin_port = htons(kVideoPort);
  bc.sin_addr.s_addr = INADDR_BROADCAST;
  uint8_t d[kDiscoverLen];
  encode_discover(d);
  uint8_t buf[1500];
  int64_t last = 0;
  while (g_discovering && gen == g_discover_gen) {
    int64_t now = mono_us();
    if (now - last > 1500000) {
      last = now;
      sendto(fd, d, sizeof d, 0, (sockaddr*)&bc, sizeof bc);
    }
    pollfd p{fd, POLLIN, 0};
    if (poll(&p, 1, 200) <= 0) continue;
    sockaddr_in src{};
    socklen_t sl = sizeof src;
    int n = recvfrom(fd, buf, sizeof buf, 0, (sockaddr*)&src, &sl);
    Announce a;
    if (n > 0 && decode_announce(buf, size_t(n), &a)) {
      char ip[32];
      inet_ntop(AF_INET, &src.sin_addr, ip, sizeof ip);
      emit("{\"t\":\"host\",\"id\":" + jstr(a.id) + ",\"name\":" + jstr(a.name) + ",\"fp\":" + jstr(a.fp) +
           ",\"ip\":" + jstr(ip) + ",\"port\":" + std::to_string(a.port) + "}");
    }
  }
  close(fd);
}

}  // namespace
}  // namespace pw

// ------------------------------------------------------------------ JS API

using namespace pw;

extern "C" {

// Loads (or creates) the TV identity and prepares the player. Main thread.
EMSCRIPTEN_KEEPALIVE void pw_init(const char* key_pem, const char* cert_pem, const char* device_name, const char* model) {
  if (!g_rng) g_rng = new Random();
  g_device_name = device_name;
  g_model = model;
  if (!g_id.load(key_pem, cert_pem)) {
    if (!g_id.generate(*g_rng, "Padwing TV")) {
      emit("{\"t\":\"fatal\",\"code\":\"identity\"}");
      return;
    }
    emit("{\"t\":\"identity\",\"key\":" + jstr(g_id.key_pem()) + ",\"cert\":" + jstr(g_id.cert_pem()) + "}");
  }
  if (!g_video) {
    g_video = new html::HTMLMediaElement("video");
    g_ultra_low = wasm::EmssVersionInfo::Create().has_ultra_low_latency;
  }
  emit(std::string("{\"t\":\"ready\",\"ultraLow\":") + (g_ultra_low ? "true" : "false") + ",\"fp\":\"" +
       hex(g_id.fingerprint(), 32) + "\"}");
}

EMSCRIPTEN_KEEPALIVE void pw_connect(const char* ip, int port, const char* expected_fp, const char* short_fp, int width,
                                     int height, int profile, int audio) {
  ConnectParams p;
  p.ip = ip;
  p.port = uint16_t(port ? port : kControlPort);
  p.expected_fp = expected_fp;
  p.short_fp = short_fp;
  p.width = uint32_t(width);
  p.height = uint32_t(height);
  p.profile = uint8_t(profile);
  p.audio = audio != 0;
  std::shared_ptr<Session> old;
  {
    std::lock_guard<std::mutex> l(g_session_mu);
    old = g_session;
    g_session = std::make_shared<Session>(p);
  }
  if (old) old->stop();
  g_session->start();
}

EMSCRIPTEN_KEEPALIVE void pw_pin(const char* pin) {
  std::lock_guard<std::mutex> l(g_session_mu);
  if (g_session) g_session->submit_pin(pin);
}

EMSCRIPTEN_KEEPALIVE void pw_stop() {
  std::shared_ptr<Session> s;
  {
    std::lock_guard<std::mutex> l(g_session_mu);
    s.swap(g_session);
  }
  if (s) s->stop();
}

EMSCRIPTEN_KEEPALIVE void pw_set_profile(int p) {
  std::lock_guard<std::mutex> l(g_session_mu);
  if (g_session) g_session->set_profile(uint8_t(p));
}

EMSCRIPTEN_KEEPALIVE void pw_gamepad_attach(int index, int present, const char* name) {
  std::lock_guard<std::mutex> l(g_session_mu);
  if (g_session) g_session->send(Writer(msg::kGamepadAttach).u8(uint8_t(index)).u8(present ? 1 : 0).str(name).done());
}

EMSCRIPTEN_KEEPALIVE void pw_gamepad_state(int index, unsigned buttons, int lx, int ly, int rx, int ry, int lt, int rt) {
  std::lock_guard<std::mutex> l(g_session_mu);
  if (!g_session) return;
  g_session->send(Writer(msg::kGamepadState)
                      .u8(uint8_t(index))
                      .u32(buttons)
                      .i16(int16_t(lx))
                      .i16(int16_t(ly))
                      .i16(int16_t(rx))
                      .i16(int16_t(ry))
                      .i16(int16_t(lt))
                      .i16(int16_t(rt))
                      .u64(uint64_t(wall_us()))
                      .done());
}

EMSCRIPTEN_KEEPALIVE void pw_discover(int on) {
  if (on) {
    if (g_discovering.exchange(true)) return;
    int gen = ++g_discover_gen;
    std::thread([gen] { run_discovery(gen); }).detach();
  } else {
    g_discovering = false;
    g_discover_gen++;
  }
}

int main() {
  // The UI drives everything through the exported functions.
  EM_ASM({ if (Module.onCoreLoaded) Module.onCoreLoaded(); });
  emscripten_exit_with_live_runtime();
  return 0;
}

}  // extern "C"
