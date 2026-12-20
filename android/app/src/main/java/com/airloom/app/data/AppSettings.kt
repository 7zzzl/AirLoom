package com.airloom.app.data

import android.bluetooth.BluetoothAdapter
import android.content.Context
import android.os.Build
import android.os.Environment
import android.provider.Settings
import java.io.File

/** Small SharedPreferences-backed settings store (SQLite would be overkill). */
class AppSettings private constructor(context: Context) {
    private val appContext = context.applicationContext
    private val prefs = appContext.getSharedPreferences("airloom_settings", Context.MODE_PRIVATE)

    /**
     * Stored override when present; otherwise the live system Bluetooth /
     * device name, so the app follows a system rename automatically. An empty
     * write clears the override and resumes following the system.
     */
    var deviceName: String
        get() = prefs.getString("device_name", null)?.trim()?.takeIf { it.isNotEmpty() }
            ?: systemDeviceName(appContext)
        set(value) {
            val trimmed = value.trim()
            prefs.edit().apply {
                if (trimmed.isEmpty()) remove("device_name") else putString("device_name", trimmed)
            }.apply()
        }

    var clipboardEnabled: Boolean
        get() = prefs.getBoolean("clipboard_enabled", true)
        set(value) = prefs.edit().putBoolean("clipboard_enabled", value).apply()

    /** Whether the Quick Settings clipboard tile is currently present. */
    var clipboardTileAdded: Boolean
        get() = prefs.getBoolean("clipboard_tile_added", false)
        set(value) = prefs.edit().putBoolean("clipboard_tile_added", value).apply()

    var notificationForward: Boolean
        get() = prefs.getBoolean("notification_forward", true)
        set(value) = prefs.edit().putBoolean("notification_forward", value).apply()

    var notifyWhitelist: Set<String>
        get() = prefs.getStringSet("notify_whitelist", DEFAULT_WHITELIST) ?: DEFAULT_WHITELIST
        set(value) = prefs.edit().putStringSet("notify_whitelist", value).apply()

    /** Forward only notifications from whitelisted apps. */
    var notifyAllApps: Boolean
        get() = false
        set(@Suppress("UNUSED_PARAMETER") value) {
            prefs.edit().putBoolean("notify_all_apps", false).apply()
        }

    var confirmMobileData: Boolean
        get() = prefs.getBoolean("confirm_mobile", true)
        set(value) = prefs.edit().putBoolean("confirm_mobile", value).apply()

    /**
     * Off by default: a file/image larger than the core's 3 MiB valve never
     * falls back to metered iroh on its own; the send fails and the UI offers
     * an explicit relay retry instead.
     */
    var allowMobileDataTransfers: Boolean
        get() = prefs.getBoolean("allow_mobile_data_transfers", false)
        set(value) = prefs.edit().putBoolean("allow_mobile_data_transfers", value).apply()

    /** Configurable cap (MiB) for preferring free Bluetooth file transfers (0 disables, 0..10). */
    var bluetoothLimitMb: Int
        get() = prefs.getInt("bluetooth_limit_mb", 5).coerceIn(0, 10)
        set(value) = prefs.edit().putInt("bluetooth_limit_mb", value.coerceIn(0, 10)).apply()

    val bluetoothLimitBytes: Long
        get() = bluetoothLimitMb.toLong() * 1024L * 1024L

    var galleryRefresh: Boolean
        get() = prefs.getBoolean("gallery_refresh", true)
        set(value) = prefs.edit().putBoolean("gallery_refresh", value).apply()

    /** Show file extensions in the file manager list (folders are unaffected). */
    var showFileExtensions: Boolean
        get() = prefs.getBoolean("file_show_extensions", true)
        set(value) = prefs.edit().putBoolean("file_show_extensions", value).apply()

    /** Show Windows system entries and dot-prefixed hidden files in the file manager. */
    var showHiddenItems: Boolean
        get() = prefs.getBoolean("file_show_hidden_items", true)
        set(value) = prefs.edit().putBoolean("file_show_hidden_items", value).apply()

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

    /**
     * The Bluetooth onboarding card is shown once. A skip or a denial is
     * remembered so the app never asks again on its own; the settings row can
     * retry the request explicitly.
     */
    var bluetoothIntroAsked: Boolean
        get() = prefs.getBoolean("bluetooth_intro_asked", false)
        set(value) = prefs.edit().putBoolean("bluetooth_intro_asked", value).apply()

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
            "com.android.dialer",
            "com.google.android.dialer",
            "com.android.incallui",
            "me.ele",
            "com.sankuai.meituan",
            "com.cainiao.wireless",
            "com.sf.activity",
            "com.taobao.taobao",
            "com.jingdong.app.mall",
            "com.sina.weibo",
            "com.xingin.xhs",
        )

        fun defaultDownloadDir(context: Context): File = File(Environment.getExternalStorageDirectory(), "Download/AirLoom")

        /** Live system device name: BT adapter name, then system setting, then model. */
        fun systemDeviceName(context: Context): String {
            val adapterName = runCatching {
                @Suppress("MissingPermission", "DEPRECATION")
                BluetoothAdapter.getDefaultAdapter()?.name
            }.getOrNull()?.trim().orEmpty()
            if (adapterName.isNotEmpty()) return adapterName
            val globalName = runCatching {
                Settings.Global.getString(context.contentResolver, Settings.Global.DEVICE_NAME)
            }.getOrNull()?.trim().orEmpty()
            if (globalName.isNotEmpty()) return globalName
            return (Build.MODEL ?: "").trim().ifEmpty { "Android" }
        }
    }
}
