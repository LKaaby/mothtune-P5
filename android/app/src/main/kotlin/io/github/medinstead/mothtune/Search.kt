package io.github.medinstead.mothtune

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

private enum class Kind(val ways: List<Way>) {
    TEXT(listOf(Way.CONTAINS, Way.NOT_CONTAINS, Way.IS, Way.IS_NOT, Way.STARTS, Way.ENDS, Way.EMPTY, Way.NOT_EMPTY)),
    NUMBER(listOf(Way.GTE, Way.LTE, Way.EQ, Way.NE)), DATE(listOf(Way.IN_LAST, Way.NOT_IN_LAST)), YESNO(listOf(Way.YES, Way.NO)),
}

private enum class Way(val key: String, val label: String, val value: Boolean = true) {
    CONTAINS("contains", "contains"), NOT_CONTAINS("not_contains", "does not contain"), IS("is", "is"), IS_NOT("is_not", "is not"), STARTS("starts", "starts with"), ENDS("ends", "ends with"),
    EMPTY("empty", "is empty", false), NOT_EMPTY("not_empty", "is filled in", false), GTE("gte", "at least"), LTE("lte", "at most"), EQ("eq", "exactly"), NE("ne", "not"),
    IN_LAST("in_last", "in the last … days"), NOT_IN_LAST("not_in_last", "not in the last … days"), YES("true", "yes", false), NO("false", "no", false),
}

/** What can be searched by; [scale] turns what is typed into the engine's unit. */
private enum class By(val key: String, val label: String, val kind: Kind, val scale: Double = 1.0) {
    TITLE("title", "Title", Kind.TEXT), ARTIST("artist", "Artist", Kind.TEXT), ALBUM("album", "Album", Kind.TEXT), ALBUMARTIST("albumartist", "Album artist", Kind.TEXT), GENRE("genre", "Genre", Kind.TEXT),
    COMPOSER("composer", "Composer", Kind.TEXT), LABEL("label", "Label", Kind.TEXT), COMMENT("comment", "Comment", Kind.TEXT), FILENAME("filename", "File name", Kind.TEXT), FOLDER("folder", "Folder", Kind.TEXT),
    FORMAT("format", "Format", Kind.TEXT), YEAR("year", "Year", Kind.NUMBER), RATING("rating", "Rating", Kind.NUMBER), PLAYS("playcount", "Play count", Kind.NUMBER), MINUTES("duration", "Length in minutes", Kind.NUMBER, 60.0),
    BITRATE("bitrate", "Bitrate in kbps", Kind.NUMBER), DEPTH("bitdepth", "Bit depth", Kind.NUMBER), MEGABYTES("size", "Size in MB", Kind.NUMBER, 1048576.0), PLAYED("last_played", "Last played", Kind.DATE), ADDED("added", "Added", Kind.DATE),
    LYRICS("has_lyrics", "Has lyrics", Kind.YESNO), ARTWORK("has_artwork", "Has a cover", Kind.YESNO);

    val usable get() = this != RATING || Prefs.ratings
}

private data class Cond(val by: By, val way: Way, val value: String) {
    val text get() = when {
        by.kind == Kind.YESNO -> "${by.label}: ${way.label}"
        by.kind == Kind.DATE -> "${by.label} ${way.label.replace("…", value)}"
        !way.value -> "${by.label} ${way.label}"
        else -> "${by.label} ${way.label} $value"
    }

    fun json() = params("field" to by.key, "cmp" to way.key, "value" to if (by.kind == Kind.NUMBER) (value.replace(',', '.').toDoubleOrNull() ?: 0.0) * by.scale else value)
}

private val quick get() = listOfNotNull(
    if (Prefs.ratings) "Rated 4 or 5" to Cond(By.RATING, Way.GTE, "4") else null, "Never played" to Cond(By.PLAYS, Way.LTE, "0"), "Added this month" to Cond(By.ADDED, Way.IN_LAST, "30"),
    "Not heard for 90 days" to Cond(By.PLAYED, Way.NOT_IN_LAST, "90"), "Often played" to Cond(By.PLAYS, Way.GTE, "10"), "With lyrics" to Cond(By.LYRICS, Way.YES, ""), "FLAC" to Cond(By.FORMAT, Way.IS, "flac"),
    "Longer than 7 min" to Cond(By.MINUTES, Way.GTE, "7"), if (Prefs.ratings) "Not rated" to Cond(By.RATING, Way.LTE, "0") else null,
)

