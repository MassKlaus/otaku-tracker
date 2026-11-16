//! Site scrapers.
//!
//! Only sites with a hand-written rule can be browsed, and right now that is DemonicScans: its
//! `lastupdates.php` page lists recent series as `div.updates-element` blocks, each with a
//! `/manga/<slug>` link, a cover, and its newest chapter.
//!
//! Everything here is blocking and runs on a worker thread (`State::load`), never on the UI thread.

use std::sync::OnceLock;

use regex::Regex;

/// One series row as a site lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub title: String,
    /// Absolute URL of the series page.
    pub url: String,
    /// The newest chapter the site lists, e.g. `Chapter 27`; empty when it shows none.
    pub chapter: String,
    /// Absolute URL of the cover image.
    pub cover: String,
}

/// A search hit: enough to resolve an entry to a series page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub cover: String,
}

/// One chapter of a series.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Chapter {
    /// What the site calls it, e.g. `Chapter 137`.
    pub label: String,
    /// Absolute URL of the chapter page.
    pub url: String,
}

/// A parsed series page: the cover and the whole chapter list.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Series {
    pub url: String,
    pub title: String,
    /// Absolute URL of the cover image.
    pub cover: String,
    pub chapters: Vec<Chapter>,
}

/// Whether a site has a scraper (and so a browsable screen).
pub fn supported(domain: &str) -> bool {
    matches!(domain, "demonicscans.org")
}

/// The site's latest updates, or why they couldn't be read.
pub fn latest(domain: &str) -> Result<Vec<Listing>, String> {
    match domain {
        "demonicscans.org" => {
            let page = get("https://demonicscans.org/lastupdates.php")?;
            Ok(parse_demonic(&page))
        }
        other => Err(format!("No scraper for {other} yet")),
    }
}

/// Finds a series on the site by title.
pub fn search(domain: &str, query: &str) -> Result<Vec<Hit>, String> {
    match domain {
        "demonicscans.org" => {
            let page = get(&format!(
                "https://demonicscans.org/search.php?manga={}",
                encode(query)
            ))?;
            Ok(parse_demonic_search(&page))
        }
        other => Err(format!("No scraper for {other} yet")),
    }
}

/// Reads a series page: its cover and every chapter it lists.
pub fn series(domain: &str, url: &str) -> Result<Series, String> {
    match domain {
        "demonicscans.org" => {
            let page = get(url)?;
            parse_demonic_series(url, &page)
        }
        other => Err(format!("No scraper for {other} yet")),
    }
}

/// The chapter's page images, in reading order.
pub fn chapter_pages(domain: &str, url: &str) -> Result<Vec<String>, String> {
    match domain {
        "demonicscans.org" => {
            let page = get_with_referer(url)?;
            let pages = parse_demonic_chapter(&page);
            if pages.is_empty() {
                return Err("the chapter page lists no images".to_string());
            }
            Ok(pages)
        }
        other => Err(format!("No scraper for {other} yet")),
    }
}

/// Downloads one page image (the CDN sometimes swaps hosts; try the mirror too).
pub fn image_bytes(url: &str) -> Result<Vec<u8>, String> {
    image_bytes_with_timeout(url, std::time::Duration::from_secs(25))
}

/// The same, with a hard per-attempt timeout the reader can keep short so one dead image doesn't
/// stall a whole chapter.
pub fn image_bytes_with_timeout(
    url: &str,
    timeout: std::time::Duration,
) -> Result<Vec<u8>, String> {
    match get_bytes_timeout(url, timeout) {
        Ok(bytes) => Ok(bytes),
        Err(first) => {
            let mirror = if url.contains("demoniclibs.com") {
                url.replace("demoniclibs.com", "librarydm.com")
            } else if url.contains("librarydm.com") {
                url.replace("librarydm.com", "demoniclibs.com")
            } else {
                return Err(first);
            };
            get_bytes_timeout(&mirror, timeout).map_err(|_| first)
        }
    }
}

fn get_with_referer(url: &str) -> Result<String, String> {
    ureq::get(url)
        .set("User-Agent", "otaku-tracker/0.1 (+personal library)")
        .set("Referer", "https://demonicscans.org/")
        .timeout(std::time::Duration::from_secs(25))
        .call()
        .map_err(|e| describe(&e))?
        .into_string()
        .map_err(|e| format!("could not read the page: {e}"))
}


/// Downloads an image and decodes it to straight-alpha RGBA, `(width, height, pixels)`.
/// Decodes image bytes (webp, jpeg, png…) to straight-alpha RGBA.
pub fn rgba_from_bytes(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("could not decode the cover: {e}"))?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok((w, h, rgba.into_raw()))
}

