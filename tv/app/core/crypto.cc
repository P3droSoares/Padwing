#include "crypto.h"

#include <arpa/inet.h>
#include <netinet/in.h>
#include <poll.h>
#include <sys/socket.h>
#include <unistd.h>

#include <cerrno>
#include <cstdio>
#include <cstring>

#include <mbedtls/error.h>
#include <mbedtls/net_sockets.h>
#include <mbedtls/md.h>
#include <mbedtls/sha256.h>
#include <mbedtls/x509_crt.h>
#include <mbedtls/x509_csr.h>
#include <psa/crypto.h>

namespace pw {

std::string hex(const uint8_t* p, size_t n) {
  static const char* d = "0123456789abcdef";
  std::string s(n * 2, '0');
  for (size_t i = 0; i < n; i++) {
    s[i * 2] = d[p[i] >> 4];
    s[i * 2 + 1] = d[p[i] & 15];
  }
  return s;
}

void sha256(const uint8_t* p, size_t n, uint8_t out[32]) { mbedtls_sha256(p, n, out, 0); }

void pair_proof(const std::string& pin, const uint8_t nonce[16], const uint8_t host_fp[32],
                const uint8_t client_fp[32], uint8_t out[32]) {
  const mbedtls_md_info_t* md = mbedtls_md_info_from_type(MBEDTLS_MD_SHA256);
  mbedtls_md_context_t c;
  mbedtls_md_init(&c);
  mbedtls_md_setup(&c, md, 1);
  mbedtls_md_hmac_starts(&c, (const unsigned char*)pin.data(), pin.size());
  mbedtls_md_hmac_update(&c, (const unsigned char*)"padwing-pair-v1", 15);
  mbedtls_md_hmac_update(&c, nonce, 16);
  mbedtls_md_hmac_update(&c, host_fp, 32);
  mbedtls_md_hmac_update(&c, client_fp, 32);
  mbedtls_md_hmac_finish(&c, out);
  mbedtls_md_free(&c);
}

// ---------------------------------------------------------------- Random

Random::Random() {
  psa_crypto_init();
  mbedtls_entropy_init(&entropy_);
  mbedtls_ctr_drbg_init(&drbg_);
  mbedtls_ctr_drbg_seed(&drbg_, mbedtls_entropy_func, &entropy_, (const unsigned char*)"padwing-tv", 10);
}

Random::~Random() {
  mbedtls_ctr_drbg_free(&drbg_);
  mbedtls_entropy_free(&entropy_);
}

// ---------------------------------------------------------------- Identity

Identity::Identity() {
  mbedtls_x509_crt_init(&crt_);
  mbedtls_pk_init(&pk_);
}

Identity::~Identity() {
  mbedtls_x509_crt_free(&crt_);
  mbedtls_pk_free(&pk_);
}

bool Identity::parse() {
  mbedtls_x509_crt_free(&crt_);
  mbedtls_pk_free(&pk_);
  mbedtls_x509_crt_init(&crt_);
  mbedtls_pk_init(&pk_);
  if (mbedtls_x509_crt_parse(&crt_, (const unsigned char*)cert_pem_.c_str(), cert_pem_.size() + 1) != 0) return false;
  Random rng;
  if (mbedtls_pk_parse_key(&pk_, (const unsigned char*)key_pem_.c_str(), key_pem_.size() + 1, nullptr, 0,
                           mbedtls_ctr_drbg_random, rng.drbg()) != 0)
    return false;
  sha256(crt_.raw.p, crt_.raw.len, fp_);
  return true;
}

bool Identity::load(const std::string& key_pem, const std::string& cert_pem) {
  key_pem_ = key_pem;
  cert_pem_ = cert_pem;
  return !key_pem.empty() && !cert_pem.empty() && parse();
}

bool Identity::generate(Random& rng, const std::string& common_name) {
  mbedtls_pk_context key;
  mbedtls_pk_init(&key);
  bool ok = mbedtls_pk_setup(&key, mbedtls_pk_info_from_type(MBEDTLS_PK_ECKEY)) == 0 &&
            mbedtls_ecp_gen_key(MBEDTLS_ECP_DP_SECP256R1, mbedtls_pk_ec(key), mbedtls_ctr_drbg_random, rng.drbg()) == 0;
  unsigned char buf[4096];
  if (ok) {
    ok = mbedtls_pk_write_key_pem(&key, buf, sizeof buf) == 0;
    if (ok) key_pem_ = (const char*)buf;
  }
  if (ok) {
    mbedtls_x509write_cert w;
    mbedtls_x509write_crt_init(&w);
    mbedtls_x509write_crt_set_version(&w, MBEDTLS_X509_CRT_VERSION_3);
    mbedtls_x509write_crt_set_md_alg(&w, MBEDTLS_MD_SHA256);
    mbedtls_x509write_crt_set_subject_key(&w, &key);
    mbedtls_x509write_crt_set_issuer_key(&w, &key);
    std::string dn = "CN=" + common_name;
    mbedtls_x509write_crt_set_subject_name(&w, dn.c_str());
    mbedtls_x509write_crt_set_issuer_name(&w, dn.c_str());
    unsigned char serial[16];
    rng.fill(serial, sizeof serial);
    serial[0] &= 0x7f;
    mbedtls_x509write_crt_set_serial_raw(&w, serial, sizeof serial);
    mbedtls_x509write_crt_set_validity(&w, "20250101000000", "21241231235959");
    mbedtls_x509write_crt_set_basic_constraints(&w, 0, -1);
    ok = mbedtls_x509write_crt_pem(&w, buf, sizeof buf, mbedtls_ctr_drbg_random, rng.drbg()) == 0;
    if (ok) cert_pem_ = (const char*)buf;
    mbedtls_x509write_crt_free(&w);
  }
  mbedtls_pk_free(&key);
  return ok && parse();
}

// ---------------------------------------------------------------- TlsConn

TlsConn::TlsConn() {
  mbedtls_ssl_init(&ssl_);
  mbedtls_ssl_config_init(&conf_);
}

TlsConn::~TlsConn() {
  close();
  mbedtls_ssl_free(&ssl_);
  mbedtls_ssl_config_free(&conf_);
}

static std::string mbed_err(int e);

int TlsConn::bio_send(void* ctx, const unsigned char* buf, size_t len) {
  TlsConn* c = (TlsConn*)ctx;
  int n = ::send(c->fd_, buf, len, 0);
  if (n < 0) return (errno == EAGAIN || errno == EWOULDBLOCK) ? MBEDTLS_ERR_SSL_WANT_WRITE : MBEDTLS_ERR_NET_SEND_FAILED;
  return n;
}

int TlsConn::bio_recv_timeout(void* ctx, unsigned char* buf, size_t len, uint32_t timeout) {
  TlsConn* c = (TlsConn*)ctx;
  pollfd p{c->fd_, POLLIN, 0};
  int r = ::poll(&p, 1, timeout == 0 ? -1 : int(timeout));
  if (r == 0) return MBEDTLS_ERR_SSL_TIMEOUT;
  if (r < 0) return errno == EINTR ? MBEDTLS_ERR_SSL_WANT_READ : MBEDTLS_ERR_NET_RECV_FAILED;
  int n = ::recv(c->fd_, buf, len, 0);
  if (n == 0) return MBEDTLS_ERR_NET_CONN_RESET;
  if (n < 0) return (errno == EAGAIN || errno == EWOULDBLOCK) ? MBEDTLS_ERR_SSL_WANT_READ : MBEDTLS_ERR_NET_RECV_FAILED;
  return n;
}

static std::string mbed_err(int e) {
  char b[128];
  mbedtls_strerror(e, b, sizeof b);
  return b;
}

std::string TlsConn::last_error() const { return last_err_ ? mbed_err(last_err_) : std::string(); }

std::string TlsConn::connect(const std::string& ip, uint16_t port, Identity& id, Random& rng, int timeout_ms) {
  close();
  last_err_ = 0;
  fd_ = ::socket(AF_INET, SOCK_STREAM, 0);
  if (fd_ < 0) return "socket";
  sockaddr_in a{};
  a.sin_family = AF_INET;
  a.sin_port = htons(port);
  if (inet_pton(AF_INET, ip.c_str(), &a.sin_addr) != 1) return "endereço inválido";
  peer_ip_ = a.sin_addr.s_addr;
  // Tizen sockets reject O_NONBLOCK (fcntl F_SETFL aborts the runtime), so
  // connect blocks; the platform gives up on its own when nothing answers.
  (void)timeout_ms;
  if (::connect(fd_, (sockaddr*)&a, sizeof a) < 0) {
    int e = errno;
    return e == ECONNREFUSED ? "refused" : e == ETIMEDOUT || e == EHOSTUNREACH || e == ENETUNREACH ? "timeout" : "connect";
  }
  int one = 1;
  setsockopt(fd_, IPPROTO_TCP, 1 /* TCP_NODELAY */, &one, sizeof one);

  mbedtls_ssl_config_defaults(&conf_, MBEDTLS_SSL_IS_CLIENT, MBEDTLS_SSL_TRANSPORT_STREAM, MBEDTLS_SSL_PRESET_DEFAULT);
  mbedtls_ssl_conf_min_tls_version(&conf_, MBEDTLS_SSL_VERSION_TLS1_3);
  mbedtls_ssl_conf_max_tls_version(&conf_, MBEDTLS_SSL_VERSION_TLS1_3);
  // Trust is pinned by fingerprint after the handshake (protocol §2).
  mbedtls_ssl_conf_authmode(&conf_, MBEDTLS_SSL_VERIFY_NONE);
  mbedtls_ssl_conf_rng(&conf_, mbedtls_ctr_drbg_random, rng.drbg());
  mbedtls_ssl_conf_own_cert(&conf_, id.cert(), id.key());
  mbedtls_ssl_conf_read_timeout(&conf_, uint32_t(timeout_ms));
  timeout_ms_ = timeout_ms;
  mbedtls_ssl_conf_session_tickets(&conf_, MBEDTLS_SSL_SESSION_TICKETS_DISABLED);
  int e = mbedtls_ssl_setup(&ssl_, &conf_);
  if (e) return "ssl_setup " + mbed_err(e);
  mbedtls_ssl_set_bio(&ssl_, this, bio_send, nullptr, bio_recv_timeout);
  while ((e = mbedtls_ssl_handshake(&ssl_)) != 0) {
    if (e == MBEDTLS_ERR_SSL_WANT_READ || e == MBEDTLS_ERR_SSL_WANT_WRITE) continue;
    return "tls " + mbed_err(e);
  }
  const mbedtls_x509_crt* peer = mbedtls_ssl_get_peer_cert(&ssl_);
  if (!peer) return "tls sem certificado";
  sha256(peer->raw.p, peer->raw.len, peer_fp_);
  open_ = true;
  return "";
}

int TlsConn::read(uint8_t* buf, size_t n, int timeout_ms) {
  if (!open_) return -1;
  if (timeout_ms != timeout_ms_) {
    mbedtls_ssl_conf_read_timeout(&conf_, uint32_t(timeout_ms));
    timeout_ms_ = timeout_ms;
  }
  for (;;) {
    int r = mbedtls_ssl_read(&ssl_, buf, n);
    if (r > 0) return r;
    if (r == MBEDTLS_ERR_SSL_TIMEOUT || r == MBEDTLS_ERR_SSL_WANT_READ || r == MBEDTLS_ERR_SSL_WANT_WRITE) return 0;
    // TLS 1.3 servers may send tickets at any time; they carry no data.
    if (r == MBEDTLS_ERR_SSL_RECEIVED_NEW_SESSION_TICKET) continue;
    last_err_ = r;
    return -1;
  }
}

bool TlsConn::write(const uint8_t* p, size_t n) {
  if (!open_) return false;
  while (n) {
    int r = mbedtls_ssl_write(&ssl_, p, n);
    if (r == MBEDTLS_ERR_SSL_WANT_WRITE || r == MBEDTLS_ERR_SSL_WANT_READ) continue;
    if (r <= 0) { last_err_ = r; return false; }
    p += r;
    n -= size_t(r);
  }
  return true;
}

void TlsConn::close() {
  if (open_) mbedtls_ssl_close_notify(&ssl_);
  open_ = false;
  if (fd_ >= 0) ::close(fd_);
  fd_ = -1;
  // A reconnect must start from a fresh context: reusing one after its
  // handshake makes the next connection skip the handshake.
  mbedtls_ssl_free(&ssl_);
  mbedtls_ssl_config_free(&conf_);
  mbedtls_ssl_init(&ssl_);
  mbedtls_ssl_config_init(&conf_);
  timeout_ms_ = 1000;
}

// ---------------------------------------------------------------- StreamCipher

StreamCipher::StreamCipher(const uint8_t key[32]) {
  mbedtls_gcm_init(&gcm_);
  mbedtls_gcm_setkey(&gcm_, MBEDTLS_CIPHER_ID_AES, key, 256);
}

StreamCipher::~StreamCipher() { mbedtls_gcm_free(&gcm_); }

int StreamCipher::open(const uint8_t nonce[12], const uint8_t* aad, size_t aad_len, uint8_t* data, size_t len) {
  if (len < 16) return -1;
  size_t plain = len - 16;
  if (mbedtls_gcm_auth_decrypt(&gcm_, plain, nonce, 12, aad, aad_len, data + plain, 16, data, data) != 0) return -1;
  return int(plain);
}

}  // namespace pw
