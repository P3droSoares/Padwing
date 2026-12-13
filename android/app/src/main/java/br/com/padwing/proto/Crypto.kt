package br.com.padwing.proto

import java.nio.ByteBuffer
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.Mac
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/** AES-256-GCM per access unit (docs/protocol.md §5.1). One instance per stream. */
class VideoCipher(key: ByteArray, private val generation: Int) {
    private val keySpec = SecretKeySpec(key, "AES")
    private val cipher: Cipher = Cipher.getInstance("AES/GCM/NoPadding")
    private val nonce = ByteArray(12)
    private val aad = ByteArray(14)

    /**
     * Decrypts [len] bytes of [src] into [dst] (e.g. a MediaCodec input buffer).
     * Returns the plaintext length or -1 if authentication fails.
     */
    fun open(frameId: Long, flags: Int, src: ByteArray, len: Int, dst: ByteBuffer): Int {
        nonce[8] = frameId.toByte(); nonce[9] = (frameId shr 8).toByte()
        nonce[10] = (frameId shr 16).toByte(); nonce[11] = (frameId shr 24).toByte()
        Video.aad(aad, generation, frameId, flags)
        return try {
            cipher.init(Cipher.DECRYPT_MODE, keySpec, GCMParameterSpec(128, nonce))
            cipher.updateAAD(aad)
            cipher.doFinal(ByteBuffer.wrap(src, 0, len), dst)
        } catch (e: Exception) {
            -1
        }
    }
}

object Crypto {
    fun sha256(b: ByteArray): ByteArray = MessageDigest.getInstance("SHA-256").digest(b)

    fun hex(b: ByteArray): String = b.joinToString("") { "%02x".format(it) }

    /** HMAC-SHA256(PIN, "padwing-pair-v1" ‖ nonce ‖ host_fp ‖ client_fp) */
    fun pairProof(pin: String, nonce: ByteArray, hostFp: ByteArray, clientFp: ByteArray): ByteArray {
        val mac = Mac.getInstance("HmacSHA256")
        mac.init(SecretKeySpec(pin.toByteArray(Charsets.US_ASCII), "HmacSHA256"))
        mac.update("padwing-pair-v1".toByteArray(Charsets.US_ASCII))
        mac.update(nonce)
        mac.update(hostFp)
        mac.update(clientFp)
        return mac.doFinal()
    }
}