/// The same download as `cover_rgba`, keeping the encoded bytes for the local cache.
pub fn cover_bytes(url: &str) -> Result<Vec<u8>, String> {
    get_bytes(url)
}

/// Distinctive search words for a title, longest first: the site matches a substring, so one
/// strong word ("survival") finds more than the whole title does.
pub fn queries(title: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "the", "of", "in", "a", "an", "and", "to", "my", "is", "at", "for", "on", "with", "from",
    ];
    let mut words: Vec<String> = Vec::new();
    for word in title.split(|c: char| !c.is_alphanumeric()) {
        let w = word.to_lowercase();
        if w.len() < 4 || STOP.contains(&w.as_str()) || words.contains(&w) {
            continue;
        }
        words.push(w);
    }
    words.sort_by_key(|w| std::cmp::Reverse(w.len()));
    words.truncate(3);
    words
}

/// How many of the title's words a hit's title contains.
fn score(hit: &Hit, title: &str) -> usize {
    let candidate = hit.title.to_lowercase();
    title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3)
        .map(|w| w.to_lowercase())
        .filter(|w| candidate.contains(w.as_str()))
        .count()
}

/// The hit closest to `title`, by word overlap.
pub fn best_hit<'a>(hits: &'a [Hit], title: &str) -> Option<&'a Hit> {
    hits.iter().max_by_key(|h| score(h, title))
}

/// Resolves a title to a series page, trying a few distinctive words.
pub fn search_best(domain: &str, title: &str) -> Result<Option<Hit>, String> {
    let mut best: Option<(usize, Hit)> = None;
    for query in queries(title) {
        let hits = search(domain, &query)?;
        let Some(hit) = best_hit(&hits, title) else { continue };
        let s = score(hit, title);
        if best.as_ref().is_none_or(|(best_score, _)| s > *best_score) {
            best = Some((s, hit.clone()));
        }
        if s >= 4 {
            break;
        }
    }
    Ok(best.map(|(_, hit)| hit))
}

fn get_bytes(url: &str) -> Result<Vec<u8>, String> {
    get_bytes_timeout(url, std::time::Duration::from_secs(25))
}

fn get_bytes_timeout(url: &str, timeout: std::time::Duration) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    ureq::get(&encode_url(url))
        .set("User-Agent", "otaku-tracker/0.1 (+personal library)")
        .set("Referer", "https://demonicscans.org/")
        .timeout(timeout)
        .call()
        .map_err(|e| describe(&e))?
        .into_reader()
        .read_to_end(&mut buf)
        .map_err(|e| format!("could not read the image: {e}"))?;
    Ok(buf)
}

/// Downloads an image that isn't tied to a site (favicons and similar), without a referer.
pub fn icon_bytes(url: &str) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    ureq::get(&encode_url(url))
        .set("User-Agent", "otaku-tracker/0.1 (+personal library)")
        .timeout(std::time::Duration::from_secs(6))
        .call()
        .map_err(|e| describe(&e))?
        .into_reader()
        .read_to_end(&mut buf)
        .map_err(|e| format!("could not read the image: {e}"))?;
    Ok(buf)
}

/// Percent-encodes the spaces and non-ASCII bytes of a URL path, leaving the structure intact.
fn encode_url(url: &str) -> String {
    let mut out = String::with_capacity(url.len() + 8);
    for b in url.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b':' | b'/' | b'?'
            | b'&' | b'=' | b'%' | b'#' | b'+' | b',' | b'\'' | b'(' | b')' | b'@' | b'!' | b'$'
            | b';' | b'*' | b'[' | b']' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Percent-encodes a search query.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn get(url: &str) -> Result<String, String> {
    ureq::get(url)
        .set("User-Agent", "otaku-tracker/0.1 (+personal library)")
        .timeout(std::time::Duration::from_secs(20))
        .call()
        .map_err(|e| describe(&e))?
        .into_string()
        .map_err(|e| format!("could not read the page: {e}"))
}

fn describe(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, _) => format!("the site answered HTTP {code}"),
        ureq::Error::Transport(t) => format!("could not reach the site: {t}"),
    }
}

/// Parses the `updates-element` blocks of a DemonicScans listing page.
fn parse_demonic(body: &str) -> Vec<Listing> {
    let mut out = Vec::new();
    for block in body.split("class=\"updates-element border-box\"").skip(1) {
        let Some(slug) = capture(href(), block) else { continue };
        let title = capture(anchor_text(), block).map(|t| unescape(&strip_tags(&t))).unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        let chapter = capture(chapter(), block)
            .map(|c| unescape(&strip_tags(&c)))
            .unwrap_or_default();
        let cover = capture(img(), block).unwrap_or_default();
        out.push(Listing {
            title,
            url: absolute(&format!("/manga/{slug}")),
            chapter,
            cover: absolute(&cover),
        });
    }
    out
}