private val condSaver = listSaver<List<Cond>, String>({ l -> l.flatMap { listOf(it.by.name, it.way.name, it.value) } }, { l -> l.chunked(3).map { (b, w, v) -> Cond(By.valueOf(b), Way.valueOf(w), v) } })

private fun rule(text: String, scope: By?, conds: List<Cond>, any: Boolean): JSONObject? {
    val words = text.trim().split(Regex("\\s+")).filter(String::isNotEmpty)
    val typed = if (scope == null) listOf() else words.map { Cond(scope, Way.CONTAINS, it).json() }
    val own = conds.map(Cond::json)
    if (typed.isEmpty() && own.isEmpty()) return null
    val group = params("op" to if (any) "or" else "and", "items" to JSONArray(own))
    return params("op" to "and", "items" to JSONArray(if (own.isEmpty()) typed else typed + group))
}

@Composable
fun SearchScreen() {
    var kind by rememberSaveable { mutableStateOf<Field?>(null) }
    val g = Nav.group
    // "search", "list ARTIST", "page ARTIST name"
    val page = if (g != null) "page ${g.first} ${g.second}" else kind?.let { "list $it" } ?: "search"
    Pages(page, { if (it == "search") 0 else if (it.startsWith("list")) 1 else 2 }) { p ->
        val parts = p.split(' ', limit = 3)
        when (parts[0]) {
            "search" -> Finder { kind = it }
            "list" -> GroupList(Field.valueOf(parts[1])) { kind = null }
            else -> GroupPage(Field.valueOf(parts[1]), parts[2]) { Nav.group = null }
        }
    }
}

