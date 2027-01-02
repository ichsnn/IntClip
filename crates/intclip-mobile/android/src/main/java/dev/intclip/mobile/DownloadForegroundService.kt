package dev.intclip.mobile

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Intent
import android.os.Build
import android.os.IBinder

/**
 * Android Foreground Service (`foregroundServiceType="dataSync"`) keeping active
 * `intclip-engine` downloads alive in background with determinate progress.
 */
class DownloadForegroundService : Service() {
    companion object {
        const val CHANNEL_ID = "intclip_downloads"
        const val NOTIFICATION_ID = 4041
        const val ACTION_UPDATE = "dev.intclip.mobile.ACTION_UPDATE"
        const val ACTION_STOP = "dev.intclip.mobile.ACTION_STOP"
        const val EXTRA_ACTIVE_JOBS = "activeJobs"
        const val EXTRA_QUEUED_JOBS = "queuedJobs"
        const val EXTRA_PERCENT = "percent"
        const val EXTRA_TITLE = "title"
    }

    override fun onCreate() {
        super.onCreate()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(
                CHANNEL_ID,
                "Active Downloads",
                NotificationManager.IMPORTANCE_LOW
            )
            getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
            return START_NOT_STICKY
        }
        val active = intent?.getIntExtra(EXTRA_ACTIVE_JOBS, 0) ?: 0
        val queued = intent?.getIntExtra(EXTRA_QUEUED_JOBS, 0) ?: 0
        val percent = (intent?.getIntExtra(EXTRA_PERCENT, 0) ?: 0).coerceIn(0, 100)
        val title = intent?.getStringExtra(EXTRA_TITLE) ?: "IntClip Download"

        val notif = buildNotification(title, active, queued, percent)
        startForeground(NOTIFICATION_ID, notif)
        return START_STICKY
    }

    private fun buildNotification(title: String, active: Int, queued: Int, percent: Int): Notification {
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(this, CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }
        val subtitle = if (queued > 0) {
            "$percent% · $active active, $queued queued"
        } else {
            "$percent% · $active active"
        }
        return builder
            .setContentTitle(title)
            .setContentText(subtitle)
            .setSmallIcon(android.R.drawable.stat_sys_download)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setProgress(100, percent, percent == 0)
            .build()
    }

    override fun onBind(intent: Intent?): IBinder? = null
}
