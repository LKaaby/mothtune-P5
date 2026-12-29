package io.github.medinstead.mothtune

import androidx.activity.compose.BackHandler
import androidx.compose.animation.*
import androidx.compose.animation.core.*
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.*
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import org.json.JSONObject
import java.io.File
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.sin

/** Changes from the one icon to the other with a little turn. */
@Composable
fun PlayIcon(tint: Color, size: androidx.compose.ui.unit.Dp) = AnimatedContent(
    Model.player.playing, transitionSpec = { (scaleIn(bouncy(), .4f) + fadeIn(smooth(140))) togetherWith (scaleOut(smooth(120), .4f) + fadeOut(smooth(120))) }, label = "play",
) { Ic(if (it) R.drawable.ic_pause else R.drawable.ic_play, if (it) "Pause" else "Play", tint = tint, size = size) }

/** Always at hand above the panels. */
@Composable
fun MiniPlayer(open: () -> Unit) {
    val c = LocalContext.current
    val p = Model.player
    // a finished queue stays at hand, Play starts it again
    val t = Model.tracks[p.track] ?: Model.queue.firstOrNull()?.track ?: return
    val done by livePosition(250)
    val accent = LocalAccent.current
    Column(Modifier.fillMaxWidth().background(if (redline) Ink else Color(0x59000000)).clickable(onClick = open)) {
        if (redline) StarEdge()
        Row(Modifier.padding(start = 12.dp, top = 6.dp, bottom = 6.dp), verticalAlignment = Alignment.CenterVertically) {
            AnimatedContent(t, Modifier.weight(1f), { (slideInVertically(smooth()) { it / 2 } + fadeIn(smooth())) togetherWith (slideOutVertically(smooth()) { -it / 2 } + fadeOut(smooth(160))) }, contentKey = { it.id }, label = "mini") { x ->
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Cover(x.id, Modifier.size(46.dp).clip(RoundedCornerShape(if (redline) 0.dp else 8.dp)))
                    Column(Modifier.weight(1f).padding(horizontal = 12.dp)) { Line(x.title, bold = true, slide = true); Line(Place.MINI_SUB.of(x), color = Fg2, size = 13) }
                }
            }
            IcButton(R.drawable.ic_prev, "Previous") { PlaybackService.send(c, PlaybackService.PREV) }
            val source = remember { MutableInteractionSource() }
            Box(Modifier.size(48.dp).press(source).clip(CircleShape).clickable(source, ripple()) { PlaybackService.send(c, PlaybackService.TOGGLE) }, Alignment.Center) { PlayIcon(Fg, 32.dp) }
            IcButton(R.drawable.ic_next, "Next") { PlaybackService.send(c, PlaybackService.NEXT) }
        }
        Box(Modifier.fillMaxWidth().height(2.dp).drawBehind {
            drawRect(Glass)
            drawRect(if (redline) Red else accent, size = Size(size.width * (done / p.duration.coerceAtLeast(1.0)).toFloat().coerceIn(0f, 1f), size.height))
        })
    }
}

