package io.github.medinstead.mothtune

import androidx.annotation.DrawableRes
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.*
import androidx.compose.foundation.*
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

val Fg = Color(0xF0FFFFFF)
val Fg2: Color @Composable @ReadOnlyComposable get() = if (LocalOnRed.current) Color(0xEBFFFFFF) else Color(0xA8FFFFFF)
val Fg3: Color @Composable @ReadOnlyComposable get() = if (LocalOnRed.current) Color(0xC8FFFFFF) else if (redline) Color(0x8FFFFFFF) else Color(0x6BFFFFFF)
val Glass = Color(0x14FFFFFF)
val Back = Color(0xFF0B0B10)
val Raised = Color(0xFF17171E)
val Amber = Color(0xFFF5A524)
val LocalAccent = compositionLocalOf { Amber }

/** Whether the panel this is in is the one on screen: only then it may move or react to "back". */
val LocalActive = compositionLocalOf { true }

/** Closes the sheet this is in, with its animation. */
val LocalDismiss = staticCompositionLocalOf<() -> Unit> { {} }

// ------------------------------------------------------------------ movement

fun <T> bouncy(): FiniteAnimationSpec<T> = if (Prefs.motion) spring(dampingRatio = .62f, stiffness = 420f) else snap()
fun <T> smooth(ms: Int = 320): FiniteAnimationSpec<T> = if (Prefs.motion) tween(ms, easing = FastOutSlowInEasing) else snap()

/** Gives way under the finger. */
@Composable
fun Modifier.press(source: MutableInteractionSource, by: Float = .86f): Modifier {
    val down by source.collectIsPressedAsState()
    val s by animateFloatAsState(if (down && Prefs.motion) by else 1f, bouncy(), label = "press")
    return graphicsLayer { scaleX = s; scaleY = s }
}

/** The playing time, renewed often enough to look continuous. */
@Composable
fun livePosition(every: Long = 100): State<Double> {
    val active = LocalActive.current
    val pos = remember { mutableDoubleStateOf(Model.positionNow) }
    val running = Model.player.playing && active && Model.visible
    LaunchedEffect(running, Model.player.track, if (running) 0.0 else Model.position) {
        pos.doubleValue = Model.positionNow
        while (running) {
            delay(every)
            pos.doubleValue = Model.positionNow
        }
    }
    return pos
}

/** Three little bars on the cover of what is playing. */
@Composable
fun Bars(modifier: Modifier, color: Color = LocalAccent.current) {
    val go = Model.player.playing && LocalActive.current && Prefs.motion && Model.visible
    val phases = if (go) {
        val t = rememberInfiniteTransition(label = "bars")
        listOf(430, 610, 520).map { t.animateFloat(.25f, 1f, infiniteRepeatable(tween(it, easing = FastOutSlowInEasing), RepeatMode.Reverse), label = "bar") }
    } else null
    Box(modifier.background(Color(0x8C000000)), Alignment.Center) {
        Canvas(Modifier.size(18.dp, 16.dp)) {
            val w = size.width / 5
            for (i in 0..2) {
                val h = size.height * (phases?.get(i)?.value ?: .35f)
                drawRoundRect(color, Offset(i * 2 * w, size.height - h), Size(w, h), CornerRadius(w / 2))
            }
        }
    }
}

// -------------------------------------------------------------------- pieces

@Composable
fun Ic(@DrawableRes id: Int, label: String?, modifier: Modifier = Modifier, tint: Color = Fg, size: Dp = 24.dp) =
    Icon(painterResource(id), label, modifier.size(size), tint)

@Composable
fun IcButton(@DrawableRes id: Int, label: String, tint: Color = Fg, size: Dp = 24.dp, box: Dp = 48.dp, click: () -> Unit) {
    val source = remember { MutableInteractionSource() }
    val color by animateColorAsState(tint, smooth(220), label = "tint")
    Box(Modifier.size(box).press(source).clip(CircleShape).clickable(source, ripple(), onClick = click), Alignment.Center) { Ic(id, label, tint = color, size = size) }
}

