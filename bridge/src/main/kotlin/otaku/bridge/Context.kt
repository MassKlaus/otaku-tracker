package otaku.bridge

import okhttp3.Cookie
import okhttp3.CookieJar
import okhttp3.Dispatcher
import okhttp3.Headers
import okhttp3.HttpUrl
import okhttp3.Interceptor
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import org.json.JSONObject
import org.koitharu.kotatsu.parsers.MangaLoaderContext
import org.koitharu.kotatsu.parsers.MangaParser
import org.koitharu.kotatsu.parsers.ParsersBundle
import org.koitharu.kotatsu.parsers.bitmap.Bitmap
import org.koitharu.kotatsu.parsers.bitmap.Rect
import org.koitharu.kotatsu.parsers.config.ConfigKey
import org.koitharu.kotatsu.parsers.config.MangaSourceConfig
import org.koitharu.kotatsu.parsers.model.MangaSource
import java.awt.image.BufferedImage
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import javax.imageio.ImageIO

/** The site answered with a browser check. It is reported, never worked around. */
class ProtectedException(val url: String) : IOException("The site asks for a browser check")

/** The source runs its site's own scripts in a web view, which this bridge does not have. */
class BrowserRequiredException(val url: String) : IOException("This source needs a web browser to load")

/** Per-source settings a person can change: the domain, the image server and so on. */
class SourceSettings(private val file: File) {

    private val values = ConcurrentHashMap<String, ConcurrentHashMap<String, String>>()

    init {
        runCatching {
            val root = JSONObject(file.readText())
            for (source in root.keys()) {
                val keys = root.getJSONObject(source)
                for (key in keys.keySet()) set(source, key, keys.getString(key), save = false)
            }
        }
    }

    fun get(source: String, key: String): String? = values[source]?.get(key)

    fun set(source: String, key: String, value: String?, save: Boolean = true) {
        val keys = values.getOrPut(source) { ConcurrentHashMap() }
        if (value.isNullOrBlank()) keys.remove(key) else keys[key] = value
        if (save) save()
    }

    @Synchronized
    private fun save() {
        val root = JSONObject()
        for ((source, keys) in values) if (keys.isNotEmpty()) root.put(source, JSONObject(keys as Map<*, *>))
        writeAtomically(file, root.toString(1).toByteArray())
    }
}

private class SourceConfig(private val source: String, private val settings: SourceSettings) : MangaSourceConfig {

    @Suppress("UNCHECKED_CAST")
    override fun <T> get(key: ConfigKey<T>): T {
        val saved = settings.get(source, key.key) ?: return key.defaultValue
        return when (key.defaultValue) {
            is Boolean -> saved.toBooleanStrictOrNull() ?: key.defaultValue
            else -> saved
        } as T
    }
}

private class MemoryCookieJar : CookieJar {

    private val cookies = ConcurrentHashMap<Triple<String, String, String>, Cookie>()

    override fun loadForRequest(url: HttpUrl): List<Cookie> {
        val now = System.currentTimeMillis()
        return cookies.values.filter { it.expiresAt >= now && it.matches(url) }
    }

    override fun saveFromResponse(url: HttpUrl, cookies: List<Cookie>) {
        for (cookie in cookies) this.cookies[Triple(cookie.domain, cookie.path, cookie.name)] = cookie
    }
}

private class DesktopBitmap(val image: BufferedImage) : Bitmap {

    override val width: Int get() = image.width
    override val height: Int get() = image.height

    override fun drawBitmap(sourceBitmap: Bitmap, src: Rect, dst: Rect) {
        val from = (sourceBitmap as DesktopBitmap).image
        val graphics = image.createGraphics()
        try {
            graphics.drawImage(
                from,
                dst.left, dst.top, dst.right, dst.bottom,
                src.left, src.top, src.right, src.bottom,
                null,
            )
        } finally {
            graphics.dispose()
        }
    }

    fun png(): ByteArray = ByteArrayOutputStream().also { ImageIO.write(image, "png", it) }.toByteArray()
}

