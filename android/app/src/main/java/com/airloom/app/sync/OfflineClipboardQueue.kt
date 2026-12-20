package com.airloom.app.sync

import android.content.Context
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.UUID

/**
 * Persistent, ordered queue for clipboard text captured while no transport is
 * available (including the deep-sleep window after the hard five-minute iroh
 * deadline). The queue is capped at 200 entries; the oldest entry is evicted
 * when the cap is exceeded. Every entry carries the stable msg_id used on the
 * wire, so a replay can be deduplicated by the PC and acknowledged safely.
 */
object OfflineClipboardQueue {
    private const val TAG = "AirLoomQueue"
    private const val FILE_NAME = "offline_clipboard_queue.json"
    private const val MAX_ITEMS = 200

    data class Item(val msgId: String, val text: String, val ts: Long)

    private val lock = Any()

    fun generateMsgId(): String =
        UUID.randomUUID().toString().replace("-", "")

    fun all(context: Context): List<Item> = synchronized(lock) {
        load(context)
    }

    /** Adds one text entry and returns the persisted item. */
    fun enqueue(context: Context, text: String, ts: Long = System.currentTimeMillis()): Item {
        val item = Item(generateMsgId(), text, ts)
        synchronized(lock) {
            val items = load(context).toMutableList()
            items.add(item)
            items.sortBy { it.ts }
            while (items.size > MAX_ITEMS) {
                items.removeAt(0)
            }
            save(context, items)
        }
        return item
    }

    /** Removes entries confirmed by the PC (ClipboardAck or a synchronous ack). */
    fun removeAcked(context: Context, msgIds: Collection<String>) {
        if (msgIds.isEmpty()) return
        val ids = msgIds.toSet()
        synchronized(lock) {
            val items = load(context)
            val remaining = items.filterNot { it.msgId in ids }
            if (remaining.size != items.size) {
                save(context, remaining)
            }
        }
    }

    fun size(context: Context): Int = synchronized(lock) { load(context).size }

    private fun queueFile(context: Context): File = File(context.filesDir, FILE_NAME)

    private fun load(context: Context): List<Item> {
        val file = queueFile(context)
        if (!file.isFile) return emptyList()
        return runCatching {
            val array = JSONArray(file.readText(Charsets.UTF_8))
            buildList {
                for (i in 0 until array.length()) {
                    val obj = array.optJSONObject(i) ?: continue
                    val id = obj.optString("msg_id", "")
                    val text = obj.optString("text", "")
                    val ts = obj.optLong("ts", 0L)
                    if (id.isNotBlank() && text.isNotEmpty()) {
                        add(Item(id, text, ts))
                    }
                }
            }.sortedBy { it.ts }.takeLast(MAX_ITEMS)
        }.onFailure {
            Log.w(TAG, "queue read failed: ${it.message}")
        }.getOrDefault(emptyList())
    }

    private fun save(context: Context, items: List<Item>) {
        val file = queueFile(context)
        runCatching {
            val array = JSONArray()
            for (item in items) {
                array.put(
                    JSONObject()
                        .put("msg_id", item.msgId)
                        .put("text", item.text)
                        .put("ts", item.ts),
                )
            }
            val tmp = File(file.parentFile, "$FILE_NAME.tmp")
            tmp.writeText(array.toString(), Charsets.UTF_8)
            if (!tmp.renameTo(file)) {
                file.delete()
                if (!tmp.renameTo(file)) {
                    file.writeText(array.toString(), Charsets.UTF_8)
                    tmp.delete()
                }
            }
        }.onFailure {
            Log.w(TAG, "queue write failed: ${it.message}")
        }
    }
}
