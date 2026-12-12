package com.airloom.app.service

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.util.Log
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat

/**
 * Transparent trampoline used by the share sheet and Direct Share shortcuts.
 * It hands the content to the foreground service and finishes immediately.
 */
class ShareProxyActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val shareIntent = intent
        val mode = shareIntent?.getStringExtra(AirLoomService.EXTRA_MODE) ?: if (shareIntent != null && isImage(shareIntent)) {
            AirLoomService.MODE_COPY
        } else {
            AirLoomService.MODE_SEND
        }
        val uris = collectUris(shareIntent)
        if (uris.isNotEmpty() && shareIntent != null) {
            val service = Intent(this, AirLoomService::class.java).apply {
                action = AirLoomService.ACTION_SHARE
                putStringArrayListExtra(AirLoomService.EXTRA_URIS, ArrayList(uris.map { it.toString() }))
                putExtra(AirLoomService.EXTRA_MODE, mode)
            }
            runCatching { ContextCompat.startForegroundService(this, service) }
                .onFailure { Log.w("AirLoomShare", "cannot start service: ${it.message}") }
        }
        finish()
        overridePendingTransition(0, 0)
    }

    private fun isImage(intent: Intent): Boolean {
        if (intent.type.orEmpty().startsWith("image/")) return true
        return collectUris(intent).any { contentResolver.getType(it)?.startsWith("image/") == true }
    }

    private fun collectUris(intent: Intent?): List<Uri> {
        if (intent == null) return emptyList()
        val single = IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
        if (single != null) return listOf(single)
        val multiple = IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
        return multiple?.filterIsInstance<Uri>().orEmpty()
    }
}
