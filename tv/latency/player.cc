// Phase 0 latency prototype: receive HEVC/H.264 access units over TCP from
// pc_stream.py and feed them to the Tizen WASM Player in ultra-low latency
// mode. The PC first sends a config header (little-endian):
//   "PWCF" | u8 codec (0 HEVC, 1 H.264) | u16 width | u16 height | u8 fps
// then frames:
//   u32 length of the rest | u8 flags (bit0 keyframe) | u64 pc_send_us | Annex-B access unit
// After each append the TV sends back the 8-byte pc_send_us so the PC can
// measure network + append time. Display latency is measured with a camera.
#include <arpa/inet.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>
#include <pthread.h>
#include <atomic>
#include <chrono>
#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

#include <emscripten.h>
#include <emscripten/threading.h>
#include <samsung/html/html_media_element.h>
#include <samsung/wasm/elementary_media_packet.h>
#include <samsung/wasm/elementary_media_stream_source.h>
#include <samsung/wasm/elementary_media_stream_source_listener.h>
#include <samsung/wasm/elementary_media_track.h>
#include <samsung/wasm/elementary_media_track_listener.h>
#include <samsung/wasm/elementary_video_track_config.h>
#include <samsung/wasm/emss_version_info.h>

using namespace samsung;

static std::string g_pc = "192.168.1.10";
static std::string g_codec = "hevc";
static int g_w = 3840, g_h = 2160, g_fps = 60;

static html::HTMLMediaElement* g_video;
static wasm::ElementaryMediaStreamSource* g_source;
static wasm::ElementaryMediaTrack g_track;
static std::atomic<bool> g_track_open{false};
static std::atomic<int> g_session{0};
static std::atomic<long> g_frames{0}, g_errors{0}, g_bytes{0};
// The track can be added only once the source is attached to the <video>
// (OnSourceClosed) and the stream config has arrived; whichever comes last
// triggers setup on the main thread.
static bool g_attached = false, g_cfg = false, g_setup_done = false;
static void try_setup();

static double now_ms() {
  timeval tv;
  gettimeofday(&tv, nullptr);
  return tv.tv_sec * 1000.0 + tv.tv_usec / 1000.0;
}

struct TrackListener : wasm::ElementaryMediaTrackListener {
  void OnTrackOpen() override { g_track_open = true; printf("track.open\n"); }
  void OnTrackClosed(wasm::ElementaryMediaTrack::CloseReason r) override {
    g_track_open = false;
    printf("track.closed reason=%d\n", (int)r);
  }
  void OnSessionIdChanged(wasm::SessionId id) override { g_session = id; printf("track.session=%u\n", id); }
  void OnAppendError(wasm::OperationResult r) override { g_errors++; if (g_errors < 5) printf("track.append_error=%d\n", (int)r); }
} g_track_listener;

struct SourceListener : wasm::ElementaryMediaStreamSourceListener {
  void OnSourceOpen() override { printf("source.open\n"); }
  void OnSourceClosed() override {
    printf("source.closed\n");
    if (!g_attached) { g_attached = true; try_setup(); }
  }
  void OnPipelineError(wasm::MediaPipelineError e, const char* m) override { printf("source.pipeline_error=%d %s\n", (int)e, m ? m : ""); }
} g_source_listener;

