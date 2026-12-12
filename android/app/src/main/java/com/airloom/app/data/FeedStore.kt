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
)

/** Durable, bounded activity feed (kept small; the log ring buffer is separate). */
class FeedStore private constructor(context: Context) {
    private val prefs = context.applicationContext.getSharedPreferences("airloom_feed", Context.MODE_PRIVATE)
    private val lock = Any()

    fun list(): List<FeedItem> = synchronized(lock) { read().sortedByDescending { it.ts } }

    fun add(item: FeedItem) {
        synchronized(lock) {
            val items = read().toMutableList()
            items.add(0, item)
            while (items.size > MAX_ITEMS) items.removeAt(items.size - 1)
            write(items)
        }
    }

    fun clear() = synchronized(lock) { prefs.edit().remove(KEY).apply() }

    /** Drops a single entry (UI-only delete) and persists the result. */
    fun remove(id: String) {
        synchronized(lock) {
            val items = read().filterNot { it.id == id }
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
