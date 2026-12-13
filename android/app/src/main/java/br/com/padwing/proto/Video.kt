package br.com.padwing.proto

/**
 * UDP video packets (docs/protocol.md §5) and the client-side reassembler.
 * Mirrors host/crates/padwing-proto/src/video.rs. No allocation per packet.
 */
object Video {
    const val MAX_DATAGRAM = 1200
    const val HEADER_LEN = 24
    const val MAX_FRAGMENT = MAX_DATAGRAM - HEADER_LEN
    const val KIND_VIDEO = 0
    const val KIND_NACK = 1
    const val KIND_PROBE = 3
    const val FLAG_KEYFRAME = 1

    fun u16(b: ByteArray, o: Int) = (b[o].toInt() and 0xff) or ((b[o + 1].toInt() and 0xff) shl 8)
    fun u32(b: ByteArray, o: Int): Long =
        ((b[o].toLong() and 0xff) or ((b[o + 1].toLong() and 0xff) shl 8) or
            ((b[o + 2].toLong() and 0xff) shl 16) or ((b[o + 3].toLong() and 0xff) shl 24))

    private fun put16(b: ByteArray, o: Int, v: Int) { b[o] = v.toByte(); b[o + 1] = (v shr 8).toByte() }
    private fun put32(b: ByteArray, o: Int, v: Long) { put16(b, o, v.toInt()); put16(b, o + 2, (v shr 16).toInt()) }

    fun probe(sessionId: Int): ByteArray {
        val b = ByteArray(HEADER_LEN + 4)
        b[0] = KIND_PROBE.toByte()
        put32(b, HEADER_LEN, sessionId.toLong())
        return b
    }

    /** Writes a NACK into [out]; returns its length. count = 0 means the whole frame. */
    fun nack(out: ByteArray, generation: Int, frameId: Long, missing: IntArray, n: Int): Int {
        java.util.Arrays.fill(out, 0, HEADER_LEN, 0)
        out[0] = KIND_NACK.toByte()
        put16(out, 2, generation)
        put32(out, 8, frameId)
        val cnt = minOf(n, 256)
        put16(out, HEADER_LEN, cnt)
        for (i in 0 until cnt) put16(out, HEADER_LEN + 2 + i * 2, missing[i])
        return HEADER_LEN + 2 + cnt * 2
    }

    /** AAD = "padw-v1" ‖ generation u16 ‖ frame_id u32 ‖ flags u8 */
    fun aad(out: ByteArray, generation: Int, frameId: Long, flags: Int) {
        val p = "padw-v1".toByteArray()
        System.arraycopy(p, 0, out, 0, 7)
        put16(out, 7, generation)
        put32(out, 9, frameId)
        out[13] = flags.toByte()
    }
}

class FrameSlot {
    var frameId = -1L
    var count = 0          // 0 = unknown (whole frame missing)
    var got = 0
    var received = BooleanArray(64)
    var data = ByteArray(64 * Video.MAX_FRAGMENT)
    var lastLen = 0
    var flags = 0
    var captureUs = 0L
    var firstSeen = 0L
    var lastRx = 0L
    var lastNack = 0L
    var nacks = 0

    val complete get() = count > 0 && got == count
    val length get() = (count - 1) * Video.MAX_FRAGMENT + lastLen
    val keyframe get() = flags and Video.FLAG_KEYFRAME != 0

    fun reset(id: Long, now: Long) {
        frameId = id; count = 0; got = 0; lastLen = 0; flags = 0; captureUs = 0
        firstSeen = now; lastRx = now; lastNack = 0; nacks = 0
    }

    fun init(count: Int, flags: Int, captureUs: Long) {
        this.count = count; this.flags = flags; this.captureUs = captureUs
        if (received.size < count) received = BooleanArray(maxOf(count, received.size * 2))
        java.util.Arrays.fill(received, 0, count, false)
        val need = count * Video.MAX_FRAGMENT
        if (data.size < need) data = ByteArray(maxOf(need, data.size * 2))
    }
}

/**
 * Receives datagrams, NACKs holes, enforces deadlines and delivers complete
 * frames strictly in order. Single-threaded (the UDP thread).
 * Times are in microseconds.
 */
class Reassembler(private val generation: Int, private val sink: Sink) {
    interface Sink {
        /** Decrypt + decode. Return false if the frame could not be used. */
        fun onFrame(slot: FrameSlot): Boolean
        fun sendNack(frameId: Long, missing: IntArray, n: Int)
        fun requestIdr()
    }

    private val ring = Array(RING) { FrameSlot() }
    private var nextId = 1L
    private var highest = 0L
    private var needKeyframe = true
    private var lastIdrRequest = 0L
    private val missing = IntArray(256)
    var rttUs = 5_000L

    /** Set from another thread to drop everything until the next keyframe (e.g. new decoder). */
    @Volatile var forceKeyframe = false

