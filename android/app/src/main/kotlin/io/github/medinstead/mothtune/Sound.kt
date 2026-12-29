package io.github.medinstead.mothtune

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.progressSemantics
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import org.json.JSONObject

/** Gains for 32, 64, 125, 250, 500 Hz, 1, 2, 4, 8 and 16 kHz. */
private val presets = linkedMapOf(
    "Flat" to listOf(0, 0, 0, 0, 0, 0, 0, 0, 0, 0), "Bass boost" to listOf(6, 5, 4, 2, 0, 0, 0, 0, 0, 0), "Less bass" to listOf(-6, -5, -3, -1, 0, 0, 0, 0, 0, 0),
    "Treble boost" to listOf(0, 0, 0, 0, 0, 0, 1, 3, 4, 5), "Rock" to listOf(4, 3, 2, 0, -1, -1, 1, 2, 3, 4), "Pop" to listOf(-1, 0, 2, 3, 3, 2, 0, -1, -1, 0),
    "Electronic" to listOf(5, 4, 1, 0, -2, 1, 0, 1, 4, 5), "Hip-hop" to listOf(5, 4, 2, 2, -1, -1, 1, 0, 1, 2), "Jazz" to listOf(3, 2, 1, 2, -1, -1, 0, 1, 2, 3),
    "Classical" to listOf(3, 2, 1, 0, 0, 0, -1, -1, 1, 2), "Acoustic" to listOf(3, 3, 2, 1, 1, 1, 2, 2, 2, 1), "Vocals" to listOf(-2, -2, -1, 1, 3, 4, 3, 2, 0, -1),
    "Small speakers" to listOf(0, 2, 5, 4, 2, 1, 0, 1, 2, 2), "Night" to listOf(-4, -3, -1, 0, 1, 2, 1, 0, -1, -2),
)

private fun change(part: String, edit: JSONObject.() -> Unit) {
    val now = Model.config?.optJSONObject(part) ?: return
    Model.set(part, JSONObject(now.toString()).apply(edit))
}

@Composable
fun EqualizerSheet(close: () -> Unit) = Sheet("Equalizer", close) { Equalizer() }

@Composable
fun Equalizer() {
    val eq = Model.config?.optJSONObject("eq") ?: return
    val bands = eq.getJSONArray("bands").objects()
    val on = eq.optBoolean("enabled")
    Toggle("Equalizer", on) { v -> change("eq") { put("enabled", v) } }
    Pills {
        presets.forEach { (name, gains) ->
            Pill(name, on = on && eq.text("preset") == name) {
                change("eq") {
                    put("enabled", true).put("preset", name)
                    // room for what gets louder, otherwise it would distort
                    put("preamp", -(gains.max().coerceAtLeast(0)) / 2.0)
                    getJSONArray("bands").objects().forEachIndexed { i, b -> b.put("gain", gains.getOrElse(i) { 0 }.toDouble()) }
                }
            }
        }
    }
    Row(Modifier.fillMaxWidth().padding(horizontal = 10.dp, vertical = 8.dp), Arrangement.SpaceBetween) {
        bands.forEachIndexed { i, b ->
            val f = b.getDouble("freq")
            Band(if (f >= 1000) "${(f / 1000).toInt()}k" else "${f.toInt()}", b.getDouble("gain").toFloat(), on, Modifier.weight(1f)) { g ->
                change("eq") { put("enabled", true).put("preset", "Custom"); getJSONArray("bands").getJSONObject(i).put("gain", g.toDouble()) }
            }
        }
    }
    Level("Overall level", eq.optDouble("preamp", 0.0).toFloat(), -12f..6f, { "%+.1f dB".format(it) }) { v -> change("eq") { put("preamp", v.toDouble()) } }
    val fx = Model.config?.optJSONObject("fx") ?: return
    Toggle("Deeper bass", fx.optBoolean("bass_enabled")) { v -> change("fx") { put("bass_enabled", v) } }
    if (fx.optBoolean("bass_enabled")) Level("Strength", fx.optDouble("bass_gain", 4.0).toFloat(), 0f..12f, { "%.0f dB".format(it) }) { v -> change("fx") { put("bass_gain", v.toDouble()) } }
    Toggle("Wider stereo", fx.optBoolean("widen_enabled")) { v -> change("fx") { put("widen_enabled", v) } }
    if (fx.optBoolean("widen_enabled")) Level("Width", fx.optDouble("widen_amount", 1.3).toFloat(), 0f..2f, { "%.0f %%".format(it * 100) }) { v -> change("fx") { put("widen_amount", v.toDouble()) } }
    Toggle("Night mode", fx.optBoolean("comp_enabled"), "Quiet parts louder, loud parts quieter") { v -> change("fx") { put("comp_enabled", v) } }
}

/** One band as an upright slider; the value is sent when the finger is lifted. */
@Composable
private fun Band(label: String, gain: Float, on: Boolean, modifier: Modifier, set: (Float) -> Unit) {
    var held by remember { mutableStateOf<Float?>(null) }
    // keeps the new value until the engine has confirmed it
    LaunchedEffect(gain) { held = null }
    val shown by androidx.compose.animation.core.animateFloatAsState(held ?: gain, if (held != null) androidx.compose.animation.core.snap() else bouncy(), label = "gain")
    val apply by rememberUpdatedState(set)
    val accent = if (on) LocalAccent.current else Fg3
    Column(modifier, horizontalAlignment = Alignment.CenterHorizontally) {
        Line(if ((held ?: gain) == 0f) "0" else "%+.0f".format(held ?: gain), color = Fg2, size = 11)
        Canvas(
            Modifier.fillMaxWidth().height(168.dp).semantics { contentDescription = "$label hertz" }.progressSemantics(gain, -12f..12f).pointerInput(Unit) {
                awaitEachGesture {
                    val d = awaitFirstDown()
                    d.consume()
                    fun at(y: Float) = (Math.round((12 - (y / size.height).coerceIn(0f, 1f) * 24) * 2) / 2f)
                    held = at(d.position.y)
                    while (true) {
                        val c = awaitPointerEvent().changes.find { it.id == d.id } ?: break
                        c.consume()
                        held = at(c.position.y)
                        if (!c.pressed) break
                    }
                    held?.let { apply(it) }
                }
            },
        ) {
            val w = 5.dp.toPx()
            val x = size.width / 2
            val y = size.height * (12 - shown) / 24
            drawRoundRect(Color(0x24FFFFFF), Offset(x - w / 2, 0f), Size(w, size.height), CornerRadius(w))
            drawRoundRect(accent, Offset(x - w / 2, minOf(y, size.height / 2)), Size(w, kotlin.math.abs(y - size.height / 2)), CornerRadius(w))
            drawCircle(accent, if (held != null) 10.dp.toPx() else 7.dp.toPx(), Offset(x, y))
        }
        Line(label, color = Fg2, size = 11)
    }
}
