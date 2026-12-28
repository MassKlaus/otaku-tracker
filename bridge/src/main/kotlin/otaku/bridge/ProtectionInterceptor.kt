package otaku.bridge

import okhttp3.HttpUrl
import okhttp3.Interceptor
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import org.json.JSONObject
import java.io.IOException
import java.net.Proxy
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit

/** Retry the original request so parsers still receive the actual JSON, HTML or image bytes. */
internal class ProtectionInterceptor(
    private val endpoint: String = "http://127.0.0.1:8191/v1",
    private val enabledSource: (Request) -> String?,
) : Interceptor {
    private data class Key(val source: String, val origin: HttpUrl)
    private data class Clearance(val agent: String, val value: String, val expires: Long)
    private class State {
        @Volatile var clearance: Clearance? = null
        var lastAttempt: Long? = null
    }

    private val states = ConcurrentHashMap<Key, State>()
    private val client = OkHttpClient.Builder()
        .proxy(Proxy.NO_PROXY)
        .followRedirects(false)
        .retryOnConnectionFailure(false)
        .connectTimeout(2, TimeUnit.SECONDS)
        .readTimeout(22, TimeUnit.SECONDS)
        .callTimeout(23, TimeUnit.SECONDS)
        .build()

    private fun key(request: Request): Key? {
        if (request.method != "GET" || !request.isHttps) return null
        val source = enabledSource(request) ?: return null
        return Key(source, request.url.resolve("/")!!)
    }

    // Run after OkHttp loads cookies and on each redirect, scoped to the exact source and origin.
    val headers = Interceptor { chain ->
        val request = chain.request()
        val token = key(request)?.let { states[it]?.clearance }
        if (token == null || token.expires <= System.currentTimeMillis()) {
            chain.proceed(request)
        } else {
            val cookies = request.headers("Cookie").flatMap { it.split(';') }.map { it.trim() }
                .filterNot { it.startsWith("cf_clearance=") }
            chain.proceed(request.newBuilder()
                .header("Cookie", (cookies + "cf_clearance=${token.value}").joinToString("; "))
                .header("User-Agent", token.agent)
                .build())
        }
    }

    override fun intercept(chain: Interceptor.Chain): Response {
        val request = chain.request()
        val response = chain.proceed(request)
        if (!challenged(response)) return response
        response.close()
        val failure = ProtectedException(response.request.url.toString())
        val key = key(request) ?: throw failure
        if (key(response.request) != key || chain.call().isCanceled()) throw failure

        // A reader can request several pages at once. Share one attempt across the batch.
        val state = states.computeIfAbsent(key) { State() }
        synchronized(state) {
            val now = System.nanoTime()
            if (state.lastAttempt?.let { now - it < TimeUnit.SECONDS.toNanos(30) } != true) {
                state.lastAttempt = now
                state.clearance = solve(key.origin)
            }
            if (state.clearance == null || chain.call().isCanceled()) throw failure
        }
        val retry = chain.proceed(request)
        if (!challenged(retry)) return retry
        retry.close()
        throw ProtectedException(retry.request.url.toString())
    }

    private fun challenged(response: Response): Boolean {
        if (response.header("cf-mitigated").equals("challenge", ignoreCase = true)) return true
        if (response.code != 403 && response.code != 503) return false
        val text = response.peekBody(256 * 1024).string()
        return "challenge-platform" in text || "challenge-error-text" in text
    }

    private fun solve(origin: HttpUrl): Clearance? {
        // Send only the site root, never the user's cookies, search terms or signed image URLs.
        val payload = JSONObject().put("cmd", "request.get").put("url", origin.toString())
            .put("maxTimeout", 20_000).put("returnOnlyCookies", true)
        val request = Request.Builder().url(endpoint)
            .post(payload.toString().toRequestBody("application/json".toMediaType())).build()
        return try {
            client.newCall(request).execute().use { response ->
                if (!response.isSuccessful) return null
                val body = JSONObject(response.peekBody(256 * 1024).string())
                if (body.optString("status") != "ok") return null
                val solution = body.getJSONObject("solution")
                val agent = solution.getString("userAgent")
                if (agent.isBlank() || agent.any { it !in ' '..'~' }) return null
                val cookies = solution.getJSONArray("cookies")
                for (i in 0 until cookies.length()) {
                    val cookie = cookies.getJSONObject(i)
                    if (cookie.optString("name") != "cf_clearance") continue
                    val domain = cookie.optString("domain", origin.host).removePrefix(".")
                    if (origin.host != domain && !origin.host.endsWith(".$domain")) continue
                    val value = cookie.getString("value")
                    if (value.isEmpty() || value.any { it !in '!'..'~' || it == ';' }) continue
                    val now = System.currentTimeMillis()
                    val expires = cookie.optLong("expiry", now / 1000 + 1800) * 1000
                    if (expires > now) return Clearance(agent, value, expires)
                }
                null
            }
        } catch (_: IOException) {
            null
        } catch (_: org.json.JSONException) {
            null
        }
    }
}