static void* net_thread(void*) {
  for (;;) {
    int s = socket(AF_INET, SOCK_STREAM, 0);
    sockaddr_in a{};
    a.sin_family = AF_INET;
    a.sin_port = htons(47893);
    inet_pton(AF_INET, g_pc.c_str(), &a.sin_addr);
    if (connect(s, (sockaddr*)&a, sizeof a) < 0) { close(s); sleep(1); continue; }
    int one = 1;
    setsockopt(s, IPPROTO_TCP, 1, &one, sizeof one);
    int rcv = 8 << 20;
    setsockopt(s, SOL_SOCKET, SO_RCVBUF, &rcv, sizeof rcv);
    printf("net.connected\n");
    std::vector<uint8_t> buf;
    long idx = 0;
    auto read_full = [&](void* p, size_t n) {
      uint8_t* q = (uint8_t*)p;
      while (n) { int r = recv(s, q, n, 0); if (r <= 0) return false; q += r; n -= r; }
      return true;
    };
    uint8_t cfg[10];
    if (!read_full(cfg, sizeof cfg) || memcmp(cfg, "PWCF", 4) != 0) { printf("net.bad_config\n"); close(s); continue; }
    if (!g_cfg) {
      g_codec = cfg[4] == 1 ? "h264" : "hevc";
      g_w = cfg[5] | cfg[6] << 8;
      g_h = cfg[7] | cfg[8] << 8;
      g_fps = cfg[9];
      printf("net.config %s %dx%d@%d\n", g_codec.c_str(), g_w, g_h, g_fps);
      emscripten_async_run_in_main_runtime_thread(EM_FUNC_SIG_V, (void*)+[] { g_cfg = true; try_setup(); });
    }
    for (;;) {
      uint32_t len;
      if (!read_full(&len, 4)) break;
      buf.resize(len);
      if (!read_full(buf.data(), len)) break;
      uint8_t flags = buf[0];
      uint64_t sent_us;
      memcpy(&sent_us, &buf[1], 8);
      if (!g_track_open) { idx++; continue; }
      wasm::ElementaryMediaPacket p{};
      p.pts = wasm::Seconds(idx / (double)g_fps);
      p.dts = p.pts;
      p.duration = wasm::Seconds(1.0 / g_fps);
      p.is_key_frame = flags & 1;
      p.data = &buf[9];
      p.data_size = len - 9;
      p.width = g_w;
      p.height = g_h;
      p.framerate_num = g_fps;
      p.framerate_den = 1;
      p.session_id = g_session;
      auto r = g_track.AppendPacket(p);
      if (!r) { g_errors++; if (g_errors < 5) printf("append=%d\n", (int)r.operation_result); }
      else { g_frames++; g_bytes += len; }
      send(s, &sent_us, 8, 0);
      idx++;
    }
    printf("net.disconnected\n");
    close(s);
  }
  return nullptr;
}

static void stats(void*) {
  static long lf = 0, lb = 0;
  long f = g_frames, b = g_bytes;
  printf("stats fps=%ld mbit=%.1f errors=%ld\n", f - lf, (b - lb) * 8 / 1e6, (long)g_errors);
  lf = f; lb = b;
  emscripten_async_call(stats, nullptr, 1000);
}

static void try_setup() {
  if (!g_attached || !g_cfg || g_setup_done) return;
  g_setup_done = true;
  std::string mime = g_codec == "h264" ? "video/mp4; codecs=\"avc1.640033\"" : "video/mp4; codecs=\"hev1.1.6.L153.B0\"";
  wasm::ElementaryVideoTrackConfig cfg(mime, {}, wasm::DecodingMode::kHardware, g_w, g_h, g_fps, 1);
  g_source->AddTrack(cfg, [](wasm::OperationResult r, wasm::ElementaryMediaTrack t) {
    printf("addtrack=%d\n", (int)r);
    if (r != wasm::OperationResult::kSuccess) return;
    g_track = std::move(t);
    g_track.SetListener(&g_track_listener);
    g_source->Open([](wasm::OperationResult r) {
      printf("open=%d\n", (int)r);
      g_video->Play([](wasm::OperationResult r) { printf("play=%d\n", (int)r); });
    });
  });

}

int main(int argc, char** argv) {
  if (argc > 1) g_pc = argv[1];
  if (argc > 2) g_codec = argv[2];
  if (argc > 3) { g_w = atoi(argv[3]); g_h = atoi(argv[4]); g_fps = atoi(argv[5]); }
  auto v = wasm::EmssVersionInfo::Create();
  printf("player.start pc=%s ultra_low=%d\n", g_pc.c_str(), v.has_ultra_low_latency);

  g_video = new html::HTMLMediaElement("video");
  g_source = new wasm::ElementaryMediaStreamSource(
      v.has_ultra_low_latency ? wasm::ElementaryMediaStreamSource::LatencyMode::kUltraLow
                              : wasm::ElementaryMediaStreamSource::LatencyMode::kLow,
      wasm::ElementaryMediaStreamSource::RenderingMode::kMediaElement);
  g_source->SetListener(&g_source_listener);
  g_video->SetSrc(g_source);

  pthread_t th;
  pthread_create(&th, nullptr, net_thread, nullptr);
  emscripten_async_call(stats, nullptr, 1000);
  emscripten_exit_with_live_runtime();
  return 0;
}
