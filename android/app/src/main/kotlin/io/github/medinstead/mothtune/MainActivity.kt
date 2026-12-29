package io.github.medinstead.mothtune

import android.Manifest.permission.POST_NOTIFICATIONS
import android.Manifest.permission.READ_EXTERNAL_STORAGE
import android.Manifest.permission.READ_MEDIA_AUDIO
import android.content.pm.PackageManager.PERMISSION_GRANTED
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.storage.StorageManager
import android.provider.DocumentsContract
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.*
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.*
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import java.io.File

class MainActivity : ComponentActivity() {
    private val music = if (Build.VERSION.SDK_INT >= 33) READ_MEDIA_AUDIO else READ_EXTERNAL_STORAGE
    private val permissions = registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { r ->
        if (r[music] == true) Model.rescan() else if (r[music] == false) Model.message = "Mothtune needs access to your music files."
    }
    private val folder = registerForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
        val path = uri?.let(::pathOf)
        if (path != null) Model.act("library.addRoot", "path" to path)
        else if (uri != null) Model.message = "This folder is not on the phone or the SD card."
    }

    override fun onCreate(saved: Bundle?) {
        super.onCreate(saved)
        enableEdgeToEdge(SystemBarStyle.dark(0), SystemBarStyle.dark(0))
        setContent { Ui { folder.launch(null) } }
        val wanted = listOfNotNull(music, POST_NOTIFICATIONS.takeIf { Build.VERSION.SDK_INT >= 33 }).filter { checkSelfPermission(it) != PERMISSION_GRANTED }
        if (wanted.isNotEmpty() && saved == null) permissions.launch(wanted.toTypedArray())
    }

    override fun onStart() {
        super.onStart()
        Model.visible = true
    }

    override fun onStop() {
        Model.visible = false
        if (!isChangingConfigurations) {
            Engine.save()
            Model.syncSoon()
        }
        super.onStop()
    }

    /** The real path of a picked folder ("primary:Music", "1A2B-3C4D:Music"): the engine reads files directly. */
    private fun pathOf(tree: Uri): String? {
        if (tree.authority != "com.android.externalstorage.documents") return null
        val (volume, inside) = DocumentsContract.getTreeDocumentId(tree).split(':', limit = 2).also { if (it.size < 2) return null }
        val v = getSystemService(StorageManager::class.java).storageVolumes.find { if (volume == "primary") it.isPrimary else it.uuid.equals(volume, true) }
        return v?.directory?.let { File(it, inside).path.trimEnd('/') }?.takeIf { File(it).isDirectory }
    }
}

@Composable
private fun Ui(addFolder: () -> Unit) {
    // cover of the current track: blurred by the engine beforehand, drawing it costs nothing extra
    val id = Model.player.track
    var art by remember { mutableStateOf<Art.Picture?>(null) }
    LaunchedEffect(id) { art = if (id != 0L) Art.load(id, "bg") else null }
    val own = Prefs.accent
    val accent by animateColorAsState(if (redline) Yellow else if (own != 0) Color(own) else readable(art?.accent?.let(::Color) ?: Amber), smooth(700), label = "accent")

    MaterialTheme(darkColorScheme(primary = accent, onPrimary = Color.Black, secondaryContainer = Color(0x38FFFFFF), surface = Back, background = Back)) {
        CompositionLocalProvider(LocalAccent provides accent, LocalContentColor provides Fg) {
            val snack = remember { SnackbarHostState() }
            LaunchedEffect(Model.message) { Model.message?.let { snack.showSnackbar(it, duration = SnackbarDuration.Short); if (Model.message == it) Model.message = null } }
            val panels = Prefs.panels
            var shown by rememberSaveable { mutableStateOf(Prefs.startPanel) }
            val pager = rememberPagerState(panels.indexOf(shown).coerceAtLeast(0)) { panels.size }
            val scope = rememberCoroutineScope()
            val here = panels.getOrElse(pager.currentPage) { Panel.SETTINGS }
            val keys = LocalFocusManager.current
            // the keyboard belongs to the panel it was opened on
            LaunchedEffect(pager.currentPage) { keys.clearFocus() }
            LaunchedEffect(pager.settledPage) { panels.getOrNull(pager.settledPage)?.let { shown = it } }
            // rearranged in the settings: stay on the same panel
            LaunchedEffect(panels) { panels.indexOf(shown).let { if (it >= 0 && it != pager.currentPage) pager.scrollToPage(it) } }
            suspend fun show(p: Panel) {
                val i = panels.indexOf(p)
                if (i < 0) return
                if (Prefs.motion) pager.animateScrollToPage(i, animationSpec = smooth(380)) else pager.scrollToPage(i)
            }
            LaunchedEffect(Nav.panel) { Nav.panel?.let { Nav.panel = null; scope.launch { show(it) } } }

            val bar = WindowInsets.navigationBars
            Box(Modifier.fillMaxSize().background(if (redline) Ink else Back).drawBehind {
                // the player is a red page that comes in with the swipe, up to behind the status bar
                val i = panels.indexOf(Panel.PLAYING)
                if (redline && i >= 0) drawRect(Red, Offset((i - pager.currentPage - pager.currentPageOffsetFraction) * size.width, 0f), Size(size.width, size.height - bar.getBottom(this)))
            }) {
                if (!redline) Backdrop(art)
                Column(Modifier.fillMaxSize().systemBarsPadding().imePadding()) {
                    Box(Modifier.weight(1f).fillMaxWidth()) {
                        HorizontalPager(pager, Modifier.fillMaxSize(), verticalAlignment = Alignment.Top, userScrollEnabled = Prefs.swipePanels, key = { panels[it] }) { i ->
                            CompositionLocalProvider(LocalActive provides (i == pager.currentPage && !Nav.recap)) {
                                when (panels[i]) {
                                    Panel.QUEUE -> QueueScreen()
                                    Panel.PLAYING -> CompositionLocalProvider(LocalOnRed provides redline) { NowPlaying() }
                                    Panel.FOLDERS -> FoldersScreen(addFolder)
                                    Panel.PLAYLISTS -> PlaylistsScreen()
                                    Panel.SEARCH -> SearchScreen()
                                    Panel.STATS -> StatsScreen()
                                    Panel.SETTINGS -> SettingsScreen(addFolder)
                                }
                            }
                        }
                        SnackbarHost(snack, Modifier.align(Alignment.BottomCenter))
                    }
                    AnimatedVisibility(Model.scan != null) { Line(Model.scan.orEmpty(), Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp), Fg2, 12) }
                    AnimatedVisibility(Prefs.mini && here != Panel.PLAYING, enter = expandVertically(smooth(260)) + fadeIn(smooth(260)), exit = shrinkVertically(smooth(260)) + fadeOut(smooth(180))) {
                        MiniPlayer { scope.launch { show(Panel.PLAYING) } }
                    }
                    PanelBar(panels, { pager.currentPage + pager.currentPageOffsetFraction }, here) { p ->
                        // once more on the panel one is in: back to its beginning
                        if (p == here && p == Panel.SEARCH) Nav.group = null
                        scope.launch { show(p) }
                    }
                }
                AnimatedVisibility(Nav.recap, enter = slideInVertically(smooth(420)) { it } + fadeIn(smooth()), exit = slideOutVertically(smooth(320)) { it } + fadeOut(smooth())) { RecapScreen { Nav.recap = false } }
            }
        }
    }
}

