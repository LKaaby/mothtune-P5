package io.github.medinstead.mothtune

import android.content.Context
import android.content.SharedPreferences
import androidx.annotation.DrawableRes
import androidx.compose.runtime.mutableStateOf
import kotlin.reflect.KProperty

enum class Panel(val label: String, @DrawableRes val icon: Int) {
    QUEUE("Queue", R.drawable.ic_queue), PLAYING("Playing", R.drawable.ic_disc), FOLDERS("Folders", R.drawable.ic_folder), PLAYLISTS("Playlists", R.drawable.ic_list),
    SEARCH("Search", R.drawable.ic_search), STATS("Stats", R.drawable.ic_chart), SETTINGS("Settings", R.drawable.ic_settings);

    /** The player, search (artist and album pages live there) and the settings always stay reachable. */
    val fixed get() = this == PLAYING || this == SEARCH || this == SETTINGS
}

/** Buttons below the player controls. */
enum class Fn(val label: String, @DrawableRes val icon: Int) {
    INFO("Track info", R.drawable.ic_info), EQUALIZER("Equalizer", R.drawable.ic_equalizer), ADD("Add to playlist", R.drawable.ic_playlist_add), SLEEP("Sleep timer", R.drawable.ic_sleep),
    LYRICS("Lyrics", R.drawable.ic_lyrics), ARTIST("Go to artist", R.drawable.ic_person), QUEUE("Go to queue", R.drawable.ic_queue), SHARE("Share file", R.drawable.ic_share), MENU("Menu", R.drawable.ic_more),
}

enum class CoverStyle(val label: String) { ROUNDED("Rounded"), SQUARE("Square"), CIRCLE("Circle"), RECORD("Spinning record"), CD("Spinning CD") }
enum class CoverTap(val label: String) { LYRICS("Shows the lyrics"), PLAY("Plays and pauses"), INFO("Shows track info"), NOTHING("Does nothing") }
enum class SeekStyle(val label: String) { BAR("Bar"), WAVE("Wave"), THIN("Thin line") }
enum class Backdrop(val label: String) { COVER("Blurred cover"), GLOW("Glow in the accent colour"), DARK("Dark"), BLACK("Black") }
enum class TapDoes(val label: String) { REPLACE("Plays its list"), NEXT("Plays it next"), LAST("Adds it to the queue") }
enum class RowSize(val label: String, val height: Int, val cover: Int) { SMALL("Compact", 48, 34), NORMAL("Normal", 60, 44), LARGE("Large", 74, 58) }
enum class WidgetLook(val label: String) { COVER("Colour of the cover"), DARK("Dark"), CLEAR("See-through") }

/** What Recap opens with. Automatic keeps the month/year choice the app always had. */
enum class RecapMode(val label: String) { AUTO("Automatic"), MONTH("Month"), YEAR("Year") }

/** The pages a Recap can consist of, in their standard order. */
enum class RecapPage(val label: String, val key: String) {
    TIME("Time listened", "time"),
    TRACKS("Top tracks", "tracks"),
    ARTISTS("Top artists", "artists"),
    GENRES("Genres", "genres"),
    HABITS("Listening habits", "habits"),
    NEW("New & streak", "new"),
    SUMMARY("Summary", "all"),
}

/** How the interface looks and behaves on this phone. What concerns the sound is in the engine's configuration. */
object Prefs {
    private lateinit var store: SharedPreferences
    private val all = mutableListOf<Pref<*>>()

    class Pref<T>(private val key: String, private val default: T, private val parse: (String) -> T?, private val text: (T) -> String) {
        private val state = mutableStateOf(default)
        val isDefault get() = state.value == default

        init { all += this }

        fun load() { state.value = store.getString(key, null)?.let(parse) ?: default }
        fun reset() { state.value = default }
        operator fun getValue(o: Any?, p: KProperty<*>): T = state.value
        operator fun setValue(o: Any?, p: KProperty<*>, v: T) {
            state.value = v
            store.edit().putString(key, text(v)).apply()
        }
    }

