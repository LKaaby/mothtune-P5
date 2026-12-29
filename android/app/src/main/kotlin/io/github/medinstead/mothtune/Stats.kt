package io.github.medinstead.mothtune

import android.graphics.Bitmap
import androidx.activity.compose.BackHandler
import androidx.compose.animation.*
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.*
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.File
import java.time.DayOfWeek
import java.time.LocalDate
import java.time.YearMonth
import java.time.format.DateTimeFormatter
import java.time.format.TextStyle
import java.util.Locale

private fun span(seconds: Double): String { val s = seconds.toLong(); return if (s >= 3600) "${s / 3600} h ${s / 60 % 60} min" else "${s / 60} min" }

class Slot(val label: String, val name: String, val value: Int, val note: String = "")

/** Days or months without a play are missing in the engine's answer; the chart needs them. */
private fun slots(d: JSONObject, from: LocalDate?, to: LocalDate): List<Slot> {
    val by = d.getJSONArray("timeline").objects().associateBy { it.getString("key") }
    fun slot(key: String, label: String, name: String) = by[key].let { Slot(label, name, it?.optInt("plays") ?: 0, span(it?.optDouble("seconds") ?: 0.0)) }
    if (d.optString("timeline_unit") == "day" && from != null) {
        val f = DateTimeFormatter.ofPattern("d MMM")
        return generateSequence(from) { it.plusDays(1) }.takeWhile { it <= to }.map { slot("$it", "${it.dayOfMonth}", f.format(it)) }.toList()
    }
    val first = from?.let(YearMonth::from) ?: by.keys.minOrNull()?.let { try { YearMonth.parse(it) } catch (_: java.time.DateTimeException) { null } } ?: return listOf()
    return generateSequence(first) { it.plusMonths(1) }.takeWhile { it <= YearMonth.from(to) }.map { slot("$it", it.format(DateTimeFormatter.ofPattern("MMM")), it.format(DateTimeFormatter.ofPattern("MMMM yyyy"))) }.toList().takeLast(36)
}

private fun hours(d: JSONObject): List<Slot> {
    val n = IntArray(24)
    d.getJSONArray("habits").let { a -> for (i in 0 until a.length()) a.getJSONArray(i).let { n[it.getInt(1)] += it.getInt(2) } }
    return n.mapIndexed { h, v -> Slot("$h", "%d:00 to %d:00".format(h, (h + 1) % 24), v) }
}

private fun weekdays(d: JSONObject): List<Slot> {
    val n = IntArray(7)
    // Sunday is 0
    d.getJSONArray("habits").let { a -> for (i in 0 until a.length()) a.getJSONArray(i).let { n[(it.getInt(0) + 6) % 7] += it.getInt(2) } }
    return DayOfWeek.entries.mapIndexed { i, w -> Slot(w.getDisplayName(TextStyle.SHORT, Locale.getDefault()), w.getDisplayName(TextStyle.FULL, Locale.getDefault()), n[i]) }
}