@Composable
fun NowPlaying() {
    val c = LocalContext.current
    val p = Model.player
    val t = Model.tracks[p.track]
    var words by rememberSaveable { mutableStateOf(false) }
    var sheet by remember { mutableStateOf("") }
    var after by remember { mutableStateOf("") }
    val active = LocalActive.current
    val view = LocalView.current
    BackHandler(words && active) { words = false }
    DisposableEffect(active && Prefs.keepOn && p.playing) {
        view.keepScreenOn = active && Prefs.keepOn && p.playing
        onDispose { view.keepScreenOn = false }
    }
    if (t == null) {
        val all = Model.tracks.values.filter { it.available }
        val left = Model.queue.isNotEmpty()
        return if (left) Empty("The queue has come to its end.", "Play it again") { PlaybackService.send(c, PlaybackService.PLAY) }
        else Empty("Nothing is playing.", if (all.isEmpty()) null else "Shuffle all ${count(all.size)}") { Model.play(c, "All tracks", all, shuffle = true) }
    }
    fun run(f: Fn) {
        when (f) {
            Fn.INFO -> sheet = "info"
            Fn.EQUALIZER -> sheet = "eq"
            Fn.ADD -> sheet = "add"
            Fn.SLEEP -> sheet = "sleep"
            Fn.MENU -> sheet = "menu"
            Fn.LYRICS -> words = !words
            Fn.ARTIST -> groupNames(t, Field.ARTIST).firstOrNull()?.let { Nav.group(Field.ARTIST, it) }
            Fn.QUEUE -> Nav.go(Panel.QUEUE)
            Fn.SHARE -> share(c, listOf(File(t.path)), "audio/*")
        }
    }
    val stage: @Composable (Modifier) -> Unit = { m -> Stage(t, words, m, { words = false }) { when (Prefs.coverTap) { CoverTap.LYRICS -> words = true; CoverTap.PLAY -> PlaybackService.send(c, PlaybackService.TOGGLE); CoverTap.INFO -> sheet = "info"; CoverTap.NOTHING -> {} } } }
    val top: @Composable () -> Unit = {
        Row(Modifier.fillMaxWidth().heightIn(min = 44.dp).padding(horizontal = 24.dp), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) { if (Prefs.source && p.source.isNotEmpty()) { Line("PLAYING FROM", color = Fg3, size = 10, bold = true); Line(p.source, color = Fg2, size = 13, slide = true) } }
            AnimatedVisibility(Sleep.on, enter = fadeIn() + expandHorizontally(), exit = fadeOut() + shrinkHorizontally()) { Pill(sleepLeft(), R.drawable.ic_sleep) { sheet = "sleep" } }
        }
    }
    val about: @Composable () -> Unit = {
        Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
            Titles(t)
            if (Prefs.ratings && Prefs.playerStars) Stars(t.rating, 24.dp) { Model.rate(listOf(t), it) } else Spacer(Modifier.height(8.dp))
        }
    }
    val more: @Composable () -> Unit = {
        Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
            if (Prefs.buttons.isNotEmpty()) Row(Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 2.dp), Arrangement.SpaceEvenly) {
                val accent = LocalAccent.current
                Prefs.buttons.forEach { f ->
                    val on = f == Fn.LYRICS && words || f == Fn.SLEEP && Sleep.on || f == Fn.EQUALIZER && Model.config?.optJSONObject("eq")?.optBoolean("enabled") == true
                    IcButton(f.icon, f.label, if (on) accent else Fg2, 23.dp, 44.dp) { run(f) }
                }
            }
            if (Prefs.upNext) UpNext()
        }
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        if (maxWidth > maxHeight) Row(Modifier.fillMaxSize().padding(8.dp), verticalAlignment = Alignment.CenterVertically) {
            stage(Modifier.weight(1f).fillMaxHeight())
            // too low for everything: seeking and playing always stay in sight, the rest scrolls
            Column(Modifier.weight(1.1f)) {
                Column(Modifier.weight(1f, false).verticalScroll(rememberScrollState())) { top(); about(); more() }
                Seek(p.duration)
                Transport()
            }
        } else Column(Modifier.fillMaxSize().padding(top = 6.dp, bottom = 6.dp)) {
            top()
            stage(Modifier.weight(1f).fillMaxWidth())
            about()
            Seek(p.duration)
            Transport()
            more()
        }
    }
    when (sheet) {
        "info" -> TrackInfo(t) { sheet = "" }
        "eq" -> EqualizerSheet { sheet = "" }
        "add" -> AddToPlaylist(listOf(t)) { sheet = "" }
        "sleep" -> SleepSheet { sheet = "" }
        "menu" -> TrackMenu(
            listOf(Item(t.id, t)),
            listOf(
                Extra("Equalizer", R.drawable.ic_equalizer) { after = "eq" },
                Extra(if (words) "Show the cover" else "Show the lyrics", R.drawable.ic_lyrics) { words = !words },
                Extra("Stop after this track", R.drawable.ic_sleep) { Sleep.afterTracks(1) },
                Extra("Start again", R.drawable.ic_prev) { Model.seek(0.0) },
                Extra("Remove from queue", R.drawable.ic_close) { Model.act("queue.remove", "ids" to listOf(p.entry).json()) },
            ),
        ) { sheet = after; after = "" }
    }
}

