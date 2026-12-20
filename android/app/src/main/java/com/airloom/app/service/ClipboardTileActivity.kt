package com.airloom.app.service

import android.content.Intent
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.lifecycle.lifecycleScope
import com.airloom.app.R
import com.airloom.app.sync.ClipboardBridge
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Invisible focus helper for the Quick Settings tile. Android only lets the
 * focused app read the clipboard, so the tile opens this transparent activity,
 * reads once, hands the text to core, shows a short toast, and finishes.
 *
 * The Quick Settings panel may still be collapsing when the activity resumes,
 * so focus and a non-empty clipboard are retried briefly. Rapid tile clicks
 * are queued and every click is delivered; there is no content debounce here.
 */
class ClipboardTileActivity : ComponentActivity() {
    private var queuedReads = 0
    private var processing = false
    private var launchTriggered = false
    private var worker: Job? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        ClipboardProxyWindow.prepare(this)
    }

    override fun onResume() {
        super.onResume()
        if (!launchTriggered) {
            launchTriggered = true
            queuedReads += 1
            processQueuedReads()
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        // A second tile tap can arrive before the first onResume. Mark the
        // initial read as already queued so onResume does not add a duplicate.
        launchTriggered = true
        queuedReads += 1
        processQueuedReads()
    }

    private fun processQueuedReads() {
        if (processing || queuedReads <= 0) return
        processing = true
        worker = lifecycleScope.launch {
            try {
                while (queuedReads > 0) {
                    queuedReads -= 1
                    val result = readWithFocusRetries()
                    if (result.text.isNullOrBlank()) {
                        val message = if (result.hadFocus) {
                            R.string.clipboard_no_text
                        } else {
                            R.string.clipboard_read_failed
                        }
                        Toast.makeText(
                            this@ClipboardTileActivity,
                            message,
                            Toast.LENGTH_SHORT,
                        ).show()
                        continue
                    }
                    val receipt = withContext(Dispatchers.IO) {
                        runCatching { ClipboardBridge.sendExternalText(result.text) }.getOrNull()
                    }
                    if (receipt != null && !receipt.sentImmediately) {
                        // In-process temporary Iroh is already running; this ordinary
                        // WorkManager job is the process-death / background retry.
                        BackgroundBootstrap.scheduleClipboardDelivery(applicationContext, receipt.msgId)
                    }
                    Toast.makeText(
                        this@ClipboardTileActivity,
                        if (receipt?.sentImmediately == true) R.string.clipboard_copied else R.string.clipboard_queued,
                        Toast.LENGTH_SHORT,
                    ).show()
                }
            } finally {
                processing = false
                worker = null
                if (queuedReads > 0) {
                    processQueuedReads()
                } else {
                    ClipboardProxyWindow.finishWithoutTransition(this@ClipboardTileActivity)
                }
            }
        }
    }

    private data class ClipboardRead(val text: String?, val hadFocus: Boolean)

    private suspend fun readWithFocusRetries(): ClipboardRead {
        val delays = longArrayOf(0L, 60L, 100L, 140L, 180L, 220L)
        repeat(delays.size) { attempt ->
            if (delays[attempt] > 0L) delay(delays[attempt])
            val focused = window.decorView.hasWindowFocus()
            if (focused) {
                val text = runCatching { ClipboardBridge.readCurrentText(this) }.getOrNull()
                if (!text.isNullOrBlank()) return ClipboardRead(text, hadFocus = true)
            }
            if (attempt == delays.size - 1) {
                return ClipboardRead(null, hadFocus = window.decorView.hasWindowFocus())
            }
        }
        return ClipboardRead(null, hadFocus = window.decorView.hasWindowFocus())
    }
}