/** [slide]: text too long for the line moves through it instead of being cut off. */
@Composable
fun Line(text: String, modifier: Modifier = Modifier, color: Color = Fg, size: Int = 15, bold: Boolean = false, slide: Boolean = false, align: TextAlign? = null) = Text(
    text, if (slide && Prefs.motion && LocalActive.current) modifier.basicMarquee(iterations = Int.MAX_VALUE, repeatDelayMillis = 2500, initialDelayMillis = 2500) else modifier,
    color, fontSize = size.sp, fontWeight = if (bold) FontWeight.SemiBold else FontWeight.Normal, maxLines = 1, overflow = TextOverflow.Ellipsis, textAlign = align,
)

@Composable
fun Cover(id: Long, modifier: Modifier, kind: String = "thumb") {
    var pic by remember(id, kind) { mutableStateOf(Art.cached(id, kind)) }
    val ready = remember(id, kind) { pic != null }
    if (pic == null) LaunchedEffect(id, kind) { pic = Art.load(id, kind) }
    val shown by animateFloatAsState(if (pic != null) 1f else 0f, if (ready) snap() else smooth(260), label = "cover")
    Box(modifier.background(Glass), Alignment.Center) {
        val p = pic
        // the small one stands in while the large one is on its way
        if (p == null) {
            val small = if (kind == "full") Art.cached(id, "thumb") else null
            if (small != null) Image(remember(small) { small.bitmap.asImageBitmap() }, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
            else Ic(R.drawable.ic_note, null, tint = Fg3)
        } else Image(remember(p) { p.bitmap.asImageBitmap() }, null, Modifier.fillMaxSize().graphicsLayer { alpha = shown }, contentScale = ContentScale.Crop)
    }
}

/** Up to four covers in a square. */
@Composable
fun Covers(ids: List<Long>, modifier: Modifier) {
    val four = ids.distinct()
    if (four.size < 4) return Cover(four.firstOrNull() ?: 0, modifier)
    Column(modifier) {
        for (r in 0..1) Row(Modifier.weight(1f)) { for (c in 0..1) Cover(four[r * 2 + c], Modifier.weight(1f).fillMaxHeight()) }
    }
}

@Composable
fun Header(title: String, back: (() -> Unit)? = null, sub: String? = null, actions: @Composable RowScope.() -> Unit = {}) =
    Row(Modifier.fillMaxWidth().heightIn(min = 60.dp).padding(start = if (back == null) 16.dp else 4.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        if (back != null) IcButton(R.drawable.ic_back, "Back", click = back)
        Column(Modifier.weight(1f)) {
            if (redline) Tiles(title, 28) else Line(title, size = 21, bold = true)
            if (!sub.isNullOrEmpty()) Line(sub, color = Fg2, size = 13)
        }
        actions()
    }

@Composable
fun Pill(text: String, @DrawableRes icon: Int? = null, on: Boolean = false, modifier: Modifier = Modifier, main: Boolean = false, click: () -> Unit) {
    val source = remember { MutableInteractionSource() }
    val back by animateColorAsState(if (main && redline) Red else if (on) LocalAccent.current else Glass, smooth(220), label = "pill")
    val shape = if (redline) RectangleShape else CircleShape
    val c by animateColorAsState(if (on && !(main && redline)) Color.Black else Fg, smooth(220), label = "text")
    Row(
        modifier.heightIn(min = 40.dp).press(source, .94f).clip(shape).background(back).clickable(source, ripple(), onClick = click).padding(horizontal = 16.dp),
        Arrangement.Center, Alignment.CenterVertically,
    ) {
        if (icon != null) { Ic(icon, null, tint = c, size = 20.dp); Spacer(Modifier.width(6.dp)) }
        Line(text, color = c, size = 14, bold = true)
    }
}

/** A row of choices that scrolls when it is too long. */
@Composable
fun Pills(modifier: Modifier = Modifier, content: @Composable RowScope.() -> Unit) =
    Row(modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 16.dp, vertical = 4.dp), Arrangement.spacedBy(8.dp), Alignment.CenterVertically, content)

@Composable
fun Empty(text: String, action: String? = null, click: () -> Unit = {}, second: String? = null, other: () -> Unit = {}) =
    Column(Modifier.fillMaxSize().padding(32.dp), Arrangement.Center, Alignment.CenterHorizontally) {
        Text(text, color = Fg2, textAlign = TextAlign.Center)
        if (action != null) { Spacer(Modifier.height(16.dp)); Pill(action, on = true, main = true, click = click) }
        if (second != null) { Spacer(Modifier.height(12.dp)); Pill(second, click = other) }
    }

/** A row that opens something: a folder, an artist, a playlist. */
@Composable
fun OpenRow(@DrawableRes icon: Int, title: String, sub: String, menu: (() -> Unit)? = null, modifier: Modifier = Modifier, picture: (@Composable (Modifier) -> Unit)? = null, click: () -> Unit) =
    Row(
        modifier.fillMaxWidth().combinedClickable(onLongClick = menu, onClick = click).padding(start = 16.dp, end = 4.dp).heightIn(min = Prefs.rows.height.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val side = Prefs.rows.cover.dp
        if (picture != null && Prefs.rowCovers) picture(Modifier.size(side).clip(RoundedCornerShape(if (redline) 0.dp else 8.dp))) else Box(Modifier.size(side), Alignment.Center) { Ic(icon, null, tint = LocalAccent.current, size = 28.dp) }
        Column(Modifier.weight(1f).padding(start = 12.dp, end = 8.dp)) { Line(title); if (sub.isNotEmpty()) Line(sub, color = Fg2, size = 13) }
        if (menu != null) IcButton(R.drawable.ic_more, "More for $title", Fg2, box = 44.dp, click = menu)
    }

@Composable
fun Stars(rating: Int, size: Dp = 32.dp, set: (Int) -> Unit) = Row {
    for (i in 1..5) {
        val s by animateFloatAsState(if (i <= rating) 1f else .86f, bouncy(), label = "star")
        Box(Modifier.graphicsLayer { scaleX = s; scaleY = s }) {
            IcButton(R.drawable.ic_star, "$i stars", if (i <= rating) LocalAccent.current else if (LocalOnRed.current) Color(0x66000000) else Color(0x30FFFFFF), size, size + 12.dp) { set(if (i == rating) 0 else i) }
        }
    }
}

// -------------------------------------------------------------------- sheets

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun Sheet(title: String, close: () -> Unit, sub: String = "", content: @Composable ColumnScope.() -> Unit) {
    val state = rememberModalBottomSheetState(true)
    val scope = rememberCoroutineScope()
    val now by rememberUpdatedState(close)
    val dismiss = remember { { scope.launch { state.hide() }.invokeOnCompletion { now() }; Unit } }
    // The sheet's own top inset depends on where the sheet is: one as tall as the screen gets taller and
    // shorter by it in turn and never comes to rest. So it ends below the status bar and has none.
    ModalBottomSheet(close, Modifier.statusBarsPadding(), state, containerColor = Raised, contentColor = Fg, contentWindowInsets = { WindowInsets.safeDrawing.only(WindowInsetsSides.Bottom) }) {
        CompositionLocalProvider(LocalDismiss provides dismiss, LocalOnRed provides false) {
            Column(Modifier.verticalScroll(rememberScrollState()).padding(bottom = 16.dp)) {
                Line(title, Modifier.padding(horizontal = 24.dp, vertical = 6.dp), bold = true, size = 18, slide = true)
                if (sub.isNotEmpty()) Line(sub, Modifier.padding(horizontal = 24.dp), Fg2, 13)
                content()
            }
        }
    }
}

/** A line of a menu; closes the sheet unless [stay] (it opens the next one). */
@Composable
fun Choice(text: String, @DrawableRes icon: Int? = null, color: Color = Fg, stay: Boolean = false, on: Boolean = false, click: () -> Unit) {
    val dismiss = LocalDismiss.current
    Row(Modifier.fillMaxWidth().clickable { click(); if (!stay) dismiss() }.padding(horizontal = 24.dp, vertical = 13.dp), verticalAlignment = Alignment.CenterVertically) {
        if (icon != null) { Ic(icon, null, tint = if (color == Fg) Fg2 else color, size = 22.dp); Spacer(Modifier.width(18.dp)) }
        Line(text, Modifier.weight(1f), if (on) LocalAccent.current else color, 16, on)
        if (on) Ic(R.drawable.ic_check, "chosen", tint = LocalAccent.current, size = 20.dp)
    }
}

@Composable
fun Divider() = Box(Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 6.dp).height(1.dp).background(Glass))

@Composable
fun AskName(title: String, start: String, close: () -> Unit, label: String = "Name", ok: (String) -> Unit) {
    var name by remember { mutableStateOf(start) }
    AlertDialog(
        close, { TextButton({ ok(name.trim()); close() }, enabled = name.isNotBlank()) { Text("Save") } },
        dismissButton = { TextButton(close) { Text("Cancel") } }, title = { Text(title) },
        text = { OutlinedTextField(name, { name = it }, singleLine = true, label = { Text(label) }) },
    )
}

@Composable
fun Confirm(title: String, text: String, yes: String, close: () -> Unit, ok: () -> Unit) = AlertDialog(
    close, { TextButton({ ok(); close() }) { Text(yes) } }, dismissButton = { TextButton(close) { Text("Cancel") } }, title = { Text(title) }, text = { Text(text) },
)

/** The sort order of a list: tap again to turn it round. */
@Composable
fun SortSheet(now: Order, close: () -> Unit, options: List<Sort> = Sort.entries, name: (Sort) -> String = { it.label }, set: (Order) -> Unit) = Sheet("Sort by", close) {
    options.filter { it.usable }.forEach { s ->
        val on = s == now.by
        Row(
            Modifier.fillMaxWidth().clickable {
                if (s == Sort.RANDOM) randomSeed = System.nanoTime()
                // counts and dates are wanted the largest first
                val down = s in listOf(Sort.RATING, Sort.PLAYS, Sort.LASTPLAYED, Sort.ADDED, Sort.BITRATE, Sort.SIZE)
                set(if (s == Sort.RANDOM) Order(s, !now.desc) else if (on) now.copy(desc = !now.desc) else Order(s, down))
            }.padding(horizontal = 24.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Line(name(s), Modifier.weight(1f), if (on) LocalAccent.current else Fg, 16, on)
            if (on && s != Sort.RANDOM) {
                val turn by animateFloatAsState(if (now.desc) 180f else 0f, bouncy(), label = "direction")
                Ic(R.drawable.ic_up, if (now.desc) "descending" else "ascending", Modifier.graphicsLayer { rotationZ = turn }, LocalAccent.current, 20.dp)
            }
        }
    }
}

@Composable
fun SortButton(o: Order, click: () -> Unit) = IcButton(R.drawable.ic_sort, "Sort", if (o.by == Sort.DEFAULT) Fg else LocalAccent.current, click = click)

@Composable
fun PlayButtons(label: String, tracks: List<Track>) {
    val c = androidx.compose.ui.platform.LocalContext.current
    Row(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), Arrangement.spacedBy(10.dp)) {
        Pill("Play all", R.drawable.ic_play, true, Modifier.weight(1f), main = true) { Model.play(c, label, tracks, shuffle = false) }
        Pill("Shuffle", R.drawable.ic_shuffle, false, Modifier.weight(1f)) { Model.play(c, label, tracks, shuffle = true) }
    }
}

/** A bar that grows to its share. */
@Composable
fun Share(of: Float, modifier: Modifier = Modifier, height: Dp = 3.dp) {
    var start by remember { mutableStateOf(!Prefs.motion) }
    LaunchedEffect(Unit) { start = true }
    val w by animateFloatAsState(if (start) of.coerceIn(0f, 1f) else 0f, smooth(700), label = "share")
    val accent = LocalAccent.current
    Box(modifier.fillMaxWidth().height(height).drawBehind { drawRoundRect(accent, size = Size(size.width * w, size.height), cornerRadius = CornerRadius(size.height / 2)) })
}
