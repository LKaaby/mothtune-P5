package io.github.medinstead.mothtune

import android.content.Intent
import android.net.Uri
import android.os.Environment
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.DrawableRes
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Slider
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.File

// -------------------------------------------------------------------- pieces

@Composable
private fun Title(t: String) = Line(t, Modifier.padding(start = 16.dp, end = 16.dp, top = 22.dp, bottom = 6.dp), LocalAccent.current, 15, true)

@Composable
private fun Note(t: String, error: Boolean = false) = Text(t, Modifier.padding(horizontal = 16.dp, vertical = 4.dp), if (error) Color(0xFFFF8A8A) else Fg2, fontSize = 13.sp)

@Composable
fun Toggle(t: String, on: Boolean, sub: String = "", set: (Boolean) -> Unit) = Row(
    Modifier.fillMaxWidth().clickable { set(!on) }.heightIn(min = 52.dp).padding(horizontal = 16.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically,
) {
    Column(Modifier.weight(1f).padding(end = 12.dp)) { Text(t, color = Fg, fontSize = 15.sp); if (sub.isNotEmpty()) Text(sub, color = Fg2, fontSize = 13.sp) }
    Switch(on, set)
}

/** A value on a slider; [set] is called when the finger is lifted. */
@Composable
fun Level(t: String, value: Float, range: ClosedFloatingPointRange<Float>, show: (Float) -> String, steps: Int = 0, set: (Float) -> Unit) {
    var v by remember(value) { mutableFloatStateOf(value) }
    Column(Modifier.padding(horizontal = 16.dp, vertical = 4.dp)) {
        Row { Line(t, Modifier.weight(1f)); Line(show(v), color = Fg2, size = 14) }
        Slider(v, { v = it }, valueRange = range, steps = steps, onValueChangeFinished = { set(v) })
    }
}

/** One of several; the choice opens as a sheet. */
@Composable
private fun <T> Pick(t: String, now: T, all: List<T>, label: (T) -> String, set: (T) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Row(Modifier.fillMaxWidth().clickable { open = true }.heightIn(min = 52.dp).padding(horizontal = 16.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f)) { Line(t); Line(label(now), color = LocalAccent.current, size = 13) }
        Ic(R.drawable.ic_down, null, tint = Fg3)
    }
    if (open) Sheet(t, { open = false }) { all.forEach { x -> Choice(label(x), on = x == now) { set(x) } } }
}

@Composable
private fun Buttons(content: @Composable RowScope.() -> Unit) = Pills(Modifier.padding(vertical = 4.dp), content)

