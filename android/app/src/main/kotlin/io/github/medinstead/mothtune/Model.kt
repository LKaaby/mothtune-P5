package io.github.medinstead.mothtune

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.LruCache
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

class Track(
    val id: Long, val folder: String, val file: String, title: String, val artist: String,
    val duration: Double, val rating: Int, val plays: Int, val added: Long, val available: Boolean,
    album: String = "", val albumArtist: String = "", val genre: String = "", val year: Int = 0, val number: Int = 0, val disc: Int = 0,
    val format: String = "", val bitrate: Int = 0, val sampleRate: Int = 0, val lastPlayed: Long = 0, val lyrics: Boolean = false,
    val composer: String = "", val label: String = "", val comment: String = "", val size: Long = 0,
) {
    val title = title.ifEmpty { file.substringBeforeLast('.') }

    /** Mothtune can keep a track's permanent id in the album tag: nothing to show to anybody. */
    val album = if (uuid.matches(album.trim())) "" else album
    val path get() = "${folder.trimEnd('/')}/$file"

    companion object {
        private val uuid = Regex("\\{?[0-9a-fA-F]{8}-?([0-9a-fA-F]{4}-?){3}[0-9a-fA-F]{12}\\}?")

        /** From the engine's "tracks.brief". */
        fun of(t: JSONArray) = Track(
            t.getLong(0), t.getString(1), t.getString(2), t.getString(3), t.getString(4), t.getDouble(5), t.getInt(6), t.getInt(7), t.getLong(8), t.getBoolean(9),
            t.getString(10), t.getString(11), t.getString(12), t.getInt(13), t.getInt(14), t.getInt(15), t.getString(16), t.getInt(17), t.getInt(18), t.getLong(19), t.getBoolean(20),
            t.getString(21), t.getString(22), t.getString(23), t.getLong(24),
        )

        /** From the engine's "tracks.get". */
        fun of(t: JSONObject) = Track(
            t.getLong("id"), t.text("folder"), t.text("filename"), t.text("title"), t.text("artist"), t.optDouble("duration", 0.0), t.optInt("rating"), t.optInt("playcount"), t.optLong("added"), t.optInt("status") == 0,
            t.text("album"), t.text("albumartist"), t.text("genre"), t.optInt("year"), t.optInt("tracknumber"), t.optInt("discnumber"), t.text("format"), t.optInt("bitrate"), t.optInt("samplerate"),
            t.optLong("last_played"), t.optBoolean("has_lyrics"), t.text("composer"), t.text("label"), t.text("comment"), t.optLong("size"),
        )
    }
}

class Dir(val path: String, val name: String) {
    val dirs = mutableListOf<Dir>()
    val tracks = mutableListOf<Track>()
    val all: List<Track> by lazy { tracks + dirs.flatMap { it.all } }
}

class Playlist(val id: Long, val name: String, val smart: Boolean, val count: Int, val missing: Int, val duration: Double, val created: Long, val updated: Long, val description: String)
class Root(val id: Long, val path: String, val online: Boolean)
class Entry(val id: Long, val track: Track, val played: Boolean)

data class Player(
    val track: Long = 0, val entry: Long = 0, val playing: Boolean = false, val duration: Double = 0.0,
    val shuffle: Boolean = false, val repeat: String = "off", val source: String = "",
)

fun params(vararg p: Pair<String, Any?>) = JSONObject().apply { p.forEach { (k, v) -> put(k, v) } }
fun List<Long>.json() = JSONArray(this)
fun JSONArray.objects() = List(length()) { getJSONObject(it) }

suspend fun ask(method: String, vararg p: Pair<String, Any?>): Any? = withContext(Dispatchers.IO) { Engine.blocking(method, params(*p)) }

/** What the screens show. Lives as long as the app; everything here is used on the main thread. */
object Model {
    private val main = Handler(Looper.getMainLooper())

