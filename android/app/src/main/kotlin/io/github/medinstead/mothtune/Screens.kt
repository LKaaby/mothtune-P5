package io.github.medinstead.mothtune

import androidx.activity.compose.BackHandler
import androidx.compose.animation.*
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject

/** Ways from anywhere to a certain page. */
object Nav {
    var panel by mutableStateOf<Panel?>(null)
    var folder by mutableStateOf<String?>(null)
    /** The page open in the search panel: an artist, an album, … by kind and name. */
    var group by mutableStateOf<Pair<Field, String>?>(null)
    var recap by mutableStateOf(false)
    /** Ask the Settings panel to open its Cloud sync page (from the Stats header button). */
    var openSyncSettings by mutableStateOf(false)
    /** The same for the Backup page (from the empty folder list of a new installation). */
    var openBackup by mutableStateOf(false)

    fun go(p: Panel) { if (p in Prefs.panels) panel = p else Model.message = "The panel “${p.label}” is hidden in the settings." }
    fun folder(path: String) { folder = path; go(Panel.FOLDERS) }
    fun group(kind: Field, name: String) { group = kind to name; go(Panel.SEARCH) }
}

/** Pages slide in from the side they lie on: [depth] tells which. */
@Composable
fun <T> Pages(page: T, depth: (T) -> Int, content: @Composable (T) -> Unit) {
    val holder = rememberSaveableStateHolder()
    AnimatedContent(page, Modifier.fillMaxSize(), {
        val d = if (depth(targetState) >= depth(initialState)) 1 else -1
        (slideInHorizontally(smooth()) { d * it / 4 } + fadeIn(smooth(240))) togetherWith (slideOutHorizontally(smooth()) { -d * it / 4 } + fadeOut(smooth(160)))
    }, label = "page") { p ->
        // a page on its way out no longer reacts to "back"
        CompositionLocalProvider(LocalActive provides (LocalActive.current && p == page)) { holder.SaveableStateProvider("$p") { content(p) } }
    }
}

// ---------------------------------------------------------------------- queue