/** Plays per day, month or hour. Tapping or sliding over it tells the exact number; otherwise it names the peak. */
@Composable
fun Chart(title: String, slots: List<Slot>, inset: androidx.compose.ui.unit.Dp = 16.dp) {
    if (slots.none { it.value > 0 }) return
    var chosen by remember(slots) { mutableStateOf<Int?>(null) }
    var start by remember(slots) { mutableStateOf(!Prefs.motion) }
    LaunchedEffect(slots) { start = true }
    val grow by animateFloatAsState(if (start) 1f else 0f, smooth(650), label = "grow")
    val accent = LocalAccent.current
    val most = slots.maxOf { it.value }
    val shown = chosen?.let(slots::getOrNull)
    val peak = slots.maxBy { it.value }
    Column(Modifier.padding(horizontal = inset, vertical = 8.dp).background(Glass, RoundedCornerShape(14.dp)).padding(14.dp)) {
        Line(title, bold = true)
        Line((shown ?: peak).let { s -> (if (shown == null) "Most: " else "") + "${s.name}, ${if (s.value == 1) "1 play" else "${s.value} plays"}" + if (s.note.isNotEmpty()) " (${s.note})" else "" }, color = Fg2, size = 13)
        Spacer(Modifier.height(10.dp))
        Canvas(
            Modifier.fillMaxWidth().height(96.dp).semantics { contentDescription = "$title. Most: ${peak.name}, ${peak.value} plays" }
                .pointerInput(slots) { detectTapGestures { p -> val i = (p.x / size.width * slots.size).toInt().coerceIn(slots.indices); chosen = if (chosen == i) null else i } },
        ) {
            val step = size.width / slots.size
            val gap = 2.dp.toPx().coerceAtMost(step * .3f)
            val w = (step - gap).coerceAtMost(26.dp.toPx())
            val r = CornerRadius(minOf(4.dp.toPx(), w / 2))
            slots.forEachIndexed { i, s ->
                val x = i * step + (step - w) / 2
                val h = if (s.value == 0) 0f else (size.height * s.value / most * grow).coerceAtLeast(3.dp.toPx())
                val path = Path().apply { addRoundRect(androidx.compose.ui.geometry.RoundRect(x, size.height - h, x + w, size.height, r, r, CornerRadius.Zero, CornerRadius.Zero)) }
                drawPath(path, if (chosen == null || chosen == i) accent else accent.copy(alpha = .35f))
            }
            drawLine(Color(0x33FFFFFF), Offset(0f, size.height), Offset(size.width, size.height), 1.dp.toPx())
        }
        // about six labels at most, however many bars there are
        val every = (slots.size + 5) / 6
        Row(Modifier.fillMaxWidth().padding(top = 4.dp)) {
            if (slots.size <= 7) slots.forEach { Line(it.label, Modifier.weight(1f), Fg3, 11, align = TextAlign.Center) }
            else slots.chunked(every).forEach { Line(it[0].label, Modifier.weight(it.size.toFloat()), Fg3, 11) }
        }
    }
}

private enum class Top(val label: String, val key: String) { TRACKS("Tracks", "top_tracks"), ARTISTS("Artists", "top_artists"), GENRES("Genres", "top_genres"), FOLDERS("Folders", "top_folders") }

