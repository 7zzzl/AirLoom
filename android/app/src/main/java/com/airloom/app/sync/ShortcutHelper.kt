package com.airloom.app.sync

import android.content.Context
import android.content.Intent
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat
import com.airloom.app.R
import com.airloom.app.service.AirLoomService
import com.airloom.app.service.ShareProxyActivity

/**
 * Direct Share targets pinned to the first row of the system share sheet:
 * "复制到电脑" (lossless image -> PC clipboard) and "发送到电脑" (file to PC).
 */
object ShortcutHelper {
    private const val ID_COPY = "airloom-share-copy"
    private const val ID_SEND = "airloom-share-send"

    fun publish(context: Context) {
        val category = runCatching { context.getString(R.string.share_target_category) }
            .getOrDefault("${context.packageName}.SHARE_TARGET")
        runCatching {
            ShortcutManagerCompat.pushDynamicShortcut(context, build(context, ID_COPY, "复制到电脑", AirLoomService.MODE_COPY, 0, category))
            ShortcutManagerCompat.pushDynamicShortcut(context, build(context, ID_SEND, "发送到电脑", AirLoomService.MODE_SEND, 1, category))
        }
    }

    private fun build(context: Context, id: String, label: String, mode: String, rank: Int, category: String): ShortcutInfoCompat {
        val intent = Intent(context, ShareProxyActivity::class.java).apply {
            action = Intent.ACTION_SEND
            addCategory(category)
            putExtra(AirLoomService.EXTRA_MODE, mode)
        }
        return ShortcutInfoCompat.Builder(context, id)
            .setShortLabel(label)
            .setLongLabel(label)
            .setIcon(IconCompat.createWithResource(context, R.drawable.ic_launcher_foreground))
            .setIntent(intent)
            .setCategories(setOf(category))
            .setRank(rank)
            .setLongLived(true)
            .build()
    }
}
