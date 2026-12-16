package com.airloom.app.data

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.util.UUID

/** One row in the clipboard / notification activity feed. */
data class FeedItem(
    val id: String = UUID.randomUUID().toString(),
    val ts: Long = System.currentTimeMillis(),
    val kind: String, // clipboard | notification | file
    val title: String,
    val text: String? = null,
    val path: String? = null,
    val source: String = "desktop", // phone | desktop
    /** Optional `data:image/...;base64,...` preview used by the image card. */
    val preview: String? = null,
    /** Notification metadata: app label, package, small PNG data URL. */
    val appName: String? = null,
    val packageName: String? = null,
    val icon: String? = null,
    /** Inline notification pictures as `data:image/...;base64,...` URLs. */
    val images: List<String> = emptyList(),
    /** End-to-end latency from the sender's post time. */
    val latencyMs: Long? = null,
    val pinned: Boolean = false,
    val pinnedAt: Long = 0L,
)

/** Durable, bounded activity feed (kept small; the log ring buffer is separate). */
class FeedStore private constructor(context: Context) {
    private val prefs = context.applicationContext.getSharedPreferences("airloom_feed", Context.MODE_PRIVATE)
    private val lock = Any()
    private var cached: MutableList<FeedItem>? = null

    private fun ensureLoadedLocked(): MutableList<FeedItem> =
        cached ?: read().also { items ->
            val hadDemo = items.removeAll { it.id.startsWith("demo-") }
            cached = items
            if (hadDemo) write(items)
        }

    fun list(): List<FeedItem> = synchronized(lock) {
        ensureLoadedLocked().sortedWith(
            compareByDescending<FeedItem> { it.pinned }
                .thenByDescending { if (it.pinned) it.pinnedAt else it.ts },
        )
    }

    fun add(item: FeedItem) {
        synchronized(lock) {
            val items = ensureLoadedLocked()
            items.add(0, item)
            while (items.size > MAX_ITEMS) {
                val dropIdx = items.indexOfLast { !it.pinned }
                if (dropIdx >= 0) items.removeAt(dropIdx) else break
            }
            write(items)
        }
    }

    fun togglePin(id: String): FeedItem? = synchronized(lock) {
        val items = ensureLoadedLocked()
        val idx = items.indexOfFirst { it.id == id }
        if (idx < 0) return@synchronized null
        val cur = items[idx]
        val nextPinned = !cur.pinned
        val updated = cur.copy(
            pinned = nextPinned,
            pinnedAt = if (nextPinned) System.currentTimeMillis() else 0L,
        )
        items[idx] = updated
        write(items)
        updated
    }

    fun clear() = synchronized(lock) {
        cached = mutableListOf()
        prefs.edit().remove(KEY).apply()
    }

    /** Drops a single entry (UI-only delete) and persists the result. */
    fun remove(id: String) {
        synchronized(lock) {
            val items = ensureLoadedLocked()
            items.removeAll { it.id == id }
            write(items)
        }
    }

    private fun read(): MutableList<FeedItem> {
        val raw = prefs.getString(KEY, null) ?: return mutableListOf()
        return runCatching {
            val arr = JSONArray(raw)
            MutableList(arr.length()) { i ->
                val o = arr.getJSONObject(i)
                FeedItem(
                    id = o.optString("id"),
                    ts = o.optLong("ts"),
                    kind = o.optString("kind"),
                    title = o.optString("title"),
                    text = o.optString("text").takeIf { it.isNotEmpty() },
                    path = o.optString("path").takeIf { it.isNotEmpty() },
                    source = o.optString("source", "desktop"),
                    preview = o.optString("preview").takeIf { it.isNotEmpty() },
                    appName = o.optString("appName").takeIf { it.isNotEmpty() },
                    packageName = o.optString("packageName").takeIf { it.isNotEmpty() },
                    icon = o.optString("icon").takeIf { it.isNotEmpty() },
                    images = (0 until (o.optJSONArray("images")?.length() ?: 0)).mapNotNull { index ->
                        o.optJSONArray("images")?.optString(index)?.takeIf { it.isNotEmpty() }
                    },
                    latencyMs = o.optLong("latencyMs").takeIf { it > 0 },
                    pinned = o.optBoolean("pinned", false),
                    pinnedAt = o.optLong("pinnedAt", 0L),
                )
            }
        }.getOrDefault(mutableListOf())
    }

    private fun write(items: List<FeedItem>) {
        val arr = JSONArray()
        items.forEach { item ->
            arr.put(
                JSONObject().apply {
                    put("id", item.id)
                    put("ts", item.ts)
                    put("kind", item.kind)
                    put("title", item.title)
                    item.text?.let { put("text", it) }
                    item.path?.let { put("path", it) }
                    item.preview?.let { put("preview", it) }
                    put("source", item.source)
                    item.appName?.let { put("appName", it) }
                    item.packageName?.let { put("packageName", it) }
                    item.icon?.let { put("icon", it) }
                    if (item.images.isNotEmpty()) {
                        put("images", JSONArray().apply { item.images.forEach { put(it) } })
                    }
                    item.latencyMs?.let { put("latencyMs", it) }
                    if (item.pinned) {
                        put("pinned", true)
                        put("pinnedAt", item.pinnedAt)
                    }
                },
            )
        }
        prefs.edit().putString(KEY, arr.toString()).apply()
    }

    companion object {
        private const val KEY = "items"
        private const val MAX_ITEMS = 100

        @Volatile private var instance: FeedStore? = null

        fun get(context: Context): FeedStore =
            instance ?: synchronized(this) {
                instance ?: FeedStore(context).also { instance = it }
            }
    }
}
