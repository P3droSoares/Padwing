package br.com.padwing.video

import android.annotation.SuppressLint
import android.content.Context
import android.os.Build
import android.view.Choreographer
import android.view.MotionEvent
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import br.com.padwing.proto.InputKind
import br.com.padwing.proto.TouchPoint

/**
 * SurfaceView (not TextureView: one less composition pass) that shows the
 * decoded video, keeps its aspect ratio and turns touches into normalized
 * Input events. Moves are coalesced once per vsync.
 */
@SuppressLint("ViewConstructor")
class VideoView(context: Context, private val callbacks: Callbacks) : SurfaceView(context), SurfaceHolder.Callback, Choreographer.FrameCallback {
    interface Callbacks {
        fun onSurface(surface: Surface?)
        fun onTouch(events: List<TouchPoint>)
        fun onThreeFingerTap()
    }

    /** INPUT_ALL, INPUT_PEN or INPUT_NONE (data/Store.kt). */
    var inputMode = br.com.padwing.data.INPUT_ALL
        set(v) { if (field != v) { field = v; cancelAll() } }
    private var videoW = 0
    private var videoH = 0
    private var fps = 60

    // Pointer bookkeeping (max 10 fingers); pending moves flushed on vsync.
    private val active = BooleanArray(16)
    private val moved = BooleanArray(16)
    private val lastX = IntArray(16)
    private val lastY = IntArray(16)
    private var flushScheduled = false
    private var gestureSuppressed = false

    // A touch that starts at a screen edge may be the system's swipe for the
    // status or navigation bar. Some systems (Samsung) reveal the bars but still
    // deliver the whole swipe to the app, so it is held back briefly: moving
    // inward from the edge = system swipe, dropped; a tap or a touch that stays
    // is replayed to the computer.
    private val pending = BooleanArray(16)
    private val downRawX = FloatArray(16)
    private val downRawY = FloatArray(16)
    private val edgeSide = IntArray(16)   // EDGE_* where it started
    private val downX = IntArray(16)
    private val downY = IntArray(16)
    private val edgePx = 32f * resources.displayMetrics.density
    private val swipePx = 16f * resources.displayMetrics.density
    private val releasePending = Runnable { releaseEdgeTouches() }

    init {
        holder.addCallback(this)
        isFocusable = true
        isFocusableInTouchMode = true
    }

    fun setVideoSize(w: Int, h: Int, fps: Int) {
        if (w == videoW && h == videoH && fps == this.fps) return
        videoW = w; videoH = h; this.fps = fps
        applyFrameRate()
        requestLayout()
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val w = MeasureSpec.getSize(widthMeasureSpec)
        val h = MeasureSpec.getSize(heightMeasureSpec)
        if (videoW <= 0 || videoH <= 0 || w == 0 || h == 0) { setMeasuredDimension(w, h); return }
        // Fit inside, keep aspect. Within 1% we fill the screen exactly.
        val va = videoW.toFloat() / videoH
        val sa = w.toFloat() / h
        if (kotlin.math.abs(va - sa) / sa < 0.01f) setMeasuredDimension(w, h)
        else if (va > sa) setMeasuredDimension(w, (w / va).toInt())
        else setMeasuredDimension((h * va).toInt(), h)
    }

