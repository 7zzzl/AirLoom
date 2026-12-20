package com.airloom.app.sync

/**
 * 剪贴板防回环守卫：合并抑制时间窗、自写内容指纹与自写 URI 集合。
 *
 * 电脑来图写入系统剪贴板后，系统回读时可能重新编码图片或换成临时 URI，
 * 仅比较原始哈希无法可靠去重。本类在自写时同时登记抑制窗口、哈希和 URI，
 * 监听端在读取图片字节前先做轻量拦截，读回后再做指纹校验。
 */
internal class ClipboardEchoGuard(
    private val suppressWindowMs: Long = 4_000L,
    private val fingerprintWindowMs: Long = 10_000L,
    private val maxRemembered: Int = 16,
    private val clock: () -> Long = { System.nanoTime() / 1_000_000L },
) {
    private val lock = Any()
    private var suppressUntil: Long = 0L
    private var lastAcceptedHash: String? = null
    private var lastAcceptedAt: Long = 0L
    private val selfHashes = ArrayDeque<Pair<String, Long>>()
    private val selfUris = ArrayDeque<Pair<String, Long>>()

    fun isSuppressed(now: Long = clock()): Boolean = synchronized(lock) {
        pruneLocked(now)
        now < suppressUntil
    }

    fun rememberSelfWrite(
        hash: String? = null,
        uri: String? = null,
        windowMs: Long = suppressWindowMs,
        now: Long = clock(),
    ) {
        synchronized(lock) {
            pruneLocked(now)
            suppressUntil = maxOf(suppressUntil, now + windowMs.coerceAtLeast(0L))
            val expiry = now + fingerprintWindowMs.coerceAtLeast(0L)
            if (!hash.isNullOrBlank()) {
                selfHashes.removeAll { it.first == hash }
                selfHashes.addLast(hash to expiry)
                while (selfHashes.size > maxRemembered) selfHashes.removeFirst()
            }
            val normalizedUri = uri?.trim().orEmpty()
            if (normalizedUri.isNotEmpty()) {
                selfUris.removeAll { it.first == normalizedUri }
                selfUris.addLast(normalizedUri to expiry)
                while (selfUris.size > maxRemembered) selfUris.removeFirst()
            }
        }
    }

    /**
     * 判断一次剪贴板图片变化是否应作为本地新图片发送。
     * 自写抑制窗口内、命中自写哈希/URI 或短时重复内容均返回 false。
     */
    fun acceptImage(
        hash: String,
        uri: String? = null,
        now: Long = clock(),
    ): Boolean {
        synchronized(lock) {
            pruneLocked(now)
            if (now < suppressUntil) return false
            val normalizedUri = uri?.trim().orEmpty()
            if (normalizedUri.isNotEmpty() && selfUris.any { it.first == normalizedUri }) return false
            if (selfHashes.any { it.first == hash }) return false
            if (hash == lastAcceptedHash && now - lastAcceptedAt < fingerprintWindowMs) return false
            lastAcceptedHash = hash
            lastAcceptedAt = now
            return true
        }
    }

    private fun pruneLocked(now: Long) {
        selfHashes.removeAll { it.second <= now }
        selfUris.removeAll { it.second <= now }
    }
}
