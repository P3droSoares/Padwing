package br.com.padwing.proto

import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder

/** Padwing protocol v1 — control messages (docs/protocol.md §3). Little-endian. */
const val PROTOCOL_VERSION = 1
const val CONTROL_PORT = 47800
const val VIDEO_PORT = 47801
const val SERVICE_TYPE = "_padwing._tcp."
const val MAX_FRAME = 1 shl 20

object CodecMask { const val H264 = 1; const val HEVC = 2; const val AV1 = 4 }
object InputKind { const val DOWN = 0; const val MOVE = 1; const val UP = 2; const val CANCEL = 3 }
object ByeReason { const val NORMAL = 0; const val PAIRING_FAILED = 1; const val BUSY = 2; const val ERROR = 3; const val VERSION = 4; const val REJECTED = 5 }

data class TouchPoint(val kind: Int, val id: Int, val x: Int, val y: Int)

sealed class Message {
    // client -> host
    data class Hello(
        val version: Int, val deviceName: String, val model: String,
        val width: Int, val height: Int, val dpi: Int, val refreshHz: Int,
        val codecMask: Int, val profile: Int,
    ) : Message()
    class PairProof(val hmac: ByteArray) : Message()
    object RequestIdr : Message()
    data class Stats(
        val framesReceived: Int, val framesDropped: Int, val packetsReceived: Int,
        val packetsRecovered: Int, val decodeUsDiv10: Int, val latencyMs: Int,
    ) : Message()
    class Input(val events: List<TouchPoint>) : Message()
    data class SetProfile(val profile: Int) : Message()
    data class DisplayChanged(val width: Int, val height: Int) : Message()
    // host -> client
    class Welcome(val version: Int, val hostName: String, val hostId: String, val paired: Boolean, val pairNonce: ByteArray) : Message()
    data class PairResult(val ok: Boolean, val attemptsLeft: Int) : Message()
    class StreamConfig(
        val generation: Int, val codec: Int, val width: Int, val height: Int, val fps: Int,
        val maxBitrate: Long, val videoKey: ByteArray, val sessionId: Int,
    ) : Message()
    data class Status(val code: Int, val message: String) : Message()
    // both
    data class Ping(val time: Long) : Message()
    data class Pong(val echoed: Long, val responder: Long) : Message()
    data class Bye(val reason: Int, val message: String) : Message()
    data class Unknown(val type: Int) : Message()

    val typeId: Int
        get() = when (this) {
            is Hello -> 0x01; is PairProof -> 0x03; RequestIdr -> 0x05; is Stats -> 0x06
            is Input -> 0x07; is Ping -> 0x08; is Pong -> 0x09; is SetProfile -> 0x0A
            is Bye -> 0x0B; is DisplayChanged -> 0x0D; is Welcome -> 0x81; is PairResult -> 0x82
            is StreamConfig -> 0x83; is Status -> 0x84; is Unknown -> type
        }

    /** Framed bytes: u32 length + u8 type + payload. */
    fun encode(): ByteArray {
        val w = Writer()
        w.u32(0); w.u8(typeId)
        when (this) {
            is Hello -> { w.u16(version); w.str(deviceName); w.str(model); w.u32(width); w.u32(height); w.u16(dpi); w.u16(refreshHz); w.u8(codecMask); w.u8(profile) }
            is PairProof -> w.bytes(hmac)
            RequestIdr, is Unknown -> {}
            is Stats -> { w.u32(framesReceived); w.u32(framesDropped); w.u32(packetsReceived); w.u32(packetsRecovered); w.u16(decodeUsDiv10); w.u16(latencyMs) }
            is Input -> { val n = minOf(events.size, 255); w.u8(n); for (i in 0 until n) { val e = events[i]; w.u8(e.kind); w.u8(e.id); w.u16(e.x); w.u16(e.y) } }
            is SetProfile -> w.u8(profile)
            is DisplayChanged -> { w.u32(width); w.u32(height) }
            is Welcome -> { w.u16(version); w.str(hostName); w.str(hostId); w.u8(if (paired) 1 else 0); w.bytes(pairNonce) }
            is PairResult -> { w.u8(if (ok) 1 else 0); w.u8(attemptsLeft) }
            is StreamConfig -> { w.u16(generation); w.u8(codec); w.u32(width); w.u32(height); w.u16(fps); w.u32(maxBitrate.toInt()); w.bytes(videoKey); w.u32(sessionId) }
            is Status -> { w.u8(code); w.str(message) }
            is Ping -> w.u64(time)
            is Pong -> { w.u64(echoed); w.u64(responder) }
            is Bye -> { w.u8(reason); w.str(message) }
        }
        val out = w.toByteArray()
        val len = out.size - 4
        out[0] = len.toByte(); out[1] = (len shr 8).toByte(); out[2] = (len shr 16).toByte(); out[3] = (len shr 24).toByte()
        return out
    }

