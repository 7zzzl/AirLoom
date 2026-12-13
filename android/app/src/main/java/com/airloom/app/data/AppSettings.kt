package com.airloom.app.data

import android.content.Context
import android.os.Build
import android.os.Environment
import java.io.File

enum class ClipboardMode { SHIZUKU, ADB, MANUAL }

/** Small SharedPreferences-backed settings store (SQLite would be overkill). */
class AppSettings private constructor(context: Context) {
    private val appContext = context.applicationContext
    private val prefs = appContext.getSharedPreferences("airloom_settings", Context.MODE_PRIVATE)

    var deviceName: String
        get() = prefs.getString("device_name", Build.MODEL ?: "Android") ?: "Android"
        set(value) = prefs.edit().putString("device_name", value.trim().ifEmpty { "Android" }).apply()

    var clipboardEnabled: Boolean
        get() = prefs.getBoolean("clipboard_enabled", true)
        set(value) = prefs.edit().putBoolean("clipboard_enabled", value).apply()

    var clipboardMode: ClipboardMode
        get() = runCatching {
            ClipboardMode.valueOf(prefs.getString("clipboard_mode", ClipboardMode.SHIZUKU.name)!!)
        }.getOrDefault(ClipboardMode.SHIZUKU)
        set(value) = prefs.edit().putString("clipboard_mode", value.name).apply()

    var notificationForward: Boolean
        get() = prefs.getBoolean("notification_forward", true)
        set(value) = prefs.edit().putBoolean("notification_forward", value).apply()

    var notifyWhitelist: Set<String>
        get() = prefs.getStringSet("notify_whitelist", DEFAULT_WHITELIST) ?: DEFAULT_WHITELIST
        set(value) = prefs.edit().putStringSet("notify_whitelist", value).apply()

    /** Forward every app after noise filtering; the whitelist only applies when off. */
    var notifyAllApps: Boolean
        get() = prefs.getBoolean("notify_all_apps", true)
        set(value) = prefs.edit().putBoolean("notify_all_apps", value).apply()

    var confirmMobileData: Boolean
        get() = prefs.getBoolean("confirm_mobile", true)
        set(value) = prefs.edit().putBoolean("confirm_mobile", value).apply()

    var galleryRefresh: Boolean
        get() = prefs.getBoolean("gallery_refresh", true)
        set(value) = prefs.edit().putBoolean("gallery_refresh", value).apply()

    var relayUrls: String
        get() = prefs.getString("relay_urls", "") ?: ""
        set(value) = prefs.edit().putString("relay_urls", value.trim()).apply()

    var downloadRoot: String
        get() = prefs.getString("download_root", defaultDownloadDir(appContext).absolutePath)
            ?: defaultDownloadDir(appContext).absolutePath
        set(value) = prefs.edit().putString("download_root", value).apply()

    var lastPairingText: String
        get() = prefs.getString("last_pairing_text", "") ?: ""
        set(value) = prefs.edit().putString("last_pairing_text", value).apply()

    companion object {
        @Volatile private var instance: AppSettings? = null

        fun get(context: Context): AppSettings =
            instance ?: synchronized(this) {
                instance ?: AppSettings(context).also { instance = it }
            }

        /** High-frequency packages (SMS / WeChat / food delivery) forwarded by default. */
        val DEFAULT_WHITELIST: Set<String> = setOf(
            "com.android.mms",
            "com.google.android.apps.messaging",
            "com.tencent.mm",
            "com.tencent.mobileqq",
            "me.ele",
            "com.sankuai.meituan",
            "com.taobao.taobao",
            "com.jingdong.app.mall",
            "com.sina.weibo",
            "com.xingin.xhs",
        )

        fun defaultDownloadDir(context: Context): File = File(Environment.getExternalStorageDirectory(), "Download/AirLoom")
    }
}
