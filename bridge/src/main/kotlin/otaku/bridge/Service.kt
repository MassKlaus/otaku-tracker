package otaku.bridge

import okhttp3.Request
import org.json.JSONArray
import org.json.JSONObject
import org.koitharu.kotatsu.parsers.MangaParser
import org.koitharu.kotatsu.parsers.ParsersApi
import org.koitharu.kotatsu.parsers.config.ConfigKey
import org.koitharu.kotatsu.parsers.core.ParsersBundleImpl
import org.koitharu.kotatsu.parsers.model.ContentType
import org.koitharu.kotatsu.parsers.model.MangaListFilter
import org.koitharu.kotatsu.parsers.model.MangaSource
import org.koitharu.kotatsu.parsers.model.MangaState
import org.koitharu.kotatsu.parsers.model.SortOrder
import org.koitharu.kotatsu.parsers.util.await
import java.io.File
import java.io.IOException
import java.util.concurrent.ConcurrentHashMap

class Service(data: File) {

    private val settings = SourceSettings(File(data, "sources.json"))
    private val parsers = ConcurrentHashMap<String, MangaParser>()
    private val context: BridgeContext = BridgeContext(settings, { plugins.merged }, { runCatching { parser(it) }.getOrNull() })
    private val plugins: Plugins = Plugins(File(data, "plugins")) { context.httpClient }

    init {
        plugins.reload()
    }

    suspend fun call(method: String, p: JSONObject): Any? = when (method) {
        "hello" -> hello()
        "sources" -> sources()
        "list" -> list(p)
        "filters" -> filters(p.getString("source"))
        "details" -> withParser(p.getString("source")) { it.getDetails(p.getJSONObject("manga").manga(it.source)).json() }
        "related" -> withParser(p.getString("source")) { parser ->
            JSONArray(parser.getRelatedManga(p.getJSONObject("manga").manga(parser.source)).map { it.json() })
        }

        "pages" -> withParser(p.getString("source")) { parser ->
            JSONArray(parser.getPages(p.getJSONObject("chapter").chapter(parser.source)).map { it.json() })
        }

        "page" -> withParser(p.getString("source")) { parser ->
            download(parser.source, parser.getPageUrl(p.getJSONObject("page").page(parser.source)), p.getString("dest"))
        }

        "image" -> {
            val source = p.text("source")?.let { plugins.merged.findSource(it) }
            download(source, p.getString("url"), p.getString("dest"))
        }

        "resolve" -> context.resolveLink(p.getString("url"))?.json()
        "config" -> config(p.getString("source"))
        "configure" -> {
            val source = p.getString("source")
            settings.set(source, p.getString("key"), p.text("value"))
            parsers.remove(source)
            config(source)
        }

        "plugins" -> plugins()
        "plugin_check" -> blocking {
            val latest = plugins.latest()
            JSONObject()
                .put("version", latest.getLong("version"))
                .put("revision", latest.getString("revision"))
                .put("newer", latest.getLong("version") > plugins.merged.version)
        }

        "plugin_update" -> changing { plugins.update() }
        "plugin_install" -> changing {
            val from = p.getString("from").trim()
            if (from.startsWith("http", ignoreCase = true)) plugins.installUrl(from)
            else plugins.installFile(File(from.trim('"')).also { if (!it.isFile) throw PluginException("There is no file at $from") })
        }

        "plugin_remove" -> changing { plugins.remove(p.getString("id")) }
        else -> throw UnsupportedOperationException("Unknown method $method")
    }

    private fun hello() = JSONObject()
        .put("api", ParsersApi.VERSION)
        .put("version", plugins.merged.version)
        .put("revision", plugins.merged.revision)

    private fun plugins() = JSONObject()
        .put("active", JSONArray(plugins.active.map(Plugin::json)))
        .put("problems", JSONObject(plugins.problems))

    private suspend fun changing(block: () -> Any?): JSONObject {
        val result = blocking(block)
        parsers.clear()
        return plugins().put("changed", result != null)
    }

    /** Everything the app can show: sources of text (novels and books) have no pages to draw, so they stay out. */
    private suspend fun sources(): JSONArray = blocking {
        val known = plugins.merged.sources.filter { it.contentType != ContentType.NOVEL && it.contentType != ContentType.BOOK }
        JSONArray(
            known.parallelStream().map { source ->
                JSONObject()
                    .put("name", source.name)
                    .put("title", source.title)
                    .put("locale", source.locale)
                    .put("type", source.contentType.name)
                    .put("broken", source.isBroken)
                    .put("domain", runCatching { parser(source.name).domain }.getOrDefault(""))
            }.toList(),
        )
    }

