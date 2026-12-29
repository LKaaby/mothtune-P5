package io.github.medinstead.mothtune

import androidx.activity.compose.BackHandler
import androidx.annotation.DrawableRes
import androidx.compose.animation.*
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** One line of a track list. [key] tells apart several entries of the same track, [at] is its place in the whole list. */
class Item(val key: Long, val track: Track, val dim: Boolean = false, val at: Int = 0)

/** The same track can be in a list more than once: its first, second, … appearance. Stays with the row when it moves. */
fun List<Track>.items(): List<Item> {
    val seen = HashMap<Long, Int>()
    return mapIndexed { i, t -> Item(t.id * 4096 + seen.merge(t.id, 1, Int::plus)!!, t, at = i) }
}

/** What the list a track is in can do with it, besides the usual. */
class Extra(val label: String, @DrawableRes val icon: Int, val single: Boolean = false, val run: (List<Item>) -> Unit)

private val HANDLE = 40.dp

/**
 * Moving rows by their handle. The dragged row is always drawn where the finger
 * holds it, computed from the finished layout: nothing is added up, so nothing
 * can drift. News from the engine wait until the row has landed.
 */
@Stable
private class Mover(val state: LazyListState, first: List<Item>, val scope: CoroutineScope) {
    var items by mutableStateOf(first)
    var dragged by mutableStateOf<Long?>(null)
    private var settling by mutableStateOf<Long?>(null)
    private val settle = Animatable(0f)
    private var top by mutableFloatStateOf(0f)
    private var grab = 0f
    private var from = 0
    var droppedAt = 0L

    private fun row(key: Long?) = state.layoutInfo.visibleItemsInfo.find { it.key == key }

    fun lifted(key: Long) = key == dragged || key == settling

    fun shift(key: Long): Float = when (key) {
        dragged -> row(key)?.let { top - it.offset } ?: 0f
        settling -> settle.value
        else -> 0f
    }

    fun lift(y: Float): Boolean {
        val r = state.layoutInfo.visibleItemsInfo.find { it.key is Long && y >= it.offset && y < it.offset + it.size } ?: return false
        settling = null
        grab = y - r.offset
        top = r.offset.toFloat()
        from = items.indexOfFirst { it.key == r.key }
        dragged = r.key as Long
        return true
    }

    fun moveTo(y: Float) {
        val h = row(dragged)?.size ?: 0
        top = (y - grab).coerceIn(-h / 3f, (state.layoutInfo.viewportEndOffset - h * 2 / 3f).coerceAtLeast(0f))
        step()
    }

    fun step() {
        val me = row(dragged) ?: return
        val middle = (top + me.size / 2).toInt()
        val other = state.layoutInfo.visibleItemsInfo.find { it.key is Long && it.key != dragged && middle >= it.offset && middle < it.offset + it.size } ?: return
        val at = items.indexOfFirst { it.key == dragged }
        val to = items.indexOfFirst { it.key == other.key }
        // the layout has to have caught up with the previous step
        if (at < 0 || to < 0 || (to > at) != (other.offset > me.offset)) return
        // the list holds on to its first row: keep the place instead when that one moves
        val top = state.firstVisibleItemIndex
        if (me.index == top || other.index == top) state.requestScrollToItem(top, state.firstVisibleItemScrollOffset)
        items = items.toMutableList().apply { add(to, removeAt(at)) }
    }

    /** Near an edge the list goes on by itself, the faster the closer. */
    suspend fun edge(zone: Float) {
        val h = row(dragged)?.size ?: return
        val end = state.layoutInfo.viewportEndOffset
        val over = if (top < zone / 2) top - zone / 2 else if (top + h > end - zone / 2) top + h - (end - zone / 2) else return
        state.scrollBy((over / zone).coerceIn(-1f, 1f) * zone / 4)
        step()
    }

    fun drop(done: (Item, Int, Int) -> Unit) {
        val key = dragged ?: return
        val rest = shift(key)
        dragged = null
        settling = key
        scope.launch {
            settle.snapTo(rest)
            settle.animateTo(0f, bouncy())
            if (settling == key) settling = null
        }
        val to = items.indexOfFirst { it.key == key }
        if (to >= 0 && to != from) {
            droppedAt = System.currentTimeMillis()
            done(items[to], from, to)
        }
    }

    /** A list that still has the old order is only the engine not being done yet. */
    suspend fun receive(new: List<Item>) {
        while (dragged != null) delay(50)
        val wait = 800 - (System.currentTimeMillis() - droppedAt)
        if (wait > 0 && new.size == items.size && new.map { it.key } != items.map { it.key }) delay(wait)
        items = new
    }
}

/**
 * Tracks with cover, menu and multi-select by long press. [move] adds handles
 * on the left for dragging: from index, to index. With [progress] everything
 * above the current row counts as played.
 */
