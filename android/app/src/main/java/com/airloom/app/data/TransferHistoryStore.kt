package com.airloom.app.data

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.util.UUID

data class TransferHistoryItem(
    val id: String = UUID.randomUUID().toString(),
    val name: String,
    val sizeBytes: Long,
    val ts: Long = System.currentTimeMillis(),
    val direction: String, // "receive" or "send"
    val channel: String,   // e.g. "局域网" / "蓝牙" / "近场直连" / "远程 P2P" / "远程中继"
    val path: String? = null,
)

/** 将旧版本历史记录中的通道标签统一为当前文案。 */
fun normalizeChannelLabel(raw: String): String = when (raw.trim()) {
    "", "relay", "中继", "远程中继" -> if (raw.isBlank()) "远程通道" else "远程中继"
    "remote_p2p", "远程 P2P" -> "远程 P2P"
    "lan", "local_lan", "局域网" -> "局域网"
    "bluetooth", "蓝牙" -> "蓝牙"
    "wifi_direct", "Wi-Fi 直连", "近场直连" -> "近场直连"
    else -> raw.trim()
}

class TransferHistoryStore private constructor(context: Context) {
    private val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
    private val lock = Any()
    private var cached: MutableList<TransferHistoryItem>? = null

    fun list(): List<TransferHistoryItem> = synchronized(lock) {
        ensureLoadedLocked().toList()
    }

    fun upsert(item: TransferHistoryItem): List<TransferHistoryItem> = synchronized(lock) {
        val current = ensureLoadedLocked()
        val idx = current.indexOfFirst { it.id == item.id }
        if (idx >= 0) {
            val prev = current[idx]
            current[idx] = item.copy(
                path = item.path?.takeIf { it.isNotBlank() } ?: prev.path,
                channel = normalizeChannelLabel(item.channel.takeIf { it.isNotBlank() } ?: prev.channel),
                ts = prev.ts.coerceAtLeast(item.ts),
            )
        } else {
            current.add(0, item.copy(channel = normalizeChannelLabel(item.channel)))
            if (current.size > MAX_ITEMS) {
                current.subList(MAX_ITEMS, current.size).clear()
            }
        }
        persistLocked(current)
        current.toList()
    }

    fun remove(id: String): List<TransferHistoryItem> = synchronized(lock) {
        val current = ensureLoadedLocked()
        current.removeAll { it.id == id }
        persistLocked(current)
        current.toList()
    }

    fun clear() = synchronized(lock) {
        cached = mutableListOf()
        prefs.edit().remove(KEY_ITEMS).apply()
    }

    private fun ensureLoadedLocked(): MutableList<TransferHistoryItem> {
        cached?.let { return it }
        val raw = prefs.getString(KEY_ITEMS, null) ?: "[]"
        val loaded = runCatching {
            val arr = JSONArray(raw)
            MutableList(arr.length()) { index ->
                val obj = arr.getJSONObject(index)
                TransferHistoryItem(
                    id = obj.optString("id").ifBlank { UUID.randomUUID().toString() },
                    name = obj.optString("name"),
                    sizeBytes = obj.optLong("sizeBytes", 0L),
                    ts = obj.optLong("ts", System.currentTimeMillis()),
                    direction = obj.optString("direction", "receive"),
                    channel = normalizeChannelLabel(obj.optString("channel")),
                    path = obj.optString("path").ifBlank { null },
                )
            }
        }.getOrDefault(mutableListOf())
        cached = loaded
        return loaded
    }

    private fun persistLocked(items: List<TransferHistoryItem>) {
        val out = JSONArray()
        items.take(MAX_ITEMS).forEach { item ->
            out.put(
                JSONObject().apply {
                    put("id", item.id)
                    put("name", item.name)
                    put("sizeBytes", item.sizeBytes)
                    put("ts", item.ts)
                    put("direction", item.direction)
                    put("channel", item.channel)
                    if (!item.path.isNullOrBlank()) put("path", item.path)
                },
            )
        }
        prefs.edit().putString(KEY_ITEMS, out.toString()).apply()
    }

    companion object {
        private const val PREFS_NAME = "airloom_transfer_history"
        private const val KEY_ITEMS = "items"
        private const val MAX_ITEMS = 200

        @Volatile
        private var instance: TransferHistoryStore? = null

        fun get(context: Context): TransferHistoryStore =
            instance ?: synchronized(this) {
                instance ?: TransferHistoryStore(context.applicationContext).also { instance = it }
            }
    }
}