    companion object {
        /** Decodes a body (type + payload, no length prefix). */
        fun decode(body: ByteArray, off: Int = 0, len: Int = body.size): Message {
            val r = Reader(ByteBuffer.wrap(body, off, len).order(ByteOrder.LITTLE_ENDIAN))
            return when (val t = r.u8()) {
                0x01 -> Hello(r.u16(), r.str(), r.str(), r.u32(), r.u32(), r.u16(), r.u16(), r.u8(), if (r.remaining() > 0) r.u8() else 0)
                0x03 -> PairProof(r.bytes(32))
                0x05 -> RequestIdr
                0x06 -> Stats(r.u32(), r.u32(), r.u32(), r.u32(), r.u16(), r.u16())
                0x07 -> { val n = r.u8(); Input(List(n) { TouchPoint(r.u8(), r.u8(), r.u16(), r.u16()) }) }
                0x08 -> Ping(r.u64())
                0x09 -> Pong(r.u64(), r.u64())
                0x0A -> SetProfile(r.u8())
                0x0B -> Bye(r.u8(), r.str())
                0x0D -> DisplayChanged(r.u32(), r.u32())
                0x81 -> Welcome(r.u16(), r.str(), r.str(), r.u8() != 0, r.bytes(16))
                0x82 -> PairResult(r.u8() != 0, r.u8())
                0x83 -> StreamConfig(r.u16(), r.u8(), r.u32(), r.u32(), r.u16(), r.u32().toLong() and 0xffffffffL, r.bytes(32), r.u32())
                0x84 -> Status(r.u8(), r.str())
                else -> Unknown(t)
            }
        }
    }
}

class ProtocolException(msg: String) : Exception(msg)

internal class Writer {
    private val out = ByteArrayOutputStream(64)
    fun u8(v: Int) = out.write(v and 0xff)
    fun u16(v: Int) { u8(v); u8(v shr 8) }
    fun u32(v: Int) { u16(v); u16(v shr 16) }
    fun u64(v: Long) { u32(v.toInt()); u32((v ushr 32).toInt()) }
    fun bytes(b: ByteArray) = out.write(b)
    fun str(s: String) { val b = s.toByteArray(Charsets.UTF_8); val n = minOf(b.size, 65535); u16(n); out.write(b, 0, n) }
    fun toByteArray(): ByteArray = out.toByteArray()
}

internal class Reader(private val b: ByteBuffer) {
    private fun need(n: Int) { if (b.remaining() < n) throw ProtocolException("mensagem truncada") }
    fun remaining() = b.remaining()
    fun u8(): Int { need(1); return b.get().toInt() and 0xff }
    fun u16(): Int { need(2); return b.short.toInt() and 0xffff }
    fun u32(): Int { need(4); return b.int }
    fun u64(): Long { need(8); return b.long }
    fun bytes(n: Int): ByteArray { need(n); return ByteArray(n).also { b.get(it) } }
    fun str(): String { val n = u16(); need(n); val a = ByteArray(n); b.get(a); return String(a, Charsets.UTF_8) }
}

/** Incremental decoder for the TLS byte stream. */
class FrameDecoder {
    private var buf = ByteArray(16384)
    private var len = 0

    fun push(data: ByteArray, off: Int, n: Int) {
        if (len + n > buf.size) buf = buf.copyOf(maxOf(buf.size * 2, len + n))
        System.arraycopy(data, off, buf, len, n)
        len += n
    }

    fun next(): Message? {
        if (len < 4) return null
        val l = (buf[0].toInt() and 0xff) or ((buf[1].toInt() and 0xff) shl 8) or
            ((buf[2].toInt() and 0xff) shl 16) or ((buf[3].toInt() and 0xff) shl 24)
        if (l <= 0 || l > MAX_FRAME) throw ProtocolException("quadro de controle inválido ($l)")
        if (len < 4 + l) return null
        val m = Message.decode(buf, 4, l)
        System.arraycopy(buf, 4 + l, buf, 0, len - 4 - l)
        len -= 4 + l
        return m
    }
}
