package com.airloom.app.sync

import android.content.pm.PackageManager
import rikka.shizuku.Shizuku

/** Thin, failure-tolerant wrapper around the Shizuku 13 API. */
object ShizukuBridge {
    const val PERMISSION_REQUEST_CODE = 4101

    private var listener: Shizuku.OnRequestPermissionResultListener? = null

    fun isReady(): Boolean = runCatching { Shizuku.pingBinder() }.getOrDefault(false)

    fun hasPermission(): Boolean = runCatching {
        isReady() && Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED
    }.getOrDefault(false)

    /**
     * Shizuku requires a registered result listener before [Shizuku.requestPermission],
     * otherwise it throws. The granted app-op is applied by [ClipboardBridge] polling
     * (`grantViaShizuku`) as soon as the permission is visible, so the listener itself
     * only needs to keep the API happy.
     */
    fun requestPermission(): Boolean = runCatching {
        if (!isReady()) return false
        ensureListener()
        Shizuku.requestPermission(PERMISSION_REQUEST_CODE)
        true
    }.getOrDefault(false)

    private fun ensureListener() {
        if (listener != null) return
        val l = Shizuku.OnRequestPermissionResultListener { _, _ -> }
        Shizuku.addRequestPermissionResultListener(l)
        listener = l
    }

    fun newProcess(command: Array<String>): Process? = runCatching {
        val method = Shizuku::class.java.getMethod(
            "newProcess",
            Array<String>::class.java,
            Array<String>::class.java,
            String::class.java,
        )
        method.invoke(null, command, null, null) as? Process
    }.getOrNull()
}
