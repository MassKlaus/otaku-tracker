package otaku.bridge

import com.sun.net.httpserver.HttpServer
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import org.json.JSONObject
import java.net.InetSocketAddress
import kotlin.test.*

class ProtectionTest {
    private val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
    private val calls = mutableListOf<Request>()
    private val payloads = mutableListOf<JSONObject>()
    private var enabled = true
    private var answer = """{"status":"ok","solution":{"userAgent":"Test Agent",
        "cookies":[{"name":"cf_clearance","value":"abc","domain":".example.org"}]}}"""
    private val protection = ProtectionInterceptor("http://127.0.0.1:${server.address.port}/v1") {
        if (enabled) "source" else null
    }
    private val client = OkHttpClient.Builder().addInterceptor(protection)
        .addInterceptor(protection.headers)
        .addInterceptor { chain ->
            val req = chain.request()
            calls.add(req)
            val accepted = req.header("Cookie") == "other=1; cf_clearance=abc" &&
                req.header("User-Agent") == "Test Agent" && req.url.encodedPath != "/blocked"
            Response.Builder().request(req).protocol(Protocol.HTTP_1_1).message("test")
                .code(if (accepted) 200 else 403)
                .body(when {
                    accepted -> "image"
                    req.url.encodedPath == "/private" -> "Forbidden"
                    else -> "challenge-platform"
                }.toResponseBody()).build()
        }.build()

    @BeforeTest fun start() {
        server.createContext("/v1") { exchange ->
            payloads.add(JSONObject(exchange.requestBody.bufferedReader().readText()))
            val data = answer.toByteArray()
            exchange.sendResponseHeaders(200, data.size.toLong())
            exchange.responseBody.use { it.write(data) }
        }
        server.start()
    }

    @AfterTest fun stop() = server.stop(0)

    private fun fetch(url: String = "https://example.org/page?secret=1"): String {
        val request = Request.Builder().url(url).header("Cookie", "other=1").build()
        return client.newCall(request).execute().use { it.body.string() }
    }

    @Test fun reuseAndDisable() {
        assertEquals("image", fetch())
        assertEquals("image", fetch())
        assertEquals(3, calls.size)
        assertEquals("https://example.org/", payloads.single().getString("url"))
        assertFalse(payloads.single().has("cookies"))
        enabled = false
        assertFailsWith<ProtectedException> { fetch() }
        assertEquals("other=1", calls.last().header("Cookie"))
        assertEquals(1, payloads.size)
    }

    @Test fun failedSolverIsThrottled() {
        answer = "invalid"
        repeat(2) { assertFailsWith<ProtectedException> { fetch() } }
        assertEquals(1, payloads.size)
        assertEquals(2, calls.size)
    }

    @Test fun retryOnlyOnce() {
        assertFailsWith<ProtectedException> { fetch("https://example.org/blocked") }
        assertEquals(2, calls.size)
        assertEquals(1, payloads.size)
    }

    @Test fun ordinaryDenialsAreLeftAlone() {
        assertEquals("Forbidden", fetch("https://example.org/private"))
        assertTrue(payloads.isEmpty())
        assertEquals(1, calls.size)
    }

    @Test fun clearanceIsRestrictedToItsOrigin() {
        assertEquals("image", fetch())
        assertFailsWith<ProtectedException> { fetch("https://example.net/page") }
        assertEquals("other=1", calls.last().header("Cookie"))
        assertEquals(2, payloads.size)
    }
}