fn capture(re: &Regex, haystack: &str) -> Option<String> {
    re.captures(haystack).map(|c| c[1].trim().to_string())
}

/// Parses DemonicScans' `/search.php?manga=` fragment.
fn parse_demonic_search(body: &str) -> Vec<Hit> {
    let mut out = Vec::new();
    for block in body.split("<a href=\"/manga/").skip(1) {
        let Some(end) = block.find('"') else { continue };
        let slug = &block[..end];
        let rest = &block[end..];
        let title = capture(search_title(), rest)
            .map(|t| unescape(&strip_tags(&t)))
            .unwrap_or_default();
        if title.is_empty() || slug.is_empty() {
            continue;
        }
        let cover = capture(img(), rest).unwrap_or_default();
        out.push(Hit {
            title,
            url: format!("https://demonicscans.org/manga/{slug}"),
            cover: absolute(&cover),
        });
        if out.len() == 15 {
            break;
        }
    }
    out
}

/// Parses a DemonicScans series page into its cover and chapters.
fn parse_demonic_series(url: &str, body: &str) -> Result<Series, String> {
    let (cover, title) = match series_cover().captures(body) {
        Some(c) => (absolute(c[1].trim()), unescape(&strip_tags(&c[2]))),
        None => (String::new(), String::new()),
    };

    let list = body
        .split("id=\"chapters-list\"")
        .nth(1)
        .ok_or("the page has no chapter list")?;

    let mut found: Vec<Chapter> = Vec::new();
    for c in chapters().captures_iter(list) {
        let href = c[1].trim();
        let label = unescape(&strip_tags(&c[2]));
        if label.is_empty() || found.iter().any(|x: &Chapter| x.url == absolute(href)) {
            continue;
        }
        found.push(Chapter { label, url: absolute(href) });
    }

    if found.is_empty() {
        return Err("the page lists no chapters".to_string());
    }

    Ok(Series {
        url: url.to_string(),
        title,
        cover,
        chapters: found,
    })
}

fn absolute(url: &str) -> String {
    if url.is_empty() || url.starts_with("http") {
        url.to_string()
    } else if url.starts_with('/') {
        format!("https://demonicscans.org{url}")
    } else {
        format!("https://demonicscans.org/{url}")
    }
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
}

fn href() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<a href="/manga/([^"]+)""#).unwrap())
}

fn anchor_text() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)<h2[^>]*>\s*<a[^>]*>(.*?)</a>").unwrap())
}

fn chapter() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class="chplinks">([^<]+)</a>"#).unwrap())
}

fn img() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<img src="([^"]+)""#).unwrap())
}

fn search_title() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<div>([^<]+)</div>").unwrap())
}

/// The cover image and its alt text, e.g. `<img class="border-box" … src="…thumbnails/x.jpg" alt="X">`.
fn series_cover() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"<img[^>]*src="([^"]*thumbnails[^"]*)"[^>]*alt="([^"]*)""#).unwrap())
}

/// One chapter anchor inside `#chapters-list`.
fn chapters() -> &'static Regex {    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"<a\s+href="(/chaptered\.php\?[^"]+)"\s+class="chplinks"[^>]*>\s*([^<]+)"#)
            .unwrap()
    })
}

/// Parses the page images out of a chapter page: `img.imgholder` on the site's CDN.
fn parse_demonic_chapter(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in imgholder().captures_iter(body) {
        let src = c[1].trim();
        let cdn = src.contains("demoniclibs.com") || src.contains("librarydm.com");
        if !cdn || out.iter().any(|u| u == src) {
            continue;
        }
        out.push(src.to_string());
    }
    out
}

