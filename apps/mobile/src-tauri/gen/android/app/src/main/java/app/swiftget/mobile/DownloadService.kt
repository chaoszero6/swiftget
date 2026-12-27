package app.swiftget.mobile

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder

/** Keeps the app alive, with a visible notification, while downloads run. */
class DownloadService : Service() {
  companion object {
    private const val CHANNEL = "downloads"
    private const val ID = 1
    @Volatile private var running = false

    fun update(context: Context, count: Int, text: String) {
      val intent = Intent(context, DownloadService::class.java)
      when {
        count == 0 -> if (running) context.stopService(intent)
        running -> context.getSystemService(NotificationManager::class.java).notify(ID, build(context, text))
        else -> context.startForegroundService(intent.putExtra("text", text))
      }
    }

    private fun build(context: Context, text: String): Notification {
      val channel = NotificationChannel(CHANNEL, "Downloads", NotificationManager.IMPORTANCE_LOW)
      context.getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
      val open = PendingIntent.getActivity(
        context, 0, Intent(context, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE
      )
      return Notification.Builder(context, CHANNEL)
        .setSmallIcon(android.R.drawable.stat_sys_download)
        .setContentTitle("SwiftGet")
        .setContentText(text)
        .setContentIntent(open)
        .setOngoing(true)
        .setOnlyAlertOnce(true)
        .build()
    }
  }

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    startForeground(ID, build(this, intent?.getStringExtra("text") ?: ""), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
    running = true
    return START_NOT_STICKY
  }

  /** Android 15 and later allow about six hours a day; progress is saved, so it resumes later. */
  override fun onTimeout(startId: Int, fgsType: Int) = stopSelf()

  override fun onDestroy() {
    running = false
    super.onDestroy()
  }
}