/** Chosen things in their order, and what could be added. */
@Composable
private fun <T> Arrange(chosen: List<T>, all: List<T>, label: (T) -> String, keep: (T) -> Boolean = { false }, set: (List<T>) -> Unit) = Column {
    chosen.forEachIndexed { i, x ->
        key(x) {
            Row(Modifier.fillMaxWidth().padding(start = 24.dp, end = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                Line("${i + 1}", Modifier.width(26.dp), Fg3, 14)
                Line(label(x), Modifier.weight(1f), size = 16)
                fun swap(a: Int, b: Int) = set(chosen.toMutableList().apply { add(b, removeAt(a)) })
                IcButton(R.drawable.ic_up, "Move ${label(x)} up", if (i > 0) Fg else Fg3, 20.dp, 44.dp) { if (i > 0) swap(i, i - 1) }
                if (keep(x)) Spacer(Modifier.width(44.dp)) else IcButton(R.drawable.ic_close, "Remove ${label(x)}", Fg2, 20.dp, 44.dp) { set(chosen - x) }
            }
        }
    }
    val rest = all.filter { it !in chosen }
    if (rest.isNotEmpty()) {
        Line("Tap to add", Modifier.padding(start = 24.dp, top = 14.dp, bottom = 6.dp), Fg3, 12, true)
        FlowRow(Modifier.padding(horizontal = 20.dp), Arrangement.spacedBy(8.dp), Arrangement.spacedBy(8.dp)) { rest.forEach { x -> Pill(label(x), R.drawable.ic_add) { set(chosen + x) } } }
    }
}

// --------------------------------------------------------------------- pages

private enum class Page(val label: String, val sub: String, @DrawableRes val icon: Int) {
    HOME("Settings", "", 0),
    LOOK("Appearance", "Colours, background, lists, ratings", R.drawable.ic_edit),
    PLAYER("Now playing", "Record, cover, buttons, lyrics", R.drawable.ic_disc),
    RECAP("Recap", "Default period, pages and order", R.drawable.ic_star),
    TAGS("Tags", "What is shown where", R.drawable.ic_label),
    PANELS("Panels", "Order, start, swiping", R.drawable.ic_list),
    PLAYBACK("Playback", "Crossfade, loudness, sleep timer", R.drawable.ic_play),
    SOUND("Equalizer and effects", "Bands, presets, bass, stereo", R.drawable.ic_equalizer),
    LIBRARY("Music folders", "Folders, scanning, track identity", R.drawable.ic_folder),
    SYNC("Cloud sync", "Play counts and playlists on all devices", R.drawable.ic_repeat),
    BACKUP("Backup and moving", "Take everything to another phone or app", R.drawable.ic_save),
    WIDGET("Widget and background", "Home screen, screen off", R.drawable.ic_settings),
}

@Composable
fun SettingsScreen(addFolder: () -> Unit) {
    var page by rememberSaveable { mutableStateOf(Page.HOME) }
    LaunchedEffect(Nav.openSyncSettings) {
        if (Nav.openSyncSettings) {
            page = Page.SYNC
            Nav.openSyncSettings = false
        }
    }
    LaunchedEffect(Nav.openBackup) { if (Nav.openBackup) { page = Page.BACKUP; Nav.openBackup = false } }
    Pages(page, { if (it == Page.HOME) 0 else 1 }) { p ->
        BackHandler(p != Page.HOME && LocalActive.current) { page = Page.HOME }
        Column {
            Header(p.label, if (p == Page.HOME) null else ({ page = Page.HOME }))
            Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(bottom = 32.dp)) {
                when (p) {
                    Page.HOME -> Home { page = it }
                    Page.LOOK -> Look()
                    Page.PLAYER -> Player()
                    Page.RECAP -> Recap()
                    Page.TAGS -> Tags()
                    Page.PANELS -> Panels()
                    Page.PLAYBACK -> Playback()
                    Page.SOUND -> Equalizer()
                    Page.LIBRARY -> Library(addFolder)
                    Page.SYNC -> Sync()
                    Page.BACKUP -> Backup()
                    Page.WIDGET -> Widget()
                }
            }
        }
    }
}

@Composable
private fun Home(open: (Page) -> Unit) {
    val c = LocalContext.current
    var reset by remember { mutableStateOf(false) }
    Page.entries.drop(1).forEach { p -> OpenRow(p.icon, p.label, p.sub) { open(p) } }
    Row(Modifier.padding(horizontal = 16.dp, vertical = 20.dp)) { Pill("Reset the interface") { reset = true } }
    Note("Mothtune ${c.packageManager.getPackageInfo(c.packageName, 0).versionName} · ${count(Model.tracks.size)}")
    if (reset) Confirm("Reset the interface?", "Appearance, panels, tags, buttons and sorting go back to how they came. Music, play counts, playlists and sound settings stay.", "Reset", { reset = false }) { Prefs.reset() }
}

private val colours = listOf(0xFFF5A524, 0xFFFF6B6B, 0xFFFF7EB6, 0xFFB794F6, 0xFF7C9CFF, 0xFF4CC9F0, 0xFF2DD4BF, 0xFF7BD88F, 0xFFE8E8F0).map { it.toInt() }

