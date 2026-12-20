package com.airloom.app.service

import android.app.Activity
import android.app.Dialog
import android.content.ContentResolver
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Bundle
import android.provider.OpenableColumns
import android.util.Log
import android.util.TypedValue
import android.view.Gravity
import android.view.ViewGroup
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.core.content.IntentCompat
import com.airloom.app.R
import com.airloom.app.sync.ClipboardBridge
import com.airloom.app.sync.CoreHolder
import com.airloom.app.util.humanSize
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Share-sheet trampoline.
 *
 * When the dedicated LAN channel already owns the session the content is
 * staged straight into the notification-free delivery outbox. Otherwise this
 * activity shows the light two-route card: zero-traffic Wi-Fi Direct near-field
 * or remote iroh. The dialog lives in this activity so the original URI grants
 * stay valid until the activity has copied the content into its private outbox;
 * an ordinary WorkManager job then wakes the core and sends it.
 */
class ShareProxyActivity : Activity() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var handedOff = false
    private var chooserShown = false
    private var previousForeground = true
    private var shareMode = ShareDelivery.MODE_SEND
    private data class CollectedUris(val accepted: List<Uri>, val rejected: Int)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val shareIntent = intent
        val requestedMode = shareIntent?.getStringExtra(ShareDelivery.EXTRA_MODE)
        scope.launch {
            // URI 授权、MIME 查询等元数据操作统一放到 IO 线程，避免主线程卡顿或异常崩溃。
            val checked = withContext(Dispatchers.IO) { collectUris(shareIntent) }
            if (checked.rejected > 0) {
                val message = if (checked.accepted.isEmpty()) {
                    "已拒绝不安全的分享链接（仅支持系统授权的 content:// 文件）"
                } else {
                    "已跳过 ${checked.rejected} 个不安全的分享链接"
                }
                Toast.makeText(this@ShareProxyActivity, message, Toast.LENGTH_LONG).show()
                if (checked.accepted.isEmpty()) {
                    finishClean()
                    return@launch
                }
            }
            val uris = checked.accepted
            if (uris.isEmpty()) {
                // Text shares carry EXTRA_TEXT (and no URI grant). Deliver them through
                // the same persistent clipboard outbox as the text proxy/tile; this
                // activity stays alive just long enough to enqueue and start the send.
                val text = withContext(Dispatchers.IO) { collectSharedText(shareIntent) }
                if (text.isNullOrEmpty()) {
                    finishClean()
                    return@launch
                }
                val receipt = withContext(Dispatchers.IO) {
                    runCatching { ClipboardBridge.sendExternalText(text) }.getOrNull()
                }
                if (receipt != null && !receipt.sentImmediately) {
                    BackgroundBootstrap.scheduleClipboardDelivery(applicationContext, receipt.msgId)
                }
                Toast.makeText(
                    this@ShareProxyActivity,
                    if (receipt?.sentImmediately == true) R.string.clipboard_copied else R.string.clipboard_queued,
                    Toast.LENGTH_SHORT,
                ).show()
                finishClean()
                return@launch
            }
            val mode = requestedMode ?: withContext(Dispatchers.IO) {
                if (isImage(shareIntent, uris)) ShareDelivery.MODE_COPY else ShareDelivery.MODE_SEND
            }
            shareMode = mode
            withContext(Dispatchers.IO) {
                runCatching { CoreHolder.ensureClient() }
                CoreHolder.refreshStatus()
            }
            if (CoreHolder.isLanOnline()) {
                handOff(uris, mode, ShareDelivery.ROUTE_LAN, restoreForeground = false)
            } else {
                val summary = withContext(Dispatchers.IO) { resolveSummary(uris) }
                showChoiceCard(uris, mode, summary)
            }
        }
    }

    private fun showChoiceCard(uris: List<Uri>, mode: String, summary: String) {
        previousForeground = CoreHolder.wasAppForeground()
        CoreHolder.setAppForeground(true)
        chooserShown = true

        val dialog = Dialog(this)
        dialog.requestWindowFeature(android.view.Window.FEATURE_NO_TITLE)
        val density = resources.displayMetrics.density
        fun dp(value: Int): Int = (value * density + 0.5f).toInt()

        val card = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(20), dp(20), dp(20), dp(16))
            background = GradientDrawable().apply {
                setColor(Color.WHITE)
                cornerRadius = dp(18).toFloat()
            }
        }

        card.addView(TextView(this).apply {
            text = "发送到电脑"
            setTextColor(Color.parseColor("#1F2937"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 18f)
            setTypeface(typeface, android.graphics.Typeface.BOLD)
        })

        card.addView(TextView(this).apply {
            text = summary
            setTextColor(Color.parseColor("#64748B"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
            setPadding(0, dp(6), 0, dp(16))
        })

        card.addView(routeButton(
            title = "Wi-Fi Direct 近场直连",
            subtitle = "零流量 · 高速直连",
            dp = ::dp,
        ) {
            chooseRoute(uris, mode, ShareDelivery.ROUTE_WIFI_DIRECT, dialog)
        })

        card.addView(routeButton(
            title = "Iroh 远程发送",
            subtitle = "远程可用 · 消耗网络流量",
            dp = ::dp,
        ) {
            chooseRoute(uris, mode, ShareDelivery.ROUTE_IROH, dialog)
        })

        card.addView(TextView(this).apply {
            text = "取消"
            gravity = Gravity.CENTER
            setTextColor(Color.parseColor("#64748B"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
            setPadding(0, dp(14), 0, dp(2))
            setOnClickListener {
                restoreForeground()
                dialog.dismiss()
                finishClean()
            }
        })

        dialog.setContentView(card)
        dialog.setCanceledOnTouchOutside(true)
        dialog.setOnCancelListener {
            restoreForeground()
            finishClean()
        }
        dialog.window?.apply {
            setBackgroundDrawableResource(android.R.color.transparent)
            val width = (resources.displayMetrics.widthPixels * 0.9f).toInt()
            setLayout(width, ViewGroup.LayoutParams.WRAP_CONTENT)
        }
        dialog.show()
    }

    private fun routeButton(
        title: String,
        subtitle: String,
        dp: (Int) -> Int,
        onClick: () -> Unit,
    ): LinearLayout = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(dp(16), dp(12), dp(16), dp(12))
        background = GradientDrawable().apply {
            setColor(Color.parseColor("#ECEFF4"))
            cornerRadius = dp(12).toFloat()
        }
        layoutParams = LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT,
        ).apply {
            bottomMargin = dp(10)
        }
        addView(TextView(context).apply {
            text = title
            setTextColor(Color.parseColor("#1F2937"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 16f)
            setTypeface(typeface, android.graphics.Typeface.BOLD)
        })
        addView(TextView(context).apply {
            text = subtitle
            setTextColor(Color.parseColor("#64748B"))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            setPadding(0, dp(3), 0, 0)
        })
        setOnClickListener { onClick() }
    }

    private fun chooseRoute(
        uris: List<Uri>,
        mode: String,
        route: String,
        dialog: Dialog,
    ) {
        dialog.dismiss()
        handOff(uris, mode, route, restoreForeground = !previousForeground)
    }

    private fun restoreForeground() {
        if (chooserShown && !previousForeground) {
            CoreHolder.setAppForeground(false)
        }
    }

    /**
     * Keeps this Activity alive while the outbox copy reads the temporary URI
     * grants, then finishes. The optional foreground flag is handed to the
     * WorkManager worker through the manifest so the core keeps the intended
     * sleep policy while sending and restores background afterwards.
     */
    private fun handOff(
        uris: List<Uri>,
        mode: String,
        route: String,
        restoreForeground: Boolean,
    ) {
        handedOff = true
        scope.launch {
            val staged = runCatching {
                ShareDelivery.stageAndEnqueue(
                    this@ShareProxyActivity,
                    uris,
                    mode,
                    route,
                    restoreForeground,
                )
            }.getOrElse { err ->
                Log.w("AirLoomShare", "share staging threw: ${err.message}")
                ShareDelivery.StageResult.Failed
            }
            if (restoreForeground) {
                // Release the trampoline's temporary foreground claim. The worker
                // re-marks it only while it is actually delivering this share.
                CoreHolder.setAppForeground(false)
            }
            when (staged) {
                ShareDelivery.StageResult.Success -> Unit
                is ShareDelivery.StageResult.Rejected -> {
                    Log.w("AirLoomShare", "share rejected: ${staged.message}")
                    Toast.makeText(this@ShareProxyActivity, staged.message, Toast.LENGTH_LONG).show()
                }
                ShareDelivery.StageResult.Failed -> {
                    Log.w("AirLoomShare", "share staging failed; nothing was enqueued")
                }
            }
            finishClean()
        }
    }

    private fun resolveSummary(uris: List<Uri>): String {
        var total = 0L
        for (uri in uris) {
            if (uri.scheme != ContentResolver.SCHEME_CONTENT) continue
            total += runCatching {
                contentResolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null)?.use { cursor ->
                    if (cursor.moveToFirst() && !cursor.isNull(0)) cursor.getLong(0) else 0L
                } ?: 0L
            }.getOrDefault(0L)
        }
        return "共 ${uris.size} 个文件 · ${humanSize(total)}"
    }

    private fun finishClean() {
        finish()
        overridePendingTransition(0, 0)
    }

    override fun onDestroy() {
        if (chooserShown && !handedOff && !previousForeground) {
            CoreHolder.setAppForeground(false)
        }
        scope.cancel()
        super.onDestroy()
    }

    private fun isImage(intent: Intent?, uris: List<Uri>): Boolean {
        if (intent?.type.orEmpty().startsWith("image/")) return true
        return uris.any { uri ->
            if (uri.scheme != ContentResolver.SCHEME_CONTENT) {
                false
            } else {
                runCatching { contentResolver.getType(uri)?.startsWith("image/") == true }
                    .getOrDefault(false)
            }
        }
    }

    private fun collectUris(intent: Intent?): CollectedUris {
        if (intent == null) return CollectedUris(emptyList(), 0)
        val raw = buildList {
            val single = IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
            if (single != null) {
                add(single)
            } else {
                IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
                    ?.filterIsInstance<Uri>()
                    ?.let { addAll(it) }
            }
        }
        val hasGrantFlag = (intent.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION) != 0
        val accepted = ArrayList<Uri>(raw.size)
        var rejected = 0
        for (uri in raw) {
            if (hasReadableContentGrant(uri, hasGrantFlag)) {
                accepted += uri
            } else {
                rejected++
            }
        }
        return CollectedUris(accepted, rejected)
    }

    private fun hasReadableContentGrant(uri: Uri, hasGrantFlag: Boolean): Boolean {
        // 显式拒绝 file:// 及其他非法 scheme，只接受系统授权的 content:// URI。
        if (uri.scheme != ContentResolver.SCHEME_CONTENT) return false
        if (hasGrantFlag) return true
        return runCatching {
            checkUriPermission(
                uri,
                android.os.Process.myPid(),
                android.os.Process.myUid(),
                Intent.FLAG_GRANT_READ_URI_PERMISSION,
            ) == PackageManager.PERMISSION_GRANTED
        }.getOrDefault(false)
    }

    private fun collectSharedText(intent: Intent?): String? {
        if (intent == null) return null
        val direct = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
        val fromClip = if (direct == null) {
            val clip = intent.clipData
            if (clip != null && clip.itemCount > 0) clip.getItemAt(0).coerceToText(this)?.toString() else null
        } else {
            null
        }
        return (direct ?: fromClip)?.trim()?.takeIf { it.isNotEmpty() }
    }
}
