package otaku.bridge

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.launch
import kotlinx.coroutines.runInterruptible
import kotlinx.coroutines.withTimeout
import org.json.JSONObject
import org.koitharu.kotatsu.parsers.exception.AuthRequiredException
import org.koitharu.kotatsu.parsers.exception.ContentUnavailableException
import org.koitharu.kotatsu.parsers.exception.NotFoundException
import org.koitharu.kotatsu.parsers.exception.ParseException
import org.koitharu.kotatsu.parsers.exception.TooManyRequestExceptions
import java.io.File
import java.io.IOException
import java.io.PrintStream
import java.net.SocketTimeoutException
import java.net.UnknownHostException
import java.util.concurrent.ConcurrentHashMap
import kotlin.system.exitProcess

/**
 * Runs Kotatsu's parsers for the app. One JSON object per line comes in on stdin:
 * `{"id": 1, "method": "list", "params": {...}}`, and one goes out on stdout for each:
 * `{"id": 1, "ok": true, "result": ...}` or `{"id": 1, "ok": false, "kind": "...", "error": "..."}`.
 * Answers come in the order they are ready. The program ends when stdin does.
 */
fun main(args: Array<String>) {
    val out = PrintStream(System.out, false, "UTF-8")
    // Whatever a library prints must not end up between the answers.
    System.setOut(System.err)

    val data = File(args.getOrNull(args.indexOf("--data") + 1)?.takeIf { "--data" in args } ?: "bridge-data")
    val service = Service(data)
    val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO.limitedParallelism(96))
    val running = ConcurrentHashMap<Long, Job>()

    fun answer(json: JSONObject) = synchronized(out) {
        out.print(json.toString() + "\n")
        out.flush()
    }

    for (line in System.`in`.bufferedReader(Charsets.UTF_8).lineSequence()) {
        val request = runCatching { JSONObject(line) }.getOrNull() ?: continue
        val id = request.optLong("id")
        val method = request.optString("method")
        val params = request.optJSONObject("params") ?: JSONObject()
        if (method == "cancel") {
            running.remove(params.optLong("id"))?.cancel()
            continue
        }
        val job = scope.launch(start = kotlinx.coroutines.CoroutineStart.LAZY) {
            val reply = JSONObject().put("id", id)
            try {
                val result = withTimeout(params.optLong("timeout_ms", 45_000)) { service.call(method, params) }
                answer(reply.put("ok", true).put("result", result ?: JSONObject.NULL))
            } catch (e: Throwable) {
                if (e is CancellationException && e !is TimeoutCancellationException) throw e
                if (e !is IOException && e !is PluginException) e.printStackTrace()
                val (kind, message) = describe(e)
                answer(reply.put("ok", false).put("kind", kind).put("error", message).put("url", urlOf(e)))
            } finally {
                running.remove(id)
            }
        }
        running[id] = job
        job.start()
    }
    exitProcess(0)
}

private fun urlOf(e: Throwable): String = when (e) {
    is ProtectedException -> e.url
    is BrowserRequiredException -> e.url
    is ParseException -> e.url
    else -> ""
}

fun describe(e: Throwable): Pair<String, String> {
    // A parser may wrap what really went wrong; the cause a person can act on is the useful one.
    val chain = generateSequence(e) { it.cause }.take(6).toList()
    chain.firstOrNull { it is ProtectedException }?.let { return "protected" to it.reason() }
    chain.firstOrNull { it is BrowserRequiredException }?.let { return "browser" to it.reason() }
    chain.firstOrNull { it is AuthRequiredException }?.let { return "auth" to "This source needs you to sign in" }
    chain.firstOrNull { it is TooManyRequestExceptions }?.let { return "rate" to "The site asks to slow down" }
    chain.firstOrNull { it is UnknownHostException }?.let {
        return "offline" to "The site can't be reached (${it.reason()})"
    }
    return when (e) {
        is TimeoutCancellationException, is SocketTimeoutException -> "timeout" to "The site took too long to answer"
        is PluginException -> "plugin" to e.reason()
        is NotFoundException, is ContentUnavailableException -> "missing" to e.reason()
        is UnsupportedOperationException -> "unsupported" to e.reason()
        is ParseException -> "parse" to (e.shortMessage ?: "The site's page has changed")
        is IOException -> "network" to e.reason()
        is LinkageError -> "plugin" to "These parsers don't fit this app: ${e.reason()}"
        else -> "parse" to "The site's page could not be read (${e.reason()})"
    }
}

/** Runs blocking work so that cancelling the request interrupts it. */
suspend fun <T> blocking(block: () -> T): T = runInterruptible(Dispatchers.IO) { block() }
