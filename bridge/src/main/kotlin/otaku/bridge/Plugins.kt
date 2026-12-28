package otaku.bridge

import okhttp3.OkHttpClient
import okhttp3.Request
import org.json.JSONObject
import org.koitharu.kotatsu.parsers.ParsersApi
import org.koitharu.kotatsu.parsers.ParsersBundle
import org.koitharu.kotatsu.parsers.core.ParsersBundleImpl
import org.koitharu.kotatsu.parsers.model.ParserMangaSource
import java.io.File
import java.io.IOException
import java.net.URLClassLoader
import java.security.KeyFactory
import java.security.MessageDigest
import java.security.Signature
import java.security.spec.X509EncodedKeySpec
import java.util.Base64
import java.util.zip.ZipFile

class PluginException(message: String, cause: Throwable? = null) : Exception(message, cause)

/** One set of parsers in use: the built-in one, or one a person installed or updated to. */
class Plugin(
    val id: String,
    val origin: String,
    val bundle: ParsersBundle,
    private val loader: URLClassLoader?,
) {
    fun json(): JSONObject = JSONObject()
        .put("id", id)
        .put("origin", origin)
        .put("version", bundle.version)
        .put("revision", bundle.revision)
        .put("sources", bundle.sources.size)
        .put("builtin", loader == null)

    fun close() {
        runCatching { loader?.close() }
    }
}

/**
 * Finds a bundle's own classes in its jar first, and everything the bundle and this program have in common (the
 * contract, and the libraries) in the program. Looking in the wrong place for either makes a `MangaParser` of the
 * bundle something other than a `MangaParser` here.
 */
private class PluginClassLoader(jar: File, parent: ClassLoader) : URLClassLoader(arrayOf(jar.toURI().toURL()), parent) {

    override fun loadClass(name: String, resolve: Boolean): Class<*> = synchronized(getClassLoadingLock(name)) {
        val found = findLoadedClass(name)
            ?: if (isOwn(name)) {
                try {
                    findClass(name)
                } catch (_: ClassNotFoundException) {
                    parent.loadClass(name)
                }
            } else {
                parent.loadClass(name)
            }
        if (resolve) resolveClass(found)
        found
    }

    private fun isOwn(name: String): Boolean {
        if (!name.startsWith(ROOT)) return false
        val rest = name.removePrefix(ROOT)
        return OWN_PACKAGES.any(rest::startsWith) || OWN_CLASSES.any(rest::startsWith)
    }

    private companion object {

        const val ROOT = "org.koitharu.kotatsu.parsers."
        val OWN_PACKAGES = listOf("core.", "network.", "site.", "util.")
        val OWN_CLASSES = listOf("model.MangaParserSource", "MangaParserFactory")
    }
}

class Plugins(private val dir: File, private val client: () -> OkHttpClient) {

    @Volatile
    var active: List<Plugin> = emptyList()
        private set

    /** Installed files that could not be loaded, and why. */
    @Volatile
    var problems: Map<String, String> = emptyMap()
        private set

    /** Every source of every plugin; where two know the same one, the newer plugin has it. */
    val merged: ParsersBundle = object : ParsersBundle {
        override val apiVersion: Int get() = ParsersApi.VERSION
        override val version: Long get() = active.maxOf { it.bundle.version }
        override val revision: String get() = active.maxBy { it.bundle.version }.bundle.revision
        override val sources: List<ParserMangaSource>
            get() = active.flatMap { it.bundle.sources }.distinctBy { it.name }

        override fun findSource(name: String) = active.firstNotNullOfOrNull { it.bundle.findSource(name) }

        override fun newParser(
            source: ParserMangaSource,
            context: org.koitharu.kotatsu.parsers.MangaLoaderContext,
        ) = pluginOf(source.name)?.bundle?.newParser(source, context)
            ?: throw IllegalArgumentException("No plugin has the source ${source.name}")

        override suspend fun resolveLink(
            context: org.koitharu.kotatsu.parsers.MangaLoaderContext,
            link: okhttp3.HttpUrl,
        ) = active.firstNotNullOfOrNull { it.bundle.resolveLink(context, link) }
    }

