package com.airloom.app.sync

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.Collections
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

class RfcommWriteQueueTest {
    @Test
    fun offerNeverBlocksProducerWhileWorkerIsBusyAndQueueIsBounded() {
        val started = CountDownLatch(1)
        val release = CountDownLatch(1)
        val written = Collections.synchronizedList(mutableListOf<String>())
        val queue = RfcommWriteQueue<String>(capacity = 2) { item ->
            if (item == "first") {
                started.countDown()
                release.await(2, TimeUnit.SECONDS)
            }
            written.add(item)
        }

        assertTrue(queue.offer("first"))
        assertTrue("worker should start draining", started.await(2, TimeUnit.SECONDS))

        // 写线程被阻塞在第一条时，生产者入队仍立即返回且保持 FIFO/上界。
        val begin = System.nanoTime()
        assertTrue(queue.offer("second"))
        assertTrue(queue.offer("third"))
        assertFalse("queue must stay bounded", queue.offer("overflow"))
        val elapsedMs = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - begin)
        assertTrue("offer must not block on worker IO, took ${elapsedMs}ms", elapsedMs < 500)
        assertEquals(2, queue.size)

        release.countDown()
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(2)
        while (written.size < 3 && System.nanoTime() < deadline) {
            Thread.sleep(5)
        }
        assertEquals(listOf("first", "second", "third"), written)
    }
}