    private fun flag(key: String, on: Boolean) = Pref(key, on, { it == "true" }, { "$it" })
    private fun number(key: String, n: Int) = Pref(key, n, String::toIntOrNull, { "$it" })
    private inline fun <reified E : Enum<E>> one(key: String, e: E) = Pref(key, e, { s -> enumValues<E>().find { it.name == s } }, { it.name })
    private inline fun <reified E : Enum<E>> several(key: String, l: List<E>) =
        Pref(key, l, { s -> s.split(',').mapNotNull { n -> enumValues<E>().find { it.name == n } } }, { v -> v.joinToString(",") { it.name } })
    private fun order(key: String, o: Order) =
        Pref(key, o, { s -> Sort.entries.find { it.name == s.substringBefore(' ') }?.let { Order(it, s.endsWith("desc")) } }, { "${it.by.name} ${if (it.desc) "desc" else "asc"}" })

    // appearance
    var style by one("style", AppStyle.REDLINE)
    var ratings by flag("ratings", true)
    var motion by flag("motion", true)
    /** 0: from the cover. */
    var accent by number("accent", 0)
    var backdrop by one("backdrop", Backdrop.COVER)
    var dim by number("dim", 65)
    var rows by one("rows", RowSize.NORMAL)
    var rowCovers by flag("rowCovers", true)

    // panels
    private var chosen by several("panels", Panel.entries.toList())
    var panels: List<Panel>
        get() = chosen + Panel.entries.filter { it.fixed && it !in chosen }
        set(v) { chosen = v }
    var startPanel by one("startPanel", Panel.FOLDERS)
    var labels by flag("labels", true)
    var swipePanels by flag("swipePanels", true)
    var mini by flag("mini", true)
    var openPlayer by flag("openPlayer", false)

    // now playing
    var cover by one("cover", CoverStyle.ROUNDED)
    var rpm by number("rpm", 20)
    var needle by flag("needle", true)
    var coverTap by one("coverTap", CoverTap.LYRICS)
    var swipeCover by flag("swipeCover", true)
    var buttons by several("buttons", listOf(Fn.INFO, Fn.EQUALIZER, Fn.ADD, Fn.SLEEP, Fn.MENU))
    var seek by one("seek", SeekStyle.BAR)
    var remaining by flag("remaining", false)
    var playerStars by flag("playerStars", true)
    var source by flag("source", true)
    var upNext by flag("upNext", true)
    var lyricsSize by number("lyricsSize", 20)
    var lyricsCentered by flag("lyricsCentered", false)
    var keepOn by flag("keepOn", false)
    var breathe by flag("breathe", true)

    // behaviour
    var tap by one("tap", TapDoes.REPLACE)
    var fade by number("fade", 20)
    var sleepMinutes by number("sleepMinutes", 30)
    var widget by one("widget", WidgetLook.COVER)

    // recap
    var recapMode by one("recap.mode", RecapMode.AUTO)
    var recapPages by several("recap.pages", RecapPage.entries.toList())

    // order of the lists
    var folderOrder by order("order.folders", Order())
    var playlistOrder by order("order.playlist", Order())
    var playlistsOrder by order("order.playlists", Order())
    var searchOrder by order("order.search", Order())
    var groupOrder by order("order.group", Order(Sort.ALBUM))
    var groupsOrder by order("order.groups", Order(Sort.TITLE))

    private val tags = Place.entries.associateWith { several("tags.${it.name}", it.standard) }
    fun tags(p: Place): List<Field> { val v by tags.getValue(p); return v }
    fun setTags(p: Place, l: List<Field>) { var v by tags.getValue(p); v = l }
    fun tagsChanged(p: Place) = !tags.getValue(p).isDefault

    private val searches = Pref("searches", listOf<String>(), { s -> s.split('\n').filter(String::isNotEmpty) }, { it.joinToString("\n") })
    var recent by searches

    fun start(c: Context) {
        store = c.getSharedPreferences("interface", Context.MODE_PRIVATE)
        all.forEach { it.load() }
    }

    /** For a backup: every setting as it is stored. */
    fun export() = org.json.JSONObject(store.all.mapValues { "${it.value}" })

    /** Takes over the settings of a backup. Written at once: the app restarts right after. */
    fun import(o: org.json.JSONObject) {
        val e = store.edit().clear()
        o.keys().forEach { e.putString(it, o.getString(it)) }
        e.commit()
    }

    fun reset() {
        store.edit().clear().apply()
        all.forEach { it.reset() }
    }
}