    fun pluginOf(source: String): Plugin? = active.firstOrNull { it.bundle.findSource(source) != null }

    @Synchronized
    fun reload() {
        active.forEach(Plugin::close)
        val failed = LinkedHashMap<String, String>()
        val installed = dir.listFiles { file -> file.extension == "jar" }.orEmpty().sortedBy { it.name }.mapNotNull {
            runCatching { load(it) }.onFailure { e -> failed[it.nameWithoutExtension] = e.reason() }.getOrNull()
        }
        val builtin = Plugin("builtin", "Built in", ParsersBundleImpl, null)
        active = (installed + builtin).sortedByDescending { it.bundle.version }
        problems = failed
    }

    private fun load(jar: File): Plugin {
        val loader = PluginClassLoader(jar, javaClass.classLoader)
        try {
            val type = try {
                loader.loadClass(ParsersBundleImpl.CLASS_NAME)
            } catch (_: ClassNotFoundException) {
                throw PluginException("This file holds no Kotatsu parsers")
            }
            if (type.classLoader !== loader) throw PluginException("This file holds no Kotatsu parsers")
            val bundle = type.getField("INSTANCE").get(null) as ParsersBundle
            if (bundle.apiVersion != ParsersApi.VERSION) {
                throw PluginException(
                    "Made for parsers contract ${bundle.apiVersion}, and this app has ${ParsersApi.VERSION}",
                )
            }
            if (bundle.sources.isEmpty()) throw PluginException("The plugin lists no sources")
            val origin = File(jar.path.removeSuffix(".jar") + ".origin").takeIf(File::isFile)?.readText() ?: jar.name
            return Plugin(jar.nameWithoutExtension, origin, bundle, loader)
        } catch (e: Throwable) {
            loader.close()
            throw e
        }
    }

    /** Installs a plugin a person picked: a jar of classes, or a jar or zip of dex as phones run them. */
    fun installFile(file: File, origin: String = file.name): Plugin {
        val id = file.nameWithoutExtension.replace(Regex("[^A-Za-z0-9._-]"), "-").take(60).ifEmpty { "plugin" }
        return install(id, file, origin)
    }

    fun installUrl(url: String): Plugin {
        if (!url.startsWith("https://")) throw PluginException("Plugins are only taken over https")
        val name = url.substringBefore('?').substringAfterLast('/').ifEmpty { "plugin.jar" }
        return withDownload(url) { installFile(rename(it, name), url) }
    }

    fun remove(id: String) {
        val jar = File(dir, "$id.jar")
        if (jar.parentFile.absoluteFile != dir.absoluteFile || !jar.isFile) throw PluginException("No plugin named $id")
        active.filter { it.id == id }.forEach(Plugin::close)
        if (!jar.delete()) throw PluginException("The plugin file is in use")
        File(dir, "$id.origin").delete()
        reload()
    }

    @Synchronized
    private fun install(id: String, file: File, origin: String): Plugin {
        dir.mkdirs()
        val staged = File(dir, "$id.jar.new")
        try {
            toJar(file, staged)
            load(staged).close()
            active.filter { it.id == id }.forEach(Plugin::close)
            val target = File(dir, "$id.jar")
            java.nio.file.Files.move(
                staged.toPath(), target.toPath(), java.nio.file.StandardCopyOption.REPLACE_EXISTING,
            )
            File(dir, "$id.origin").writeText(origin)
        } finally {
            staged.delete()
            reload()
        }
        return active.firstOrNull { it.id == id } ?: throw PluginException(problems[id] ?: "The plugin did not load")
    }