@Composable
private fun Look() {
    Title("Theme")
    Pick("Look", Prefs.style, AppStyle.entries, { it.label }) { Prefs.style = it }
    // Redline brings its own colours
    if (!redline) {
        Title("Colour")
        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp), Arrangement.spacedBy(8.dp), Alignment.CenterVertically) {
            Pill("From cover", on = Prefs.accent == 0) { Prefs.accent = 0 }
        }
        FlowRow(Modifier.padding(horizontal = 16.dp, vertical = 6.dp), Arrangement.spacedBy(10.dp), Arrangement.spacedBy(10.dp)) {
            colours.forEach { x -> Box(Modifier.size(42.dp).clip(CircleShape).background(Color(x)).border(3.dp, if (Prefs.accent == x) Color.White else Color.Transparent, CircleShape).clickable(onClickLabel = "Use this colour") { Prefs.accent = x }) }
        }
        Title("Background")
        Pick("Behind everything", Prefs.backdrop, Backdrop.entries, { it.label }) { Prefs.backdrop = it }
        AnimatedVisibility(Prefs.backdrop == Backdrop.COVER) { Level("Darken the cover", Prefs.dim.toFloat(), 30f..95f, { "${Math.round(it)} %" }) { Prefs.dim = Math.round(it) } }
    }
    Title("Lists")
    Pick("Size of the rows", Prefs.rows, RowSize.entries, { it.label }) { Prefs.rows = it }
    Toggle("Covers in lists", Prefs.rowCovers) { Prefs.rowCovers = it }
    Title("Ratings")
    Toggle("Use ratings", Prefs.ratings, "Off: stars disappear everywhere, also from sorting and search. Ratings you gave are kept.") { Prefs.ratings = it }
    Title("Movement")
    Toggle("Animations", Prefs.motion, "Off: everything changes at once, which also saves some battery") { Prefs.motion = it }
}

@Composable
private fun Player() {
    Title("Cover")
    Pick("Looks like", Prefs.cover, CoverStyle.entries, { if (redline && it == CoverStyle.ROUNDED) "Taped print" else it.label }) { Prefs.cover = it }
    AnimatedVisibility(Prefs.cover == CoverStyle.RECORD || Prefs.cover == CoverStyle.CD) {
        Column {
            Level("Speed", Prefs.rpm.toFloat(), 4f..45f, { "%.0f turns a minute".format(it) }) { Prefs.rpm = Math.round(it) }
            if (Prefs.cover == CoverStyle.RECORD) Toggle("Tonearm", Prefs.needle) { Prefs.needle = it }
        }
    }
    Pick("Tapping the cover", Prefs.coverTap, CoverTap.entries, { it.label }) { Prefs.coverTap = it }
    Toggle("Swipe the cover to change the track", Prefs.swipeCover) { Prefs.swipeCover = it }
    Toggle("Cover shrinks while paused", Prefs.breathe) { Prefs.breathe = it }
    Title("Controls")
    Pick("Seek bar", Prefs.seek, SeekStyle.entries, { it.label }) { Prefs.seek = it }
    Toggle("Show the time left instead of the length", Prefs.remaining) { Prefs.remaining = it }
    if (Prefs.ratings) Toggle("Stars", Prefs.playerStars) { Prefs.playerStars = it }
    Toggle("What it is playing from", Prefs.source) { Prefs.source = it }
    Toggle("What comes next", Prefs.upNext) { Prefs.upNext = it }
    Toggle("Keep the screen on while playing", Prefs.keepOn, "Only while this panel is open") { Prefs.keepOn = it }
    Title("Buttons")
    Note("The row below the controls.")
    Arrange(Prefs.buttons, Fn.entries, { it.label }) { Prefs.buttons = it }
    Title("Lyrics")
    Level("Text size", Prefs.lyricsSize.toFloat(), 14f..34f, { "${Math.round(it)}" }, 19) { Prefs.lyricsSize = Math.round(it) }
    Toggle("Centred", Prefs.lyricsCentered) { Prefs.lyricsCentered = it }
}

/** The Recap options; also shown in the sheet behind Recap's gear. */
@Composable
fun RecapOptions() {
    Title("Opening Recap")
    Pills { RecapMode.entries.forEach { m -> Pill(m.label, on = Prefs.recapMode == m) { Prefs.recapMode = m } } }
    Note("Automatic opens the year in December and January, the month otherwise. Early in a month or a new year it starts with the period before.")
    Title("Pages")
    Note("Tap a page to remove it, or tap a removed page to add it again. Recap shows them in this order.")
    Arrange(Prefs.recapPages, RecapPage.entries, { it.label }) { Prefs.recapPages = it }
    if (Prefs.recapPages.isEmpty()) Note("Recap shows nothing while no page is chosen.", true)
    if (Prefs.recapPages != RecapPage.entries.toList()) Buttons { Pill("Standard pages", R.drawable.ic_repeat) { Prefs.recapPages = RecapPage.entries.toList() } }
}

@Composable
private fun Recap() = Column { RecapOptions() }