@Composable
fun QueueScreen() {
    val c = LocalContext.current
    val q = Model.queue
    val p = Model.player
    var sheet by remember { mutableStateOf("") }
    val state = rememberLazyListState()
    val scope = rememberCoroutineScope()
    val now = q.indexOfFirst { it.id == p.entry }
    var placed by remember { mutableStateOf(false) }
    LaunchedEffect(now >= 0) { if (now >= 0 && !placed) { placed = true; state.scrollToItem((now - 2).coerceAtLeast(0)) } }
    fun place(l: List<Item>, at: Int) = Model.act("queue.move", "ids" to l.map { it.key }.json(), "to" to at)
    Column {
        val left = q.drop(now.coerceAtLeast(0)).sumOf { it.track.duration }
        Header("Queue", sub = if (q.isEmpty()) null else "${if (now >= 0) "${now + 1} of " else ""}${count(q.size)} · ${clock(left)} left") {
            val away by remember(now) { derivedStateOf { now >= 0 && state.layoutInfo.visibleItemsInfo.let { v -> v.isNotEmpty() && v.none { it.index == now } } } }
            AnimatedVisibility(away, enter = scaleIn(bouncy()) + fadeIn(), exit = scaleOut() + fadeOut()) { IcButton(R.drawable.ic_disc, "Show the current track", LocalAccent.current) { scope.launch { state.animateScrollToItem((now - 2).coerceAtLeast(0)) } } }
            if (q.isNotEmpty()) IcButton(R.drawable.ic_playlist_add, "Save as playlist") { sheet = "playlist" }
            IcButton(R.drawable.ic_more, "Queue menu") { sheet = "menu" }
        }
        if (q.isEmpty()) Empty("The queue is empty. Tap a track anywhere to fill it.", "Saved queues") { sheet = "sessions" }
        else TrackList(
            remember(q) { q.mapIndexed { i, it -> Item(it.id, it.track, it.played, i) } }, state = state, current = p.entry, sub = Place.QUEUE_SUB, progress = true,
            extras = listOf(
                Extra("Move to play next", R.drawable.ic_next) { l -> place(l, now + 1) },
                Extra("Move to the top", R.drawable.ic_up) { l -> place(l, 0) },
                Extra("Move to the end", R.drawable.ic_down) { l -> place(l, q.size) },
                Extra("Remove from queue", R.drawable.ic_close) { l -> Model.act("queue.remove", "ids" to l.map { it.key }.json()) },
                Extra("Remove everything below", R.drawable.ic_delete, true) { l -> val at = q.indexOfFirst { it.id == l[0].key }; if (at >= 0) Model.act("queue.remove", "ids" to q.drop(at + 1).map { it.id }.json()) },
            ),
            // the engine counts the target position before the entry is taken out
            move = { it, from, to -> place(listOf(it), if (to > from) to + 1 else to) },
        ) { l, i -> Model.playEntry(c, l[i].key) }
    }
    val close = { sheet = "" }
    when (sheet) {
        "menu" -> Sheet("Queue", close, if (q.isEmpty()) "" else "${count(q.size)} · ${clock(q.sumOf { it.track.duration })}") {
            if (q.isNotEmpty()) {
                Choice("Save as playlist…", R.drawable.ic_playlist_add, stay = true) { sheet = "playlist" }
                Choice("Keep as saved queue…", R.drawable.ic_save, stay = true) { sheet = "save" }
            }
            Choice("Saved queues…", R.drawable.ic_calendar, stay = true) { sheet = "sessions" }
            if (q.isNotEmpty()) {
                Divider()
                Choice("Sort what is coming…", R.drawable.ic_sort, stay = true) { sheet = "sort" }
                Choice("Mix what is coming", R.drawable.ic_shuffle) { Model.arrangeRest { it.shuffled() } }
                Choice("Turn round what is coming", R.drawable.ic_repeat) { Model.arrangeRest { it.reversed() } }
                Divider()
                Choice("Remove duplicates", R.drawable.ic_copy) {
                    // the current entry stays in any case
                    val seen = hashSetOf(p.track)
                    val twice = q.filter { it.id != p.entry && !seen.add(it.track.id) }
                    if (twice.isEmpty()) Model.message = "There are no duplicates" else Model.act("queue.remove", "ids" to twice.map { it.id }.json()) { Model.message = "Removed ${twice.size}" }
                }
                Choice("Remove played tracks", R.drawable.ic_check) { Model.act("queue.clearPlayed") }
                Choice("Remove what is coming", R.drawable.ic_down) { Model.act("queue.remove", "ids" to q.drop(now + 1).map { it.id }.json()) }
                Choice("Clear queue", R.drawable.ic_delete) { Model.act("queue.clear") }
            }
        }
        "sort" -> SortSheet(Order(), close, Sort.entries - Sort.DEFAULT) { o ->
            Model.arrangeRest { rest ->
                val by = rest.groupByTo(HashMap()) { it.track.id }
                rest.map { it.track }.distinct().inOrder(o).flatMap { by.getValue(it.id) }
            }
            sheet = ""
        }
        "playlist" -> AddToPlaylist(q.map { it.track }, close)
        "save" -> AskName("Save queue", "", close) { Model.act("queue.saveSession", "name" to it) { Model.message = "Queue saved" } }
        "sessions" -> Sessions(close)
    }
}

@Composable
private fun Sessions(close: () -> Unit) {
    var list by remember { mutableStateOf<List<JSONObject>?>(null) }
    var turn by remember { mutableIntStateOf(0) }
    LaunchedEffect(turn) { list = (ask("queue.sessions") as? JSONArray)?.objects() ?: listOf() }
    Sheet("Saved queues", close) {
        val dismiss = LocalDismiss.current
        val l = list ?: return@Sheet
        if (l.isEmpty()) Line("Nothing yet. Replaced queues are kept here as well.", Modifier.padding(24.dp), Fg2)
        l.forEach { s ->
            Row(Modifier.fillMaxWidth().clickable { Model.act("queue.restoreSession", "id" to s.getLong("id")); dismiss() }.padding(start = 24.dp, end = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f).padding(vertical = 8.dp)) {
                    val date = java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.MEDIUM, java.text.DateFormat.SHORT).format(s.getLong("created_at") * 1000)
                    Line(s.text("name").ifEmpty { "Earlier queue" })
                    Line("${count(s.getInt("count"))} · $date", color = Fg2, size = 13)
                }
                IcButton(R.drawable.ic_add, "Add to the current queue", Fg2) { Model.act("queue.restoreSession", "id" to s.getLong("id"), "append" to true); dismiss() }
                IcButton(R.drawable.ic_close, "Delete", Fg2) { Model.act("queue.deleteSession", "id" to s.getLong("id")) { turn++ } }
            }
        }
    }
}

