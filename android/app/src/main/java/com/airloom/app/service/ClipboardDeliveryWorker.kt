package com.airloom.app.service

import android.content.Context
import android.util.Log
import androidx.work.CoroutineWorker
import androidx.work.WorkerParameters
import com.airloom.app.sync.CoreHolder
import kotlinx.coroutines.CancellationException

/**
 * Notification-free delivery fallback for a clipboard text queued by a quick
 * proxy (text selection action or Quick Settings tile). The item already lives
 * in OfflineClipboardQueue; this worker only wakes the core and gives it a
 * bounded time to deliver/acknowledge that exact msg_id. If it still fails, the
 * row remains queued for the next normal foreground or near-field flush.
 */
class ClipboardDeliveryWorker(
    appContext: Context,
    params: WorkerParameters,
) : CoroutineWorker(appContext, params) {
    override suspend fun doWork(): Result {
        val msgId = inputData.getString(BackgroundBootstrap.KEY_CLIPBOARD_MSG_ID)
            ?: return Result.success()
        return try {
            BackgroundBootstrap.bootstrapNow(applicationContext, "clipboard_outbox")
            val delivered = CoreHolder.deliverQueuedClipboard(msgId)
            if (!delivered && runAttemptCount < 1) Result.retry() else Result.success()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (err: Exception) {
            Log.w(TAG, "clipboard outbox failed ($msgId, attempt=$runAttemptCount): ${err.message}")
            if (runAttemptCount < 1) Result.retry() else Result.success()
        }
    }

    companion object {
        private const val TAG = "AirLoomClipboardOutbox"
    }
}
