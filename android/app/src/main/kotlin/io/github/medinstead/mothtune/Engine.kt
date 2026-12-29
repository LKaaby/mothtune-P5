package io.github.medinstead.mothtune

import android.os.Handler
import android.os.Looper
import android.util.Log
import org.json.JSONObject
import java.util.concurrent.CopyOnWriteArraySet
import java.util.concurrent.Executors

/** The Rust engine (engine/src/android.rs). Results and events arrive on the main thread. */
object Engine {
    private const val TAG = "Mothtune"
    private val main = Handler(Looper.getMainLooper())

    // Starting waits in line before the first call; player commands keep their order.
    private val commands = Executors.newSingleThreadExecutor()
    private val queries = Executors.newFixedThreadPool(4)
    private val listeners = CopyOnWriteArraySet<(String, JSONObject) -> Unit>()
    private val started = java.util.concurrent.CountDownLatch(1)

    @Volatile
    var failure: String? = null
        private set

    fun start(dir: String, device: String) = commands.execute {
        failure = try {
            System.loadLibrary("mothtune_engine")
            nativeStart(dir, device)
        } catch (e: UnsatisfiedLinkError) {
            e.message ?: "the engine does not run on this phone"
        }
        failure?.let {
            Log.e(TAG, "engine: $it")
            onEvent("fatal", JSONObject().put("message", it).toString())
        }
        started.countDown()
    }

    /** Waits for the answer; null when it fails (the reason is logged). Not for the main thread. */
    fun blocking(method: String, params: JSONObject = JSONObject()): Any? {
        started.await()
        if (failure != null) return null
        val r = JSONObject(nativeCall(method, params.toString()))
        if (r.has("error")) Log.w(TAG, "$method: ${r.getString("error")}")
        return r.opt("result").takeUnless { it == JSONObject.NULL }
    }

    /** [done] gets the bare result (JSONArray, JSONObject, Boolean, …) or the error text. */
    fun call(method: String, params: JSONObject = JSONObject(), done: ((result: Any?, error: String?) -> Unit)? = null) {
        val pool = if (method.startsWith("player.") || method.startsWith("queue.")) commands else queries
        pool.execute {
            started.await()
            val r = failure?.let { JSONObject().put("error", it) } ?: JSONObject(nativeCall(method, params.toString()))
            val error = if (r.has("error")) r.getString("error") else null
            if (error != null) Log.w(TAG, "$method: $error")
            if (done != null) main.post { done(r.opt("result").takeUnless { it == JSONObject.NULL }, error) }
        }
    }

    fun save() = commands.execute { if (failure == null) nativeSave() }

    fun listen(l: (String, JSONObject) -> Unit) = listeners.add(l)
    fun unlisten(l: (String, JSONObject) -> Unit) = listeners.remove(l)

    /** Called by the engine from its own threads. */
    @JvmStatic
    fun onEvent(name: String, data: String) {
        if (name == "library.warning" || name == "player.error") Log.w(TAG, "$name $data")
        main.post {
            val d = JSONObject(data)
            listeners.forEach { it(name, d) }
        }
    }

    @JvmStatic
    private external fun nativeStart(dir: String, device: String): String?

    @JvmStatic
    private external fun nativeCall(method: String, params: String): String

    @JvmStatic
    private external fun nativeSave()
}
