package com.airloom.app.sync

import android.app.Notification
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Build
import android.os.Bundle
import java.io.ByteArrayOutputStream
import java.io.InputStream
import kotlin.math.max

/** One bounded picture extracted from an Android notification. */
data class NotificationPicture(
    val mime: String,
    val width: Int,
    val height: Int,
    val bytes: ByteArray,
)

/**
 * Extracts the pictures an app attached to a notification: `EXTRA_PICTURE`
 * (big picture) and MessagingStyle message `dataUri`s. Everything is scaled and
 * recompressed to stay inside the AirLoom notification budget; failures are
 * silent because a text-only notification is still useful.
 */
object NotificationImages {
    private const val MAX_IMAGES = 2
    private const val MAX_BYTES_PER_IMAGE = 1024 * 1024
    private const val MAX_TOTAL_BYTES = 2 * 1024 * 1024
    private const val MAX_SOURCE_BYTES = 8 * 1024 * 1024
    private const val MAX_DIMENSION = 1280

    fun extract(context: Context, notification: Notification): List<NotificationPicture> {
        val out = ArrayList<NotificationPicture>(MAX_IMAGES)
        val seen = HashSet<Int>()

        fun add(bitmap: Bitmap?) {
            if (bitmap == null || out.size >= MAX_IMAGES) return
            val picture = encode(bitmap) ?: return
            val total = out.sumOf { it.bytes.size } + picture.bytes.size
            if (total > MAX_TOTAL_BYTES) return
            if (!seen.add(picture.bytes.contentHashCode())) return
            out.add(picture)
        }

        runCatching { extrasPicture(notification.extras) }.getOrNull().let(::add)

        runCatching {
            val bundles = notification.extras?.getParcelableArray(Notification.EXTRA_MESSAGES)
            if (bundles != null) {
                for (index in bundles.indices.reversed()) {
                    if (out.size >= MAX_IMAGES) break
                    val bundle = bundles[index] as? Bundle ?: continue
                    val uri = bundle.getString("data_uri")?.let(Uri::parse) ?: continue
                    add(decodeUri(context, uri))
                }
            }
        }

        return out
    }

    @Suppress("DEPRECATION")
    private fun extrasPicture(extras: Bundle?): Bitmap? {
        if (extras == null) return null
        return if (Build.VERSION.SDK_INT >= 33) {
            extras.getParcelable(Notification.EXTRA_PICTURE, Bitmap::class.java)
        } else {
            extras.getParcelable(Notification.EXTRA_PICTURE)
        }
    }

    private fun decodeUri(context: Context, uri: Uri): Bitmap? {
        if (uri.scheme != "content" && uri.scheme != "file") return null
        val bytes = runCatching {
            context.contentResolver.openInputStream(uri)?.use(::readCapped)
        }.getOrNull() ?: return null
        if (bytes.isEmpty()) return null

        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return null
        var sample = 1
        while (max(bounds.outWidth, bounds.outHeight) / (sample * 2) >= MAX_DIMENSION) {
            sample *= 2
        }
        val options = BitmapFactory.Options().apply { inSampleSize = sample }
        return BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
    }

    private fun readCapped(input: InputStream): ByteArray? {
        val out = ByteArrayOutputStream()
        val buffer = ByteArray(16 * 1024)
        var total = 0
        while (true) {
            val read = input.read(buffer)
            if (read < 0) break
            total += read
            if (total > MAX_SOURCE_BYTES) return null
            out.write(buffer, 0, read)
        }
        return out.toByteArray()
    }

    private fun encode(source: Bitmap): NotificationPicture? {
        if (source.width <= 0 || source.height <= 0) return null
        var bitmap = source
        val longest = max(source.width, source.height)
        if (longest > MAX_DIMENSION) {
            val ratio = MAX_DIMENSION.toFloat() / longest
            bitmap = Bitmap.createScaledBitmap(
                source,
                (source.width * ratio).toInt().coerceAtLeast(1),
                (source.height * ratio).toInt().coerceAtLeast(1),
                true,
            )
        }

        val hasAlpha = bitmap.hasAlpha()
        val format = if (hasAlpha) Bitmap.CompressFormat.PNG else Bitmap.CompressFormat.JPEG
        val mime = if (hasAlpha) "image/png" else "image/jpeg"
        repeat(4) {
            val qualities = if (format == Bitmap.CompressFormat.PNG) intArrayOf(100) else intArrayOf(80, 65, 50)
            for (quality in qualities) {
                val bytes = ByteArrayOutputStream().use { stream ->
                    bitmap.compress(format, quality, stream)
                    stream.toByteArray()
                }
                if (bytes.isNotEmpty() && bytes.size <= MAX_BYTES_PER_IMAGE) {
                    return NotificationPicture(mime, bitmap.width, bitmap.height, bytes)
                }
            }
            if (bitmap.width <= 320 || bitmap.height <= 320) return null
            val next = Bitmap.createScaledBitmap(
                bitmap,
                (bitmap.width * 0.7f).toInt().coerceAtLeast(1),
                (bitmap.height * 0.7f).toInt().coerceAtLeast(1),
                true,
            )
            if (next === bitmap) return null
            bitmap = next
        }
        return null
    }
}