@Composable
fun StatsScreen() {
    val c = LocalContext.current
    val today = LocalDate.now()
    val first = today.withDayOfMonth(1)
    val periods = listOf(
        "This month" to (first to today), "7 days" to (today.minusDays(6) to today), "Last month" to (first.minusMonths(1) to first.minusDays(1)),
        "This year" to (today.withDayOfYear(1) to today), "Last year" to (today.withDayOfYear(1).minusYears(1) to today.withDayOfYear(1).minusDays(1)), "All time" to null,
    )
    var period by rememberSaveable { mutableIntStateOf(0) }
    var top by rememberSaveable { mutableStateOf(Top.TRACKS) }
    var bySeconds by rememberSaveable { mutableStateOf(false) }
    var data by remember { mutableStateOf<Pair<Int, JSONObject>?>(null) }
    var menu by remember { mutableStateOf<Track?>(null) }
    LaunchedEffect(period, Model.revision, today) {
        val r = periods[period].second
        (ask("stats.overview", "top" to 50, "range" to r?.let { params("from" to it.first.toString(), "to" to it.second.toString()) }) as? JSONObject)?.let { data = period to it }
    }
    Column {
        val sync = Model.sync
        val syncReady = sync?.optBoolean("configured") == true && sync.optBoolean("signed_in")
        val syncing = sync?.optBoolean("running") == true
        Header("Stats") {
            Pill(if (syncing) "Syncing…" else "Sync", R.drawable.ic_repeat, on = syncing) {
                if (syncing) return@Pill
                if (syncReady) Model.syncNow()
                else if (Panel.SETTINGS in Prefs.panels) {
                    Nav.openSyncSettings = true
                    Nav.go(Panel.SETTINGS)
                } else Model.message = "Show the Settings panel to set up cloud sync."
            }
            Spacer(Modifier.width(8.dp))
            Pill("Recap", R.drawable.ic_star, true) { Nav.recap = true }
        }
        Pills { periods.forEachIndexed { i, p -> Pill(p.first, on = i == period) { period = i } } }
        val (at, d) = data ?: return@Column
        val range = periods[at].second
        fun weight(r: JSONObject) = if (!bySeconds) r.getInt("plays").toDouble() else if (top == Top.TRACKS) r.getInt("plays") * r.optDouble("duration", 0.0) else r.optDouble("seconds", 0.0)
        val rows = remember(d, top, bySeconds) { d.getJSONArray(top.key).objects().sortedByDescending(::weight) }
        val most = rows.firstOrNull()?.let(::weight)?.coerceAtLeast(1.0) ?: 1.0
        // played on another device, maybe not on this phone
        val tracks = remember(d) { d.getJSONArray("top_tracks").objects().mapNotNull { Model.tracks[it.optLong("file_id")] } }
        LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(bottom = 16.dp)) {
            item(key = "tiles") {
                Row(Modifier.padding(16.dp, 12.dp, 16.dp, 6.dp), Arrangement.spacedBy(10.dp)) {
                    Tile("${d.getLong("plays")}", "plays", Modifier.weight(1f))
                    Tile(span(d.getDouble("seconds")), "listened", Modifier.weight(1.4f))
                    Tile("${d.getLong("tracks")}", "tracks", Modifier.weight(1f))
                }
            }
            if (d.getLong("plays") == 0L) { item(key = "none") { Line("Nothing played in this time.", Modifier.padding(16.dp), Fg2) }; return@LazyColumn }
            item(key = "time") { Chart(if (d.optString("timeline_unit") == "day") "Plays per day" else "Plays per month", remember(d) { slots(d, range?.first, range?.second ?: today) }) }
            item(key = "hours") { Chart("Time of day", remember(d) { hours(d) }) }
            item(key = "week") { Chart("Days of the week", remember(d) { weekdays(d) }) }
            item(key = "choice") {
                Pills(Modifier.padding(top = 8.dp)) { Top.entries.forEach { t -> Pill(t.label, on = t == top) { top = t } } }
                Row(Modifier.padding(horizontal = 16.dp, vertical = 4.dp), Arrangement.spacedBy(8.dp), Alignment.CenterVertically) {
                    Pill(if (bySeconds) "By time" else "By plays", R.drawable.ic_sort) { bySeconds = !bySeconds }
                    Spacer(Modifier.weight(1f))
                    if (top == Top.TRACKS && tracks.isNotEmpty()) {
                        val label = "Most played, ${periods[at].first.lowercase()}"
                        Pill("Save", R.drawable.ic_playlist_add) { Model.act("playlists.create", "name" to label, "file_ids" to tracks.map { it.id }.json()) { Model.message = "Saved as “$label”" } }
                        Pill("Play", R.drawable.ic_play) { Model.play(c, label, tracks, shuffle = false) }
                    }
                }
            }
            itemsIndexed(rows, { _, r -> "$top " + r.optString("identity").ifEmpty { r.optString("name") } }) { i, r ->
                val id = r.optLong("file_id")
                val name = when (top) { Top.TRACKS -> r.name().ifEmpty { "Not on this phone" }; Top.FOLDERS -> r.getString("name").trimEnd('/').substringAfterLast('/'); else -> r.getString("name") }
                Row(
                    Modifier.animateItem().fillMaxWidth().combinedClickable(onLongClick = { menu = Model.tracks[id] }) {
                        when (top) {
                            Top.TRACKS -> Model.tracks[id]?.let { t -> Model.play(c, "Most played", tracks, tracks.indexOf(t)) }
                            Top.ARTISTS -> Nav.group(Field.ARTIST, name)
                            Top.GENRES -> Nav.group(Field.GENRE, name)
                            Top.FOLDERS -> Nav.folder(r.getString("name").trimEnd('/'))
                        }
                    }.padding(horizontal = 16.dp, vertical = 7.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Line("${i + 1}", Modifier.width(30.dp), Fg3, 14)
                    if (top == Top.TRACKS) { Cover(id, Modifier.size(42.dp).clip(RoundedCornerShape(6.dp))); Spacer(Modifier.width(12.dp)) }
                    Column(Modifier.weight(1f)) {
                        Line(name)
                        if (top == Top.TRACKS) Line(names(r.text("artist")), color = Fg2, size = 13)
                        Share((weight(r) / most).toFloat(), Modifier.padding(top = 4.dp))
                    }
                    Line(if (bySeconds) span(weight(r)) else "${r.getInt("plays")}", Modifier.padding(start = 12.dp), bold = true)
                }
            }
        }
    }
    menu?.let { TrackMenu(listOf(Item(it.id, it)), listOf()) { menu = null } }
}