    private fun toJar(file: File, target: File) {
        val names = try {
            ZipFile(file).use { zip -> zip.entries().asSequence().map { it.name }.toList() }
        } catch (e: IOException) {
            throw PluginException("This is not a jar or zip file", e)
        }
        when {
            "AndroidManifest.xml" in names ->
                throw PluginException("This is an Android app or a Mihon extension, not a parsers plugin")

            names.any { it.endsWith(".dex") } -> Dex.toJar(file, target)
            names.any { it.startsWith("tsuki/") } ->
                throw PluginException("This plugin is made for Usagi, which uses another contract")

            names.any { it.endsWith(".class") } -> file.copyTo(target, overwrite = true)
            else -> throw PluginException("This file holds no code")
        }
    }

    /** What the parsers' own project has published for this contract, after checking its signature. */
    fun latest(): JSONObject {
        val request = Request.Builder().url("$REPOSITORY/parsers-v${ParsersApi.VERSION}.json").build()
        val text = client().newCall(request).execute().use {
            if (!it.isSuccessful) throw IOException("HTTP ${it.code} from the parsers repository")
            it.body.string()
        }
        return verify(text)
    }

    /** Updates to the published parsers when they are newer than the ones in use. Returns null when they are not. */
    fun update(): Plugin? {
        val manifest = latest()
        val current = active.maxOf { it.bundle.version }
        if (manifest.getLong("version") <= current) return null
        val name = manifest.getString("file")
        if (!Regex("[A-Za-z0-9._-]+").matches(name)) throw PluginException("Unexpected file name in the manifest")
        return withDownload("$REPOSITORY/$name") { file ->
            if (file.length() != manifest.getLong("size") || sha256(file) != manifest.getString("sha256")) {
                throw PluginException("The downloaded parsers are not the ones that were signed")
            }
            install(OFFICIAL, file, "Kotatsu Redo")
        }
    }

    private fun <T> withDownload(url: String, block: (File) -> T): T {
        val folder = kotlin.io.path.createTempDirectory("otaku-plugin").toFile()
        try {
            val file = File(folder, "download")
            client().newCall(Request.Builder().url(url).build()).execute().use { response ->
                if (!response.isSuccessful) throw IOException("HTTP ${response.code} for $url")
                if (!response.request.isHttps) throw PluginException("Plugins are only taken over https")
                file.outputStream().use { response.body.byteStream().copyTo(it) }
            }
            return block(file)
        } finally {
            folder.deleteRecursively()
        }
    }

    private fun rename(file: File, name: String): File =
        File(file.parentFile, name.replace(Regex("[^A-Za-z0-9._-]"), "-")).also { file.renameTo(it) }

    companion object {

        const val OFFICIAL = "kotatsu-redo"
        private const val REPOSITORY =
            "https://github.com/Kotatsu-Redo/kotatsu-parsers-redo/releases/download/parsers-bundle"

        /** `parsersPublicKey` of the parsers project: what it publishes is signed with the other half. */
        private const val PUBLIC_KEY =
            "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEA4WroqfxGfT+ObvS1ZrFVeTv3fV5kpS6j2CofE+USn0HsGaHAe0t70RdjBlNhOED" +
                "CyF8c/49w4S2IXQYpU5paA=="

        fun verify(envelope: String, publicKey: String = PUBLIC_KEY): JSONObject {
            val root = JSONObject(envelope)
            val decoder = Base64.getDecoder()
            val payload = decoder.decode(root.getString("payload"))
            val key = KeyFactory.getInstance("EC").generatePublic(X509EncodedKeySpec(decoder.decode(publicKey)))
            val valid = Signature.getInstance("SHA256withECDSA").run {
                initVerify(key)
                update(payload)
                runCatching { verify(decoder.decode(root.getString("signature"))) }.getOrDefault(false)
            }
            if (!valid) throw PluginException("The published parsers are not signed by the parsers project")
            val manifest = JSONObject(payload.toString(Charsets.UTF_8))
            if (manifest.getInt("api") != ParsersApi.VERSION) throw PluginException("Made for another contract")
            return manifest
        }

        fun sha256(file: File): String = MessageDigest.getInstance("SHA-256").digest(file.readBytes())
            .joinToString("") { "%02x".format(it) }
    }
}

fun Throwable.reason(): String = message?.takeIf(String::isNotBlank) ?: javaClass.simpleName