@Composable
private fun Finder(browse: (Field) -> Unit) {
    val c = LocalContext.current
    val keys = LocalFocusManager.current
    var text by rememberSaveable { mutableStateOf("") }
    var scope by rememberSaveable { mutableStateOf<By?>(null) }
    var conds by rememberSaveable(stateSaver = condSaver) { mutableStateOf(listOf()) }
    var any by rememberSaveable { mutableStateOf(false) }
    var found by remember { mutableStateOf<List<Track>?>(null) }
    var sheet by remember { mutableStateOf("") }
    var tools by rememberSaveable { mutableStateOf(false) }
    val o = Prefs.searchOrder
    val idle = text.isBlank() && conds.isEmpty()
    BackHandler((!idle || tools) && LocalActive.current) { if (idle) tools = false else { text = ""; conds = listOf() } }
    LaunchedEffect(text, scope, conds, any, Model.revision) {
        if (idle) { found = null; return@LaunchedEffect }
        delay(150)
        val filter = rule(text, scope, conds, any)
        found = (ask("library.query", "text" to if (scope == null) text else "", "scope" to params("kind" to "all"), "filter" to filter) as? JSONArray)?.let { a -> List(a.length()) { a.getLong(it) }.mapNotNull(Model.tracks::get) }.orEmpty()
    }
    fun remember() { val t = text.trim(); if (t.length > 1) Prefs.recent = (listOf(t) + (Prefs.recent - t)).take(12) }

    Column {
        Row(Modifier.padding(start = 12.dp, end = 4.dp, top = 6.dp), verticalAlignment = Alignment.CenterVertically) {
            OutlinedTextField(
                text, { text = it.replace("\n", "") }, Modifier.weight(1f), singleLine = true, shape = androidx.compose.foundation.shape.CircleShape,
                placeholder = { Text(scope?.let { "Search in: ${it.label.lowercase()}" } ?: "Title, artist, album, file name…", maxLines = 1) },
                leadingIcon = { Ic(R.drawable.ic_search, null, tint = Fg2) },
                trailingIcon = if (text.isEmpty()) null else { { IcButton(R.drawable.ic_close, "Clear", Fg2) { text = "" } } },
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search), keyboardActions = KeyboardActions(onSearch = { remember(); keys.clearFocus() }),
            )
            IcButton(R.drawable.ic_tune, "Advanced search", if (tools || conds.isNotEmpty() || scope != null) LocalAccent.current else Fg) { tools = !tools }
        }
        AnimatedVisibility(tools) {
            Column {
                Line("Search in", Modifier.padding(start = 20.dp, top = 8.dp), Fg3, 12, true)
                Pills {
                    Pill("Everything", on = scope == null) { scope = null }
                    listOf(By.TITLE, By.ARTIST, By.ALBUM, By.GENRE, By.COMPOSER, By.COMMENT, By.FILENAME, By.FOLDER).forEach { b -> Pill(b.label, on = scope == b) { scope = b } }
                }
                Line("Only tracks that are…", Modifier.padding(start = 20.dp, top = 6.dp), Fg3, 12, true)
                Pills { quick.forEach { (name, q) -> Pill(name, on = q in conds) { conds = if (q in conds) conds - q else conds + q } } }
            }
        }
        if (tools || conds.isNotEmpty()) Pills(Modifier.padding(top = 4.dp)) {
            Pill("Filter", R.drawable.ic_add) { keys.clearFocus(); sheet = "filter" }
            if (conds.size > 1) Pill(if (any) "Any fits" else "All fit") { any = !any }
            conds.forEach { x -> Pill(x.text, R.drawable.ic_close, true) { conds = conds - x } }
        }
        val list = found
        if (idle) Start(browse) { text = it }
        else if (list != null) {
            val sorted = remember(list, o, randomSeed) { list.inOrder(o) }
            Row(Modifier.fillMaxWidth().padding(start = 20.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                Line(if (sorted.isEmpty()) "No matches" else "${count(sorted.size)} · ${clock(sorted.sumOf { it.duration })}", Modifier.weight(1f), Fg2, 13)
                if (sorted.isNotEmpty()) {
                    IcButton(R.drawable.ic_playlist_add, "Save as playlist") { keys.clearFocus(); sheet = "save" }
                    SortButton(o) { keys.clearFocus(); sheet = "sort" }
                    IcButton(R.drawable.ic_more, "More with these results") { keys.clearFocus(); sheet = "menu" }
                }
            }
            val label = text.trim().ifEmpty { "Search" }
            // artists and albums called like that come first
            val pages by produceState(listOf<Group>(), list, text) {
                value = if (text.trim().length < 2) listOf() else withContext(Dispatchers.Default) {
                    listOf(Field.ARTIST, Field.ALBUM, Field.GENRE).flatMap { k -> groups(list, k).filter { it.name.contains(text.trim(), true) }.sortedByDescending { it.tracks.size }.take(3) }
                }
            }
            TrackList(
                remember(sorted) { sorted.items() }, Modifier.weight(1f),
                head = {
                    if (sorted.isNotEmpty()) item(key = "buttons") { PlayButtons(label, sorted) }
                    if (pages.isNotEmpty()) item(key = "pages") { Pills { pages.forEach { g -> Pill(g.name, groupIcon(g.kind)) { remember(); keys.clearFocus(); Nav.group(g.kind, g.name) } } } }
                },
            ) { l, i -> remember(); keys.clearFocus(); Model.tapped(c, label, l.map { it.track }, i) }
        }
    }
    val list = found.orEmpty().inOrder(o)
    val close = { sheet = "" }
    when (sheet) {
        "filter" -> FilterSheet(close) { conds = conds + it }
        "sort" -> SortSheet(o, close) { Prefs.searchOrder = it }
        "menu" -> GroupMenu(text.trim().ifEmpty { "Search results" }, list, close)
        "save" -> Sheet("Save this search", close) {
            Choice("As a playlist with these ${list.size} tracks…", R.drawable.ic_list, stay = true) { sheet = "save list" }
            Choice("As a smart playlist that keeps itself up to date…", R.drawable.ic_filter, stay = true) { sheet = "save smart" }
        }
        "save list" -> AskName("New playlist", text.trim(), close) { n -> Model.act("playlists.create", "name" to n, "file_ids" to list.map { it.id }.json()) { Model.message = "Saved as “$n”" } }
        "save smart" -> AskName("New smart playlist", text.trim(), close) { n ->
            val typed = text.trim().split(Regex("\\s+")).filter(String::isNotEmpty)
            val filter = rule(if (scope == null) "" else text, scope, conds, any) ?: params("op" to "and", "items" to JSONArray())
            // the search ignores accents, the engine keeps its search text without them
            if (scope == null) typed.forEach { w -> filter.getJSONArray("items").put(params("field" to "any", "cmp" to "contains", "value" to java.text.Normalizer.normalize(w, java.text.Normalizer.Form.NFD).replace(Regex("\\p{M}+"), ""))) }
            val sort = JSONArray().put(params("field" to o.by.key, "desc" to o.desc))
            Model.act("playlists.create", "name" to n, "kind" to "smart", "rule" to params("filter" to filter, "sort" to sort)) { Model.message = "Saved as “$n”" }
        }
    }
}