@Composable
private fun Tags() {
    var open by remember { mutableStateOf<Place?>(null) }
    val t = Model.tracks[Model.player.track] ?: Model.tracks.values.firstOrNull()
    Note("Choose for every place which tags appear, and in which order.")
    Place.entries.forEach { p ->
        Column(Modifier.padding(horizontal = 16.dp, vertical = 5.dp).fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(Glass).clickable { open = p }.padding(14.dp)) {
            Line(p.label, color = Fg2, size = 13)
            Line(Prefs.tags(p).filter { it.usable }.joinToString(" · ") { it.label }.ifEmpty { "Nothing" }, bold = true)
            if (t != null) Line(p.of(t).ifEmpty { "–" }, color = LocalAccent.current, size = 13)
        }
    }
    open?.let { p ->
        Sheet(p.label, { open = null }, t?.let { p.of(it) }.orEmpty().ifEmpty { "Nothing" }) {
            Spacer(Modifier.height(8.dp))
            Arrange(Prefs.tags(p), Field.entries.filter { it.usable }, { it.label }) { Prefs.setTags(p, it) }
            if (Prefs.tagsChanged(p)) Buttons { Pill("Back to standard", R.drawable.ic_repeat) { Prefs.setTags(p, p.standard) } }
        }
    }
}

@Composable
private fun Panels() {
    Title("Order")
    Arrange(Prefs.panels, Panel.entries, { it.label }, { it.fixed }) { Prefs.panels = it }
    Title("Behaviour")
    Pick("Open Mothtune with", Prefs.startPanel, Prefs.panels, { it.label }) { Prefs.startPanel = it }
    Toggle("Swipe sideways between panels", Prefs.swipePanels) { Prefs.swipePanels = it }
    Toggle("Names below the symbols", Prefs.labels) { Prefs.labels = it }
    Toggle("Mini player on the other panels", Prefs.mini) { Prefs.mini = it }
    Toggle("Go to Now playing when I start something", Prefs.openPlayer) { Prefs.openPlayer = it }
}

@Composable
private fun Playback() {
    val cfg = Model.config ?: return
    Title("Lists")
    Pick("Tapping a track in a list", Prefs.tap, TapDoes.entries, { it.label }) { Prefs.tap = it }
    Title("Between tracks")
    val cross = cfg.optBoolean("crossfade_enabled")
    Toggle("Crossfade", cross) { Model.set("crossfade_enabled", it) }
    if (cross) {
        Level("Length", cfg.optDouble("crossfade_seconds", 4.0).toFloat(), 1f..12f, { "%.0f s".format(it) }, 10) { Model.set("crossfade_seconds", Math.round(it).toDouble()) }
        Toggle("Not within the same folder", cfg.optBoolean("crossfade_skip_same_folder"), "Albums keep their transitions") { Model.set("crossfade_skip_same_folder", it) }
    } else {
        Toggle("No pause between tracks", cfg.optBoolean("gapless")) { Model.set("gapless", it) }
        if (!cfg.optBoolean("gapless")) Level("Pause", cfg.optDouble("gap_seconds", .5).toFloat(), 0f..5f, { "%.1f s".format(it) }, 9) { Model.set("gap_seconds", Math.round(it * 2) / 2.0) }
    }
    Title("Loudness")
    val gain = cfg.optBoolean("replaygain_enabled")
    Toggle("Even out loudness (ReplayGain)", gain) {
        // folders are not albums here: per track is the useful default
        if (it && cfg.text("replaygain_mode") != "track") Model.set("replaygain_mode", "track")
        Model.set("replaygain_enabled", it)
    }
    if (gain) {
        Toggle("By album instead of by track", cfg.text("replaygain_mode") == "album") { Model.set("replaygain_mode", if (it) "album" else "track") }
        Level("Louder or quieter overall", cfg.optDouble("replaygain_preamp", 0.0).toFloat(), -9f..9f, { "%+.0f dB".format(it) }, 17) { Model.set("replaygain_preamp", Math.round(it).toDouble()) }
        Level("Files without ReplayGain", cfg.optDouble("replaygain_fallback", 0.0).toFloat(), -12f..0f, { "%+.0f dB".format(it) }, 11) { Model.set("replaygain_fallback", Math.round(it).toDouble()) }
    }
    Title("Sleep timer")
    var sleep by remember { mutableStateOf(false) }
    Buttons { Pill(if (Sleep.on) sleepLeft() else "Set the sleep timer", R.drawable.ic_sleep, Sleep.on) { sleep = true } }
    if (sleep) SleepSheet { sleep = false }
    Title("Play counts")
    Level("A track counts as played after", cfg.optDouble("playcount_threshold", .3).toFloat() * 100, 5f..100f, { "${Math.round(it)} %" }, 18) { Model.set("playcount_threshold", Math.round(it) / 100.0) }
}

