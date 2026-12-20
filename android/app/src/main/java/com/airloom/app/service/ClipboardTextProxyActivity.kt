package com.airloom.app.service

import android.content.Intent
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.lifecycle.lifecycleScope
import com.airloom.app.R
import com.airloom.app.sync.ClipboardBridge
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Transparent target for the system text selection menu "复制到电脑".
 * The selected text arrives in PROCESS_TEXT; no clipboard read is needed.
 */
class ClipboardTextProxyActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        ClipboardProxyWindow.prepare(this)
        val text = (intent.getCharSequenceExtra(Intent.EXTRA_PROCESS_TEXT)
            ?: intent.getCharSequenceExtra(Intent.EXTRA_PROCESS_TEXT_READONLY))
            ?.toString()
            ?.trim()
            .orEmpty()
        if (text.isEmpty()) {
            Toast.makeText(this, R.string.clipboard_no_text, Toast.LENGTH_SHORT).show()
            ClipboardProxyWindow.finishWithoutTransition(this)
            return
        }
        lifecycleScope.launch {
            val receipt = withContext(Dispatchers.IO) {
                runCatching { ClipboardBridge.sendExternalText(text) }.getOrNull()
            }
            if (receipt != null && !receipt.sentImmediately) {
                // In-process temporary Iroh is already running; this ordinary
                // WorkManager job is the process-death / background retry.
                BackgroundBootstrap.scheduleClipboardDelivery(applicationContext, receipt.msgId)
            }
            Toast.makeText(
                this@ClipboardTextProxyActivity,
                if (receipt?.sentImmediately == true) R.string.clipboard_copied else R.string.clipboard_queued,
                Toast.LENGTH_SHORT,
            ).show()
            ClipboardProxyWindow.finishWithoutTransition(this@ClipboardTextProxyActivity)
        }
    }
}
