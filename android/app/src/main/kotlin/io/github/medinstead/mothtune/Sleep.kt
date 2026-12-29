package io.github.medinstead.mothtune

import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import androidx.compose.foundation.layout.*
import androidx.compose.material3.Slider
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay

/**
 * Stops the music after a time or after some tracks. Checked with every state
 * the engine reports (twice a second while playing), so it needs no alarm and
 * works with the screen off.
 */
object Sleep {
    private val main = Handler(Looper.getMainLooper())

    /** On the clock of [SystemClock.elapsedRealtime]; 0: no time set. */
    var endsAt by mutableLongStateOf(0L)
        private set
    /** Tracks still to be played, the current one included; 0: not counting. */
    var tracks by mutableIntStateOf(0)
        private set
    private var entry = 0L
    private var faded = false
    private var stop: Runnable? = null

    val on get() = endsAt > 0 || tracks > 0

    fun inMinutes(m: Int) { cancel(); endsAt = SystemClock.elapsedRealtime() + m * 60_000L }
    fun more(m: Int) { if (endsAt > 0) { endsAt += m * 60_000L; loud() } }
    fun afterTracks(n: Int) { cancel(); entry = Model.player.entry; tracks = n }

    fun cancel() {
        endsAt = 0
        tracks = 0
        stop?.let(main::removeCallbacks)
        stop = null
        loud()
    }

    private fun loud() {
        if (faded) Engine.call("player.fade", params("level" to 1.0))
        faded = false
    }

    fun left(): Long = (endsAt - SystemClock.elapsedRealtime()).coerceAtLeast(0) / 1000

    /** Called by the service, which also does the pausing. */
    fun check(playing: Boolean, entryNow: Long, position: Double, duration: Double, pause: () -> Unit) {
        // whatever was planned refers to a state that is over
        stop?.let(main::removeCallbacks)
        stop = null
        if (!on) return
        if (endsAt > 0) {
            val left = (endsAt - SystemClock.elapsedRealtime()) / 1000.0
            if (left <= 0) end(pause)
            else if (playing && left < Prefs.fade) {
                faded = true
                Engine.call("player.fade", params("level" to left / Prefs.fade))
            }
            return
        }
        if (entryNow != entry) {
            if (entry != 0L) tracks--
            entry = entryNow
            if (tracks <= 0) return end(pause)
        }
        val left = duration - position
        // just before the end: the next track must not be heard
        if (playing && tracks == 1 && duration > 0 && left < 1.5) stop = Runnable { end(pause) }.also { main.postDelayed(it, (left * 1000 - 250).toLong().coerceAtLeast(0)) }
    }

    private fun end(pause: () -> Unit) {
        endsAt = 0
        tracks = 0
        pause()
        // the sound comes back once nothing is playing any more
        if (faded) main.postDelayed(::loud, 700)
    }
}

@Composable
fun sleepLeft(): String {
    if (!Sleep.on) return ""
    if (Sleep.tracks > 0) return if (Sleep.tracks == 1) "after this track" else "after ${Sleep.tracks} tracks"
    val s by produceState(Sleep.left(), Sleep.endsAt) { while (true) { value = Sleep.left(); delay(500) } }
    return clock(s.toDouble())
}

@Composable
fun SleepSheet(close: () -> Unit) = Sheet("Sleep timer", close, if (Sleep.on) "Stops ${if (Sleep.tracks > 0) "" else "in "}${sleepLeft()}" else "Stops the music by itself") {
    if (Sleep.on) Pills(Modifier.padding(top = 10.dp)) {
        if (Sleep.endsAt > 0) { Pill("+5 min") { Sleep.more(5) }; Pill("+15 min") { Sleep.more(15) } }
        Pill("Turn off", R.drawable.ic_close, true) { Sleep.cancel() }
    }
    var m by remember { mutableFloatStateOf(Prefs.sleepMinutes.toFloat()) }
    Row(Modifier.padding(horizontal = 24.dp, vertical = 10.dp), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
        Slider(m, { m = it }, Modifier.weight(1f), valueRange = 5f..180f, steps = 34)
        Line("${Math.round(m)} min", Modifier.padding(start = 14.dp).width(64.dp), bold = true)
    }
    val dismiss = LocalDismiss.current
    fun start(minutes: Int) { Prefs.sleepMinutes = minutes; Sleep.inMinutes(minutes); Model.message = "Music stops in $minutes minutes"; dismiss() }
    Row(Modifier.padding(horizontal = 24.dp)) { Pill("Start", R.drawable.ic_sleep, true, Modifier.fillMaxWidth()) { start(Math.round(m)) } }
    Pills(Modifier.padding(vertical = 8.dp)) { for (x in listOf(10, 15, 30, 45, 60, 90)) Pill("$x min") { start(x) } }
    Divider()
    for (n in listOf(1, 2, 3, 5, 10)) Choice(if (n == 1) "After this track" else "After $n tracks", R.drawable.ic_note, on = Sleep.tracks == n) { Sleep.afterTracks(n) }
    Divider()
    val f = Prefs.fade
    Line(if (f == 0) "No fading out" else "Fades out over the last $f seconds", Modifier.padding(horizontal = 24.dp), Fg2, 13)
    Slider(f.toFloat(), { Prefs.fade = Math.round(it) }, Modifier.padding(horizontal = 24.dp), valueRange = 0f..60f, steps = 11)
}
