// TLS 1.3 client, identity and the symmetric crypto the protocol needs,
// on mbedTLS (protocol §2, §4, §5.1).
#pragma once

#include <cstdint>
#include <string>
#include <vector>

#include <mbedtls/ctr_drbg.h>
#include <mbedtls/entropy.h>
#include <mbedtls/gcm.h>
#include <mbedtls/pk.h>
#include <mbedtls/ssl.h>
#include <mbedtls/x509_crt.h>

namespace pw {

std::string hex(const uint8_t* p, size_t n);
void sha256(const uint8_t* p, size_t n, uint8_t out[32]);

// HMAC-SHA256(PIN, "padwing-pair-v1" | nonce | host_fp | client_fp)
void pair_proof(const std::string& pin, const uint8_t nonce[16], const uint8_t host_fp[32],
                const uint8_t client_fp[32], uint8_t out[32]);

class Random {
 public:
  Random();
  ~Random();
  mbedtls_ctr_drbg_context* drbg() { return &drbg_; }
  void fill(uint8_t* p, size_t n) { mbedtls_ctr_drbg_random(&drbg_, p, n); }

 private:
  mbedtls_entropy_context entropy_;
  mbedtls_ctr_drbg_context drbg_;
};

// The TV's long-lived EC P-256 key and self-signed certificate. Stored by
// the UI (localStorage) as PEM.
class Identity {
 public:
  Identity();
  ~Identity();
  // Loads the PEM pair; returns false if invalid.
  bool load(const std::string& key_pem, const std::string& cert_pem);
  // Creates a new pair.
  bool generate(Random& rng, const std::string& common_name);
  std::string key_pem() const { return key_pem_; }
  std::string cert_pem() const { return cert_pem_; }
  const uint8_t* fingerprint() const { return fp_; }
  mbedtls_x509_crt* cert() { return &crt_; }
  mbedtls_pk_context* key() { return &pk_; }

 private:
  bool parse();
  std::string key_pem_, cert_pem_;
  mbedtls_x509_crt crt_;
  mbedtls_pk_context pk_;
  uint8_t fp_[32] = {};
};

// One TLS 1.3 connection over a blocking TCP socket. Not thread-safe: the
// session's control thread owns it.
class TlsConn {
 public:
  TlsConn();
  ~TlsConn();
  // Connects and handshakes. Returns an empty string on success, otherwise
  // a short reason (for logs).
  std::string connect(const std::string& ip, uint16_t port, Identity& id, Random& rng, int timeout_ms);
  // Peer certificate fingerprint (valid after connect).
  const uint8_t* peer_fp() const { return peer_fp_; }
  uint32_t peer_ip() const { return peer_ip_; }
  // >0 bytes read, 0 timeout, <0 closed or error.
  int read(uint8_t* buf, size_t n, int timeout_ms);
  bool write(const uint8_t* p, size_t n);
  void close();
  // mbedTLS text of the last read/write failure (diagnostics).
  std::string last_error() const;

 private:
  int fd_ = -1;
  int last_err_ = 0;
  int timeout_ms_ = 1000;
  uint32_t peer_ip_ = 0;
  bool open_ = false;
  mbedtls_ssl_context ssl_;
  mbedtls_ssl_config conf_;
  uint8_t peer_fp_[32] = {};
  static int bio_send(void* ctx, const unsigned char* buf, size_t len);
  static int bio_recv_timeout(void* ctx, unsigned char* buf, size_t len, uint32_t timeout);
};

// AES-256-GCM for one stream key (protocol §5.1). Single thread.
class StreamCipher {
 public:
  explicit StreamCipher(const uint8_t key[32]);
  ~StreamCipher();
  // Decrypts ciphertext+tag in place; returns plaintext length or -1.
  int open(const uint8_t nonce[12], const uint8_t* aad, size_t aad_len, uint8_t* data, size_t len);

 private:
  mbedtls_gcm_context gcm_;
};

}  // namespace pw
