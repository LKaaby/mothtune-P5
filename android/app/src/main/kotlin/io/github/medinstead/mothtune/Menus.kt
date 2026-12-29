package io.github.medinstead.mothtune

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.FileProvider
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

fun copy(c: Context, text: String) {
    c.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("Mothtune", text))
    Model.message = "Copied"
}

fun share(c: Context, files: List<File>, type: String) = try {
    val uris = ArrayList(files.map { FileProvider.getUriForFile(c, "${c.packageName}.files", it) })
    val i = if (uris.size == 1) Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, uris[0]) else Intent(Intent.ACTION_SEND_MULTIPLE).putParcelableArrayListExtra(Intent.EXTRA_STREAM, uris)
    // the receiving app gets access to exactly these files
    i.setType(type).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION).clipData = ClipData.newRawUri("", uris[0]).apply { uris.drop(1).forEach { addItem(ClipData.Item(it)) } }
    c.startActivity(Intent.createChooser(i, null))
} catch (e: IllegalArgumentException) {
    Model.message = "This file cannot be shared."
}

/** Everything that can be done with one or several tracks. */
@Composable
fun TrackMenu(items: List<Item>, extras: List<Extra>, close: () -> Unit) {
    val c = LocalContext.current
    val tracks = items.map { it.track }
    val one = tracks.singleOrNull()
    var sub by remember { mutableStateOf("") }
    when (sub) {
        "add" -> return AddToPlaylist(tracks, close)
        "info" -> return TrackInfo(tracks[0], close)
        "artist" -> return Sheet("Go to artist", close) { groupNames(tracks[0], Field.ARTIST).forEach { Choice(it, R.drawable.ic_person) { Nav.group(Field.ARTIST, it) } } }
    }
    val about = one?.let { listOf(names(it.artist), it.album, clock(it.duration), "played ${it.plays}×").filter(String::isNotEmpty).joinToString(" · ") }
    Sheet(one?.title ?: count(tracks.size), close, about ?: clock(tracks.sumOf { it.duration })) {
        if (Prefs.ratings) Box(Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
            var r by remember { mutableIntStateOf(tracks.map { it.rating }.distinct().singleOrNull() ?: 0) }
            Stars(r) { r = it; Model.rate(tracks, it) }
        } else Spacer(Modifier.height(8.dp))
        Choice(if (one != null) "Play only this" else "Play", R.drawable.ic_play) { Model.play(c, one?.title ?: "Selection", tracks, shuffle = false) }
        if (one == null) Choice("Shuffle", R.drawable.ic_shuffle) { Model.play(c, "Selection", tracks, shuffle = true) }
        Choice("Play next", R.drawable.ic_next) { Model.enqueue(tracks, true) }
        Choice("Add to queue", R.drawable.ic_queue) { Model.enqueue(tracks, false) }
        Choice("Add to playlist…", R.drawable.ic_playlist_add, stay = true) { sub = "add" }
        val here = extras.filter { !it.single || one != null }
        if (here.isNotEmpty()) {
            Divider()
            here.forEach { e -> Choice(e.label, e.icon) { e.run(items) } }
        }
        Divider()
        if (one != null) {
            val artists = groupNames(one, Field.ARTIST)
            if (artists.size == 1) Choice("Go to artist", R.drawable.ic_person) { Nav.group(Field.ARTIST, artists[0]) }
            else if (artists.size > 1) Choice("Go to artist…", R.drawable.ic_person, stay = true) { sub = "artist" }
            if (one.album.isNotEmpty()) Choice("Go to album", R.drawable.ic_disc) { Nav.group(Field.ALBUM, one.album) }
            groupNames(one, Field.GENRE).firstOrNull()?.let { g -> Choice("More $g", R.drawable.ic_label) { Nav.group(Field.GENRE, g) } }
            Choice("Go to folder", R.drawable.ic_folder) { Nav.folder(one.folder.trimEnd('/')) }
            Divider()
            Choice("Track info", R.drawable.ic_info, stay = true) { sub = "info" }
            Choice("Copy artist and title", R.drawable.ic_copy) { copy(c, listOf(names(one.artist), one.title).filter(String::isNotEmpty).joinToString(" - ")) }
        }
        val there = tracks.filter { it.available }
        if (there.isNotEmpty() && there.size <= 50) Choice(if (there.size == 1) "Share file" else "Share ${there.size} files", R.drawable.ic_share) { share(c, there.map { File(it.path) }.distinct(), "audio/*") }
    }
}