@Composable
private fun Library(addFolder: () -> Unit) {
    val open = settingsPage()
    var remove by remember { mutableStateOf<Root?>(null) }
    Model.roots.forEach { r ->
        Row(Modifier.padding(start = 16.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) { Line(r.path.substringAfterLast('/')); Line(if (r.online) r.path else "not available", color = Fg2, size = 12) }
            IcButton(R.drawable.ic_close, "Remove ${r.path}", Fg2) { remove = r }
        }
    }
    Buttons { Pill("Add folder", R.drawable.ic_add, true, click = addFolder); Pill("Scan again") { Model.rescan() } }
    Model.scan?.let { Note(it) }
    if (!Environment.isExternalStorageManager()) {
        Note("Files missing? Android hides folders marked with “.nomedia” and formats it does not know, unless Mothtune may see all files.")
        Buttons { Pill("Allow all files") { open(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION) } }
    }
    Title("Covers")
    Model.config?.let { cfg -> Toggle("Use cover.jpg and folder.jpg", cfg.optBoolean("folder_art_fallback"), "For files without a cover of their own") { Model.set("folder_art_fallback", it); Art.forget() } }
    Buttons { Pill("Read all covers again") { Model.act("storage.clearArt") { Art.forget(); Model.revision++; Model.message = "Covers are read again" } } }
    TrackIdentity()
    val tracks = Model.tracks.values
    val gone = remember(Model.tracks) { tracks.filter { !it.available } }
    Title("Library")
    Fact("Tracks", "${tracks.size}")
    Fact("Length", span(tracks.sumOf { it.duration }))
    Fact("Size", megabytes(tracks.sumOf { it.size }))
    Fact("Not available", if (gone.isEmpty()) "" else "${gone.size}")
    remove?.let { r -> Confirm("Remove this folder?", "${r.path}\n\nIt disappears from Mothtune. The files and your play counts stay.", "Remove", { remove = null }) { Model.act("library.removeRoot", "id" to r.id, "forget" to true) } }
}

private val uuidTags = listOf("ALBUM", "MUSICBRAINZ_TRACKID", "COMMENT", "UUID", "GROUPING", "DESCRIPTION")

/** Which tag holds the UUID that ratings, play counts and playlists follow. */
@Composable
private fun TrackIdentity() {
    val cfg = Model.config ?: return
    val now = cfg.text("uuid_tag")
    var other by remember { mutableStateOf(false) }
    var ask by remember { mutableStateOf<String?>(null) }
    var without by remember { mutableStateOf<Int?>(null) }
    // the engine reads the identities again after a change, then the tracks are loaded anew
    LaunchedEffect(Model.tracks) { Engine.call("app.info") { r, _ -> without = (r as? JSONObject)?.optJSONObject("counts")?.optInt("no_uuid") } }
    val choose = { t: String -> t.trim().uppercase(java.util.Locale.ROOT).let { if (it.isNotEmpty() && it != now) ask = it } }
    Title("Track identity (UUID)")
    Note("Ratings, play counts and playlists follow the UUID in this tag, also when a file is moved or renamed. Use the same tag on all your devices.")
    Pick("UUID tag", now, (uuidTags + now).distinct() + "", { it.ifEmpty { "Another tag…" } }) { if (it.isEmpty()) other = true else choose(it) }
    Toggle("Only accept real UUIDs", cfg.optBoolean("uuid_strict", true), "Other values, like a normal album name, are ignored") { Model.set("uuid_strict", it) }
    without?.let { Fact("Without UUID", "$it") }
    if (other) AskName("UUID tag", now, { other = false }, "Name of the tag") { choose(it) }
    ask?.let { t ->
        Confirm(
            "Change the UUID tag?",
            "Tracks are recognised by “$t” from now on. No file is changed.\n\nTracks without a UUID there lose their identity: ratings and play counts stored under the old one are kept, but not shown until you switch back.",
            "Change", { ask = null },
        ) { Model.set("uuid_tag", t) }
    }
}