fn imgholder() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"class="imgholder"[^>]*src="([^"]+)""#).unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"
document.write('');
<div class="updates-element border-box">
  <div class="flex flex-row">
    <div class="thumb">
      <a href="/manga/Teto-X-Egen" title="Teto X Egen"><img src="https://cdn.example/teto.webp"></a>
    </div>
    <div class="updates-element-info">
      <h2 style="font-size:16px;"><a href="/manga/Teto-X-Egen">Teto &amp; Egen</a></h2>
      <div class="flex">
        <a href="chaptered.php?manga=14517&amp;chapter=27" class="chplinks">Chapter 27</a>
      </div>
    </div>
  </div>
</div>
<div class="updates-element border-box">
  <div class="thumb"><a href="/manga/Blade-of-the-Discarded"><img src="/covers/blade.jpg"></a></div>
  <h2><a href="/manga/Blade-of-the-Discarded">Blade of the Discarded</a></h2>
  <a href="chaptered.php?manga=9&amp;chapter=3" class="chplinks">Chapter 3</a>
</div>
"#;

    #[test]
    fn parses_series_rows() {
        let rows = parse_demonic(PAGE);
        assert_eq!(rows.len(), 2, "{rows:#?}");
        assert_eq!(rows[0].title, "Teto & Egen");
        assert_eq!(rows[0].url, "https://demonicscans.org/manga/Teto-X-Egen");
        assert_eq!(rows[0].chapter, "Chapter 27");
        assert_eq!(rows[0].cover, "https://cdn.example/teto.webp");
        assert_eq!(rows[1].title, "Blade of the Discarded");
        assert_eq!(rows[1].cover, "https://demonicscans.org/covers/blade.jpg");
    }

    #[test]
    fn only_demonic_scans_is_supported() {
        assert!(supported("demonicscans.org"));
        assert!(!supported("mangadex.org"));
        assert!(latest("mangadex.org").is_err());
    }

    /// Hits the network, so it only runs when asked: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn live_demonic_scans_lists_series() {
        let items = latest("demonicscans.org").expect("the live listing loads");
        assert!(items.len() > 10, "got {} rows", items.len());
        assert!(items.iter().all(|l| l.url.starts_with("https://demonicscans.org/manga/")));
        assert!(items.iter().any(|l| !l.chapter.is_empty()));
    }

    const SEARCH: &str = r#"
<a href="/manga/Survival-Story-of-a-Sword-King-in-a-Fantasy-World">
   <li class="flex flex-row">
      <img src="https://readermc.org/images/thumbnails/Survival Story of a Sword King.jpg" class="search-thumb">
      <div><div>Survival Story of a Sword King in a Fantasy World</div></div>
   </li>
</a>
<a href="/manga/Devil-Sword-King">
   <li><img src="https://readermc.org/images/thumbnails/Devil Sword King.webp" class="search-thumb">
   <div><div>Devil Sword King</div></div></li>
</a>
"#;

    const SERIES: &str = r#"
<div class="manga-page">
  <div class="center-align"><img class="border-box" onerror="errorimg(this)" src="https://readermc.org/images/thumbnails/Kunlun.jpg" alt="Kunlun &amp; Co"></div>
  <a id="read-first" href="/chaptered.php?manga=1&chapter=9"><li>Read First Chap</li></a>
</div>
<div id="chapters-container">
  <h2>2 Chapters Available</h2>
  <div id="chapters-list">
    <li><a  href="/chaptered.php?manga=1&chapter=9" class="chplinks" title="x"> Chapter 9 </a><li>2026-11-13</li></li>
    <li><a  href="/chaptered.php?manga=1&chapter=8" class="chplinks" title="y"> Chapter 8 </a><li>2026-11-06</li></li>
  </div>
</div>
"#;

    #[test]
    fn parses_search_hits() {
        let hits = parse_demonic_search(SEARCH);
        assert_eq!(hits.len(), 2, "{hits:#?}");
        assert_eq!(hits[0].title, "Survival Story of a Sword King in a Fantasy World");
        assert_eq!(hits[0].url, "https://demonicscans.org/manga/Survival-Story-of-a-Sword-King-in-a-Fantasy-World");
        assert_eq!(hits[1].url, "https://demonicscans.org/manga/Devil-Sword-King");
    }

    #[test]
    fn parses_a_series_page_into_its_chapters() {
        let s = parse_demonic_series("https://demonicscans.org/manga/Kunlun", SERIES).unwrap();
        assert_eq!(s.title, "Kunlun & Co");
        assert_eq!(s.cover, "https://readermc.org/images/thumbnails/Kunlun.jpg");
        assert_eq!(s.chapters.len(), 2, "{:#?}", s.chapters);
        assert_eq!(s.chapters[0].label, "Chapter 9");
        assert_eq!(s.chapters[0].url, "https://demonicscans.org/chaptered.php?manga=1&chapter=9");
        assert!(parse_demonic_series("x", "<div>nothing</div>").is_err());
    }

    /// Hits the network: resolves the Sword King entry to its page and reads its chapters.
    #[test]
    #[ignore]
    fn live_demonic_scans_series_has_chapters() {
        let hits = search("demonicscans.org", "sword king").expect("search works");
        assert!(hits.iter().any(|h| h.title.contains("Sword King")), "{hits:#?}");
        let first = &hits[0];
        let s = series("demonicscans.org", &first.url).expect("series page parses");
        assert!(s.chapters.len() > 5, "got {} chapters", s.chapters.len());
        assert!(s.cover.contains("thumbnails"));
        let bytes = cover_bytes(&s.cover).expect("cover downloads");
        let (w, h, rgba) = rgba_from_bytes(&bytes).expect("cover decodes");
        assert!(w > 50 && h > 50);
        assert_eq!(rgba.len(), (w * h * 4) as usize);
    }
}
