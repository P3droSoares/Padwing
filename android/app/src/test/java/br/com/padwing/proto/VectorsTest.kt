package br.com.padwing.proto

import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.nio.ByteBuffer

/** Same vectors as host/crates/padwing-proto/tests/vectors.rs. */
class VectorsTest {
    private val json: JSONObject by lazy {
        val f = listOf("../../docs/test-vectors/v1.json", "../docs/test-vectors/v1.json", "docs/test-vectors/v1.json")
            .map { File(it) }.first { it.exists() }
        JSONObject(f.readText())
    }

    private fun unhex(s: String) = ByteArray(s.length / 2) { s.substring(it * 2, it * 2 + 2).toInt(16).toByte() }

    @Test
    fun controlMessagesRoundTrip() {
        val arr = json.getJSONArray("messages")
        for (i in 0 until arr.length()) {
            val o = arr.getJSONObject(i)
            val bytes = unhex(o.getString("hex"))
            val dec = FrameDecoder()
            dec.push(bytes, 0, bytes.size)
            val m = dec.next() ?: error("no message for ${o.getString("name")}")
            if (o.getString("name") in tvOnly) {
                // TV extensions: the tablet must read them without failing, and ignore what it does not know.
                if (o.getString("name") == "hello_tv") assertEquals(1920, (m as Message.Hello).width)
                continue
            }
            assertArrayEquals("re-encode ${o.getString("name")}", bytes, m.encode())
        }
    }

    private val tvOnly = setOf("hello_tv", "gamepad_attach", "gamepad_state", "audio_config")

    @Test
    fun streamConfigFields() {
        val arr = json.getJSONArray("messages")
        val o = (0 until arr.length()).map { arr.getJSONObject(it) }.first { it.getString("name") == "stream_config" }
        val b = unhex(o.getString("hex"))
        val m = Message.decode(b, 4, b.size - 4) as Message.StreamConfig
        assertEquals(3, m.generation); assertEquals(1, m.codec); assertEquals(2560, m.width)
        assertEquals(24_000_000L, m.maxBitrate); assertEquals(0xdeadbeef.toInt(), m.sessionId)
    }

    @Test
    fun pairingProof() {
        val p = json.getJSONObject("pairing")
        val proof = Crypto.pairProof(p.getString("pin"), unhex(p.getString("nonce")), unhex(p.getString("host_fp")), unhex(p.getString("client_fp")))
        assertEquals(p.getString("proof"), Crypto.hex(proof))
    }

    @Test
    fun probeAndNack() {
        val v = json.getJSONObject("video")
        assertEquals(v.getString("probe_session_1234"), Crypto.hex(Video.probe(1234)))
        val out = ByteArray(Video.MAX_DATAGRAM)
        val n = Video.nack(out, 5, 9, intArrayOf(1, 3), 2)
        assertEquals(v.getString("nack_gen5_frame9_1_3"), Crypto.hex(out.copyOf(n)))
    }

    @Test
    fun discoveryPackets() {
        val v = json.getJSONObject("video")
        assertEquals(v.getString("discover"), Crypto.hex(br.com.padwing.discovery.Broadcast.discover()))
        val b = unhex(v.getString("announce"))
        val a = br.com.padwing.discovery.Broadcast.decodeAnnounce(b, b.size)!!
        assertEquals("1191d2c8-d4d9-4646-bbb5-f4d85cd04871", a.id)
        assertEquals("archpc ção", a.name)
        assertEquals("0123456789abcdef", a.fp)
        assertEquals(47800, a.port)
    }

    private fun reassemble(packets: List<ByteArray>, order: List<Int>): Pair<ByteArray?, Int> {
        val v = json.getJSONObject("video")
        val cipher = VideoCipher(unhex(v.getString("key")), v.getInt("generation"))
        var result: ByteArray? = null
        var nacks = 0
        val r = Reassembler(v.getInt("generation"), object : Reassembler.Sink {
            override fun onFrame(slot: FrameSlot): Boolean {
                val dst = ByteBuffer.allocate(slot.length)
                val n = cipher.open(slot.frameId, slot.flags, slot.data, slot.length, dst)
                if (n < 0) return false
                result = dst.array().copyOf(n)
                return true
            }
            override fun sendNack(frameId: Long, missing: IntArray, n: Int) { nacks++ }
            override fun requestIdr() {}
        })
        var t = 0L
        for (i in order) { val p = packets[i]; r.push(p, p.size, t); t += 100 }
        return result to nacks
    }

    @Test
    fun videoFrameDecrypts() {
        val v = json.getJSONObject("video")
        val pk = v.getJSONArray("packets").let { a -> (0 until a.length()).map { unhex(a.getString(it)) } }
        assertTrue(pk.size >= 3)
        val (plain, _) = reassemble(pk, pk.indices.reversed().toList())
        assertEquals(v.getString("plaintext"), Crypto.hex(plain!!))
    }

    @Test
    fun tamperedFrameRejected() {
        val v = json.getJSONObject("video")
        val pk = v.getJSONArray("packets").let { a -> (0 until a.length()).map { unhex(a.getString(it)) } }
        pk[1][Video.HEADER_LEN + 5] = (pk[1][Video.HEADER_LEN + 5].toInt() xor 1).toByte()
        val (plain, _) = reassemble(pk, pk.indices.toList())
        assertEquals(null, plain)
    }
}