private fun span(s: Double) = "${s.toLong() / 3600} h ${s.toLong() / 60 % 60} min"

@Composable
private fun settingsPage(): (String) -> Unit {
    val c = LocalContext.current
    return { action ->
        try {
            c.startActivity(Intent(action, Uri.parse("package:${c.packageName}")))
        } catch (_: android.content.ActivityNotFoundException) {
            Model.message = "This phone has no such settings page."
        }
    }
}

private fun JSONObject.contents() = "${count(optInt("tracks"))}, ${optInt("plays")} plays, ${optInt("ratings")} ratings, ${optInt("playlists")} playlists"

@Composable
private fun Backup() {
    val c = LocalContext.current
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    var moving by rememberSaveable { mutableStateOf(false) }
    var moved by rememberSaveable { mutableStateOf(false) }
    var leave by remember { mutableStateOf(false) }
    var found by remember { mutableStateOf<JSONObject?>(null) }
    val taken = File(c.cacheDir, "import.mothtune")
    // the engine works with real files, the pickers with documents: copied in between, off the main thread
    fun copy(work: () -> Unit, failed: () -> Unit = {}, done: () -> Unit) = scope.launch {
        val ok = withContext(Dispatchers.IO) { runCatching(work).isSuccess }
        if (ok) done() else { busy = false; failed(); Model.message = "This file could not be read or written." }
    }
    val save = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { uri ->
        uri ?: return@rememberLauncherForActivityResult
        busy = true
        val f = File(c.cacheDir, "export.mothtune")
        val auto = Model.sync?.optBoolean("auto") == true
        Engine.call("backup.export", params("path" to f.path, "moving" to moving, "interface" to Prefs.export())) { r, e ->
            if (e != null) { busy = false; Model.message = e; return@call }
            copy({ c.contentResolver.openOutputStream(uri, "wt")!!.use { o -> f.inputStream().use { it.copyTo(o) } } }, { f.delete(); if (moving && auto) Model.act("sync.setAuto", "on" to true) }) {
                f.delete()
                busy = false
                moved = moving
                Model.message = "Saved: ${(r as JSONObject).contents()}"
            }
        }
    }
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        uri ?: return@rememberLauncherForActivityResult
        busy = true
        copy({ c.contentResolver.openInputStream(uri)!!.use { i -> taken.outputStream().use { i.copyTo(it) } } }) {
            Engine.call("backup.inspect", params("path" to taken.path)) { r, e ->
                busy = false
                if (e != null) { taken.delete(); Model.message = e } else found = r as JSONObject
            }
        }
    }
    fun name() = "mothtune-${android.os.Build.MODEL.replace(Regex("[^A-Za-z0-9]+"), "-")}-${java.time.LocalDate.now()}.mothtune"
    fun import(keep: Boolean) {
        busy = true
        Engine.call("backup.import", params("path" to taken.path, "keep_identity" to keep)) { r, e ->
            taken.delete()
            if (e != null) { busy = false; Model.message = e; return@call }
            (r as JSONObject).optJSONObject("interface")?.let { Prefs.import(it) }
            // the backup is put in place when the engine starts anew
            c.startActivity(Intent.makeRestartActivityTask(c.packageManager.getLaunchIntentForPackage(c.packageName)!!.component))
            Runtime.getRuntime().exit(0)
        }
    }
    Note("One file with your library, play counts, ratings, playlists and all settings. Your music and the Google sign-in are not in it. The file shows what you listen to, so keep it private.")
    if (busy) Note("One moment…")
    else {
        Title("Save")
        Buttons { Pill("Save a backup", R.drawable.ic_save, true) { moving = false; save.launch(name()) } }
        Buttons { Pill("Move to another phone or app") { leave = true } }
        if (moved) Note("Import the file in the new place and choose “Move here”. Automatic sync is now off in this app; leave it off.")
        Title("Import")
        Note("Replaces what is in this app. A copy of the current library is kept on the phone.")
        Buttons { Pill("Choose a backup") { pick.launch(arrayOf("*/*")) } }
    }
    if (leave) Confirm(
        "Move away from here?",
        "Saves a backup and switches off automatic sync in this app, so that the new place can take over as the same sync device. Nothing is deleted here.",
        "Continue", { leave = false },
    ) { moving = true; save.launch(name()) }
    found?.let { i ->
        Sheet("Import this backup?", { found = null }) {
            Note("From ${i.optString("device")}, ${java.text.DateFormat.getDateInstance().format(java.util.Date(i.optLong("created_at") * 1000))}\n${i.contents()}")
            Note("Move here: this app takes over as the same sync device. Stop using the old one.")
            Note("Copy here: for using both. This becomes a new sync device.")
            Choice("Move here", R.drawable.ic_check, on = i.optBoolean("moving")) { import(true) }
            Choice("Copy here", R.drawable.ic_copy) { import(false) }
        }
    }
}