@Composable
private fun Tile(value: String, label: String, modifier: Modifier) = Column(modifier.background(Glass, RoundedCornerShape(12.dp)).padding(12.dp)) {
    AnimatedContent(value, transitionSpec = { (slideInVertically(smooth()) { it / 2 } + fadeIn(smooth())) togetherWith fadeOut(smooth(120)) }, label = "tile") { Line(it, size = 18, bold = true) }
    Line(label, color = Fg2, size = 12)
}

// ---------------------------------------------------------------------- recap

/** A month or a year told in pages. */
@Composable
fun RecapScreen(close: () -> Unit) {
    val c = LocalContext.current
    val today = remember { LocalDate.now() }
    val thisMonth = remember(today) { YearMonth.from(today) }
    val initial = remember {
        val mode = Prefs.recapMode
        val yearly = when (mode) {
            RecapMode.AUTO -> today.monthValue == 12 || today.monthValue == 1
            RecapMode.MONTH -> false
            RecapMode.YEAR -> true
        }
        var month = YearMonth.from(today)
        var year = today.year
        if (mode == RecapMode.AUTO) {
            if (yearly && today.monthValue == 1) year-- else if (!yearly && today.dayOfMonth < 4) month = month.minusMonths(1)
        }
        Triple(yearly, month, year)
    }
    var yearly by rememberSaveable { mutableStateOf(initial.first) }
    var monthText by rememberSaveable { mutableStateOf(initial.second.toString()) }
    var year by rememberSaveable { mutableIntStateOf(initial.third) }
    val month = remember(monthText) { YearMonth.parse(monthText) }
    var d by remember { mutableStateOf<JSONObject?>(null) }
    var options by remember { mutableStateOf(false) }
    var picker by remember { mutableStateOf(false) }
    val from = if (yearly) LocalDate.of(year, 1, 1) else month.atDay(1)
    val to = if (yearly) from.plusYears(1).minusDays(1) else from.plusMonths(1).minusDays(1)
    val name = if (yearly) "$year" else month.format(DateTimeFormatter.ofPattern("MMMM yyyy"))
    val canEarlier = if (yearly) year > 1900 else month > YearMonth.of(1900, 1)
    val canLater = if (yearly) year < today.year else month < thisMonth
    BackHandler(onBack = close)
    LaunchedEffect(yearly, month, year, Model.revision) { d = null; d = ask("stats.recap", "range" to params("from" to "$from", "to" to "$to")) as? JSONObject }
    val accent = LocalAccent.current
    val layer = rememberGraphicsLayer()
    val scope = rememberCoroutineScope()
    Box(Modifier.fillMaxSize()) {
        Column(Modifier.fillMaxSize().background(Back).background(Brush.verticalGradient(listOf(accent.copy(alpha = .34f), Color.Transparent))).systemBarsPadding()) {
            Row(Modifier.fillMaxWidth().padding(4.dp), verticalAlignment = Alignment.CenterVertically) {
                IcButton(R.drawable.ic_close, "Close", click = close)
                Spacer(Modifier.weight(1f))
                Pill("Month", on = !yearly) {
                    if (yearly) {
                        val m = if (year == today.year) month.monthValue.coerceIn(1, today.monthValue) else month.monthValue
                        monthText = YearMonth.of(year, m).toString()
                    }
                    yearly = false
                }
                Spacer(Modifier.width(8.dp))
                Pill("Year", on = yearly) { if (!yearly) year = month.year; yearly = true }
                Spacer(Modifier.weight(1f))
                IcButton(R.drawable.ic_settings, "Recap settings") { options = true }
                IcButton(R.drawable.ic_share, "Share this page as a picture") {
                    scope.launch {
                        val b = layer.toImageBitmap().asAndroidBitmap()
                        val f = withContext(Dispatchers.IO) { File(c.cacheDir, "share").apply { mkdirs() }.resolve("mothtune-recap.png").also { f -> f.outputStream().use { b.compress(Bitmap.CompressFormat.PNG, 100, it) } } }
                        share(c, listOf(f), "image/png")
                    }
                }
            }
            Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                IcButton(R.drawable.ic_back, "Earlier", if (canEarlier) Fg else Fg3) {
                    if (canEarlier) { if (yearly) year-- else monthText = month.minusMonths(1).toString() }
                }
                Box(Modifier.weight(1f), Alignment.Center) {
                    Pill(name, R.drawable.ic_calendar) { picker = true }
                }
                IcButton(R.drawable.ic_play, "Later", if (canLater) Fg else Fg3, 20.dp) {
                    if (canLater) { if (yearly) year++ else monthText = month.plusMonths(1).toString() }
                }
            }
            val r = d
            if (r == null) return@Column
            if (r.getLong("plays") == 0L) { Empty("Nothing was played in $name."); return@Column }
            val available = remember(r) {
                listOfNotNull(
                    RecapPage.TIME, RecapPage.TRACKS, RecapPage.ARTISTS,
                    if (r.getJSONArray("top_genres").objects().any { it.getString("name") != "Unknown" }) RecapPage.GENRES else null,
                    if (r.getJSONArray("habits").length() > 0) RecapPage.HABITS else null,
                    RecapPage.NEW, RecapPage.SUMMARY,
                )
            }
            val pages = remember(r, Prefs.recapPages) {
                available.filter { it in Prefs.recapPages }.sortedBy { Prefs.recapPages.indexOf(it) }
            }
            if (pages.isEmpty()) { Empty("Choose at least one page in Recap settings.", "Recap settings") { options = true }; return@Column }
            val pager = rememberPagerState { pages.size }
            LaunchedEffect(pages.size) { if (pager.currentPage >= pages.size) pager.scrollToPage(0) }
            Row(Modifier.padding(horizontal = 20.dp, vertical = 6.dp), Arrangement.spacedBy(5.dp)) {
                pages.indices.forEach { i -> val on by animateFloatAsState(if (i <= pager.currentPage) 1f else .22f, smooth(), label = "dot"); Box(Modifier.weight(1f).height(3.dp).background(Color.White.copy(alpha = on), CircleShape)) }
            }
            HorizontalPager(pager, Modifier.weight(1f)) { i ->
                val off = (pager.currentPage - i) + pager.currentPageOffsetFraction
                Box(
                    Modifier.fillMaxSize().graphicsLayer { val s = 1 - kotlin.math.abs(off).coerceIn(0f, 1f) * .12f; scaleX = s; scaleY = s; alpha = 1 - kotlin.math.abs(off).coerceIn(0f, 1f) * .6f }
                        .then(if (i == pager.currentPage) Modifier.drawWithContent {
                            // what is shared: this page on its background
                            layer.record { drawRect(Back); drawRect(Brush.verticalGradient(listOf(accent.copy(alpha = .4f), accent.copy(alpha = .06f)))); this@drawWithContent.drawContent() }
                            drawContent()
                        } else Modifier),
                ) { CompositionLocalProvider(LocalActive provides (i == pager.settledPage)) { Page(pages[i].key, r, name, from, minOf(to, today)) } }
            }
        }
        if (options) Sheet("Recap settings", { options = false }) {
            Line("These also live in Settings → Recap.", Modifier.padding(horizontal = 24.dp, vertical = 6.dp), Fg2, 13)
            RecapOptions()
        }
        if (picker) RecapPicker(yearly, month, year, today, { picker = false }, { monthText = it.toString() }, { year = it })
    }
}