// -------------------------------------------------------------------- folders

private fun find(p: String, l: List<Dir>): Dir? = l.firstNotNullOfOrNull { if (it.path == p) it else if (p.startsWith(it.path + "/")) find(p, it.dirs) else null }

@Composable
fun FoldersScreen(addFolder: () -> Unit) {
    val top = Model.tree
    var path by rememberSaveable { mutableStateOf<String?>(null) }
    LaunchedEffect(Nav.folder, top) { Nav.folder?.let { if (top.isNotEmpty()) { path = it; Nav.folder = null } } }
    // with a single music folder there is nothing to choose at the top
    val only = top.singleOrNull()
    val here = (path?.let { find(it, top) } ?: only)?.path
    if (top.isEmpty()) Column {
        Header("Folders")
        if (Model.loaded) Empty("Choose the folders your music is in, on the phone and on the SD card.", "Add a music folder", addFolder, "Import a backup") { Nav.openBackup = true; Nav.go(Panel.SETTINGS) }
    } else Pages(here, { it?.length ?: 0 }) { p -> Folder(p?.let { find(it, top) }, top, only) { path = it } }
}

@Composable
private fun Folder(here: Dir?, top: List<Dir>, only: Dir?, open: (String?) -> Unit) {
    val c = LocalContext.current
    val up = here?.takeIf { it !== only }?.let { h -> { open(if (top.any { it === h }) null else h.path.substringBeforeLast('/')) } }
    BackHandler(up != null && LocalActive.current) { up?.invoke() }
    var menu by remember { mutableStateOf<Dir?>(null) }
    var sorting by remember { mutableStateOf(false) }
    val o = Prefs.folderOrder
    Column {
        Header(here?.name ?: "Folders", up, here?.let { d -> "${count(d.all.size)} · ${clock(d.all.sumOf { it.duration })}" }) {
            SortButton(o) { sorting = true }
            if (here != null) IcButton(R.drawable.ic_more, "Folder menu") { menu = here }
        }
        val dirs = remember(here, top, o, randomSeed) { (here?.dirs ?: top).groupsInOrder(o, { it.name }, { it.all }) }
        val tracks = remember(here, o, randomSeed) { here?.tracks.orEmpty().inOrder(o) }
        TrackList(
            remember(tracks) { tracks.items() },
            head = {
                if (here != null && here.all.isNotEmpty()) item(key = "buttons") { PlayButtons(here.name, if (here.dirs.isEmpty()) tracks else here.all) }
                items(dirs, { it.path }) { d ->
                    val root = if (here == null) (if (d.path.startsWith("/storage/emulated/")) "Phone · " else "SD card · ") else ""
                    val gone = here == null && Model.roots.any { it.path == d.path && !it.online }
                    OpenRow(R.drawable.ic_folder, d.name, root + if (gone) "not available" else count(d.all.size), { menu = d }, Modifier.animateItem()) { open(d.path) }
                }
            },
        ) { l, i -> Model.tapped(c, here!!.name, l.map { it.track }, i) }
    }
    if (sorting) SortSheet(o, { sorting = false }) { Prefs.folderOrder = it }
    menu?.let { d ->
        GroupMenu(d.name, d.all, { menu = null }) {
            Divider()
            Choice("Look for new files", R.drawable.ic_repeat) { Model.act("library.rescanFolder", "path" to d.path) }
            Choice("Copy path", R.drawable.ic_copy) { copy(c, d.path) }
        }
    }
}

// ------------------------------------------------------------------ playlists