@Composable
private fun Widget() {
    val c = LocalContext.current
    val open = settingsPage()
    Title("Home screen widget")
    Note("Shows what is playing, with controls. Hold it on the home screen to change its size: larger ones have more buttons.")
    Pick("Background", Prefs.widget, WidgetLook.entries, { it.label }) { Prefs.widget = it; PlayerWidget.refresh(c) }
    Buttons { Pill("Add to home screen", R.drawable.ic_add, true) { if (!PlayerWidget.offer(c)) Model.message = "Hold an empty place on the home screen and choose Widgets." } }
    Title("Playing with the screen off")
    Note("If music stops when the screen is off, set the battery setting of Mothtune to “No restrictions”.")
    Buttons { Pill("App settings") { open(Settings.ACTION_APPLICATION_DETAILS_SETTINGS) } }
}

@Composable
private fun Sync() {
    val c = LocalContext.current
    val s = Model.sync ?: return Note("Not ready yet.")
    var naming by remember { mutableStateOf(false) }
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        uri ?: return@rememberLauncherForActivityResult
        val f = File(c.cacheDir, "client.json")
        try {
            c.contentResolver.openInputStream(uri)!!.use { i -> f.outputStream().use { i.copyTo(it) } }
            Model.act("sync.setClient", "path" to f.path) { f.delete() }
        } catch (e: java.io.IOException) {
            Model.message = "This file could not be read."
        }
    }
    val name = s.optJSONObject("device")?.text("name").orEmpty()
    when {
        !s.optBoolean("configured") -> {
            Note("Play counts, ratings and playlists of all your devices, through a private folder in your Google Drive. Choose the same Google client file (.json) as on the computer.")
            Buttons { Pill("Choose client file", on = true) { pick.launch(arrayOf("application/json", "application/octet-stream", "text/plain")) } }
        }
        s.optBoolean("signing_in") -> {
            Note("Finish the sign-in in the browser, then come back.")
            Buttons { Pill("Cancel") { Model.act("sync.cancelSignIn") } }
        }
        !s.optBoolean("signed_in") -> {
            Note("Not connected.")
            Buttons {
                Pill("Connect Google Drive", on = true) {
                    Model.act("sync.signIn") { r ->
                        c.startForegroundService(Intent(c, SignInService::class.java))
                        try {
                            c.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse((r as JSONObject).getString("url"))))
                        } catch (_: android.content.ActivityNotFoundException) {
                            Model.message = "There is no browser on this phone."
                            Model.act("sync.cancelSignIn")
                        }
                    }
                }
            }
        }
        else -> {
            val last = s.optJSONObject("last")
            val others = last?.optJSONObject("report")?.optJSONArray("devices")?.let { a -> List(a.length()) { a.getString(it) } }.orEmpty()
            Note(
                if (s.optBoolean("running")) "Syncing…"
                else if (last == null) "Connected."
                else "Last sync ${android.text.format.DateUtils.getRelativeTimeSpanString(last.getLong("at"))}" + if (others.isEmpty()) "" else " with ${others.joinToString()}",
            )
            Toggle("Sync by itself", s.optBoolean("auto")) { Model.act("sync.setAuto", "on" to it) }
            Buttons { Pill("Sync now", on = true) { Model.syncNow() }; Pill("Disconnect") { Model.act("sync.signOut") } }
        }
    }
    s.text("error").takeIf { it.isNotEmpty() }?.let { Note(it, true) }
    Buttons { Pill("This phone: $name") { naming = true } }
    if (naming) AskName("Name of this phone", name, { naming = false }) { Model.act("sync.rename", "name" to it) }
}