    var loaded by mutableStateOf(false)
    var tracks by mutableStateOf(mapOf<Long, Track>())
    var roots by mutableStateOf(listOf<Root>())
    var tree by mutableStateOf(listOf<Dir>())
    var playlists by mutableStateOf(listOf<Playlist>())
    var queue by mutableStateOf(listOf<Entry>())
    var player by mutableStateOf(Player())
    var position by mutableDoubleStateOf(0.0)
    private var positionAt = 0L

    /** The engine reports twice a second; in between the time goes on by itself. */
    val positionNow: Double get() = if (player.playing) (position + (SystemClock.elapsedRealtime() - positionAt) / 1000.0).coerceAtMost(player.duration.coerceAtLeast(position)) else position
    var scan by mutableStateOf<String?>(null)
    var sync by mutableStateOf<JSONObject?>(null)
    var config by mutableStateOf<JSONObject?>(null)

    /** Goes up with every change of a playlist's contents or of play counts. */
    var revision by mutableStateOf(0)
    var message by mutableStateOf<String?>(null)

    /** Only a visible interface is kept up to date. */
    var visible = false
        set(v) {
            field = v
            if (v) refresh()
        }
    private var lastScan = SystemClock.elapsedRealtime()
    private val loadLibrary = Runnable(::library)
    private val loadQueue = Runnable(::queue)

    fun start(c: Context) {
        Art.start(c)
        Engine.listen { name, d ->
            when (name) {
                "player.state" -> player(d)
                "scan.progress" -> {
                    val done = d.optString("phase") == "done"
                    scan = if (done) null else if (d.optInt("total") > 0) "Reading ${d.optInt("done")} of ${d.optInt("total")}" else "Looking for music…"
                    if (done) soon(loadLibrary)
                }
                "library.changed" -> { Art.forget(); soon(loadLibrary) }
                "tracks.changed", "stats.play" -> soon(loadLibrary)
                "playlists.changed" -> if (visible) playlists()
                "queue.changed" -> soon(loadQueue)
                "sync.changed" -> syncStatus()
                "config.changed" -> config = d
                "player.error", "library.warning", "fatal" -> message = d.text("message").ifEmpty { d.toString() }
            }
        }
        syncStatus()
    }

    /** Scans report changes in bursts. */
    private fun soon(r: Runnable) {
        if (!visible) return
        main.removeCallbacks(r)
        main.postDelayed(r, 150)
    }

    private fun refresh() {
        library()
        playlists()
        syncStatus()
        Engine.call("player.state") { r, _ -> (r as? JSONObject)?.let(::player) }
        Engine.call("config.get") { r, _ -> config = r as? JSONObject }
        // files copied by a script are not always announced by the system
        if (SystemClock.elapsedRealtime() - lastScan > 10 * 60_000) rescan()
    }

    fun rescan() {
        lastScan = SystemClock.elapsedRealtime()
        Engine.call("library.rescan")
    }

    private fun player(s: JSONObject) {
        val p = Player(s.optLong("file_id"), s.optLong("entry_id"), s.optBoolean("playing"), s.optDouble("duration", 0.0), s.optBoolean("shuffle"), s.optString("repeat", "off"), s.text("source_label"))
        val moved = p.entry != player.entry || p.track != player.track
        player = p
        jumped(s.optDouble("position", 0.0))
        if (moved) soon(loadQueue)
    }

    fun jumped(to: Double) {
        positionAt = SystemClock.elapsedRealtime()
        position = to
    }

    fun seek(to: Double) {
        jumped(to)
        act("player.seek", "position" to to)
    }

    private fun library() {
        Engine.call("library.folders") { f, _ ->
            val r = (f as? JSONObject)?.getJSONArray("roots")?.objects()?.map { Root(it.getLong("id"), it.getString("path"), it.getBoolean("online")) } ?: return@call
            Engine.call("tracks.brief") { b, _ ->
                val a = b as? JSONArray ?: return@call
                Thread {
                    val list = List(a.length()) { Track.of(a.getJSONArray(it)) }
                    val newTree = tree(r, list)
                    main.post {
                        roots = r
                        tracks = list.associateBy { it.id }
                        tree = newTree
                        loaded = true
                        revision++
                        queue()
                    }
                }.start()
            }
        }
    }

