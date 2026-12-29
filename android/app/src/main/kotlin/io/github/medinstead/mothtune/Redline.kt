package io.github.medinstead.mothtune

import androidx.compose.foundation.background
import androidx.compose.foundation.basicMarquee
import androidx.compose.foundation.layout.*
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.*
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

/*
 * The Redline look, as in the desktop app of this fork: black pages with cut-out
 * page titles, a red player with a taped cover print, and a yellow star-point
 * edge above the mini player. Red marks what plays, yellow what is switched on.
 */

enum class AppStyle(val label: String) { REDLINE("Redline"), MOTHTUNE("Mothtune (original)") }

val redline get() = Prefs.style == AppStyle.REDLINE

val Ink = Color(0xFF0C0B0D)
val Red = Color(0xFFE60012)
val Paper = Color(0xFFF5F1E6)
val Yellow = Color(0xFFFFD400)
val Anton = FontFamily(Font(R.font.anton))
val ArchivoBlack = FontFamily(Font(R.font.archivo_black))

/** On a red surface the quieter text colours have to be stronger to stay readable. */
val LocalOnRed = compositionLocalOf { false }

private val tileColours = listOf(Paper, Red, Ink, Paper, Yellow, Ink, Paper, Red, Yellow, Paper, Ink, Red)
private val tilt = listOf(2f, 0f, -2.5f, 0f, -1.5f, 2f, 0f, -2f)

/** Every letter on its own scrap of paper; a long text is set plainly instead. */
@Composable
fun Tiles(text: String, size: Int, modifier: Modifier = Modifier, max: Int = 10, slide: Boolean = false) {
    // a fixed size: the tiles are a picture of the title and must fit beside the buttons
    val font = with(LocalDensity.current) { size.dp.toSp() }
    val onRed = LocalOnRed.current
    if (text.length > max) return Text(
        text.uppercase(), if (slide && Prefs.motion && LocalActive.current) modifier.basicMarquee(iterations = Int.MAX_VALUE, repeatDelayMillis = 2500, initialDelayMillis = 2500) else modifier,
        Paper, fontSize = font * .92f, lineHeight = font * 1.3f, fontFamily = Anton, maxLines = 1, overflow = TextOverflow.Ellipsis,
    )
    Row(modifier.padding(vertical = 3.dp).clearAndSetSemantics { contentDescription = text }) {
        var n = 0
        text.uppercase().forEach { ch ->
            if (ch.isWhitespace()) Spacer(Modifier.width((size * .22f).dp))
            else {
                val i = n++
                val back = tileColours[i % tileColours.size].let { if (onRed && it == Red) Ink else it }
                Box(
                    Modifier.padding(horizontal = .5.dp).graphicsLayer { rotationZ = tilt[i % tilt.size] }.drawBehind {
                        drawRect(Color(0x9E000000), Offset(2.dp.toPx(), 2.dp.toPx()), this.size)
                        drawRect(back)
                        if (back == Ink) drawRect(Paper.copy(alpha = .4f), style = Stroke(1.dp.toPx()))
                    }.padding(horizontal = (size * .11f).dp),
                    Alignment.Center,
                ) { Text("$ch", color = if (back == Paper || back == Yellow) Ink else Paper, fontSize = font, lineHeight = font * 1.2f, fontFamily = Anton) }
            }
        }
    }
}

/** The uneven points of the edge: along it, and how far they reach. Repeats every 124 dp. */
private val points = listOf(0f to 2f, 15f to 11f, 24f to 4f, 36f to 8f, 46f to 2f, 68f to 16f, 82f to 4f, 98f to 10f)

@Composable
fun StarEdge(modifier: Modifier = Modifier) = Spacer(
    modifier.fillMaxWidth().height(20.dp).drawBehind {
        val u = 1.dp.toPx()
        val line = Path().apply {
            var x = 0f
            moveTo(0f, size.height - 2 * u)
            while (x < size.width) {
                points.forEach { (a, r) -> lineTo(x + a * u, size.height - r * u) }
                x += 124 * u
            }
            lineTo(x, size.height - 2 * u)
        }
        val under = Path().apply { addPath(line); lineTo(size.width + 124 * u, size.height + 6 * u); lineTo(0f, size.height + 6 * u); close() }
        translate(top = -4 * u) { drawPath(under, Red) }
        drawPath(under, Ink)
        drawPath(line, Yellow, style = Stroke(1.5f * u, miter = 8f))
    },
)

/** The cover as a print with a strip of tape; [tape] is how much of the strip is on. */
@Composable
fun TapedCover(id: Long, modifier: Modifier, tape: () -> Float) = Box(modifier, Alignment.Center) {
    Box(Modifier.fillMaxHeight(.93f).aspectRatio(.87f).graphicsLayer { rotationZ = -3f }, Alignment.TopCenter) {
        Box(Modifier.fillMaxSize().drawBehind { drawRect(Ink, Offset(8.dp.toPx(), 8.dp.toPx()), size) }.background(Paper).padding(start = 9.dp, top = 9.dp, end = 9.dp)) {
            Cover(id, Modifier.fillMaxWidth().aspectRatio(1f).background(Color(0xFF1A191C)), "full")
        }
        Box(
            Modifier.offset(y = (-10).dp).size(84.dp, 22.dp).graphicsLayer {
                rotationZ = -4f
                scaleX = tape()
                transformOrigin = TransformOrigin(0f, .5f)
            }.background(Color(0xE0FFECBE)),
        )
    }
}

/** The handle of the seek bar. */
fun DrawScope.star(at: Offset, r: Float) {
    val p = Path()
    for (i in 0 until 10) {
        val a = -PI / 2 - .17 + i * PI / 5
        val d = if (i % 2 == 0) r else r * .45f
        val x = at.x + d * cos(a).toFloat()
        val y = at.y + d * sin(a).toFloat()
        if (i == 0) p.moveTo(x, y) else p.lineTo(x, y)
    }
    p.close()
    translate(2.dp.toPx(), 2.dp.toPx()) { drawPath(p, Color.Black) }
    drawPath(p, Yellow)
}
