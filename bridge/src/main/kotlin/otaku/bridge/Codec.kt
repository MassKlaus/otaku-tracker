package otaku.bridge

import org.json.JSONArray
import org.json.JSONObject
import org.jsoup.Jsoup
import org.koitharu.kotatsu.parsers.model.ContentRating
import org.koitharu.kotatsu.parsers.model.Manga
import org.koitharu.kotatsu.parsers.model.MangaChapter
import org.koitharu.kotatsu.parsers.model.MangaPage
import org.koitharu.kotatsu.parsers.model.MangaSource
import org.koitharu.kotatsu.parsers.model.MangaState
import org.koitharu.kotatsu.parsers.model.MangaTag

fun Manga.json(): JSONObject = JSONObject()
    .put("source", source.name)
    .put("id", id)
    .put("title", title)
    .put("alt_titles", JSONArray(altTitles))
    .put("url", url)
    .put("public_url", publicUrl)
    .put("rating", rating.toDouble())
    .put("nsfw", contentRating == ContentRating.ADULT)
    .put("cover", coverUrl.orEmpty())
    .put("large_cover", largeCoverUrl.orEmpty())
    .put("tags", JSONArray(tags.map { it.json() }))
    .put("state", state?.name.orEmpty())
    .put("authors", JSONArray(authors))
    .put("description", description?.let(::plainText).orEmpty())
    .put("chapters", JSONArray(chapters.orEmpty().map { it.json() }))

fun MangaTag.json(): JSONObject = JSONObject().put("title", title).put("key", key)

fun MangaChapter.json(): JSONObject = JSONObject()
    .put("id", id)
    .put("title", title.orEmpty())
    .put("number", number.toString().toDouble())
    .put("volume", volume)
    .put("url", url)
    .put("scanlator", scanlator.orEmpty())
    .put("date", uploadDate)
    .put("branch", branch.orEmpty())

fun MangaPage.json(): JSONObject = JSONObject().put("id", id).put("url", url).put("preview", preview.orEmpty())

fun JSONObject.manga(source: MangaSource): Manga = Manga(
    id = getLong("id"),
    title = getString("title"),
    altTitles = strings("alt_titles").toSet(),
    url = getString("url"),
    publicUrl = getString("public_url"),
    rating = optDouble("rating", -1.0).toFloat(),
    contentRating = if (optBoolean("nsfw")) ContentRating.ADULT else null,
    coverUrl = text("cover"),
    tags = tags("tags", source),
    state = text("state")?.let { name -> MangaState.entries.find { it.name == name } },
    authors = strings("authors").toSet(),
    largeCoverUrl = text("large_cover"),
    description = text("description"),
    chapters = null,
    source = source,
)

fun JSONObject.chapter(source: MangaSource): MangaChapter = MangaChapter(
    id = getLong("id"),
    title = text("title"),
    number = optDouble("number", 0.0).toFloat(),
    volume = optInt("volume"),
    url = getString("url"),
    scanlator = text("scanlator"),
    uploadDate = optLong("date"),
    branch = text("branch"),
    source = source,
)

fun JSONObject.page(source: MangaSource): MangaPage =
    MangaPage(id = getLong("id"), url = getString("url"), preview = text("preview"), source = source)

fun JSONObject.tags(key: String, source: MangaSource): Set<MangaTag> {
    val list = optJSONArray(key) ?: return emptySet()
    return (0 until list.length()).mapTo(LinkedHashSet()) {
        val tag = list.getJSONObject(it)
        MangaTag(title = tag.getString("title"), key = tag.getString("key"), source = source)
    }
}

fun JSONObject.text(key: String): String? = optString(key, "").takeIf { it.isNotEmpty() }

fun JSONObject.strings(key: String): List<String> {
    val list = optJSONArray(key) ?: return emptyList()
    return (0 until list.length()).map { list.getString(it) }
}

/** Sites describe a manga in HTML; the app shows plain text, with the paragraphs kept. */
fun plainText(html: String): String {
    if ('<' !in html && '&' !in html) return html.trim()
    val body = Jsoup.parseBodyFragment(html).body()
    body.select("br").forEach { it.after("\\n") }
    body.select("p, div, li").forEach { it.before("\\n") }
    return body.text().replace("\\n", "\n").lines().joinToString("\n") { it.trim() }
        .replace(Regex("\n{3,}"), "\n\n").trim()
}