suspend fun playlistTracks(id: Long): List<Track> =
    (ask("library.query", "scope" to params("kind" to "playlist", "id" to id)) as? JSONArray)?.let { a -> List(a.length()) { a.getLong(it) }.mapNotNull(Model.tracks::get) }.orEmpty()

@Composable
fun PlaylistsScreen() {
    var open by rememberSaveable { mutableStateOf<Long?>(null) }
    var menu by remember { mutableStateOf<Playlist?>(null) }
    val there = open?.takeIf { id -> Model.playlists.any { it.id == id } }
    Pages(there, { if (it == null) 0 else 1 }) { id ->
        val p = id?.let { x -> Model.playlists.find { it.id == x } }
        if (id == null) PlaylistList({ menu = it }) { open = it } else if (p != null) PlaylistPage(p, { open = null }) { menu = p }
    }
    menu?.let { PlaylistMenu(it) { menu = null } }
}

@Composable
private fun PlaylistList(menu: (Playlist) -> Unit, open: (Long) -> Unit) {
    var sheet by remember { mutableStateOf("") }
    val o = Prefs.playlistsOrder
    val list = remember(Model.playlists, o, randomSeed) {
        val by = Model.playlists.sortedBy { it.name.lowercase() }
        when (o.by) {
            Sort.DEFAULT -> Model.playlists
            Sort.NUMBER -> by.sortedBy { it.count }
            Sort.DURATION -> by.sortedBy { it.duration }
            Sort.ADDED -> by.sortedBy { it.created }
            Sort.LASTPLAYED -> by.sortedBy { it.updated }
            else -> by
        }.let { if (o.desc) it.reversed() else it }
    }
    Column {
        Header("Playlists", sub = if (list.isEmpty()) null else "${list.size}") {
            SortButton(o) { sheet = "sort" }
            IcButton(R.drawable.ic_add, "New playlist") { sheet = "new" }
        }
        if (list.isEmpty()) Empty("No playlists yet. You can also save the queue or a search as one.", "New playlist") { sheet = "new" }
        else LazyColumn(Modifier.fillMaxSize()) {
            items(list, { it.id }) { p ->
                var covers by remember(p.id) { mutableStateOf(listOf<Long>()) }
                LaunchedEffect(p.id, Model.revision) { covers = playlistTracks(p.id).asSequence().map { it.id }.take(4).toList() }
                val sub = if (p.smart) "Smart playlist" else "${count(p.count)} · ${clock(p.duration)}"
                OpenRow(if (p.smart) R.drawable.ic_filter else R.drawable.ic_list, p.name, sub, { menu(p) }, Modifier.animateItem(), if (covers.isEmpty()) null else { m -> Covers(covers, m) }) { open(p.id) }
            }
        }
    }
    if (sheet == "new") AskName("New playlist", "", { sheet = "" }) { Model.act("playlists.create", "name" to it) }
    if (sheet == "sort") SortSheet(o, { sheet = "" }, listOf(Sort.DEFAULT, Sort.TITLE, Sort.NUMBER, Sort.DURATION, Sort.ADDED, Sort.LASTPLAYED), {
        when (it) { Sort.DEFAULT -> "Own order"; Sort.TITLE -> "Name"; Sort.NUMBER -> "Number of tracks"; Sort.ADDED -> "Date created"; Sort.LASTPLAYED -> "Last changed"; else -> it.label }
    }) { Prefs.playlistsOrder = it }
}