    private fun tree(roots: List<Root>, tracks: List<Track>): List<Dir> {
        val top = roots.map { Dir(it.path, it.path.substringAfterLast('/')) }
        val known = top.associateByTo(HashMap()) { it.path }
        fun dir(path: String): Dir? = known[path] ?: path.substringBeforeLast('/', "").ifEmpty { null }?.let(::dir)?.let { up ->
            Dir(path, path.substringAfterLast('/')).also { up.dirs += it; known[path] = it }
        }
        for (t in tracks) dir(t.folder.trimEnd('/'))?.tracks?.add(t)
        known.values.forEach { d -> d.dirs.sortBy { it.name.lowercase() } }
        return top
    }

    private fun playlists() = Engine.call("playlists.list") { r, _ ->
        playlists = (r as? JSONArray)?.objects()?.map { Playlist(it.getLong("id"), it.getString("name"), it.getString("kind") == "smart", it.optInt("count"), it.optInt("unresolved"), it.optDouble("duration", 0.0), it.optLong("created_at"), it.optLong("updated_at"), it.text("description")) } ?: return@call
        revision++
    }

    private fun queue() = Engine.call("queue.get") { r, _ ->
        queue = (r as? JSONObject)?.getJSONArray("entries")?.objects()?.mapNotNull { e ->
            tracks[e.getLong("file_id")]?.let { Entry(e.getLong("id"), it, e.getBoolean("played")) }
        } ?: return@call
    }

    private fun syncStatus() = Engine.call("sync.status") { r, _ -> sync = r as? JSONObject }

    /** Leaving the app or having paused for a while: take the new plays along. */
    fun syncSoon() {
        val s = sync ?: return
        val last = s.optJSONObject("last")?.optLong("at") ?: 0
        if (s.optBoolean("configured") && s.optBoolean("signed_in") && s.optBoolean("auto") && !s.optBoolean("running") && System.currentTimeMillis() - last > 60_000) Engine.call("sync.now")
    }

    /** Runs a sync now and reports the outcome; also used by the Stats header button. */
    fun syncNow() {
        val s = sync ?: return
        if (s.optBoolean("running") || !s.optBoolean("configured") || !s.optBoolean("signed_in")) return
        Engine.call("sync.now") { r, error ->
            if (error != null) {
                message = "Cloud sync failed: $error"
            } else {
                val j = r as? JSONObject
                val devices = j?.optJSONArray("devices")?.let { a -> List(a.length()) { a.getString(it) } }.orEmpty()
                val warnings = j?.optJSONArray("warnings")?.let { a -> List(a.length()) { a.getString(it) } }.orEmpty()
                message = when {
                    warnings.isNotEmpty() -> "Cloud sync finished with ${warnings.size} warning${if (warnings.size == 1) "" else "s"}: ${warnings[0]}${if (warnings.size > 1) "…" else ""}"
                    devices.isNotEmpty() -> "Cloud sync done — with ${devices.joinToString()}"
                    else -> "Cloud sync done — no other devices yet"
                }
            }
        }
    }

    // ------------------------------------------------------------------ actions

    /** Fills the queue and starts. Without [index] from the start; [shuffle] null keeps the current mode. */
    fun play(c: Context, label: String, list: List<Track>, index: Int? = null, shuffle: Boolean? = null) {
        val ok = list.filter { it.available }
        if (ok.isEmpty()) {
            message = "None of these files are here right now."
            return
        }
        val p = params("label" to label, "file_ids" to ok.map { it.id }.json())
        if (index != null) p.put("index", list.take(index).count { it.available }.coerceAtMost(ok.size - 1))
        if (shuffle != null) p.put("shuffle", shuffle)
        PlaybackService.call(c, "queue.replace", p)
    }

    /** A tap on a track in a list, as chosen in the settings. */
    fun tapped(c: Context, label: String, list: List<Track>, index: Int) = when (Prefs.tap) {
        TapDoes.REPLACE -> play(c, label, list, index)
        TapDoes.NEXT -> enqueue(listOf(list[index]), true)
        TapDoes.LAST -> enqueue(listOf(list[index]), false)
    }