/** Menu of a folder, artist or playlist as a whole. */
@Composable
fun GroupMenu(name: String, tracks: List<Track>, close: () -> Unit, more: @Composable ColumnScope.() -> Unit = {}) {
    val c = LocalContext.current
    var sub by remember { mutableStateOf("") }
    when (sub) {
        "add" -> return AddToPlaylist(tracks, close)
        "save" -> return AskName("New playlist", name, close) { n -> Model.act("playlists.create", "name" to n, "file_ids" to tracks.map { it.id }.json()) { Model.message = "Saved as “$n”" } }
        "info" -> return Sheet(name, close) {
            Fact("Tracks", "${tracks.size}")
            Fact("Length", clock(tracks.sumOf { it.duration }))
            Fact("Size", megabytes(tracks.sumOf { it.size }))
            Fact("Plays", "${tracks.sumOf { it.plays }}")
            Fact("Never played", "${tracks.count { it.plays == 0 }}")
            if (Prefs.ratings) tracks.filter { it.rating > 0 }.let { r -> if (r.isNotEmpty()) Fact("Average rating", "%.1f".format(r.sumOf { it.rating } / r.size.toDouble())) }
            Fact("Artists", "${groups(tracks, Field.ARTIST).size}")
            Fact("Formats", tracks.groupingBy { it.format.uppercase() }.eachCount().entries.sortedByDescending { it.value }.joinToString { "${it.key} ${it.value}" })
        }
    }
    Sheet(name, close, "${count(tracks.size)} · ${clock(tracks.sumOf { it.duration })}") {
        Spacer(Modifier.height(8.dp))
        if (tracks.isNotEmpty()) {
            Choice("Play", R.drawable.ic_play) { Model.play(c, name, tracks, shuffle = false) }
            Choice("Shuffle", R.drawable.ic_shuffle) { Model.play(c, name, tracks, shuffle = true) }
            Choice("Play next", R.drawable.ic_next) { Model.enqueue(tracks, true) }
            Choice("Add to queue", R.drawable.ic_queue) { Model.enqueue(tracks, false) }
            Choice("Add shuffled to queue", R.drawable.ic_queue) { Model.enqueue(tracks.shuffled(), false) }
            val fresh = tracks.filter { it.plays == 0 }
            if (fresh.isNotEmpty() && fresh.size < tracks.size) Choice("Play what I never played (${fresh.size})", R.drawable.ic_play) { Model.play(c, "$name, never played", fresh, shuffle = false) }
            Divider()
            Choice("Add to playlist…", R.drawable.ic_playlist_add, stay = true) { sub = "add" }
            Choice("Save as new playlist…", R.drawable.ic_save, stay = true) { sub = "save" }
            Choice("Info", R.drawable.ic_info, stay = true) { sub = "info" }
        }
        more()
    }
}

@Composable
fun AddToPlaylist(tracks: List<Track>, close: () -> Unit) {
    var naming by remember { mutableStateOf(false) }
    val ids = tracks.map { it.id }.json()
    if (naming) return AskName("New playlist", "", close) { Model.act("playlists.create", "name" to it, "file_ids" to ids) { _ -> Model.message = "Added ${count(tracks.size)}" } }
    Sheet("Add ${count(tracks.size)} to", close) {
        Choice("New playlist…", R.drawable.ic_add, LocalAccent.current, stay = true) { naming = true }
        Model.playlists.filter { !it.smart }.forEach { p ->
            Choice("${p.name}  (${p.count})", R.drawable.ic_list) { Model.act("playlists.add", "id" to p.id, "file_ids" to ids) { Model.message = "Added ${count(tracks.size)} to ${p.name}" } }
        }
    }
}

@Composable
fun Fact(label: String, value: String) {
    val c = LocalContext.current
    if (value.isBlank()) return
    Row(Modifier.fillMaxWidth().combinedClickable(onLongClickLabel = "Copy", onLongClick = { copy(c, value) }) {}.padding(horizontal = 24.dp, vertical = 7.dp)) {
        Text(label, Modifier.width(118.dp), Fg2, fontSize = 14.sp)
        Text(value, Modifier.weight(1f), Fg, fontSize = 14.sp)
    }
}