    private fun applyFrameRate() {
        if (Build.VERSION.SDK_INT >= 30) {
            val s = holder.surface
            if (s != null && s.isValid) try { s.setFrameRate(fps.toFloat(), Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE) } catch (_: Exception) {}
        }
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        applyFrameRate()
        callbacks.onSurface(holder.surface)
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {}

    override fun surfaceDestroyed(holder: SurfaceHolder) = callbacks.onSurface(null)

    private fun nx(x: Float) = (x / width.coerceAtLeast(1) * 65535f).toInt().coerceIn(0, 65535)
    private fun ny(y: Float) = (y / height.coerceAtLeast(1) * 65535f).toInt().coerceIn(0, 65535)

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(e: MotionEvent): Boolean {
        val action = e.actionMasked
        if (action == MotionEvent.ACTION_POINTER_DOWN && e.pointerCount >= 3) {
            // Three fingers = quick panel. Cancel what the computer has seen.
            cancelAll()
            gestureSuppressed = true
            callbacks.onThreeFingerTap()
            return true
        }
        if (gestureSuppressed) {
            if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) gestureSuppressed = false
            return true
        }
        if (inputMode == br.com.padwing.data.INPUT_NONE) return true
        when (action) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> {
                val i = e.actionIndex
                val id = e.getPointerId(i)
                if (id >= active.size) return true
                // Pen only: a finger or palm never starts a touch; MOVE and UP
                // then skip it because it is not active.
                if (inputMode == br.com.padwing.data.INPUT_PEN && !isPen(e.getToolType(i))) return true
                flushMoves()
                active[id] = true
                lastX[id] = nx(e.getX(i)); lastY[id] = ny(e.getY(i))
                downX[id] = lastX[id]; downY[id] = lastY[id]
                val side = edgeOf(e, i)
                if (side != EDGE_NONE) {
                    pending[id] = true
                    edgeSide[id] = side
                    downRawX[id] = rawX(e, i); downRawY[id] = rawY(e, i)
                    removeCallbacks(releasePending)
                    postDelayed(releasePending, EDGE_HOLD_MS)
                } else {
                    callbacks.onTouch(listOf(TouchPoint(InputKind.DOWN, id, lastX[id], lastY[id])))
                }
            }
            MotionEvent.ACTION_MOVE -> {
                for (i in 0 until e.pointerCount) {
                    val id = e.getPointerId(i)
                    if (id >= active.size || !active[id]) continue
                    if (pending[id] && isSystemSwipe(id, rawX(e, i), rawY(e, i))) {
                        // Never sent: just forget it until the finger lifts.
                        pending[id] = false; active[id] = false; moved[id] = false
                        continue
                    }
                    val x = nx(e.getX(i)); val y = ny(e.getY(i))
                    if (x != lastX[id] || y != lastY[id]) { lastX[id] = x; lastY[id] = y; moved[id] = true }
                }
                if (!flushScheduled) { flushScheduled = true; Choreographer.getInstance().postFrameCallback(this) }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                val i = e.actionIndex
                val id = e.getPointerId(i)
                if (id >= active.size || !active[id]) return true
                lastX[id] = nx(e.getX(i)); lastY[id] = ny(e.getY(i))
                if (pending[id]) {
                    // A tap at the edge: the system did not want it.
                    pending[id] = false; moved[id] = false
                    callbacks.onTouch(listOf(TouchPoint(InputKind.DOWN, id, downX[id], downY[id])))
                } else {
                    flushMoves()
                }
                active[id] = false
                callbacks.onTouch(listOf(TouchPoint(InputKind.UP, id, lastX[id], lastY[id])))
                if (action == MotionEvent.ACTION_UP) performClick()
            }
            MotionEvent.ACTION_CANCEL -> cancelAll()
        }
        return true
    }

    override fun performClick(): Boolean = super.performClick()

    private fun rawX(e: MotionEvent, i: Int) = if (Build.VERSION.SDK_INT >= 29) e.getRawX(i) else e.rawX
    private fun rawY(e: MotionEvent, i: Int) = if (Build.VERSION.SDK_INT >= 29) e.getRawY(i) else e.rawY

    private fun edgeOf(e: MotionEvent, i: Int): Int {
        val root = rootView ?: return EDGE_NONE
        val x = rawX(e, i); val y = rawY(e, i)
        return when {
            y > root.height - edgePx -> EDGE_BOTTOM
            y < edgePx -> EDGE_TOP
            x < edgePx -> EDGE_LEFT
            x > root.width - edgePx -> EDGE_RIGHT
            else -> EDGE_NONE
        }
    }

    private fun isSystemSwipe(id: Int, x: Float, y: Float): Boolean {
        val inward = when (edgeSide[id]) {
            EDGE_BOTTOM -> downRawY[id] - y
            EDGE_TOP -> y - downRawY[id]
            EDGE_LEFT -> x - downRawX[id]
            EDGE_RIGHT -> downRawX[id] - x
            else -> 0f
        }
        return inward > swipePx
    }

    private fun releaseEdgeTouches() {
        val list = ArrayList<TouchPoint>()
        for (id in active.indices) if (active[id] && pending[id]) {
            pending[id] = false
            list.add(TouchPoint(InputKind.DOWN, id, downX[id], downY[id]))
            if (moved[id]) { moved[id] = false; list.add(TouchPoint(InputKind.MOVE, id, lastX[id], lastY[id])) }
        }
        if (list.isNotEmpty()) callbacks.onTouch(list)
    }

    private fun isPen(tool: Int) = tool == MotionEvent.TOOL_TYPE_STYLUS || tool == MotionEvent.TOOL_TYPE_ERASER

    // A system gesture or dialog can take the touch stream without an UP
    // reaching us; lift whatever the computer still thinks is pressed.
    override fun onWindowFocusChanged(hasWindowFocus: Boolean) {
        super.onWindowFocusChanged(hasWindowFocus)
        if (!hasWindowFocus) cancelAll()
    }

    override fun onDetachedFromWindow() {
        removeCallbacks(releasePending)
        cancelAll()
        super.onDetachedFromWindow()
    }

    override fun doFrame(frameTimeNanos: Long) {
        flushScheduled = false
        flushMoves()
    }

    private fun flushMoves() {
        var list: ArrayList<TouchPoint>? = null
        for (id in active.indices) if (active[id] && moved[id] && !pending[id]) {
            moved[id] = false
            (list ?: ArrayList<TouchPoint>(4).also { list = it }).add(TouchPoint(InputKind.MOVE, id, lastX[id], lastY[id]))
        }
        list?.let { callbacks.onTouch(it) }
    }

    private companion object {
        const val EDGE_HOLD_MS = 200L
        const val EDGE_NONE = 0
        const val EDGE_LEFT = 1
        const val EDGE_TOP = 2
        const val EDGE_RIGHT = 3
        const val EDGE_BOTTOM = 4
    }

    private fun cancelAll() {
        val list = ArrayList<TouchPoint>()
        for (id in active.indices) if (active[id]) {
            active[id] = false; moved[id] = false
            // A held-back edge touch was never sent: nothing to cancel.
            if (pending[id]) { pending[id] = false; continue }
            list.add(TouchPoint(InputKind.CANCEL, id, lastX[id], lastY[id]))
        }
        if (list.isNotEmpty()) callbacks.onTouch(list)
    }
}