/** Before anything is typed: earlier searches and the ways into the library. */
@Composable
private fun Start(browse: (Field) -> Unit, again: (String) -> Unit) = Column(Modifier.verticalScroll(rememberScrollState()).padding(top = 12.dp, bottom = 16.dp)) {
    val c = LocalContext.current
    if (Prefs.recent.isNotEmpty()) {
        Row(Modifier.padding(start = 20.dp, end = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Line("Recent searches", Modifier.weight(1f), Fg3, 12, true)
            Line("Clear", Modifier.clickable { Prefs.recent = listOf() }.padding(12.dp), Fg2, 13)
        }
        Pills { Prefs.recent.forEach { r -> Pill(r) { again(r) } } }
        Spacer(Modifier.height(10.dp))
    }
    Line("Browse", Modifier.padding(start = 20.dp, bottom = 4.dp), Fg3, 12, true)
    groupKinds.forEach { k -> OpenRow(groupIcon(k), k.label + "s", "") { browse(k) } }
    val all = Model.tracks
    val mixes = remember(all) {
        val here = all.values.filter { it.available }
        val month = System.currentTimeMillis() / 1000 - 30 * 86400
        listOf(
            Triple("Recently added", R.drawable.ic_calendar, here.sortedByDescending { it.added }.take(100)),
            Triple("Never played", R.drawable.ic_note, here.filter { it.plays == 0 }),
            Triple("Forgotten favourites", R.drawable.ic_star, here.filter { it.plays >= 3 && it.lastPlayed < month }.sortedByDescending { it.plays }.take(100)),
            Triple("Everything, shuffled", R.drawable.ic_shuffle, here),
        ).filter { it.third.isNotEmpty() }
    }
    if (mixes.isNotEmpty()) Line("Play right away", Modifier.padding(start = 20.dp, top = 14.dp, bottom = 4.dp), Fg3, 12, true)
    mixes.forEach { (n, icon, l) -> OpenRow(icon, n, count(l.size)) { Model.play(c, n, l, shuffle = n.startsWith("Every") || n.startsWith("Never")) } }
}

@Composable
private fun FilterSheet(close: () -> Unit, add: (Cond) -> Unit) = Sheet("Add a filter", close) {
    val dismiss = LocalDismiss.current
    var by by remember { mutableStateOf<By?>(null) }
    val b = by
    if (b == null) {
        By.entries.filter { it.usable }.forEach { x -> Choice(x.label, stay = true) { by = x } }
        return@Sheet
    }
    var way by remember(b) { mutableStateOf(b.kind.ways[0]) }
    var value by remember(b) { mutableStateOf("") }
    Column {
        Row(Modifier.padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically) { IcButton(R.drawable.ic_back, "Other field") { by = null }; Line(b.label, bold = true) }
        Pills { b.kind.ways.forEach { w -> Pill(w.label, on = w == way) { way = w } } }
        fun done() { add(Cond(b, way, value.trim())); dismiss() }
        val ok = !way.value || if (b.kind == Kind.TEXT) value.isNotBlank() else value.replace(',', '.').toDoubleOrNull() != null
        if (way.value) OutlinedTextField(
            value, { value = it }, Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 8.dp), singleLine = true, label = { Text(if (b.kind == Kind.DATE) "Days" else b.label) },
            keyboardOptions = KeyboardOptions(keyboardType = if (b.kind == Kind.TEXT) KeyboardType.Text else KeyboardType.Decimal, imeAction = ImeAction.Done), keyboardActions = KeyboardActions(onDone = { if (ok) done() }),
        )
        // values there are, to choose from
        val field = when (b) { By.ARTIST -> Field.ARTIST; By.ALBUM -> Field.ALBUM; By.ALBUMARTIST -> Field.ALBUMARTIST; By.GENRE -> Field.GENRE; By.COMPOSER -> Field.COMPOSER; else -> null }
        val known by produceState(listOf<String>(), b) {
            this.value = withContext(Dispatchers.Default) {
                if (b == By.FORMAT) Model.tracks.values.groupingBy { it.format }.eachCount().entries.sortedByDescending { it.value }.map { it.key }
                else field?.let { f -> groups(Model.tracks.values, f).sortedByDescending { it.tracks.size }.map { it.name } }.orEmpty()
            }
        }
        if (way.value && known.isNotEmpty()) Pills { known.filter { it.contains(value, true) }.take(20).forEach { k -> Pill(k, on = k == value) { value = k } } }
        Row(Modifier.padding(horizontal = 24.dp, vertical = 10.dp)) { Pill("Add", R.drawable.ic_check, ok, Modifier.fillMaxWidth()) { if (ok) done() } }
    }
}

