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
    /** 原图像素尺寸，用于卡片与预览页正确显示分辨率。 */
    val width: Int = 0,
    val height: Int = 0,
    /** Stable key for merging identical clipboard content on both ends. */
    val contentKey: String? = null,
)

/** Durable, bounded activity feed (kept small; the log ring buffer is separate). */
class FeedStore private constructor(context: Context) {
    private val prefs = context.applicationContext.getSharedPreferences("airloom_feed", Context.MODE_PRIVATE)
    private val lock = Any()
    private var cached: MutableList<FeedItem>? = null

    private fun ensureLoadedLocked(): MutableList<FeedItem> =
        cached ?: read().also { items ->
            var dirty = items.removeAll { it.id.startsWith("demo-") }
            // Older builds stored a UI status line as the body of image
            // clipboard cards. Strip that fake text (drop rows that have no
            // real content left) and persist the cleaned list once.
            val before = items.toList()
            items.removeAll { item ->
                item.kind == "clipboard" &&
                    item.text == LEGACY_CLIPBOARD_STATUS &&
                    item.path.isNullOrBlank() &&
                    item.preview.isNullOrBlank()
            }
            items.forEachIndexed { index, item ->
                if (item.kind == "clipboard" && item.text == LEGACY_CLIPBOARD_STATUS) {
                    items[index] = item.copy(text = null)
                }
            }
            // Collapse historical duplicate clipboard rows, keeping the newest
            // row's content and timestamp as the single surviving card.
            val merged = mutableListOf<FeedItem>()
            for (item in items.sortedBy { it.ts }) {
                if (item.kind == "clipboard") {
                    val duplicateIndex = merged.indexOfFirst { sameClipboardContent(it, item) }
                    if (duplicateIndex >= 0) {
                        val old = merged[duplicateIndex]
                        merged[duplicateIndex] = item.copy(
                            id = old.id,
                            contentKey = item.contentKey ?: old.contentKey,
                        )
                        continue
                    }
                }
                merged.add(item)
            }
            items.clear()
            items.addAll(merged.sortedByDescending { it.ts })
            if (before != items) dirty = true
            cached = items
            if (dirty) write(items)
        }

    fun list(): List<FeedItem> = synchronized(lock) {
        ensureLoadedLocked().sortedByDescending { it.ts }
    }

    fun add(item: FeedItem) {
        synchronized(lock) {
            val items = ensureLoadedLocked()
            items.add(item.copy(pinned = false, pinnedAt = 0L))
            val sorted = items.sortedByDescending { it.ts }
            items.clear()
            items.addAll(sorted.take(MAX_ITEMS))
            write(items)
        }
    }

    /**
     * Merges a clipboard row by content key. The newest timestamp wins and the
     * existing row id is preserved, so the single card simply moves up the feed.
     */
    fun mergeClipboard(item: FeedItem): List<FeedItem> = synchronized(lock) {
        val items = ensureLoadedLocked()
        val incoming = item.copy(pinned = false, pinnedAt = 0L)
        val existing = items.indexOfFirst { sameClipboardContent(it, incoming) }
        if (existing >= 0) {
            val old = items[existing]
            items[existing] = incoming.copy(
                id = old.id,
                contentKey = old.contentKey ?: incoming.contentKey,
            )
        } else {
            items.add(incoming)
        }
        val sorted = items.sortedByDescending { it.ts }.take(MAX_ITEMS)
        items.clear()
        items.addAll(sorted)
        write(items)
        items.toList()
    }

    private fun sameClipboardContent(a: FeedItem, b: FeedItem): Boolean {
        if (a.kind != "clipboard" || b.kind != "clipboard") return false
        if (!a.contentKey.isNullOrEmpty() && !b.contentKey.isNullOrEmpty()) {
            return a.contentKey == b.contentKey
        }
        if (!a.text.isNullOrEmpty() && !b.text.isNullOrEmpty()) return a.text == b.text
        if (!a.preview.isNullOrEmpty() && !b.preview.isNullOrEmpty()) return a.preview == b.preview
        return false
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
                    width = o.optInt("width", 0),
                    height = o.optInt("height", 0),
                    contentKey = o.optString("contentKey").takeIf { it.isNotEmpty() },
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
                    if (item.width > 0) put("width", item.width)
                    if (item.height > 0) put("height", item.height)
                    item.contentKey?.let { put("contentKey", it) }
                },
            )
        }
        prefs.edit().putString(KEY, arr.toString()).apply()
    }

    companion object {
        private const val KEY = "items"
        private const val MAX_ITEMS = 100
        private const val LEGACY_CLIPBOARD_STATUS = "已写入手机剪贴板"

        @Volatile private var instance: FeedStore? = null

        fun get(context: Context): FeedStore =
            instance ?: synchronized(this) {
                instance ?: FeedStore(context).also { instance = it }
            }
    }
}