/** Everything the file says about itself. */
@Composable
fun TrackInfo(t: Track, close: () -> Unit) {
    var d by remember(t.id) { mutableStateOf<JSONObject?>(null) }
    var months by remember(t.id) { mutableStateOf(listOf<JSONObject>()) }
    LaunchedEffect(t.id) {
        d = (ask("tracks.get", "ids" to listOf(t.id).json()) as? JSONArray)?.optJSONObject(0)
        months = (ask("stats.months", "file_id" to t.id) as? JSONObject)?.optJSONArray("months")?.objects().orEmpty().filter { it.getInt("plays") > 0 && it.getString("month") != "undated" }
    }
    Sheet(t.title, close, "Hold a line to copy it") {
        Row(Modifier.padding(horizontal = 24.dp, vertical = 12.dp), verticalAlignment = Alignment.CenterVertically) {
            Cover(t.id, Modifier.size(92.dp).clip(RoundedCornerShape(10.dp)), "full")
            Column(Modifier.padding(start = 16.dp)) {
                Line(names(t.artist).ifEmpty { "Unknown artist" }, bold = true)
                if (t.album.isNotEmpty()) Line(t.album, color = Fg2, size = 14)
                Line(listOf(t.format.uppercase(), Field.BITRATE.show(t), Field.SAMPLERATE.show(t)).filter(String::isNotEmpty).joinToString(" · "), color = Fg2, size = 13)
            }
        }
        val j = d
        Fact("Length", clock(t.duration))
        listOf(Field.ALBUMARTIST, Field.GENRE, Field.YEAR, Field.NUMBER, Field.DISC, Field.COMPOSER, Field.PUBLISHER).forEach { Fact(it.label, it.show(t)) }
        if (j != null) {
            Fact("Comment", j.text("comment"))
            Fact("Codec", listOf(j.text("codec"), j.optInt("bitdepth").takeIf { it > 0 }?.let { "$it bit" }, when (j.optInt("channels")) { 0 -> null; 1 -> "mono"; 2 -> "stereo"; else -> "${j.optInt("channels")} channels" }).filterNotNull().filter(String::isNotEmpty).joinToString())
            if (!j.isNull("rg_track_gain")) Fact("ReplayGain", "%+.1f dB".format(j.getDouble("rg_track_gain")))
        }
        Divider()
        if (Prefs.ratings) Fact("Rating", if (t.rating > 0) "★".repeat(t.rating) else "none")
        Fact("Plays", "${t.plays}")
        Fact("Last played", Field.LASTPLAYED.show(t).ifEmpty { "never" })
        Fact("Added", Field.ADDED.show(t))
        val most = months.maxOfOrNull { it.getInt("plays") } ?: 0
        months.takeLast(12).forEach { m ->
            Row(Modifier.padding(horizontal = 24.dp, vertical = 3.dp), verticalAlignment = Alignment.CenterVertically) {
                Line(monthName(m.getString("month")), Modifier.width(118.dp), Fg2, 13)
                Share(m.getInt("plays") / most.toFloat(), Modifier.weight(1f), 6.dp)
                Line("${m.getInt("plays")}", Modifier.padding(start = 10.dp).width(34.dp), size = 13)
            }
        }
        Divider()
        Fact("File", t.file)
        Fact("Folder", t.folder)
        Fact("Size", megabytes(t.size))
        // tags of one's own; what is shown above and the lyrics are left out
        val tags = j?.optJSONObject("tags") ?: return@Sheet
        val known = setOf("TITLE", "ARTIST", "ALBUM", "ALBUMARTIST", "GENRE", "DATE", "YEAR", "TRACKNUMBER", "DISCNUMBER", "COMPOSER", "LABEL", "COMMENT")
        val own = tags.keys().asSequence().filter { it.uppercase() !in known && !it.uppercase().contains("LYRICS") }.sorted().toList()
        if (own.isNotEmpty()) {
            Divider()
            own.forEach { k -> Fact(k.lowercase().replaceFirstChar(Char::uppercase), (tags.opt(k) as? JSONArray)?.let { a -> List(a.length()) { a.optString(it) }.joinToString("; ") } ?: tags.optString(k)) }
        }
    }
}

fun monthName(m: String): String = try {
    java.time.YearMonth.parse(m).format(java.time.format.DateTimeFormatter.ofPattern("MMM yyyy"))
} catch (_: java.time.DateTimeException) { m }