    fun playEntry(c: Context, id: Long) = PlaybackService.call(c, "player.playEntry", params("origin" to "queue", "id" to id))

    /** The track before this one, also in the middle of a track (the button starts it again first). */
    fun previous(c: Context) {
        val i = queue.indexOfFirst { it.id == player.entry }
        if (i > 0) playEntry(c, queue[i - 1].id) else PlaybackService.send(c, PlaybackService.PREV)
    }

    /** New order for everything behind the current track; what was played stays as it is. */
    fun arrangeRest(how: (List<Entry>) -> List<Entry>) {
        val now = queue.indexOfFirst { it.id == player.entry }
        act("queue.setOrder", "ids" to (queue.take(now + 1) + how(queue.drop(now + 1))).map { it.id }.json())
    }

    fun enqueue(list: List<Track>, next: Boolean) {
        Engine.call("queue.add", params("file_ids" to list.map { it.id }.json(), "next" to next))
        message = count(list.size) + if (next) " will play next" else " added to the queue"
    }

    fun rate(list: List<Track>, rating: Int) = Engine.call("tracks.setRating", params("ids" to list.map { it.id }.json(), "rating" to rating))

    fun mode(vararg p: Pair<String, Any?>) = Engine.call("queue.setMode", params(*p)) { r, _ -> (r as? JSONObject)?.let(::player) }

    /** Calls the engine and shows what went wrong, if anything. */
    fun act(method: String, vararg p: Pair<String, Any?>, done: (Any?) -> Unit = {}) = Engine.call(method, params(*p)) { r, e ->
        if (e != null) message = e else done(r)
    }

    fun set(key: String, value: Any) {
        config = config?.let { JSONObject(it.toString()).put(key, value) }
        Engine.call("config.set", params(key to value))
    }
}

fun count(n: Int) = if (n == 1) "1 track" else "$n tracks"

/** Several artists in one tag are separated by ";". */
fun names(artist: String) = artist.split(';').map(String::trim).filter(String::isNotEmpty).joinToString()

fun clock(seconds: Double): String {
    val s = seconds.toLong()
    return if (s >= 3600) "%d:%02d:%02d".format(s / 3600, s / 60 % 60, s % 60) else "%d:%02d".format(s / 60, s % 60)
}

/** Covers, made and cached by the engine: "thumb", "full" and the blurred "bg". */
object Art {
    class Picture(val bitmap: Bitmap, val accent: Int?)

    private val none = Any()
    private var cache = object : LruCache<String, Any>(24 shl 20) {
        override fun sizeOf(key: String, v: Any) = (v as? Picture)?.bitmap?.byteCount ?: 64
    }
    private val loader = Dispatchers.IO.limitedParallelism(3)

    fun start(c: Context) = c.registerComponentCallbacks(object : android.content.ComponentCallbacks2 {
        override fun onTrimMemory(level: Int) {
            if (level >= android.content.ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN) cache.trimToSize(2 shl 20)
        }
        override fun onConfigurationChanged(n: android.content.res.Configuration) {}

        @Deprecated("called by the system all the same")
        override fun onLowMemory() = cache.evictAll()
    })

    fun forget() = cache.evictAll()

    fun cached(id: Long, kind: String) = cache.get("$id $kind") as? Picture

    suspend fun load(id: Long, kind: String): Picture? {
        val key = "$id $kind"
        cache.get(key)?.let { return it as? Picture }
        return withContext(loader) {
            val r = Engine.blocking("art.get", params("file_id" to id, "kind" to kind)) as? JSONObject
            val o = BitmapFactory.Options().apply { inSampleSize = if (kind == "thumb") 2 else 1 }
            val b = r?.let { BitmapFactory.decodeFile(it.getString("path"), o) }
            val a = r?.optJSONObject("meta")?.optJSONArray("accent")
            val p = b?.let { Picture(it, a?.let { c -> android.graphics.Color.rgb(c.getInt(0), c.getInt(1), c.getInt(2)) }) }
            cache.put(key, p ?: none)
            p
        }
    }
}
