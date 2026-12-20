package com.airloom.app.sync

import java.util.concurrent.ArrayBlockingQueue

/**
 * 单线程有界 FIFO 写队列。
 *
 * 生产端（核心回调线程）只做非阻塞入队，阻塞的 RFCOMM 写操作全部由后台
 * daemon 线程串行执行；队列满时 [offer] 直接返回 false，由调用方关闭
 * 半开连接，避免无界堆积或阻塞核心回调。
 */
internal class RfcommWriteQueue<T : Any>(
    capacity: Int,
    private val onItem: (T) -> Unit,
) {
    private val queue = ArrayBlockingQueue<T>(capacity)
    private val worker = Thread({
        while (true) {
            val item = try {
                queue.take()
            } catch (_: InterruptedException) {
                continue
            }
            onItem(item)
        }
    }, "AirLoom-rfcomm-writer").apply {
        isDaemon = true
        start()
    }

    fun offer(item: T): Boolean = queue.offer(item)

    val size: Int
        get() = queue.size
}