@Composable
private fun GroupList(kind: Field, back: () -> Unit) {
    BackHandler(LocalActive.current, back)
    var sorting by remember { mutableStateOf(false) }
    var menu by remember { mutableStateOf<Group?>(null) }
    val o = Prefs.groupsOrder
    val list by produceState<List<Group>?>(null, Model.tracks, kind, o, randomSeed) { value = withContext(Dispatchers.Default) { groups(Model.tracks.values, kind).groupsInOrder(o, { it.name }, { it.tracks }) } }
    Column {
        Header(kind.label + "s", back, list?.let { "${it.size}" }) { SortButton(if (o.by == Sort.TITLE && !o.desc) Order() else o) { sorting = true } }
        val l = list ?: return@Column
        if (l.isEmpty()) return@Column Empty("None of your files says anything about this.")
        LazyColumn(Modifier.fillMaxSize()) {
            items(l, { it.name }) { g ->
                val sub = listOf(if (kind == Field.ALBUM) names(g.tracks[0].albumArtist.ifEmpty { g.tracks[0].artist }) else "", count(g.tracks.size)).filter(String::isNotEmpty).joinToString(" · ")
                OpenRow(groupIcon(kind), g.name, sub, { menu = g }, Modifier.animateItem(), { m -> Cover(g.tracks[0].id, m) }) { Nav.group = kind to g.name }
            }
        }
    }
    if (sorting) SortSheet(o, { sorting = false }, listOf(Sort.TITLE, Sort.NUMBER, Sort.DURATION, Sort.PLAYS, Sort.LASTPLAYED, Sort.ADDED, Sort.RATING, Sort.YEAR, Sort.RANDOM), {
        when (it) { Sort.TITLE -> "Name"; Sort.NUMBER -> "Number of tracks"; Sort.RATING -> "Average rating"; else -> it.label }
    }) { Prefs.groupsOrder = it }
    menu?.let { GroupMenu(it.name, it.tracks, { menu = null }) }
}

@Composable
private fun GroupPage(kind: Field, name: String, back: () -> Unit) {
    val c = LocalContext.current
    BackHandler(LocalActive.current, back)
    var sheet by remember { mutableStateOf("") }
    val o = Prefs.groupOrder
    val all = remember(Model.tracks, kind, name) { Model.tracks.values.filter { t -> groupNames(t, kind).any { it.equals(name, true) } } }
    val tracks = remember(all, o, randomSeed) { all.inOrder(o) }
    val albums = remember(all) { if (kind == Field.ALBUM) listOf() else groups(all, Field.ALBUM).sortedByDescending { it.tracks.maxOf { t -> t.year } } }
    Column {
        Header(name, back, "${kind.label} · ${count(all.size)} · ${clock(all.sumOf { it.duration })}") {
            SortButton(o) { sheet = "sort" }
            IcButton(R.drawable.ic_more, "Menu") { sheet = "menu" }
        }
        TrackList(
            remember(tracks) { tracks.items() },
            head = {
                if (tracks.isNotEmpty()) item(key = "buttons") { PlayButtons(name, tracks) }
                if (albums.isNotEmpty()) item(key = "albums") { Pills { albums.take(30).forEach { a -> Pill(a.name, R.drawable.ic_disc) { Nav.group = Field.ALBUM to a.name } } } }
            },
        ) { l, i -> Model.tapped(c, name, l.map { it.track }, i) }
    }
    if (sheet == "sort") SortSheet(o, { sheet = "" }) { Prefs.groupOrder = it }
    if (sheet == "menu") GroupMenu(name, tracks, { sheet = "" })
}
