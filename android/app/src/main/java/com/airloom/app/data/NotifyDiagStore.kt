package com.airloom.app.data

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.util.UUID

/** A notification the listener deliberately dropped, with the reason. */
data class NotifyDiag(
    val id: String = UUID.randomUUID().toString(),
    val ts: Long = System.currentTimeMillis(),
    val packageName: String,
    val appName: String,
    val title: String,
    val reason: String,
)

/** Bounded, local-only diagnostic log for filtered notifications. */
object NotifyDiagStore {
    private const val KEY = "items"
    private const val MAX_ITEMS = 80
    private val lock = Any()

    private fun prefs(context: Context) =
        context.applicationContext.getSharedPreferences("airloom_notify_diag", Context.MODE_PRIVATE)

    fun add(context: Context, entry: NotifyDiag) {
        synchronized(lock) {
            val items = read(context).toMutableList()
            items.add(0, entry)
            while (items.size > MAX_ITEMS) items.removeAt(items.size - 1)
            write(context, items)
        }
    }

    fun list(context: Context): List<NotifyDiag> = synchronized(lock) { read(context) }

    fun clear(context: Context) {
        synchronized(lock) { prefs(context).edit().remove(KEY).apply() }
    }

    private fun read(context: Context): List<NotifyDiag> {
        val raw = prefs(context).getString(KEY, null) ?: return emptyList()
        return runCatching {
            val array = JSONArray(raw)
            List(array.length()) { index ->
                val obj = array.getJSONObject(index)
                NotifyDiag(
                    id = obj.optString("id"),
                    ts = obj.optLong("ts"),
                    packageName = obj.optString("packageName"),
                    appName = obj.optString("appName"),
                    title = obj.optString("title"),
                    reason = obj.optString("reason"),
                )
            }
        }.getOrDefault(emptyList())
    }

    private fun write(context: Context, items: List<NotifyDiag>) {
        val array = JSONArray()
        items.forEach { item ->
            array.put(
                JSONObject().apply {
                    put("id", item.id)
                    put("ts", item.ts)
                    put("packageName", item.packageName)
                    put("appName", item.appName)
                    put("title", item.title)
                    put("reason", item.reason)
                },
            )
        }
        prefs(context).edit().putString(KEY, array.toString()).apply()
    }
}