@Composable
fun TrackList(
    items: List<Item>, modifier: Modifier = Modifier, state: LazyListState = rememberLazyListState(), current: Long? = null, sub: Place = Place.ROW_SUB, progress: Boolean = false,
    extras: List<Extra> = listOf(), move: ((Item, Int, Int) -> Unit)? = null, head: LazyListScope.() -> Unit = {}, play: (List<Item>, Int) -> Unit,
) {
    var picked by remember { mutableStateOf(setOf<Long>()) }
    var menu by remember { mutableStateOf<List<Item>?>(null) }
    val scope = rememberCoroutineScope()
    val mover = remember { Mover(state, items, scope) }
    val onMove by rememberUpdatedState(move)
    val haptic = LocalHapticFeedback.current
    LaunchedEffect(items) {
        mover.receive(items)
        picked = picked intersect items.mapTo(HashSet()) { it.key }
    }
    LaunchedEffect(mover.dragged != null) {
        while (mover.dragged != null) {
            withFrameNanos {}
            mover.edge(180f)
        }
    }
    BackHandler(picked.isNotEmpty() && LocalActive.current) { picked = setOf() }

    val shown = mover.items
    val playing = Model.player.track
    val now = if (progress) shown.indexOfFirst { it.key == current } else -1
    Column(modifier) {
        LazyColumn(
            Modifier.weight(1f).then(
                if (move == null) Modifier else Modifier.pointerInput(mover) {
                    awaitEachGesture {
                        val down = awaitFirstDown(false, PointerEventPass.Initial)
                        if (down.position.x > HANDLE.toPx() || picked.isNotEmpty() || !mover.lift(down.position.y)) return@awaitEachGesture
                        // from here on this finger belongs to the row, not to the list or the panels
                        down.consume()
                        haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                        try {
                            while (true) {
                                val c = awaitPointerEvent(PointerEventPass.Initial).changes.find { it.id == down.id } ?: break
                                c.consume()
                                if (!c.pressed) break
                                mover.moveTo(c.position.y)
                            }
                        } finally {
                            mover.drop { it, from, to -> onMove?.invoke(it, from, to) }
                        }
                    }
                },
            ),
            state,
        ) {
            head()
            itemsIndexed(shown, { _, it -> it.key }, { _, _ -> 0 }) { i, it ->
                val on = it.key in picked
                val t = it.track
                val lifted = mover.lifted(it.key)
                val isNow = if (progress) it.key == current else t.id == playing
                val dim = if (now >= 0) i < now else it.dim
                val faded by androidx.compose.animation.core.animateFloatAsState(if (dim || !t.available) .45f else 1f, smooth(), label = "played")
                val back by animateColorAsState(if (on) LocalAccent.current.copy(alpha = .22f) else if (lifted) Color(0xFF262630) else if (isNow && redline) Red else Color.Transparent, smooth(180), label = "row")
                Row(
                    Modifier.fillMaxWidth()
                        // the dragged row is placed by hand, everybody else glides out of its way
                        .then(
                            if (lifted) Modifier.zIndex(1f).graphicsLayer { translationY = mover.shift(it.key); scaleX = 1.02f; scaleY = 1.02f; shadowElevation = 10.dp.toPx() }
                            else if (Prefs.motion) Modifier.animateItem(fadeInSpec = smooth(200), placementSpec = smooth(240), fadeOutSpec = smooth(140)) else Modifier,
                        )
                        .background(back)
                        .combinedClickable(onLongClick = { picked = if (on) picked - it.key else picked + it.key; haptic.performHapticFeedback(HapticFeedbackType.LongPress) }) {
                            if (picked.isEmpty()) play(shown, i) else picked = if (on) picked - it.key else picked + it.key
                        }
                        .graphicsLayer { alpha = faded }
                        .padding(start = if (move != null) 0.dp else 16.dp).heightIn(min = Prefs.rows.height.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (move != null) Box(Modifier.width(HANDLE), Alignment.Center) { Ic(R.drawable.ic_drag, "Hold to move ${t.title}", tint = if (lifted) LocalAccent.current else Fg3) }
                    if (Prefs.rowCovers) {
                        val side = Modifier.size(Prefs.rows.cover.dp).clip(RoundedCornerShape(if (redline) 0.dp else 6.dp))
                        Box { Cover(t.id, side); if (isNow) Bars(side) }
                        Spacer(Modifier.width(12.dp))
                    }
                    Column(Modifier.weight(1f)) {
                        Line(Place.ROW_TITLE.of(t), color = if (isNow && redline) Color.White else if (isNow) LocalAccent.current else Fg, bold = isNow, size = if (Prefs.rows == RowSize.LARGE) 17 else 15)
                        val second = sub.of(t)
                        if (second.isNotEmpty()) Line(second, color = if (isNow && redline) Color.White else Fg2, size = if (Prefs.rows == RowSize.SMALL) 12 else 13)
                    }
                    val end = Place.ROW_END.of(t)
                    if (end.isNotEmpty()) Line(end, Modifier.padding(start = 8.dp).widthIn(max = 110.dp), if (isNow && redline) Color.White else Fg2, 12)
                    IcButton(R.drawable.ic_more, "More for ${t.title}", if (isNow && redline) Color.White else Fg2, box = 44.dp) { menu = listOf(it) }
                }
            }
            item(key = "end") { Spacer(Modifier.height(12.dp)) }
        }
        AnimatedVisibility(picked.isNotEmpty(), enter = expandVertically(smooth(220)) + fadeIn(smooth(220)), exit = shrinkVertically(smooth(180)) + fadeOut(smooth(180))) {
            Row(Modifier.fillMaxWidth().background(Color(0xFF1C1C24)).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                IcButton(R.drawable.ic_close, "Clear selection") { picked = setOf() }
                Column(Modifier.weight(1f)) {
                    Line("${picked.size} selected")
                    Line(clock(shown.filter { it.key in picked }.sumOf { it.track.duration }), color = Fg2, size = 12)
                }
                TextButton({ picked = shown.mapTo(HashSet()) { it.key } }) { Text("All") }
                TextButton({ picked = shown.mapTo(HashSet()) { it.key } - picked }) { Text("Invert") }
                TextButton({ menu = shown.filter { it.key in picked } }) { Text("Actions") }
            }
        }
    }
    menu?.let { m -> TrackMenu(m, extras) { menu = null; picked = setOf() } }
}