@Composable
private fun RecapPicker(yearly: Boolean, month: YearMonth, year: Int, today: LocalDate, close: () -> Unit, chooseMonth: (YearMonth) -> Unit, chooseYear: (Int) -> Unit) {
    if (yearly) {
        Sheet("Choose a year", close, "Any year from 1900 to ${today.year}.") {
            FlowRow(Modifier.padding(horizontal = 20.dp, vertical = 8.dp), Arrangement.spacedBy(8.dp), Arrangement.spacedBy(8.dp)) {
                for (y in today.year downTo 1900) Pill("$y", on = y == year) { chooseYear(y); close() }
            }
        }
    } else {
        var picked by remember { mutableIntStateOf(month.year) }
        val lastMonth = if (picked == today.year) today.monthValue else 12
        Sheet("Choose a month", close, "Months up to ${YearMonth.from(today).format(DateTimeFormatter.ofPattern("MMMM yyyy"))}.") {
            Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                IcButton(R.drawable.ic_back, "Earlier year", if (picked > 1900) Fg else Fg3) { if (picked > 1900) picked-- }
                Line("$picked", Modifier.weight(1f), bold = true, size = 18, align = TextAlign.Center)
                IcButton(R.drawable.ic_play, "Later year", if (picked < today.year) Fg else Fg3, 20.dp) { if (picked < today.year) picked++ }
            }
            FlowRow(Modifier.padding(horizontal = 20.dp, vertical = 6.dp), Arrangement.spacedBy(8.dp), Arrangement.spacedBy(8.dp)) {
                for (m in 1..lastMonth) {
                    val ym = YearMonth.of(picked, m)
                    Pill(ym.format(DateTimeFormatter.ofPattern("MMM")), on = ym == month) { chooseMonth(ym); close() }
                }
            }
        }
    }
}

