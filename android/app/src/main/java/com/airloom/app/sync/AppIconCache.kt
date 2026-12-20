package com.airloom.app.sync

import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.icu.text.Transliterator
import android.os.Build
import android.util.Base64
import android.util.LruCache
import androidx.compose.runtime.Immutable
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.core.graphics.drawable.toBitmap
import com.airloom.app.data.AppSettings
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.ByteArrayOutputStream
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean

/** Per-package cache of human app labels, 64x64 icons, ImageBitmap LRU, and launcher app list. */
object AppIconCache {
    data class Entry(
        val appName: String,
        val pngBytes: ByteArray?,
        val dataUrl: String?,
    )

    /** Pure immutable row model: no Drawable / Bitmap references, safe for Compose skipping. */
    @Immutable
    data class WhitelistApp(
        val pkg: String,
        val label: String,
        val initial: Char,
        val isPopular: Boolean,
    )

    /** Hard ceiling for every decoded icon; 96x96 px max keeps memory and decode cost bounded. */
    private const val ICON_PX = 96
    private val cache = ConcurrentHashMap<String, Entry>()
    private val pinyinInitials = ConcurrentHashMap<Char, Char>()
    private val bitmapCache = object : LruCache<String, ImageBitmap>(12 * 1024) {
        override fun sizeOf(key: String, value: ImageBitmap): Int =
            ((value.width * value.height * 4) / 1024).coerceAtLeast(1)
    }

    private val _whitelistApps = MutableStateFlow<List<WhitelistApp>?>(null)
    val whitelistApps: StateFlow<List<WhitelistApp>?> = _whitelistApps.asStateFlow()
    private val scanningWhitelist = AtomicBoolean(false)

    private val popularKeywords = listOf(
        "微信", "QQ", "短信", "信息", "电话", "拨号",
        "美团", "饿了么", "外卖", "菜鸟", "顺丰", "快递", "淘宝", "京东",
    )

    fun cachedImageBitmap(packageName: String): ImageBitmap? = bitmapCache.get(packageName)

    suspend fun loadImageBitmap(context: Context, packageName: String): ImageBitmap? {
        bitmapCache.get(packageName)?.let { return it }
        return withContext(Dispatchers.IO) {
            bitmapCache.get(packageName)?.let { return@withContext it }
            val bytes = runCatching { get(context, packageName).pngBytes }.getOrNull()
                ?: return@withContext null
            val decoded = runCatching { decodeScaled(bytes) }.getOrNull()
                ?: return@withContext null
            bitmapCache.put(packageName, decoded)
            decoded
        }
    }

    /** Decode a package icon and force its longest edge to at most [ICON_PX] pixels. */
    private fun decodeScaled(bytes: ByteArray): ImageBitmap? {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        val srcW = bounds.outWidth
        val srcH = bounds.outHeight
        if (srcW <= 0 || srcH <= 0) return null
        var sample = 1
        while (srcW / (sample * 2) >= ICON_PX && srcH / (sample * 2) >= ICON_PX) sample *= 2
        val decoded = BitmapFactory.decodeByteArray(
            bytes,
            0,
            bytes.size,
            BitmapFactory.Options().apply { inSampleSize = sample },
        ) ?: return null
        val longest = maxOf(decoded.width, decoded.height)
        val scaled = if (longest > ICON_PX) {
            val ratio = ICON_PX.toFloat() / longest
            val w = (decoded.width * ratio).toInt().coerceAtLeast(1)
            val h = (decoded.height * ratio).toInt().coerceAtLeast(1)
            val out = Bitmap.createScaledBitmap(decoded, w, h, true)
            if (out !== decoded) decoded.recycle()
            out
        } else {
            decoded
        }
        return scaled.asImageBitmap()
    }

