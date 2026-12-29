package io.github.medinstead.mothtune

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder
import org.json.JSONObject

/**
 * Google's answer arrives at a local address the engine listens on. Without a
 * service the system would freeze the app while the browser is in front.
 */
class SignInService : Service() {
    private val listener: (String, JSONObject) -> Unit = { name, _ -> if (name == "sync.changed") check() }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        getSystemService(NotificationManager::class.java).createNotificationChannel(NotificationChannel("sync", "Cloud sync", NotificationManager.IMPORTANCE_LOW))
        val n = Notification.Builder(this, "sync").setSmallIcon(R.drawable.ic_note).setContentTitle("Connecting to Google Drive").setContentText("Finish the sign-in in the browser").build()
        startForeground(2, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        Engine.listen(listener)
        check()
        return START_NOT_STICKY
    }

    private fun check() = Engine.call("sync.status") { r, _ ->
        val s = r as? JSONObject
        if (s == null || !s.optBoolean("signing_in") && !s.optBoolean("running")) stopSelf()
    }

    override fun onTimeout(startId: Int, fgsType: Int) = stopSelf()

    override fun onDestroy() {
        Engine.unlisten(listener)
        super.onDestroy()
    }
}
