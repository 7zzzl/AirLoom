package com.airloom.app.sync

import android.content.Context
import android.util.Base64
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

/**
 * Persistent, ordered notification queue for the PC while no near-field
 * transport (LAN / Bluetooth / Wi-Fi Direct) is available. Notifications never
 * wake Iroh; the queue is replayed when a near-field link is present.
 *
 * At least 200 entries are retained; the oldest is evicted past the cap.
 */
object OfflineNotificationQueue {
    private const val TAG = "AirLoomNotifyQueue"
    private const val FILE_NAME = "offline_notification_queue.json"
    const val MAX_ITEMS = 200

    data class Item(
        val localId: String,
        val ts: Long,
        val packageName: String,
        val appName: String,
        val title: String,
        val body: String,
        val iconPng: ByteArray?,
        val images: List<NotificationImage>,
        val postedMs: Long,
    )

    /** Minimal serializable image carrier (avoids depending on UniFFI types in JSON). */
    data class NotificationImage(
        val mime: String,
        val width: Long,
        val height: Long,
        val data: ByteArray,
    )

    private val lock = Any()
    private var localCounter = 0L

    fun all(context: Context): List<Item> = synchronized(lock) { load(context) }

    fun enqueue(context: Context, item: Item): Item {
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

    fun remove(context: Context, localIds: Collection<String>) {
        if (localIds.isEmpty()) return
        val ids = localIds.toSet()
        synchronized(lock) {
            val items = load(context)
            val remaining = items.filterNot { it.localId in ids }
            if (remaining.size != items.size) {
                save(context, remaining)
            }
        }
    }

    fun size(context: Context): Int = synchronized(lock) { load(context).size }

    fun nextLocalId(): String {
        synchronized(lock) {
            localCounter += 1
            return "n-${System.currentTimeMillis()}-$localCounter"
        }
    }

    private fun queueFile(context: Context): File = File(context.filesDir, FILE_NAME)

    private fun load(context: Context): List<Item> {
        val file = queueFile(context)
        if (!file.isFile) return emptyList()
        return runCatching {
            val array = JSONArray(file.readText(Charsets.UTF_8))
            buildList {
                for (i in 0 until array.length()) {
                    val obj = array.optJSONObject(i) ?: continue
                    val localId = obj.optString("local_id", "")
                    if (localId.isBlank()) continue
                    val images = mutableListOf<NotificationImage>()
                    val imageArray = obj.optJSONArray("images")
                    if (imageArray != null) {
                        for (j in 0 until imageArray.length()) {
                            val img = imageArray.optJSONObject(j) ?: continue
                            val data = decodeBytes(img.optString("data", ""))
                            if (data != null && data.isNotEmpty()) {
                                images.add(
                                    NotificationImage(
                                        mime = img.optString("mime", "image/png"),
                                        width = img.optLong("width", 0L),
                                        height = img.optLong("height", 0L),
                                        data = data,
                                    ),
                                )
                            }
                        }
                    }
                    add(
                        Item(
                            localId = localId,
                            ts = obj.optLong("ts", 0L),
                            packageName = obj.optString("package", ""),
                            appName = obj.optString("app_name", ""),
                            title = obj.optString("title", ""),
                            body = obj.optString("body", ""),
                            iconPng = decodeBytes(obj.optString("icon", "")),
                            images = images,
                            postedMs = obj.optLong("posted_ms", 0L),
                        ),
                    )
                }
            }.sortedBy { it.ts }.takeLast(MAX_ITEMS)
        }.onFailure {
            Log.w(TAG, "notification queue read failed: ${it.message}")
        }.getOrDefault(emptyList())
    }

    private fun save(context: Context, items: List<Item>) {
        val file = queueFile(context)
        runCatching {
            val array = JSONArray()
            for (item in items) {
                val images = JSONArray()
                for (img in item.images) {
                    images.put(
                        JSONObject()
                            .put("mime", img.mime)
                            .put("width", img.width)
                            .put("height", img.height)
                            .put("data", encodeBytes(img.data)),
                    )
                }
                array.put(
                    JSONObject()
                        .put("local_id", item.localId)
                        .put("ts", item.ts)
                        .put("package", item.packageName)
                        .put("app_name", item.appName)
                        .put("title", item.title)
                        .put("body", item.body)
                        .put("icon", item.iconPng?.let(::encodeBytes) ?: "")
                        .put("images", images)
                        .put("posted_ms", item.postedMs),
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
            Log.w(TAG, "notification queue write failed: ${it.message}")
        }
    }

    private fun encodeBytes(bytes: ByteArray): String =
        Base64.encodeToString(bytes, Base64.NO_WRAP)

    private fun decodeBytes(text: String): ByteArray? = runCatching {
        if (text.isEmpty()) null else Base64.decode(text, Base64.NO_WRAP)
    }.getOrNull()
}