@Composable
private fun Big(text: String, size: Int = 46) = Text(text, color = Color.White, fontSize = size.sp, fontWeight = FontWeight.Bold, lineHeight = (size * 1.1f).sp)

/** A big name that shrinks to stay on one line first, and only wraps when it is really too long. */
@Composable
private fun FitBig(text: String, size: Int = 46, min: Int = maxOf(18, size * 2 / 5), lines: Int = 2) {
    val oneLineMin = maxOf(min, size * 3 / 5)
    var oneLine by remember(text, size) { mutableStateOf(true) }
    var fitted by remember(text, size) { mutableIntStateOf(size) }
    Text(
        text,
        color = Color.White,
        fontSize = fitted.sp,
        fontWeight = FontWeight.Bold,
        lineHeight = (fitted * 1.08f).sp,
        maxLines = if (oneLine) 1 else lines,
        overflow = TextOverflow.Ellipsis,
        onTextLayout = { layout ->
            if (layout.hasVisualOverflow) {
                if (oneLine && fitted > oneLineMin) fitted = (fitted - 2).coerceAtLeast(oneLineMin)
                else if (oneLine) { if (lines > 1) oneLine = false else if (fitted > min) fitted = (fitted - 2).coerceAtLeast(min) }
                else if (fitted > min) fitted = (fitted - 2).coerceAtLeast(min)
            }
        },
    )
}

@Composable
private fun Small(text: String) = Text(text, color = Fg2, fontSize = 17.sp)

/** Counts up to its value when it comes into view. */
@Composable
private fun counted(to: Long): Long {
    var go by remember { mutableStateOf(!Prefs.motion) }
    val on = LocalActive.current
    LaunchedEffect(on) { if (on) go = true }
    val f by animateFloatAsState(if (go) 1f else 0f, smooth(1100), label = "count")
    return if (f >= 1f) to else (to * f.toDouble()).toLong()
}

