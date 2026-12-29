package io.github.medinstead.mothtune

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.BitmapShader
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.Shader
import android.os.Build
import android.os.Bundle
import android.util.SizeF
import android.widget.RemoteViews
import org.json.JSONArray
import org.json.JSONObject

/** What is playing, on the home screen: a bar, a card with more buttons, or a square, depending on its size. */
class PlayerWidget : AppWidgetProvider() {
    override fun onUpdate(c: Context, m: AppWidgetManager, ids: IntArray) = refresh(c)
    override fun onAppWidgetOptionsChanged(c: Context, m: AppWidgetManager, id: Int, o: Bundle) = refresh(c)

    companion object {
        // used on the main thread only
        private var title = ""
        private var second = ""
        private var track = 0L
        private var cover: Bitmap? = null
        private var tint = 0
        private var playing = false
        private var shuffle = false
        private var repeat = "off"

        private fun ids(c: Context) = AppWidgetManager.getInstance(c).getAppWidgetIds(ComponentName(c, PlayerWidget::class.java))

        /** Asks the system to offer the widget; false where the launcher cannot. */
        fun offer(c: Context): Boolean = AppWidgetManager.getInstance(c).let { it.isRequestPinAppWidgetSupported && it.requestPinAppWidget(ComponentName(c, PlayerWidget::class.java), null, null) }

        fun show(c: Context, playing: Boolean, shuffle: Boolean, repeat: String) {
            this.playing = playing
            this.shuffle = shuffle
            this.repeat = repeat
            draw(c)
        }

        fun show(c: Context, title: String, second: String, track: Long) {
            val app = c.applicationContext
            this.title = title
            this.second = second
            this.track = track
            if (ids(app).isEmpty()) return
            Engine.call("art.get", params("file_id" to track, "kind" to "full")) { r, _ ->
                if (track != this.track) return@call
                val a = r as? JSONObject
                val accent = a?.optJSONObject("meta")?.optJSONArray("accent")
                tint = accent?.let { Color.rgb(it.getInt(0), it.getInt(1), it.getInt(2)) } ?: 0
                cover = a?.text("path")?.let(::rounded)
                draw(app)
            }
        }

        /** Everything anew, also without the service: after a restart or when just placed. */
        fun refresh(c: Context) {
            val app = c.applicationContext
            if (ids(app).isEmpty()) return
            draw(app)
            Engine.call("player.state") { s, _ ->
                val p = s as? JSONObject ?: return@call
                playing = p.optBoolean("playing")
                shuffle = p.optBoolean("shuffle")
                repeat = p.optString("repeat", "off")
                val id = p.optLong("file_id", 0)
                if (id == 0L) return@call draw(app)
                Engine.call("tracks.get", params("ids" to listOf(id).json())) { r, _ ->
                    (r as? JSONArray)?.optJSONObject(0)?.let(Track::of)?.let { show(app, it.title, Place.WIDGET_SUB.of(it), id) }
                }
            }
        }

        private fun draw(c: Context) {
            val ids = ids(c)
            if (ids.isEmpty()) return
            val m = AppWidgetManager.getInstance(c)
            if (Build.VERSION.SDK_INT >= 31) return m.updateAppWidget(
                ids,
                RemoteViews(mapOf(SizeF(110f, 40f) to views(c, R.layout.widget_square), SizeF(220f, 40f) to views(c, R.layout.widget_bar), SizeF(110f, 110f) to views(c, R.layout.widget_square), SizeF(220f, 110f) to views(c, R.layout.widget_card))),
            )
            for (id in ids) {
                val o = m.getAppWidgetOptions(id)
                val (w, h) = o.getInt(AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH) to o.getInt(AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT)
                m.updateAppWidget(id, views(c, if (w in 1..219) R.layout.widget_square else if (h >= 110) R.layout.widget_card else R.layout.widget_bar))
            }
        }

        private fun views(c: Context, layout: Int) = RemoteViews(c.packageName, layout).apply {
            setTextViewText(R.id.title, title.ifEmpty { "Mothtune" })
            setTextViewText(R.id.second, if (title.isEmpty()) "Nothing is playing" else second)
            if (cover != null) setImageViewBitmap(R.id.cover, cover) else setImageViewResource(R.id.cover, R.drawable.ic_note)
            setImageViewResource(R.id.play, if (playing) R.drawable.ic_pause else R.drawable.ic_play)
            setContentDescription(R.id.play, if (playing) "Pause" else "Play")
            val back = when (Prefs.widget) {
                WidgetLook.DARK -> 0xF0121218.toInt()
                WidgetLook.CLEAR -> 0x59000000
                WidgetLook.COVER -> if (tint == 0) 0xF0121218.toInt() else mix(tint, 0xFF0B0B10.toInt(), .68f)
            }
            setInt(R.id.back, "setColorFilter", back or 0xFF000000.toInt())
            setInt(R.id.back, "setImageAlpha", Color.alpha(back))
            setOnClickPendingIntent(R.id.root, PendingIntent.getActivity(c, 0, Intent(c, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE))
            fun button(id: Int, action: String) = setOnClickPendingIntent(id, PlaybackService.pending(c, action))
            button(R.id.play, PlaybackService.TOGGLE)
            button(R.id.next, PlaybackService.NEXT)
            if (layout == R.layout.widget_square) return@apply
            button(R.id.prev, PlaybackService.PREV)
            if (layout != R.layout.widget_card) return@apply
            button(R.id.shuffle, PlaybackService.SHUFFLE)
            button(R.id.repeat, PlaybackService.REPEAT)
            setInt(R.id.shuffle, "setImageAlpha", if (shuffle) 255 else 90)
            setInt(R.id.repeat, "setImageAlpha", if (repeat != "off") 255 else 90)
            setImageViewResource(R.id.repeat, if (repeat == "track") R.drawable.ic_repeat_one else R.drawable.ic_repeat)
        }

        private fun mix(a: Int, b: Int, f: Float): Int {
            fun x(p: Int, q: Int) = (p * (1 - f) + q * f).toInt()
            return Color.rgb(x(Color.red(a), Color.red(b)), x(Color.green(a), Color.green(b)), x(Color.blue(a), Color.blue(b)))
        }

        /** Square with round corners: widgets cannot clip pictures themselves before Android 12. Small, as it is sent to the launcher. */
        private fun rounded(path: String): Bitmap? {
            val o = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeFile(path, o)
            o.inSampleSize = 1
            while (minOf(o.outWidth, o.outHeight) / (o.inSampleSize * 2) >= SIDE) o.inSampleSize *= 2
            o.inJustDecodeBounds = false
            val b = BitmapFactory.decodeFile(path, o) ?: return null
            val s = SIDE.toFloat() / minOf(b.width, b.height)
            val out = Bitmap.createBitmap(SIDE, SIDE, Bitmap.Config.ARGB_8888)
            val shader = BitmapShader(b, Shader.TileMode.CLAMP, Shader.TileMode.CLAMP).apply { setLocalMatrix(Matrix().apply { setScale(s, s); postTranslate((SIDE - b.width * s) / 2, (SIDE - b.height * s) / 2) }) }
            Canvas(out).drawRoundRect(0f, 0f, SIDE.toFloat(), SIDE.toFloat(), SIDE * .12f, SIDE * .12f, Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG).apply { this.shader = shader })
            return out
        }

        private const val SIDE = 256
    }
}