class BridgeContext(
    private val settings: SourceSettings,
    private val bundles: () -> ParsersBundle,
    private val parserOf: (String) -> MangaParser?,
) : MangaLoaderContext() {

    override val cookieJar: CookieJar = MemoryCookieJar()

    override val parsers: ParsersBundle get() = bundles()

    override val httpClient: OkHttpClient = OkHttpClient.Builder()
        .cookieJar(cookieJar)
        .dispatcher(Dispatcher().apply { maxRequests = 96; maxRequestsPerHost = 8 })
        .connectTimeout(15, TimeUnit.SECONDS)
        .readTimeout(30, TimeUnit.SECONDS)
        .writeTimeout(20, TimeUnit.SECONDS)
        .addInterceptor(SourceInterceptor())
        .addInterceptor(ProtectionInterceptor())
        .build()

    @Deprecated("Provide a base url")
    override suspend fun evaluateJs(script: String): String? = throw BrowserRequiredException("")

    override suspend fun evaluateJs(baseUrl: String, script: String, timeout: Long): String? =
        throw BrowserRequiredException(baseUrl)

    override fun requestBrowserAction(parser: MangaParser, url: String): Nothing = throw ProtectedException(url)

    override fun getConfig(source: MangaSource): MangaSourceConfig = SourceConfig(source.name, settings)

    override fun getDefaultUserAgent(): String = USER_AGENT

    override fun redrawImageResponse(response: Response, redraw: (image: Bitmap) -> Bitmap): Response {
        val image = response.body.byteStream().use(ImageIO::read) ?: throw IOException("Cannot decode the image")
        val result = redraw(DesktopBitmap(image)) as DesktopBitmap
        return response.newBuilder()
            .removeHeader("Content-Length")
            .header("Content-Type", "image/png")
            .body(result.png().toResponseBody("image/png".toMediaType()))
            .build()
    }

    override fun createBitmap(width: Int, height: Int): Bitmap =
        DesktopBitmap(BufferedImage(width, height, BufferedImage.TYPE_INT_ARGB))

    /** Gives a request the headers of the source it belongs to, and lets that source handle the answer. */
    private inner class SourceInterceptor : Interceptor {

        override fun intercept(chain: Interceptor.Chain): Response {
            val request = chain.request()
            val parser = request.tag(MangaSource::class.java)?.let { parserOf(it.name) }
            val headers = request.headers.newBuilder()
            // A source knows best what its site wants to be told; some ask programs not to pass for a browser.
            for ((key, value) in parser?.getRequestHeaders() ?: Headers.headersOf()) {
                if (request.header(key) == null) headers[key] = value
            }
            if (headers["User-Agent"] == null) headers["User-Agent"] = USER_AGENT
            if (parser == null) return chain.proceed(request.with(headers.build()))
            if (request.header("Referer") == null) headers["Referer"] = "https://${parser.domain}/"
            return parser.intercept(RewrittenChain(chain, request.with(headers.build())))
        }

        private fun Request.with(headers: Headers) = newBuilder().headers(headers).build()
    }

    private class RewrittenChain(
        private val delegate: Interceptor.Chain,
        private val request: Request,
    ) : Interceptor.Chain by delegate {

        override fun request(): Request = request
    }

    private class ProtectionInterceptor : Interceptor {

        override fun intercept(chain: Interceptor.Chain): Response {
            val response = chain.proceed(chain.request())
            if (response.code != 403 && response.code != 503) return response
            val challenged = response.header("cf-mitigated") == "challenge" ||
                response.peekBody(256 * 1024).string().let { "challenge-platform" in it || "challenge-error-text" in it }
            if (!challenged) return response
            val url = response.request.url.toString()
            response.close()
            throw ProtectedException(url)
        }
    }

    companion object {

        const val USER_AGENT: String =
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:146.0) Gecko/20100101 Firefox/146.0"
    }
}

fun writeAtomically(file: File, bytes: ByteArray) {
    file.absoluteFile.parentFile.mkdirs()
    val part = File(file.absoluteFile.parentFile, "${file.name}.${System.nanoTime()}.part")
    try {
        part.writeBytes(bytes)
        java.nio.file.Files.move(
            part.toPath(), file.toPath(),
            java.nio.file.StandardCopyOption.REPLACE_EXISTING,
            java.nio.file.StandardCopyOption.ATOMIC_MOVE,
        )
    } finally {
        part.delete()
    }
}
