package io.github.medinstead.mothtune

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.drawable.Icon
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log
import android.view.KeyEvent
import org.json.JSONArray
import org.json.JSONObject

/**
 * Keeps music playing without the screen: foreground service, lock screen and
 * headset controls, audio focus. Everything that starts playback goes through
 * here, so another app's sound is always asked first.
 */
class PlaybackService : Service() {
    private val main = Handler(Looper.getMainLooper())
    private lateinit var session: MediaSession
    private lateinit var audio: AudioManager
    private lateinit var focus: AudioFocusRequest
    private lateinit var wake: PowerManager.WakeLock
    private val listener: (String, JSONObject) -> Unit = { name, data -> if (name == "player.state") show(data) }
    private val rest = Runnable {
        Model.syncSoon()
        stopForeground(STOP_FOREGROUND_DETACH)
        foreground = false
    }
    private var clicks = 0
    private val clicked = Runnable {
        when (clicks) {
            1 -> if (playing) pause() else play()
            2 -> step("player.next")
            else -> step("player.prev")
        }
        clicks = 0
    }

    private var foreground = false
    private var hasFocus = false
    private var resumeOnFocus = false
    private var playing = false
    private var trackId = 0L
    private var title = "Mothtune"
    private var second = ""
    private var artist = ""
    private var shuffle = false
    private var repeat = "off"
    private var art: Bitmap? = null

    /** Headphones unplugged or Bluetooth gone: never go on through the speaker. */
    private val noisy = object : BroadcastReceiver() {
        override fun onReceive(c: Context, i: Intent) = pause()
    }