/** The marker follows the finger while swiping: [at] is read only while drawing. */
@Composable
private fun PanelBar(panels: List<Panel>, at: () -> Float, here: Panel, go: (Panel) -> Unit) {
    val accent = LocalAccent.current
    Row(Modifier.fillMaxWidth().background(if (redline) Ink else Color(0x59000000)).drawBehind {
        val w = size.width / panels.size
        val pill = Size(minOf(w - 8.dp.toPx(), 52.dp.toPx()), 30.dp.toPx())
        val left = Offset(w * (at() + .5f) - pill.width / 2, 5.dp.toPx())
        if (redline) drawRect(Red, left, pill) else drawRoundRect(accent.copy(alpha = .2f), left, pill, CornerRadius(pill.height / 2))
    }) {
        panels.forEach { p ->
            val on = p == here
            val c by animateColorAsState(if (on) (if (redline) Color.White else accent) else Fg2, smooth(220), label = "panel")
            val s by animateFloatAsState(if (on) 1.08f else 1f, bouncy(), label = "size")
            Column(
                Modifier.weight(1f).clickable(null, null, onClickLabel = p.label, role = Role.Tab) { go(p) }.semantics { selected = on; if (!Prefs.labels) contentDescription = p.label }.padding(top = 8.dp, bottom = 7.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Ic(p.icon, null, Modifier.graphicsLayer { scaleX = s; scaleY = s }, c)
                if (Prefs.labels) Line(p.label, Modifier.padding(top = 5.dp), c, 10)
            }
        }
    }
}

@Composable
private fun Backdrop(art: Art.Picture?) = when (Prefs.backdrop) {
    Backdrop.BLACK -> Box(Modifier.fillMaxSize().background(Color.Black))
    Backdrop.DARK -> Unit
    Backdrop.GLOW -> { val a = LocalAccent.current; Box(Modifier.fillMaxSize().background(Brush.verticalGradient(0f to a.copy(alpha = .34f), .6f to a.copy(alpha = .05f), 1f to Color.Transparent))) }
    Backdrop.COVER -> {
        Crossfade(art, animationSpec = smooth(700), label = "backdrop") { a -> if (a != null) Image(remember(a) { a.bitmap.asImageBitmap() }, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop) else Box(Modifier.fillMaxSize()) }
        Box(Modifier.fillMaxSize().background(if (art != null) Back.copy(alpha = Prefs.dim / 100f) else Color.Transparent))
    }
}

/** Dark cover colours are lightened until they stand out from the background. */
private fun readable(c: Color): Color {
    var r = c
    repeat(8) { if (r.luminance() < .3f) r = lerp(r, Color.White, .15f) }
    return r
}
