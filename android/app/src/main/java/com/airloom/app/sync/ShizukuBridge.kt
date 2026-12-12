package com.airloom.app.sync

import android.content.pm.PackageManager
import rikka.shizuku.Shizuku

/** Thin, failure-tolerant wrapper around the Shizuku 13 API. */
object ShizukuBridge {
    const val PERMISSION_REQUEST_CODE = 4101

    fun isReady(): Boolean = runCatching { Shizuku.pingBinder() }.getOrDefault(false)

    fun hasPermission(): Boolean = runCatching {
        isReady() && Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED
    }.getOrDefault(false)

    fun requestPermission(): Boolean = runCatching {
        if (!isReady()) return false
        Shizuku.requestPermission(PERMISSION_REQUEST_CODE)
        true
    }.getOrDefault(false)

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