@Composable
private fun Titles(t: Track) = AnimatedContent(
    t, transitionSpec = { (slideInHorizontally(smooth()) { it / 5 } + fadeIn(smooth())) togetherWith (slideOutHorizontally(smooth()) { -it / 5 } + fadeOut(smooth(160))) },
    contentKey = { it.id }, label = "titles",
) { x ->
    Column(Modifier.fillMaxWidth().padding(horizontal = 24.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        if (redline) Tiles(Place.PLAYER_TITLE.of(x), 27, max = 14, slide = true) else Line(Place.PLAYER_TITLE.of(x), size = 22, bold = true, slide = true)
        Place.PLAYER_SUB.of(x).let { if (it.isNotEmpty()) Line(it, color = Fg2, size = 16, slide = true) }
        Place.PLAYER_INFO.of(x).let { if (it.isNotEmpty()) Line(it, Modifier.padding(top = 2.dp), Fg3, 12) }
    }
}

@Composable
private fun Transport() {
    val c = LocalContext.current
    val p = Model.player
    val accent = LocalAccent.current
    Row(Modifier.fillMaxWidth().padding(horizontal = 12.dp), Arrangement.SpaceBetween, Alignment.CenterVertically) {
        IcButton(R.drawable.ic_shuffle, "Shuffle ${if (p.shuffle) "on" else "off"}", if (p.shuffle) accent else Fg3) { Model.mode("shuffle" to !p.shuffle) }
        IcButton(R.drawable.ic_prev, "Previous", size = 40.dp, box = 62.dp) { PlaybackService.send(c, PlaybackService.PREV) }
        val source = remember { MutableInteractionSource() }
        // round while paused, squarer while playing
        val corner by animateIntAsState(if (p.playing) 34 else 50, bouncy(), label = "corner")
        Box(Modifier.size(72.dp).press(source, .9f).clip(RoundedCornerShape(if (redline) 0 else corner)).background(if (redline) Ink else accent).clickable(source, ripple()) { PlaybackService.send(c, PlaybackService.TOGGLE) }, Alignment.Center) { PlayIcon(if (redline) Color.White else Color.Black, 42.dp) }
        IcButton(R.drawable.ic_next, "Next", size = 40.dp, box = 62.dp) { PlaybackService.send(c, PlaybackService.NEXT) }
        IcButton(if (p.repeat == "track") R.drawable.ic_repeat_one else R.drawable.ic_repeat, "Repeat ${p.repeat}", if (p.repeat == "off") Fg3 else accent) {
            Model.mode("repeat" to when (p.repeat) { "off" -> "queue"; "queue" -> "track"; else -> "off" })
        }
    }
}

@Composable
private fun UpNext() {
    val q = Model.queue
    val i = q.indexOfFirst { it.id == Model.player.entry }
    val next = if (i < 0) null else q.getOrNull(i + 1) ?: if (Model.player.repeat == "queue") q.firstOrNull() else null
    Row(Modifier.fillMaxWidth().clickable { Nav.go(Panel.QUEUE) }.padding(horizontal = 24.dp, vertical = 7.dp), Arrangement.Center, Alignment.CenterVertically) {
        if (next == null) Line("Last track of the queue", color = Fg3, size = 12)
        else { Line("Next  ", color = Fg3, size = 12); Line(listOf(next.track.title, names(next.track.artist)).filter(String::isNotEmpty).joinToString(" · "), color = Fg2, size = 12) }
    }
}

// --------------------------------------------------------------- cover, lyrics

@Composable
private fun Stage(t: Track, words: Boolean, modifier: Modifier, hide: () -> Unit, tap: () -> Unit) {
    val c = LocalContext.current
    val scope = rememberCoroutineScope()
    val shift = remember { Animatable(0f) }
    // the way the queue went, for the direction the covers move in
    val at = Model.queue.indexOfFirst { it.id == Model.player.entry }
    var last by remember { mutableIntStateOf(at) }
    val forward = at >= last
    SideEffect { last = at }
    AnimatedContent(words, modifier, { (fadeIn(smooth()) + scaleIn(smooth(), .94f)) togetherWith (fadeOut(smooth(180)) + scaleOut(smooth(), .94f)) }, label = "stage") { w ->
        if (w) Lyrics(t, hide)
        else Box(
            Modifier.fillMaxSize().padding(horizontal = 28.dp, vertical = 10.dp).pointerInput(Unit) {
                detectHorizontalDragGestures(
                    onDragEnd = {
                        val far = abs(shift.value) > size.width * .22f
                        val next = shift.value < 0
                        if (far && Prefs.swipeCover) if (next) PlaybackService.send(c, PlaybackService.NEXT) else Model.previous(c)
                        scope.launch { shift.animateTo(0f, bouncy()) }
                    },
                    onDragCancel = { scope.launch { shift.animateTo(0f, bouncy()) } },
                ) { e, d -> if (Prefs.swipeCover) { e.consume(); scope.launch { shift.snapTo(shift.value + d) } } }
            },
            Alignment.Center,
        ) {
            val calm by animateFloatAsState(if (Model.player.playing || !Prefs.breathe) 1f else .9f, spring(.7f, 200f), label = "size")
            AnimatedContent(
                t.id, Modifier.graphicsLayer { translationX = shift.value; rotationZ = shift.value / 90f; scaleX = calm; scaleY = calm },
                {
                    // Redline: the new print drops in; its tape follows
                    if (redline) return@AnimatedContent (slideInVertically(smooth(340)) { -it / 8 } + fadeIn(smooth(200))) togetherWith fadeOut(smooth(160)) using SizeTransform(clip = false)
                    val d = if (forward) 1 else -1
                    (slideInHorizontally(smooth(420)) { d * it } + fadeIn(smooth(300)) + scaleIn(smooth(420), .8f)) togetherWith (slideOutHorizontally(smooth(420)) { -d * it } + fadeOut(smooth(300)) + scaleOut(smooth(420), .8f)) using SizeTransform(clip = false)
                }, label = "cover",
            ) { id ->
                val tape = transition.animateFloat({ if (Prefs.motion) tween(180, 320) else snap() }, label = "tape") { if (it == EnterExitState.PreEnter) 0f else 1f }
                CoverArt(id, Modifier.aspectRatio(1f).clickable(null, null, onClickLabel = Prefs.coverTap.label, onClick = tap)) { tape.value }
            }
        }
    }
}

@Composable
private fun CoverArt(id: Long, modifier: Modifier, tape: () -> Float) = when (Prefs.cover) {
    CoverStyle.ROUNDED -> if (redline) TapedCover(id, modifier, tape) else Cover(id, modifier.clip(RoundedCornerShape(18.dp)), "full")
    CoverStyle.SQUARE -> Cover(id, modifier, "full")
    CoverStyle.CIRCLE -> Cover(id, modifier.clip(CircleShape), "full")
    CoverStyle.RECORD, CoverStyle.CD -> Disc(id, modifier, Prefs.cover == CoverStyle.RECORD)
}

/** Two reflections across from each other. Only their arcs are drawn: a full sweep shows a seam where it closes. */
private fun androidx.compose.ui.graphics.drawscope.DrawScope.shine(r: Float, strength: Float) {
    val none = Color(0x00FFFFFF)
    val bright = Color.White.copy(alpha = strength)
    val brush = Brush.sweepGradient(.04f to none, .12f to bright, .2f to none, .54f to none, .62f to bright, .7f to none)
    val corner = Offset(center.x - r, center.y - r)
    for (a in listOf(.04f, .54f)) drawArc(brush, a * 360, .16f * 360, true, corner, Size(r * 2, r * 2))
}

/** A record with the cover as its label, or a CD printed with it. Starts and stops slowly, like the real thing. */
@Composable
private fun Disc(id: Long, modifier: Modifier, vinyl: Boolean) {
    val active = LocalActive.current
    val playing = Model.player.playing
    val spin = playing && active && Prefs.motion && Model.visible
    val speed = remember { Animatable(0f) }
    var angle by remember { mutableFloatStateOf(0f) }
    LaunchedEffect(spin) { speed.animateTo(if (spin) 1f else 0f, tween(if (spin) 900 else 1300)) }
    LaunchedEffect(spin) {
        var before = withFrameNanos { it }
        while (spin || speed.value > 0f) {
            val now = withFrameNanos { it }
            angle = (angle + (now - before) / 1e9f * Prefs.rpm * 6 * speed.value) % 360
            before = now
        }
    }
    val arm by animateFloatAsState(if (playing) 1f else 0f, spring(.75f, 60f), label = "arm")
    Box(modifier, Alignment.Center) {
        Box(Modifier.fillMaxSize().graphicsLayer { rotationZ = angle }, Alignment.Center) {
            if (vinyl) {
                Canvas(Modifier.fillMaxSize()) {
                    val r = size.minDimension / 2
                    drawCircle(Color(0xFF0E0E10), r)
                    drawCircle(Color(0xFF2A2A2E), r - 1.dp.toPx(), style = Stroke(1.5.dp.toPx()))
                    var g = r * .95f
                    var i = 0
                    while (g > r * .56f) { drawCircle(Color(if (i++ % 7 == 6) 0xFF060607 else 0xFF1D1D21), g, style = Stroke(1.dp.toPx())); g -= 3.4.dp.toPx() }
                    // light on the grooves
                    shine(r * .97f, .18f)
                }
                Cover(id, Modifier.fillMaxSize(.52f).clip(CircleShape), "full")
                Box(Modifier.fillMaxSize(.035f).background(Back, CircleShape))
            } else {
                Cover(id, Modifier.fillMaxSize().clip(CircleShape), "full")
                Canvas(Modifier.fillMaxSize()) {
                    val r = size.minDimension / 2
                    shine(r, .25f)
                    drawCircle(Color(0x99E8E8F0), r * .2f)
                    drawCircle(Color(0xFF9A9AA4), r * .2f, style = Stroke(1.dp.toPx()))
                    drawCircle(Back, r * .075f)
                }
            }
        }
        if (vinyl && Prefs.needle) Canvas(Modifier.fillMaxSize()) {
            val pivot = Offset(size.width * .95f, size.height * .05f)
            // from beside the record onto its outer grooves
            rotate(-14f + 17f * arm, pivot) {
                val elbow = Offset(size.width * .93f, size.height * .5f)
                val head = Offset(size.width * .86f, size.height * .64f)
                val metal = Color(0xFFC9C9D2)
                drawLine(metal, pivot, elbow, 4.dp.toPx(), StrokeCap.Round)
                drawLine(metal, elbow, head, 4.dp.toPx(), StrokeCap.Round)
                drawLine(Color(0xFFEDEDF2), head, Offset(head.x - size.width * .022f, head.y + size.height * .042f), 10.dp.toPx(), StrokeCap.Round)
            }
            drawCircle(Color(0xFF3A3A42), 13.dp.toPx(), pivot)
            drawCircle(Color(0xFFC9C9D2), 6.dp.toPx(), pivot)
        }
    }
}

private const val NOTHING = "Nothing found on LRCLIB either"

/** Lyrics found online stay for as long as the app runs; the files are not changed. */
private val foundOnline = HashMap<Long, JSONObject>()

@Composable
private fun Lyrics(t: Track, hide: () -> Unit) {
    var l by remember(t.id) { mutableStateOf<JSONObject?>(null) }
    var searching by remember(t.id) { mutableStateOf(false) }
    var none by remember(t.id) { mutableStateOf("") }
    val scope = rememberCoroutineScope()
    LaunchedEffect(t.id) { l = foundOnline[t.id] ?: ask("lyrics.get", "file_id" to t.id) as? JSONObject ?: JSONObject() }
    Box(Modifier.fillMaxSize().clickable(null, null, onClick = hide)) {
        val d = l
        if (d != null && !d.optBoolean("found")) Column(Modifier.fillMaxSize().padding(24.dp), Arrangement.Center, Alignment.CenterHorizontally) {
            Line(if (searching) "Searching…" else none.ifEmpty { "No lyrics in this file" }, color = Fg2)
            Spacer(Modifier.height(16.dp))
            if (!searching && none != NOTHING) Pill("Search online", R.drawable.ic_search) {
                searching = true
                scope.launch {
                    val r = ask("lyrics.candidates", "file_id" to t.id) as? JSONObject
                    val list = r?.optJSONArray("candidates")?.objects().orEmpty()
                    val best = list.getOrNull(r?.optInt("best", 0) ?: 0) ?: list.firstOrNull()
                    val text = best?.let { b -> listOf("synced", "syncedLyrics", "plain", "plainLyrics", "text").map { b.text(it) }.firstOrNull { it.length > 5 } }
                    val parsed = text?.let { ask("lyrics.parse", "text" to it) as? JSONObject }
                    if (r == null) none = "LRCLIB could not be reached"
                    else if (text == null || parsed == null) none = NOTHING
                    else l = parsed.put("found", true).put("text", text).also { foundOnline[t.id] = it }
                    searching = false
                }
            }
        }
        if (d != null && d.optBoolean("found")) Words(d)
        Box(Modifier.align(Alignment.TopEnd)) { IcButton(R.drawable.ic_close, "Back to the cover", Fg2, click = hide) }
    }
}

@Composable
private fun Words(d: JSONObject) {
    val synced = d.optBoolean("synced")
    val lines = remember(d) {
        if (synced) d.getJSONArray("lines").let { a -> List(a.length()) { a.getJSONArray(it).let { x -> x.getDouble(0) to x.getString(1) } } }
        else d.getString("text").lines().map { -1.0 to it }
    }
    val pos = livePosition()
    val now by remember(lines) { derivedStateOf { if (synced) lines.indexOfLast { it.first <= pos.value + .25 } else -1 } }
    val state = rememberLazyListState()
    LaunchedEffect(now) { if (now >= 0 && !state.isScrollInProgress) state.animateScrollToItem(now, -state.layoutInfo.viewportSize.height / 3) }
    val align = if (Prefs.lyricsCentered) TextAlign.Center else TextAlign.Start
    LazyColumn(
        // fades out towards the top and the bottom
        Modifier.fillMaxSize().padding(horizontal = 24.dp).graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }.drawWithContent {
            drawContent()
            drawRect(Brush.verticalGradient(0f to Color.Transparent, .08f to Color.Black, .9f to Color.Black, 1f to Color.Transparent), blendMode = BlendMode.DstIn)
        }, state, PaddingValues(vertical = 36.dp),
    ) {
        itemsIndexed(lines) { i, (at, s) ->
            val near by animateFloatAsState(if (!synced || i == now) 1f else if (redline) (if (i < now) .72f else .86f) else if (i < now) .32f else .5f, smooth(300), label = "line")
            val big by animateFloatAsState(if (i == now) 1.06f else 1f, bouncy(), label = "big")
            Text(
                s.ifEmpty { if (synced) "♪" else " " },
                Modifier.fillMaxWidth().then(if (synced) Modifier.clickable(null, null) { Model.seek(at) } else Modifier).padding(vertical = 7.dp)
                    // room for the current line, which is drawn a little larger
                    .padding(start = if (align == TextAlign.Center) 12.dp else 0.dp, end = if (align == TextAlign.Center) 12.dp else 24.dp)
                    .graphicsLayer { alpha = near; scaleX = big; scaleY = big; transformOrigin = TransformOrigin(if (align == TextAlign.Center) .5f else 0f, .5f) },
                Color.White, fontSize = Prefs.lyricsSize.sp, lineHeight = (Prefs.lyricsSize * 1.3f).sp, textAlign = align, fontWeight = if (synced) FontWeight.Bold else FontWeight.Normal,
            )
        }
    }
}

