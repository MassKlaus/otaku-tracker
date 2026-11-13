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
}