    fun get(context: Context, packageName: String): Entry {
        cache[packageName]?.let { return it }
        val pm = context.applicationContext.packageManager
        val appName = runCatching {
            pm.getApplicationLabel(pm.getApplicationInfo(packageName, 0)).toString().trim()
        }.getOrNull()?.takeIf { it.isNotEmpty() } ?: packageName

        val pngBytes = runCatching {
            val drawable = pm.getApplicationIcon(packageName)
            val bitmap = drawable.toBitmap(ICON_PX, ICON_PX, Bitmap.Config.ARGB_8888)
            ByteArrayOutputStream().use { stream ->
                bitmap.compress(Bitmap.CompressFormat.PNG, 90, stream)
                stream.toByteArray()
            }
        }.getOrNull()

        val dataUrl = pngBytes?.takeIf { it.isNotEmpty() }?.let {
            "data:image/png;base64," + Base64.encodeToString(it, Base64.NO_WRAP)
        }
        val entry = Entry(appName = appName, pngBytes = pngBytes, dataUrl = dataUrl)
        cache[packageName] = entry
        return entry
    }

    fun preloadPackages(context: Context, packages: Collection<String>) {
        packages.asSequence()
            .map { it.trim() }
            .filter { it.isNotEmpty() }
            .distinct()
            .forEach { pkg ->
                runCatching {
                    val entry = get(context, pkg)
                    if (bitmapCache.get(pkg) == null) {
                        entry.pngBytes?.let { bytes ->
                            decodeScaled(bytes)?.let { bitmapCache.put(pkg, it) }
                        }
                    }
                }
            }
    }

    fun warmUpWhitelistApps(context: Context, scope: CoroutineScope, forceRefresh: Boolean = false) {
        if (!forceRefresh && _whitelistApps.value != null) return
        if (!scanningWhitelist.compareAndSet(false, true)) return
        val appCtx = context.applicationContext
        scope.launch(Dispatchers.IO) {
            try {
                val pm = appCtx.packageManager
                val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
                val scanned = runCatching { pm.queryIntentActivities(intent, 0) }
                    .getOrDefault(emptyList())
                    .mapNotNull { it.activityInfo?.applicationInfo }
                    .distinctBy { it.packageName }
                    .map { info ->
                        val label = runCatching { pm.getApplicationLabel(info).toString().trim() }
                            .getOrNull()?.takeIf { it.isNotEmpty() } ?: info.packageName
                        val isPopular = info.packageName in AppSettings.DEFAULT_WHITELIST ||
                            popularKeywords.any { label.contains(it, ignoreCase = true) }
                        WhitelistApp(
                            pkg = info.packageName,
                            label = label,
                            initial = initialOfLabel(label),
                            isPopular = isPopular,
                        )
                    }
                    .sortedBy { it.label.lowercase() }
                val toPreload = buildList {
                    scanned.filter { it.isPopular }.forEach { add(it.pkg) }
                    scanned.take(24).forEach { add(it.pkg) }
                }
                // PackageManager calls and icon compression/decode all run on this
                // IO coroutine. Publish only after the first visible screenful is
                // ready, so the skeleton hands over to a stable list with icons
                // already in the LRU cache (later rows still load lazily on IO).
                preloadPackages(appCtx, toPreload)
                _whitelistApps.value = scanned
            } finally {
                scanningWhitelist.set(false)
            }
        }
    }

    private fun pinyinInitial(first: Char): Char? {
        pinyinInitials[first]?.let { return it }
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return null
        val pinyin = runCatching {
            Transliterator.getInstance("Han-Latin; Latin-ASCII").transliterate(first.toString())
        }.getOrNull() ?: return null
        val letter = pinyin.firstOrNull { it in 'A'..'Z' || it in 'a'..'z' }
            ?.uppercaseChar() ?: return null
        pinyinInitials[first] = letter
        return letter
    }

    private fun initialOfLabel(label: String): Char {
        val first = label.trim().firstOrNull() ?: return '#'
        if (first in 'A'..'Z' || first in 'a'..'z') return first.uppercaseChar()
        if (first.isLetter() || Character.UnicodeScript.of(first.code) == Character.UnicodeScript.HAN) {
            pinyinInitial(first)?.let { return it }
        }
        return '#'
    }
}