// ----------------------------------------------------------------- seek bar

@Composable
private fun Seek(duration: Double) {
    var held by remember { mutableStateOf<Float?>(null) }
    val live = livePosition(if (Prefs.seek == SeekStyle.WAVE) 50 else 100)
    val total = duration.coerceAtLeast(1.0)
    val accent = LocalAccent.current
    val style = Prefs.seek
    val thick by animateFloatAsState(if (held != null) 1f else 0f, bouncy(), label = "held")
    val waving = style == SeekStyle.WAVE && Model.player.playing && held == null && LocalActive.current && Prefs.motion
    val swing by animateFloatAsState(if (waving) 1f else 0f, smooth(500), label = "swing")
    val phase = if (waving) rememberInfiniteTransition(label = "wave").animateFloat(0f, 1f, infiniteRepeatable(tween(1600, easing = LinearEasing)), label = "phase") else remember { mutableFloatStateOf(0f) }
    fun share() = held ?: (live.value / total).toFloat().coerceIn(0f, 1f)
    Column(Modifier.padding(horizontal = 24.dp)) {
        Canvas(
            Modifier.fillMaxWidth().height(36.dp).semantics {
                contentDescription = "Position"
                progressBarRangeInfo = ProgressBarRangeInfo((live.value / total).toFloat().coerceIn(0f, 1f), 0f..1f)
                setProgress { Model.seek(it * total); true }
            }.pointerInput(total) {
                awaitEachGesture {
                    val d = awaitFirstDown()
                    d.consume()
                    fun at(x: Float) = (x / size.width).coerceIn(0f, 1f)
                    held = at(d.position.x)
                    var ok = false
                    while (true) {
                        val c = awaitPointerEvent().changes.find { it.id == d.id } ?: break
                        c.consume()
                        held = at(c.position.x)
                        if (!c.pressed) { ok = true; break }
                    }
                    if (ok) held?.let { Model.seek(it * total) }
                    held = null
                }
            },
        ) {
            val x = size.width * share()
            val y = size.height / 2
            val h = (if (style == SeekStyle.THIN) 2.dp else 5.dp).toPx() * (1 + thick * .6f)
            val rest = if (redline) Color(0x59000000) else Color(0x2EFFFFFF)
            if (style == SeekStyle.WAVE) {
                drawLine(rest, Offset(x, y), Offset(size.width, y), h, StrokeCap.Round)
                val long = 30.dp.toPx()
                val high = 5.dp.toPx() * swing
                val path = Path().apply {
                    moveTo(0f, y + high * sin(-phase.value * 2 * PI).toFloat())
                    var i = 0f
                    while (i < x) { i = minOf(i + 3f, x); lineTo(i, y + high * sin((i / long - phase.value) * 2 * PI).toFloat()) }
                }
                drawPath(path, accent, style = Stroke(h, cap = StrokeCap.Round, join = StrokeJoin.Round))
            } else {
                drawRoundRect(rest, Offset(0f, y - h / 2), Size(size.width, h), CornerRadius(h))
                drawRoundRect(accent, Offset(0f, y - h / 2), Size(x, h), CornerRadius(h))
            }
            if (redline) star(Offset(x, y), (if (style == SeekStyle.THIN) 8.dp else 12.dp).toPx() * (1 + thick * .3f))
            else drawCircle(accent, (if (style == SeekStyle.THIN) 4.dp else 7.dp).toPx() * (1 + thick * .5f), Offset(x, y))
        }
        Row {
            val pos by remember(total) { derivedStateOf { (held?.let { it * total } ?: live.value).toLong() } }
            Line(clock(pos.toDouble()), color = Fg2, size = 13)
            Spacer(Modifier.weight(1f))
            Line(if (Prefs.remaining) "-" + clock((duration.toLong() - pos).coerceAtLeast(0).toDouble()) else clock(duration), Modifier.clickable(null, null) { Prefs.remaining = !Prefs.remaining }, Fg2, 13)
        }
    }
}
