// Native Android Capacitor 7 ClipboardManager image & text bridge plugin.

export const IWR_CLIPBOARD_PLUGIN_KT = `package com.iwremote.app

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.util.Base64
import androidx.core.content.FileProvider
import com.getcapacitor.JSObject
import com.getcapacitor.Plugin
import com.getcapacitor.PluginCall
import com.getcapacitor.PluginMethod
import com.getcapacitor.annotation.CapacitorPlugin
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileOutputStream
import java.util.concurrent.atomic.AtomicInteger

@CapacitorPlugin(name = "IwrClipboard")
class IwrClipboardPlugin : Plugin() {

    private val changeCounter = AtomicInteger(0)
    private var clipboardManager: ClipboardManager? = null
    private val clipListener = ClipboardManager.OnPrimaryClipChangedListener {
        changeCounter.incrementAndGet()
    }

    override fun load() {
        super.load()
        clipboardManager = (context?.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager)
            ?.also { it.addPrimaryClipChangedListener(clipListener) }
    }

    override fun handleOnDestroy() {
        clipboardManager?.removePrimaryClipChangedListener(clipListener)
        clipboardManager = null
        super.handleOnDestroy()
    }

    private fun resolveClipboard(): ClipboardManager? =
        clipboardManager ?: (context?.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager)
            .also { clipboardManager = it }

    private fun runOnMain(block: () -> Unit) {
        val act = activity
        if (act != null) act.runOnUiThread(block) else block()
    }

    @PluginMethod
    fun peekMeta(call: PluginCall) = runOnMain {
        val ctx = context
        val mgr = resolveClipboard()
        val clip = mgr?.primaryClip
        val desc = mgr?.primaryClipDescription
        var hasImages = desc?.hasMimeType("image/*") == true
        var hasStrings = desc?.hasMimeType(ClipDescription.MIMETYPE_TEXT_PLAIN) == true ||
            desc?.hasMimeType(ClipDescription.MIMETYPE_TEXT_HTML) == true
        var hasUrls = desc?.hasMimeType(ClipDescription.MIMETYPE_TEXT_URILIST) == true

        if (ctx != null && clip != null) {
            for (i in 0 until clip.itemCount) {
                val item = clip.getItemAt(i)
                item.uri?.let { uri ->
                    if ((ctx.contentResolver.getType(uri) ?: "").startsWith("image/")) hasImages = true
                    else hasUrls = true
                }
                val text = item.text?.toString().orEmpty()
                if (text.isNotEmpty()) {
                    hasStrings = true
                    if (text.startsWith("http://") || text.startsWith("https://") || text.startsWith("iwr://")) {
                        hasUrls = true
                    }
                }
            }
        }
        call.resolve(
            JSObject()
                .put("changeCount", changeCounter.get())
                .put("hasImages", hasImages)
                .put("hasStrings", hasStrings)
                .put("hasUrls", hasUrls)
        )
    }

    @PluginMethod
    fun writeImage(call: PluginCall) {
        val ctx = context
        val raw = call.getString("base64")?.takeIf { it.isNotEmpty() }?.let {
            try { Base64.decode(it, Base64.DEFAULT) } catch (_: IllegalArgumentException) { null }
        }
        if (ctx == null || raw == null || raw.isEmpty() || raw.size > MAX_JPEG_BYTES) {
            call.resolve(JSObject().put("ok", false))
            return
        }
        val bitmap = BitmapFactory.decodeByteArray(raw, 0, raw.size) ?: run {
            call.resolve(JSObject().put("ok", false))
            return
        }
        val outFile = File(File(ctx.cacheDir, "clipboard").apply { mkdirs() }, "iwr-clip.png")
        val saved = try {
            FileOutputStream(outFile).use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
        } catch (_: Exception) {
            false
        } finally {
            bitmap.recycle()
        }
        if (!saved) {
            call.resolve(JSObject().put("ok", false))
            return
        }
        runOnMain {
            try {
                val uri = FileProvider.getUriForFile(ctx, "\${ctx.packageName}.fileprovider", outFile)
                val mgr = resolveClipboard()
                if (mgr == null) {
                    call.resolve(JSObject().put("ok", false))
                } else {
                    mgr.setPrimaryClip(ClipData.newUri(ctx.contentResolver, "iwRemote Image", uri))
                    call.resolve(JSObject().put("ok", true).put("changeCount", changeCounter.incrementAndGet()))
                }
            } catch (_: Exception) {
                call.resolve(JSObject().put("ok", false))
            }
        }
    }

    @PluginMethod
    fun readContent(call: PluginCall) {
        val ctx = context ?: run {
            call.resolve(JSObject().put("kind", "empty").put("changeCount", changeCounter.get()))
            return
        }
        runOnMain {
            val clip = resolveClipboard()?.primaryClip
            val count = changeCounter.get()
            if (clip != null) {
                for (i in 0 until clip.itemCount) {
                    val item = clip.getItemAt(i)
                    val imgPayload = item.uri?.let { encodeImageUri(ctx, it, count) }
                    if (imgPayload != null) {
                        call.resolve(imgPayload)
                        return@runOnMain
                    }
                    val text = item.text?.toString() ?: item.uri?.toString()
                    if (!text.isNullOrEmpty()) {
                        call.resolve(JSObject().put("kind", "text").put("text", text).put("changeCount", count))
                        return@runOnMain
                    }
                }
            }
            call.resolve(JSObject().put("kind", "empty").put("changeCount", count))
        }
    }

    private fun encodeImageUri(ctx: Context, uri: Uri, count: Int): JSObject? {
        if (!(ctx.contentResolver.getType(uri) ?: "").startsWith("image/")) return null
        val decoded = try {
            ctx.contentResolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it) }
        } catch (_: Exception) { null } ?: return null
        val normalized = normalizeBitmap(decoded)
        try {
            encodeCompressed(normalized, Bitmap.CompressFormat.PNG, 100, MAX_PNG_BYTES)?.let {
                return JSObject().put("kind", "image").put("mime", "image/png").put("base64", it).put("changeCount", count)
            }
            encodeCompressed(normalized, Bitmap.CompressFormat.JPEG, 88, MAX_JPEG_BYTES)?.let {
                return JSObject().put("kind", "image").put("mime", "image/jpeg").put("base64", it).put("changeCount", count)
            }
            return null
        } finally {
            if (normalized !== decoded) normalized.recycle()
            decoded.recycle()
        }
    }

    private fun encodeCompressed(bmp: Bitmap, fmt: Bitmap.CompressFormat, quality: Int, maxBytes: Int): String? {
        val out = ByteArrayOutputStream()
        if (!bmp.compress(fmt, quality, out)) return null
        val bytes = out.toByteArray()
        return if (bytes.size <= maxBytes) Base64.encodeToString(bytes, Base64.NO_WRAP) else null
    }

    private fun normalizeBitmap(bmp: Bitmap): Bitmap {
        val longest = maxOf(bmp.width, bmp.height)
        if (longest <= MAX_DIMENSION || bmp.width <= 0 || bmp.height <= 0) return bmp
        val ratio = MAX_DIMENSION.toFloat() / longest.toFloat()
        return Bitmap.createScaledBitmap(bmp, maxOf(1, Math.round(bmp.width * ratio)), maxOf(1, Math.round(bmp.height * ratio)), true)
    }

    companion object {
        private const val MAX_DIMENSION = 4096
        private const val MAX_PNG_BYTES = 15 * 1024 * 1024
        private const val MAX_JPEG_BYTES = 16 * 1024 * 1024
    }
}
`;