    // stats (reset by the reader)
    var statPackets = 0
    var statRecovered = 0
    var statDropped = 0
    var statFrames = 0

    private fun slot(id: Long) = ring[(id % RING).toInt()]
    private fun live(id: Long): FrameSlot? = slot(id).takeIf { it.frameId == id }

    fun push(b: ByteArray, len: Int, now: Long) {
        if (len < Video.HEADER_LEN) return
        if (b[0].toInt() != Video.KIND_VIDEO) return
        if (Video.u16(b, 2) != generation) return
        val idx = Video.u16(b, 4)
        val count = Video.u16(b, 6)
        if (count == 0 || idx >= count) return
        val id = Video.u32(b, 8)
        if (id < nextId || id >= nextId + RING) return
        statPackets++
        var s = slot(id)
        if (s.frameId != id) s.reset(id, now)
        if (s.count == 0) s.init(count, b[1].toInt() and 0xff, Video.u32(b, 12))
        if (s.count != count || s.received[idx]) return
        val payload = len - Video.HEADER_LEN
        val last = idx + 1 == count
        if ((!last && payload != Video.MAX_FRAGMENT) || payload > Video.MAX_FRAGMENT) return
        if (s.nacks > 0) statRecovered++
        s.received[idx] = true
        s.got++
        s.lastRx = now
        System.arraycopy(b, Video.HEADER_LEN, s.data, idx * Video.MAX_FRAGMENT, payload)
        if (last) s.lastLen = payload
        if (id > highest) highest = id
        nackOlder(id, now)
        deliver(now)
    }

    private fun missingOf(s: FrameSlot): Int {
        if (s.count == 0) return 0
        var n = 0
        for (i in 0 until s.count) if (!s.received[i] && n < missing.size) missing[n++] = i
        return n
    }

    private fun nackOlder(newest: Long, now: Long) {
        var id = nextId
        while (id < newest) {
            var s = slot(id)
            if (s.frameId != id) s.reset(id, now)
            if (!s.complete) {
                if (s.nacks == 0 || (s.nacks < MAX_NACKS && now - s.lastNack > maxOf(rttUs, 10_000L))) {
                    s.nacks++
                    s.lastNack = now
                    sink.sendNack(id, missing, missingOf(s))
                }
            }
            id++
        }
    }

    /** Timers: tail-loss NACKs and the deadline of the oldest frame. Call every few ms. */
    fun poll(now: Long) {
        var id = nextId
        while (id <= highest) {
            val s = live(id)
            if (s != null && !s.complete) {
                // Tail loss: no packet for this frame for a while (frames are paced,
                // so a big keyframe legitimately takes longer than NACK_DELAY).
                val silent = now - s.lastRx
                if ((s.nacks == 0 && silent >= NACK_DELAY_US) ||
                    (s.nacks in 1 until MAX_NACKS && now - s.lastNack > maxOf(rttUs, 10_000L))) {
                    s.nacks++
                    s.lastNack = now
                    sink.sendNack(id, missing, missingOf(s))
                }
            }
            id++
        }
        val head = live(nextId)
        if (head != null && !head.complete && now - head.firstSeen > deadlineUs()) {
            head.frameId = -1
            nextId++
            statDropped++
            markNeedKeyframe(now)
            deliver(now)
        }
        if (needKeyframe && lastIdrRequest != 0L && now - lastIdrRequest > 250_000) {
            lastIdrRequest = now
            sink.requestIdr()
        }
    }

    private fun deadlineUs() = maxOf(3 * rttUs, 60_000L)

    private fun markNeedKeyframe(now: Long) {
        if (!needKeyframe || now - lastIdrRequest > 250_000) {
            sink.requestIdr()
            lastIdrRequest = maxOf(now, 1)
        }
        needKeyframe = true
    }

    private fun deliver(now: Long) {
        if (forceKeyframe) { forceKeyframe = false; needKeyframe = true }
        while (true) {
            val s = live(nextId)
            if (s == null || !s.complete) {
                if (needKeyframe) {
                    // Jump to a later complete keyframe if there is one.
                    var k = nextId + 1
                    var found = -1L
                    while (k <= highest) {
                        val c = live(k)
                        if (c != null && c.complete && c.keyframe) { found = k; break }
                        k++
                    }
                    if (found > 0) {
                        var j = nextId
                        while (j < found) { live(j)?.frameId = -1; j++ }
                        nextId = found
                        continue
                    }
                }
                return
            }
            nextId++
            if (needKeyframe && !s.keyframe) { s.frameId = -1; continue }
            val ok = sink.onFrame(s)
            s.frameId = -1
            if (ok) {
                statFrames++
                if (s.keyframe) needKeyframe = false
            } else {
                statDropped++
                markNeedKeyframe(now)
            }
        }
    }

    companion object {
        const val RING = 128
        const val NACK_DELAY_US = 4_000L
        const val MAX_NACKS = 3
    }
}