    override fun onCreate() {
        super.onCreate()
        audio = getSystemService(AudioManager::class.java)
        focus = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
            .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
            .setOnAudioFocusChangeListener(::onFocus, main)
            .build()
        wake = getSystemService(PowerManager::class.java).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "mothtune:playback").apply { setReferenceCounted(false) }
        getSystemService(NotificationManager::class.java).createNotificationChannel(
            NotificationChannel(CHANNEL, "Playback", NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) },
        )
        session = MediaSession(this, "Mothtune").apply {
            setCallback(object : MediaSession.Callback() {
                /** Wired headset button: once play/pause, twice next, three times previous. */
                override fun onMediaButtonEvent(i: Intent): Boolean {
                    val e = i.keyEvent()
                    if (e?.keyCode != KeyEvent.KEYCODE_HEADSETHOOK) return super.onMediaButtonEvent(i)
                    if (e.action == KeyEvent.ACTION_DOWN && e.repeatCount == 0) {
                        clicks++
                        main.removeCallbacks(clicked)
                        main.postDelayed(clicked, CLICK_WAIT)
                    }
                    return true
                }

                override fun onPlay() = play()
                override fun onPause() = pause()
                override fun onStop() = pause()
                override fun onSkipToNext() = step("player.next")
                override fun onSkipToPrevious() = step("player.prev")
                override fun onSeekTo(pos: Long) = Engine.call("player.seek", JSONObject().put("position", pos / 1000.0))
            }, main)
            setSessionActivity(openApp())
            if (Build.VERSION.SDK_INT >= 31) setMediaButtonBroadcastReceiver(ComponentName(this@PlaybackService, MediaButtons::class.java))
            isActive = true
        }
        registerReceiver(noisy, IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY))
        Engine.listen(listener)
        Engine.call("player.state") { r, _ -> (r as? JSONObject)?.let(::show) }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // a service started for the foreground has to show up there, whatever comes next
        enterForeground()
        when (intent?.action) {
            PLAY -> play()
            PAUSE -> pause()
            TOGGLE -> if (playing) pause() else play()
            NEXT -> step("player.next")
            PREV -> step("player.prev")
            SHUFFLE -> Engine.call("queue.setMode", JSONObject().put("shuffle", !shuffle))
            REPEAT -> Engine.call("queue.setMode", JSONObject().put("repeat", when (repeat) { "off" -> "queue"; "queue" -> "track"; else -> "off" }))
            CALL -> if (takeFocus()) Engine.call(intent.getStringExtra(METHOD)!!, JSONObject(intent.getStringExtra(PARAMS)!!))
        }
        if (!playing) restSoon()
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        Engine.unlisten(listener)
        Sleep.cancel()
        PlayerWidget.show(this, false, shuffle, repeat)
        Engine.call("player.pause")
        Engine.save()
        unregisterReceiver(noisy)
        main.removeCallbacks(rest)
        audio.abandonAudioFocusRequest(focus)
        session.release()
        wake.release()
        super.onDestroy()
    }

    /** App swiped away: go on while playing, else leave. */
    override fun onTaskRemoved(rootIntent: Intent?) {
        if (!playing) stopSelf()
    }

    // ------------------------------------------------------------------ commands

    private fun takeFocus(): Boolean {
        resumeOnFocus = false
        if (!hasFocus) hasFocus = audio.requestAudioFocus(focus) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
        return hasFocus
    }

    private fun play() {
        if (!takeFocus()) return
        Engine.call("player.state") { s, _ ->
            if ((s as? JSONObject)?.optLong("file_id", 0) != 0L) return@call Engine.call("player.play")
            // the queue has come to its end: from the top
            Engine.call("queue.get") { q, _ ->
                val first = (q as? JSONObject)?.optJSONArray("entries")?.optJSONObject(0) ?: return@call
                Engine.call("player.playEntry", JSONObject().put("origin", "queue").put("id", first.getLong("id")))
            }
        }
    }

    private fun step(method: String) {
        if (takeFocus()) Engine.call(method)
    }

    private fun pause() {
        resumeOnFocus = false
        Engine.call("player.pause")
    }

    /** Short notification sounds are ducked by the system itself. */
    private fun onFocus(change: Int) {
        when (change) {
            AudioManager.AUDIOFOCUS_GAIN -> {
                hasFocus = true
                if (resumeOnFocus) play()
            }
            AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> {
                val was = playing || resumeOnFocus
                hasFocus = false
                pause()
                resumeOnFocus = was
            }
            AudioManager.AUDIOFOCUS_LOSS -> {
                hasFocus = false
                pause()
            }
        }
    }

    // ------------------------------------------------------------------ display

    private fun show(s: JSONObject) {
        val was = playing
        playing = s.optBoolean("playing")
        val id = s.optLong("file_id", 0)
        val modes = shuffle to repeat
        shuffle = s.optBoolean("shuffle")
        repeat = s.optString("repeat", "off")
        Sleep.check(playing, s.optLong("entry_id", 0), s.optDouble("position", 0.0), s.optDouble("duration", 0.0), ::pause)
        session.setPlaybackState(
            PlaybackState.Builder()
                .setActions(
                    PlaybackState.ACTION_PLAY or PlaybackState.ACTION_PAUSE or PlaybackState.ACTION_PLAY_PAUSE or PlaybackState.ACTION_STOP or
                        PlaybackState.ACTION_SKIP_TO_NEXT or PlaybackState.ACTION_SKIP_TO_PREVIOUS or PlaybackState.ACTION_SEEK_TO,
                )
                .setState(
                    if (playing) PlaybackState.STATE_PLAYING else if (id != 0L) PlaybackState.STATE_PAUSED else PlaybackState.STATE_STOPPED,
                    (s.optDouble("position", 0.0) * 1000).toLong(), if (playing) 1f else 0f, SystemClock.elapsedRealtime(),
                )
                .build(),
        )
        if (playing) wake.acquire(WAKE_LIMIT) else if (wake.isHeld) wake.release()
        if (id != trackId) {
            trackId = id
            load(id, (s.optDouble("duration", 0.0) * 1000).toLong())
        }
        if (playing != was) {
            if (playing) enterForeground() else restSoon()
            notifyNow()
        }
        if (playing != was || modes != shuffle to repeat) PlayerWidget.show(this, playing, shuffle, repeat)
    }

    private fun load(id: Long, duration: Long) {
        if (id == 0L) return
        val publish = {
            session.setMetadata(
                MediaMetadata.Builder()
                    .putString(MediaMetadata.METADATA_KEY_TITLE, title)
                    .putString(MediaMetadata.METADATA_KEY_ARTIST, artist)
                    .putLong(MediaMetadata.METADATA_KEY_DURATION, duration)
                    .apply { art?.let { putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART, it) } }
                    .build(),
            )
            notifyNow()
        }
        Engine.call("tracks.get", JSONObject().put("ids", JSONArray().put(id))) { r, _ ->
            val t = (r as? JSONArray)?.optJSONObject(0)
            if (id != trackId || t == null) return@call
            val track = Track.of(t)
            title = track.title
            artist = names(track.artist)
            second = Place.WIDGET_SUB.of(track)
            art = null
            publish()
            PlayerWidget.show(this, title, second, id)
            Engine.call("art.get", JSONObject().put("file_id", id).put("kind", "full")) { a, _ ->
                val path = (a as? JSONObject)?.optString("path")
                if (id == trackId && path != null) {
                    art = picture(path)
                    publish()
                }
            }
        }
    }

    /** At most about 600 px: enough for the lock screen, small enough to hand around. */
    private fun picture(path: String): Bitmap? {
        val o = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(path, o)
        o.inSampleSize = 1
        while (maxOf(o.outWidth, o.outHeight) / o.inSampleSize > 640) o.inSampleSize *= 2
        o.inJustDecodeBounds = false
        return BitmapFactory.decodeFile(path, o)
    }

    private fun enterForeground() {
        main.removeCallbacks(rest)
        if (foreground) return
        try {
            startForeground(NOTE, notification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK)
            foreground = true
        } catch (e: IllegalStateException) {
            // the system only allows this right after something the user did
            Log.w("Mothtune", "not allowed into the foreground", e)
        }
    }

    /** Stays a while after pausing, so that playing on from the headset works. */
    private fun restSoon() {
        main.removeCallbacks(rest)
        main.postDelayed(rest, REST_AFTER)
    }

    private fun notifyNow() = getSystemService(NotificationManager::class.java).notify(NOTE, notification())

    private fun notification(): Notification {
        fun action(icon: Int, label: String, action: String) = Notification.Action.Builder(
            Icon.createWithResource(this, icon), label,
            pending(this, action),
        ).build()
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_note)
            .setContentTitle(title)
            .setContentText(second)
            .setLargeIcon(art)
            .setContentIntent(openApp())
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setOngoing(playing)
            .addAction(action(R.drawable.ic_prev, "Previous", PREV))
            .addAction(if (playing) action(R.drawable.ic_pause, "Pause", PAUSE) else action(R.drawable.ic_play, "Play", PLAY))
            .addAction(action(R.drawable.ic_next, "Next", NEXT))
            .setStyle(Notification.MediaStyle().setMediaSession(session.sessionToken).setShowActionsInCompactView(0, 1, 2))
            .build()
    }

    private fun openApp() = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)

    companion object {
        const val PLAY = "play"
        const val PAUSE = "pause"
        const val TOGGLE = "toggle"
        const val NEXT = "next"
        const val PREV = "prev"
        const val SHUFFLE = "shuffle"
        const val REPEAT = "repeat"
        private const val CALL = "call"
        private const val METHOD = "method"
        private const val PARAMS = "params"
        private const val CHANNEL = "playback"
        private const val NOTE = 1
        private const val CLICK_WAIT = 400L
        private const val REST_AFTER = 5 * 60_000L

        /** Renewed with every state the engine reports, twice a second while playing. */
        private const val WAKE_LIMIT = 10 * 60_000L

        private fun intent(c: Context, action: String) = Intent(c, PlaybackService::class.java).setAction(action)

        fun pending(c: Context, action: String): PendingIntent = PendingIntent.getForegroundService(c, 0, intent(c, action), PendingIntent.FLAG_IMMUTABLE)

        fun send(c: Context, action: String) {
            c.startForegroundService(intent(c, action))
        }

        /** An engine call that starts playback. Track lists are ids only: thousands fit into an intent. */
        fun call(c: Context, method: String, params: JSONObject) {
            if (Prefs.openPlayer) Nav.go(Panel.PLAYING)
            c.startForegroundService(intent(c, CALL).putExtra(METHOD, method).putExtra(PARAMS, params.toString()))
        }
    }
}

