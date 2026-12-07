package dev.jraghavan.inkread

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class FramePacerTest {

    @Test
    fun aBlockedLockWidensTheIntervalAndAFreeOneNarrowsItSlowly() {
        val p = FramePacer(startMs = 120L)
        p.onFrame(lockWaitMs = 150L)
        assertEquals(160L, p.intervalMs)
        p.onFrame(lockWaitMs = 2L)
        assertEquals(158L, p.intervalMs)
        p.onFrame(lockWaitMs = 25L) // in between: hold
        assertEquals(158L, p.intervalMs)
    }

    @Test
    fun theIntervalStaysWithinItsBounds() {
        val p = FramePacer(minMs = 50L, maxMs = 200L, startMs = 60L)
        repeat(20) { p.onFrame(1L) }
        assertEquals(50L, p.intervalMs)
        repeat(20) { p.onFrame(500L) }
        assertEquals(200L, p.intervalMs)
    }

    @Test
    fun theNextFrameWaitsOnlyForWhatIsLeftOfTheInterval() {
        val p = FramePacer(startMs = 150L)
        assertEquals(100L, p.delayAfter(50L))
        assertEquals(0L, p.delayAfter(400L))
    }

    @Test
    fun aPanelThatConsumesEvery180msIsTrackedWithoutAFullQueue() {
        // Simulate a 3-buffer queue drained by a panel every 180 ms; count how often a lock blocks.
        val p = FramePacer(startMs = 50L)
        val period = 180L
        var now = 0L
        var nextConsume = period
        var queued = 0
        var blocked = 0
        repeat(200) {
            while (nextConsume <= now) { if (queued > 0) queued--; nextConsume += period }
            var wait = 0L
            if (queued >= 2) { // no free buffer: wait for the panel to take one
                wait = nextConsume - now
                now = nextConsume; queued--; nextConsume += period
                blocked++
            }
            queued++
            p.onFrame(wait)
            now += 30L + p.delayAfter(30L + wait)
        }
        assertTrue("blocked $blocked/200", blocked < 20)
        assertTrue("interval ${p.intervalMs} tracks the panel", p.intervalMs in 150L..260L)
    }
}