@Composable
private fun PlaylistPage(p: Playlist, back: () -> Unit, menu: () -> Unit) {
    val c = LocalContext.current
    BackHandler(LocalActive.current, back)
    var tracks by remember(p.id) { mutableStateOf<List<Track>?>(null) }
    var sorting by remember { mutableStateOf(false) }
    LaunchedEffect(p.id, Model.revision) { tracks = playlistTracks(p.id) }
    val t = tracks
    val o = Prefs.playlistOrder
    // with entries missing on this phone, positions on screen are not those in the playlist
    val fixed = p.smart || p.missing > 0
    Column {
        Header(p.name, back, t?.let { l -> "${count(l.size)} · ${clock(l.sumOf { it.duration })}" + if (p.missing > 0) " · ${p.missing} not on this phone" else "" }) {
            SortButton(o) { sorting = true }
            IcButton(R.drawable.ic_more, "Playlist menu", click = menu)
        }
        if (t == null) return@Column
        if (t.isEmpty()) return@Column Empty(if (p.smart) "No track fits the conditions right now." else "Nothing in here yet. Add tracks from their menu.")
        val own = o == Order()
        val items = remember(t, o, randomSeed) {
            val all = t.items()
            if (own) all else { val by = all.groupByTo(HashMap()) { it.track.id }; t.distinct().inOrder(o).flatMap { by.getValue(it.id) } }
        }
        fun place(l: List<Item>, to: Int) = Model.act("playlists.move", "id" to p.id, "positions" to l.map { it.at.toLong() }.json(), "to" to to)
        TrackList(
            items,
            extras = if (fixed) listOf() else listOfNotNull(
                if (own) Extra("Move to the top", R.drawable.ic_up) { l -> place(l, 0) } else null,
                if (own) Extra("Move to the end", R.drawable.ic_down) { l -> place(l, t.size) } else null,
                Extra("Remove from playlist", R.drawable.ic_close) { l -> Model.act("playlists.remove", "id" to p.id, "positions" to l.map { it.at.toLong() }.json()) },
            ),
            move = if (fixed || !own) null else { _, from, to -> Model.act("playlists.move", "id" to p.id, "positions" to listOf(from.toLong()).json(), "to" to if (to > from) to + 1 else to) },
            head = {
                item(key = "buttons") { PlayButtons(p.name, items.map { it.track }) }
                if (p.description.isNotEmpty()) item(key = "about") { androidx.compose.material3.Text(p.description, Modifier.padding(horizontal = 16.dp, vertical = 6.dp), Fg2) }
            },
        ) { l, i -> Model.tapped(c, p.name, l.map { it.track }, i) }
    }
    if (sorting) SortSheet(o, { sorting = false }, name = { if (it == Sort.DEFAULT) "Own order" else it.label }) { Prefs.playlistOrder = it }
}

@Composable
private fun PlaylistMenu(m: Playlist, close: () -> Unit) {
    val c = LocalContext.current
    var tracks by remember(m.id) { mutableStateOf(listOf<Track>()) }
    var ask by remember(m.id) { mutableStateOf("") }
    LaunchedEffect(m.id) { tracks = playlistTracks(m.id) }
    when (ask) {
        "rename" -> AskName("Rename playlist", m.name, close) { Model.act("playlists.update", "id" to m.id, "name" to it) }
        "about" -> AskName("Description", m.description, close, "What is it for?") { Model.act("playlists.update", "id" to m.id, "description" to it) }
        "delete" -> Confirm("Delete “${m.name}”?", "It also disappears from your other devices with the next sync. The music files stay.", "Delete", close) { Model.act("playlists.delete", "id" to m.id) }
        else -> GroupMenu(m.name, tracks, close) {
            Divider()
            Choice("Rename…", R.drawable.ic_edit, stay = true) { ask = "rename" }
            Choice("Description…", R.drawable.ic_lyrics, stay = true) { ask = "about" }
            Choice("Duplicate", R.drawable.ic_copy) { Model.act("playlists.duplicate", "id" to m.id) }
            if (tracks.isNotEmpty()) Choice("Share as M3U file", R.drawable.ic_share) {
                val f = java.io.File(c.cacheDir, "share").apply { mkdirs() }.resolve(m.name.replace(Regex("[^\\p{L}\\p{N} _.-]"), "_") + ".m3u8")
                Model.act("playlists.exportM3u", "file_ids" to tracks.map { it.id }.json(), "path" to f.path, "relative" to false) { share(c, listOf(f), "audio/x-mpegurl") }
            }
            if (m.missing > 0) Choice("Forget the ${m.missing} missing tracks", R.drawable.ic_close) { Model.act("playlists.removeUnresolved", "id" to m.id) }
            Choice("Delete…", R.drawable.ic_delete, stay = true) { ask = "delete" }
        }
    }
}