@Composable
private fun Ranks(rows: List<JSONObject>, first: Int, name: (JSONObject) -> String, sub: (JSONObject) -> String) = rows.forEachIndexed { i, r ->
    Row(Modifier.padding(vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
        if (first > 0) Line("${i + first}", Modifier.width(26.dp), Fg2, 16, true)
        run { Cover(r.optLong("file_id"), Modifier.size(44.dp).clip(RoundedCornerShape(6.dp))); Spacer(Modifier.width(12.dp)) }
        Column(Modifier.weight(1f)) { Line(name(r), bold = true, size = 16); Line(sub(r), color = Fg2, size = 13) }
    }
}

@Composable
private fun Page(page: String, d: JSONObject, name: String, from: LocalDate, to: LocalDate) {
    val c = LocalContext.current
    val tracks = d.getJSONArray("top_tracks").objects()
    val artists = d.getJSONArray("top_artists").objects().filter { it.getString("name") != "Unknown" }
    val genres = d.getJSONArray("top_genres").objects().filter { it.getString("name") != "Unknown" }
    fun plays(r: JSONObject) = r.getInt("plays").let { if (it == 1) "1 play" else "$it plays" }
    val day = d.optJSONObject("busiest_day")
    fun date(s: String) = LocalDate.parse(s).format(DateTimeFormatter.ofPattern("EEEE, d MMMM"))
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 28.dp, vertical = 20.dp), Arrangement.Center) {
        when (page) {
            "time" -> {
                val minutes = d.getDouble("seconds").toLong() / 60
                Small("In $name you listened for")
                Big("%,d minutes".format(counted(minutes)))
                if (minutes >= 2880) Small("That is more than ${minutes / 1440} whole days.") else if (minutes >= 120) Small("That is about ${minutes / 60} hours.")
                Spacer(Modifier.height(28.dp))
                Big("%,d".format(counted(d.getLong("plays"))), 34)
                Small("plays of ${count(d.getInt("tracks"))}")
                Spacer(Modifier.height(20.dp))
                Chart("Plays over time", remember(d) { slots(d, from, to) }, 0.dp)
            }
            "tracks" -> tracks.firstOrNull()?.let { t ->
                Small("Your track of $name")
                Spacer(Modifier.height(14.dp))
                Cover(t.optLong("file_id"), Modifier.fillMaxWidth(.66f).aspectRatio(1f).clip(RoundedCornerShape(16.dp)), "full")
                Spacer(Modifier.height(14.dp))
                FitBig(t.name().ifEmpty { "Not on this phone" }, 28)
                Small("${names(t.text("artist"))} · ${plays(t)}")
                Spacer(Modifier.height(16.dp))
                Ranks(tracks.drop(1).take(4), 2, { it.name() }, { "${names(it.text("artist"))} · ${plays(it)}" })
                val here = tracks.mapNotNull { Model.tracks[it.optLong("file_id")] }
                if (here.isNotEmpty()) Row(Modifier.padding(top = 10.dp), Arrangement.spacedBy(10.dp)) {
                    Pill("Play them", R.drawable.ic_play, true) { Model.play(c, "Top of $name", here, shuffle = false) }
                    Pill("Save as playlist", R.drawable.ic_playlist_add) { Model.act("playlists.create", "name" to "Top of $name", "file_ids" to here.map { it.id }.json()) { Model.message = "Saved as “Top of $name”" } }
                }
            }
            "artists" -> if (artists.isEmpty()) Small("Your files do not name any artists.") else {
                val a = artists[0]
                Small("Nobody was heard more than")
                FitBig(a.getString("name"))
                Small("${plays(a)}, ${span(a.getDouble("seconds"))}, ${count(a.getInt("tracks"))}")
                Spacer(Modifier.height(24.dp))
                artists.drop(1).take(6).forEachIndexed { i, x ->
                    Row(Modifier.padding(vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                        Line("${i + 2}", Modifier.width(26.dp), Fg2, 16, true)
                        Column(Modifier.weight(1f)) { Line(x.getString("name"), size = 16, bold = true); Share(x.getInt("plays") / a.getInt("plays").toFloat(), Modifier.padding(top = 5.dp), 5.dp) }
                        Line("${x.getInt("plays")}", Modifier.padding(start = 12.dp), Fg2)
                    }
                }
            }
            "genres" -> {
                Small("It was the time of")
                FitBig(genres[0].getString("name"))
                Small(plays(genres[0]))
                Spacer(Modifier.height(24.dp))
                val most = genres[0].getInt("plays").toFloat()
                genres.take(7).forEach { g ->
                    Row(Modifier.padding(vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                        Line(g.getString("name"), Modifier.width(120.dp))
                        Share(g.getInt("plays") / most, Modifier.weight(1f), 10.dp)
                        Line("${g.getInt("plays")}", Modifier.padding(start = 10.dp).width(44.dp), Fg2)
                    }
                }
            }
            "habits" -> {
                val h = remember(d) { hours(d) }
                fun between(a: Int, b: Int) = h.subList(a, b).sumOf { it.value }
                val parts = listOf("Night owl" to between(0, 5) + between(22, 24), "Early bird" to between(5, 9), "Daytime listener" to between(9, 17), "Evening person" to between(17, 22))
                val you = parts.maxBy { it.second }.first
                Small(if (you[0] in "AEIOU") "You are an" else "You are a")
                Big(you)
                Small("Most was played between ${h.maxBy { it.value }.name.replace("to", "and")}.")
                Spacer(Modifier.height(18.dp))
                Chart("Time of day", h, 0.dp)
                Chart("Days of the week", remember(d) { weekdays(d) }, 0.dp)
            }
            "new" -> {
                val fresh = d.getJSONArray("discovery_list").objects()
                val n = d.getInt("discoveries")
                Big("${counted(n.toLong())}" + if (n >= 500) "+" else "", 60)
                Small(if (n == 1) "track heard for the first time" else "tracks heard for the first time")
                Spacer(Modifier.height(10.dp))
                Ranks(fresh.take(4), 0, { it.name().ifEmpty { "Not on this phone" } }, { names(it.text("artist")) })
                Spacer(Modifier.height(22.dp))
                val streak = d.getInt("longest_streak")
                Big(if (streak == 1) "1 day" else "$streak days", 34)
                Small("in a row with music, ${d.getInt("active_days")} days in all")
                if (day != null) { Spacer(Modifier.height(22.dp)); FitBig(date(day.getString("day")), 26); Small("was the busiest, with ${plays(day)}") }
            }
            else -> {
                Line("MOTHTUNE", color = LocalAccent.current, size = 13, bold = true)
                FitBig(name, 40)
                Spacer(Modifier.height(14.dp))
                Covers(tracks.map { it.optLong("file_id") }.filter { it > 0 }, Modifier.fillMaxWidth(.7f).aspectRatio(1f).clip(RoundedCornerShape(16.dp)))
                Spacer(Modifier.height(16.dp))
                @Composable fun fact(l: String, v: String) { if (v.isNotEmpty()) Row(Modifier.padding(vertical = 4.dp)) { Line(l, Modifier.width(110.dp), Fg2, 15); Line(v, Modifier.weight(1f), size = 15, bold = true) } }
                fact("Listened", span(d.getDouble("seconds")))
                fact("Plays", "%,d".format(d.getLong("plays")))
                fact("Top track", tracks.firstOrNull()?.name().orEmpty())
                fact("Top artist", artists.firstOrNull()?.getString("name").orEmpty())
                fact("Top genre", genres.firstOrNull()?.getString("name").orEmpty())
                fact("Discoveries", "${d.getInt("discoveries")}")
                fact("Longest streak", "${d.getInt("longest_streak")} days")
            }
        }
    }
}
