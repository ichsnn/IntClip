package dev.intclip.mobile

import android.app.Activity
import android.content.ContentValues
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import app.tauri.annotation.Command
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.File

/**
 * Thin Tauri v2 Mobile plugin bridging Android ForegroundService, Share Sheet
 * (`ACTION_SEND`), Scoped Storage MediaStore export, Android Keystore proxy
 * credentials, and the isolated Privacy Media Browser WebView.
 */
@TauriPlugin
class IntClipAndroidPlugin(private val activity: Activity) : Plugin(activity) {
    private val keyStoreManager = AndroidKeyStoreManager(activity.applicationContext)

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        extractSharedUrl(intent)?.let { sharedUrl ->
            val payload = JSObject()
            payload.put("url", sharedUrl)
            trigger("intclip-shared-url", payload)
        }
    }

    @Command
    fun getInitialSharedUrl(invoke: Invoke) {
        val ret = JSObject()
        ret.put("url", extractSharedUrl(activity.intent))
        invoke.resolve(ret)
    }

    @Command
    fun updateForegroundProgress(invoke: Invoke) {
        val activeJobs = invoke.getArgs().getInt("activeJobs", 0)
        val queuedJobs = invoke.getArgs().getInt("queuedJobs", 0)
        val percent = invoke.getArgs().getInt("aggregatePercent", 0)
        val title = invoke.getArgs().getString("activeTitle") ?: "Downloading media"

        val svcIntent = Intent(activity, DownloadForegroundService::class.java).apply {
            action = if (activeJobs > 0 || queuedJobs > 0) {
                DownloadForegroundService.ACTION_UPDATE
            } else {
                DownloadForegroundService.ACTION_STOP
            }
            putExtra(DownloadForegroundService.EXTRA_ACTIVE_JOBS, activeJobs)
            putExtra(DownloadForegroundService.EXTRA_QUEUED_JOBS, queuedJobs)
            putExtra(DownloadForegroundService.EXTRA_PERCENT, percent)
            putExtra(DownloadForegroundService.EXTRA_TITLE, title)
        }
        if (activeJobs > 0 || queuedJobs > 0) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                activity.startForegroundService(svcIntent)
            } else {
                activity.startService(svcIntent)
            }
        } else {
            activity.stopService(svcIntent)
        }
        invoke.resolve()
    }

    @Command
    fun saveProxyCredentials(invoke: Invoke) {
        val user = invoke.getArgs().getString("username") ?: ""
        val pass = invoke.getArgs().getString("password") ?: ""
        if (user.isBlank() || pass.isEmpty()) {
            invoke.reject("Both username and password are required.")
            return
        }
        keyStoreManager.saveCredentials(user, pass)
        invoke.resolve()
    }

    @Command
    fun readProxyCredentials(invoke: Invoke) {
        val pair = keyStoreManager.readCredentials()
        val ret = JSObject()
        if (pair != null) {
            ret.put("hasCredentials", true)
            ret.put("username", pair.first)
            ret.put("password", pair.second)
        } else {
            ret.put("hasCredentials", false)
        }
        invoke.resolve(ret)
    }

    @Command
    fun clearProxyCredentials(invoke: Invoke) {
        keyStoreManager.clearCredentials()
        invoke.resolve()
    }

    @Command
    fun exportToMediaStore(invoke: Invoke) {
        val srcPath = invoke.getArgs().getString("sourcePath") ?: ""
        val fileName = invoke.getArgs().getString("fileName") ?: "media.mp4"
        val collection = invoke.getArgs().getString("collection") ?: "video"
        val srcFile = File(srcPath)
        if (!srcFile.isFile) {
            invoke.reject("Source file does not exist.")
            return
        }
        val uri = writeMediaStoreEntry(srcFile, fileName, collection)
        val ret = JSObject()
        ret.put("contentUri", uri?.toString())
        invoke.resolve(ret)
    }

    private fun extractSharedUrl(intent: Intent?): String? {
        if (intent?.action != Intent.ACTION_SEND || intent.type != "text/plain") return null
        val text = intent.getStringExtra(Intent.EXTRA_TEXT)?.trim() ?: return null
        return if (text.startsWith("http://", true) || text.startsWith("https://", true)) text else null
    }

    private fun writeMediaStoreEntry(src: File, fileName: String, collection: String): Uri? {
        val resolver = activity.contentResolver
        val (tableUri, relDir, mime) = when (collection.lowercase()) {
            "audio" -> Triple(
                MediaStore.Audio.Media.EXTERNAL_CONTENT_URI,
                "${Environment.DIRECTORY_MUSIC}/IntClip",
                if (fileName.endsWith(".mp3", true)) "audio/mpeg" else "audio/mp4"
            )
            "download" -> Triple(
                MediaStore.Downloads.EXTERNAL_CONTENT_URI,
                "${Environment.DIRECTORY_DOWNLOADS}/IntClip",
                "application/octet-stream"
            )
            else -> Triple(
                MediaStore.Video.Media.EXTERNAL_CONTENT_URI,
                "${Environment.DIRECTORY_MOVIES}/IntClip",
                "video/mp4"
            )
        }
        val values = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, fileName)
            put(MediaStore.MediaColumns.MIME_TYPE, mime)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                put(MediaStore.MediaColumns.RELATIVE_PATH, relDir)
                put(MediaStore.MediaColumns.IS_PENDING, 1)
            }
        }
        val uri = resolver.insert(tableUri, values) ?: return null
        resolver.openOutputStream(uri)?.use { out ->
            src.inputStream().use { input -> input.copyTo(out) }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            values.clear()
            values.put(MediaStore.MediaColumns.IS_PENDING, 0)
            resolver.update(uri, values, null, null)
        }
        return uri
    }
}