/** Headset buttons while the service is not running. */
class MediaButtons : BroadcastReceiver() {
    override fun onReceive(c: Context, i: Intent) {
        val e = i.keyEvent() ?: return
        if (i.action != Intent.ACTION_MEDIA_BUTTON || e.action != KeyEvent.ACTION_DOWN || e.repeatCount > 0) return
        when (e.keyCode) {
            KeyEvent.KEYCODE_MEDIA_PLAY -> PlaybackService.send(c, PlaybackService.PLAY)
            KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE, KeyEvent.KEYCODE_HEADSETHOOK -> PlaybackService.send(c, PlaybackService.TOGGLE)
            KeyEvent.KEYCODE_MEDIA_NEXT -> PlaybackService.send(c, PlaybackService.NEXT)
            KeyEvent.KEYCODE_MEDIA_PREVIOUS -> PlaybackService.send(c, PlaybackService.PREV)
        }
    }
}

/** A text field, "" when absent or null (org.json would say "null"). */
fun JSONObject.text(key: String): String = if (isNull(key)) "" else optString(key)

fun JSONObject.name(): String = text("title").ifEmpty { text("filename") }

@Suppress("DEPRECATION") // the replacement starts with Android 13
private fun Intent.keyEvent(): KeyEvent? = getParcelableExtra(Intent.EXTRA_KEY_EVENT)