    private suspend fun list(p: JSONObject): JSONObject = withParser(p.getString("source")) { parser ->
        val query = p.text("query")
        if (query != null && !parser.filterCapabilities.isSearchSupported) {
            throw UnsupportedOperationException("This source has no search")
        }
        val states = p.strings("states").mapNotNull { name -> MangaState.entries.find { it.name == name } }.toSet()
        val filter = MangaListFilter(query = query, tags = p.tags("tags", parser.source), states = states)
        val offset = p.optInt("offset")
        val order = order(parser, p.text("order"), query != null)
        val found = parser.getList(offset, order, filter)
        JSONObject()
            .put("items", JSONArray(found.map { it.json() }))
            .put("order", order.name)
            .put("next", offset + found.size)
    }

    private fun order(parser: MangaParser, wanted: String?, searching: Boolean): SortOrder {
        val available = parser.availableSortOrders
        SortOrder.entries.find { it.name == wanted }?.takeIf { it in available }?.let { return it }
        val preferred = when {
            searching -> listOf(SortOrder.RELEVANCE, SortOrder.POPULARITY, SortOrder.UPDATED)
            wanted == "latest" -> listOf(SortOrder.UPDATED, SortOrder.NEWEST, SortOrder.ADDED)
            else -> listOf(SortOrder.POPULARITY, SortOrder.RATING, SortOrder.POPULARITY_MONTH, SortOrder.UPDATED)
        }
        return preferred.firstOrNull { it in available } ?: available.first()
    }

    private suspend fun filters(source: String): JSONObject = withParser(source) { parser ->
        val options = parser.getFilterOptions()
        // The one a list has when none is asked for comes first.
        val orders = listOf(order(parser, null, false)) + parser.availableSortOrders
        JSONObject()
            .put("orders", JSONArray(orders.distinct().map { it.name }))
            .put("tags", JSONArray(options.availableTags.map { it.json() }))
            .put("states", JSONArray(options.availableStates.map { it.name }))
            .put("search", parser.filterCapabilities.isSearchSupported)
            .put("search_with_filters", parser.filterCapabilities.isSearchWithFiltersSupported)
            .put("many_tags", parser.filterCapabilities.isMultipleTagsSupported)
    }

    private suspend fun config(source: String): JSONObject = withParser(source) { parser ->
        val keys = ArrayList<ConfigKey<*>>().also { parser.onCreateConfig(it) }
        val out = JSONArray()
        out.put(JSONObject().put("key", "flaresolverr").put("default", "false")
            .put("value", (settings.get(source, "flaresolverr") == "true").toString()))
        for (key in keys) {
            val item = JSONObject().put("key", key.key).put("value", parser.config[key]?.toString().orEmpty())
                .put("default", key.defaultValue?.toString().orEmpty())
            when (key) {
                is ConfigKey.Domain -> item.put("options", JSONArray(key.presetValues.toList()))
                is ConfigKey.PreferredImageServer -> item.put(
                    "options", JSONArray(key.presetValues.keys.map { it.orEmpty() }),
                )

                else -> Unit
            }
            out.put(item)
        }
        JSONObject().put("source", source).put("keys", out)
    }

    private fun parser(name: String): MangaParser = parsers.getOrPut(name) {
        val source = plugins.merged.findSource(name) ?: throw PluginException("No installed plugin has the source $name")
        context.newParserInstance(source)
    }

    /**
     * Updated parsers come from phones and may not fit here. When they turn out not to, the built-in ones take
     * over for that source, so an update never leaves less working than there was before.
     */
    private suspend fun <T> withParser(name: String, block: suspend (MangaParser) -> T): T = try {
        block(parser(name))
    } catch (e: LinkageError) {
        val source = ParsersBundleImpl.findSource(name)
        if (source == null || plugins.pluginOf(name)?.id == "builtin") throw e
        System.err.println("$name of the installed parsers failed (${e.reason()}); using the built-in one")
        val builtin = ParsersBundleImpl.newParser(source, context)
        parsers[name] = builtin
        block(builtin)
    }

    private suspend fun download(source: MangaSource?, url: String, dest: String): JSONObject {
        if (url.startsWith("data:text")) throw UnsupportedOperationException("This chapter is text, not images")
        val file = File(dest)
        val bytes: ByteArray
        if (url.startsWith("data:")) {
            bytes = java.util.Base64.getDecoder().decode(url.substringAfter("base64,"))
        } else {
            val request = Request.Builder().url(url).header("Accept", "image/webp,image/png,image/jpeg,image/*;q=0.8")
            if (source != null) request.tag(MangaSource::class.java, source)
            bytes = context.httpClient.newCall(request.build()).await().use { response ->
                if (!response.isSuccessful) throw IOException("HTTP ${response.code}")
                blocking { response.body.bytes() }
            }
        }
        if (bytes.isEmpty()) throw IOException("The site sent an empty image")
        blocking { writeAtomically(file, bytes) }
        return JSONObject().put("bytes", bytes.size)
    }
}
