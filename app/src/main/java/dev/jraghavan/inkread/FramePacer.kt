package dev.jraghavan.inkread

/**
 * Paces the live frames of a gesture (zoomed pan, pinch preview) to the rate the panel actually
 * consumes them.
 *
 * An e-ink panel takes far longer to show a frame than the app takes to make one (on the Supernote
 * in its fast mode, ~160–200 ms against ~45 ms). Posting as fast as possible fills the surface's
 * buffer queue in the first few frames; from then on every new frame waits behind older ones, so
 * the panel shows where the finger *was* a few hundred milliseconds ago. The only signal the app
 * has is back-pressure: `lockCanvas` blocks while no buffer is free. So: when a lock had to wait, the
 * frames are coming too fast — widen the interval, enough to let the queue drain; when locks come
 * back immediately, narrow it slowly, probing for the panel's rate. The queue then stays near empty,
 * and each frame is rendered at the last moment from the finger's newest position.
 *
 * Not thread-safe by design beyond `@Volatile` reads: one gesture drives it at a time.
 */
class FramePacer(
    private val minMs: Long = 50L,
    private val maxMs: Long = 400L,
    startMs: Long = 120L,
) {
    /** The current minimum spacing between the starts of two live frames. */
    @Volatile var intervalMs: Long = startMs
        private set

    /** Feed back how long the frame's surface lock waited for a free buffer. */
    fun onFrame(lockWaitMs: Long) {
        intervalMs = when {
            lockWaitMs > BLOCKED_MS -> (intervalMs + STEP_UP_MS).coerceAtMost(maxMs)
            lockWaitMs < FREE_MS -> (intervalMs - STEP_DOWN_MS).coerceAtLeast(minMs)
            else -> intervalMs
        }
    }

    /** How long to wait before starting the next frame, given this one took [elapsedMs]. */
    fun delayAfter(elapsedMs: Long): Long = (intervalMs - elapsedMs).coerceAtLeast(0L)

    companion object {
        /** A lock that waited this long found the queue full. */
        const val BLOCKED_MS = 40L
        /** A lock this quick found a free buffer straight away. */
        const val FREE_MS = 15L
        /** Back off fast, so a full queue drains within a couple of frames… */
        const val STEP_UP_MS = 40L
        /** …and creep back slowly, so it doesn't refill. */
        const val STEP_DOWN_MS = 2L
    }
}
