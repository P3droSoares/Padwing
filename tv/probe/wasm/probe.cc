// Phase 0 probe (WASM side): which Tizen WASM Player features exist, and do
// TCP / UDP / broadcast sockets work, and how many UDP packets per second
// can we receive. Results are printed as "key=value" lines; index.html
// forwards them to the PC.
#include <arpa/inet.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>
#include <cerrno>
#include <cstdio>
#include <cstring>
#include <string>

#include <emscripten.h>
#include <samsung/wasm/emss_version_info.h>
#include <samsung/wasm/tizen_tv_wasm.h>

static std::string g_pc = "192.168.1.10";

static double now_ms() {
  struct timeval tv;
  gettimeofday(&tv, nullptr);
  return tv.tv_sec * 1000.0 + tv.tv_usec / 1000.0;
}

static void emss() {
  auto v = samsung::wasm::EmssVersionInfo::Create();
  printf("emss.has_emss=%d\n", v.has_emss);
  printf("emss.has_legacy_emss=%d\n", v.has_legacy_emss);
  printf("emss.has_video_texture=%d\n", v.has_video_texture);
  printf("emss.has_decoding_mode=%d\n", v.has_decoding_mode);
  printf("emss.has_low_latency_video_texture=%d\n", v.has_low_latency_video_texture);
  printf("emss.has_ultra_low_latency=%d\n", v.has_ultra_low_latency);
  printf("emss.has_config_validation=%d\n", v.has_config_validation);
  for (auto& api : samsung::wasm::GetAvailableApis()) {
    std::string feats;
    for (auto& f : api.features) feats += f + ",";
    printf("api.%s=%s [%s]\n", api.name.c_str(), api.version.c_str(), feats.c_str());
  }
}

static sockaddr_in addr(const std::string& ip, int port) {
  sockaddr_in a{};
  a.sin_family = AF_INET;
  a.sin_port = htons(port);
  inet_pton(AF_INET, ip.c_str(), &a.sin_addr);
  return a;
}

static void tcp() {
  int s = socket(AF_INET, SOCK_STREAM, 0);
  if (s < 0) { printf("tcp.socket=ERR %d\n", errno); return; }
  auto a = addr(g_pc, 47892);
  double t0 = now_ms();
  if (connect(s, (sockaddr*)&a, sizeof a) < 0) { printf("tcp.connect=ERR %d\n", errno); close(s); return; }
  printf("tcp.connect_ms=%.1f\n", now_ms() - t0);
  int one = 1;
  printf("tcp.nodelay=%d\n", setsockopt(s, IPPROTO_TCP, 1 /*TCP_NODELAY*/, &one, sizeof one) == 0);
  // Round trips of a small message: control-channel latency.
  char buf[64];
  double best = 1e9, sum = 0;
  int ok = 0;
  for (int i = 0; i < 20; i++) {
    double t = now_ms();
    if (send(s, "ping", 4, 0) != 4) break;
    int n = recv(s, buf, sizeof buf, 0);
    if (n <= 0) break;
    double d = now_ms() - t;
    best = d < best ? d : best;
    sum += d;
    ok++;
  }
  printf("tcp.rtt_ms_min=%.2f avg=%.2f n=%d\n", best, ok ? sum / ok : 0, ok);
  close(s);
}

static void udp() {
  int s = socket(AF_INET, SOCK_DGRAM, 0);
  if (s < 0) { printf("udp.socket=ERR %d\n", errno); return; }
  int rcv = 4 << 20;
  setsockopt(s, SOL_SOCKET, SO_RCVBUF, &rcv, sizeof rcv);
  socklen_t l = sizeof rcv;
  getsockopt(s, SOL_SOCKET, SO_RCVBUF, &rcv, &l);
  printf("udp.rcvbuf=%d\n", rcv);
  timeval to{0, 300000};
  setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &to, sizeof to);
  auto pc = addr(g_pc, 47891);

  // Echo round trip.
  char buf[2048];
  double t = now_ms();
  sendto(s, "echo", 4, 0, (sockaddr*)&pc, sizeof pc);
  int n = recvfrom(s, buf, sizeof buf, 0, nullptr, nullptr);
  printf("udp.echo=%s rtt_ms=%.2f\n", n > 0 ? "ok" : "FAIL", now_ms() - t);

  // Broadcast permitted?
  int one = 1;
  int bo = setsockopt(s, SOL_SOCKET, SO_BROADCAST, &one, sizeof one);
  auto bc = addr("255.255.255.255", 47891);
  int bs = sendto(s, "bcast", 5, 0, (sockaddr*)&bc, sizeof bc);
  printf("udp.broadcast_setsockopt=%d sendto=%d errno=%d\n", bo, bs, bs < 0 ? errno : 0);

  // Receive rate: ask the PC to blast 1200-byte datagrams for 2 s at the
  // given rate, count what arrives.
  const char* rates[] = {"blast 40", "blast 80", "blast 120"};
  for (auto r : rates) {
    sendto(s, r, strlen(r), 0, (sockaddr*)&pc, sizeof pc);
    long pkts = 0, bytes = 0;
    double start = now_ms(), last = start;
    while (now_ms() - start < 3500) {
      int m = recvfrom(s, buf, sizeof buf, 0, nullptr, nullptr);
      if (m > 0) { pkts++; bytes += m; last = now_ms(); }
      else if (now_ms() - last > 600 && pkts) break;
    }
    double secs = (last - start) / 1000.0;
    printf("udp.%s pkts=%ld mbit=%.1f over=%.2fs\n", r, pkts, secs > 0 ? bytes * 8 / 1e6 / secs : 0, secs);
  }
  close(s);
}

int main(int argc, char** argv) {
  if (argc > 1) g_pc = argv[1];
  printf("probe.start pc=%s\n", g_pc.c_str());
  emss();
  tcp();
  udp();
  printf("probe.done\n");
  return 0;
}
