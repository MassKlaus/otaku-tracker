//! The process that runs Kotatsu's parsers (see `bridge/`), and how the app talks to it.
//!
//! Requests and answers are JSON objects, one per line, over the process's stdin and stdout.
//! Answers come in any order, so any number of threads can wait for theirs at once. The process
//! starts with the first request, is started again if it dies, and ends when the app does.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::model::{Chapter, Manga, Page, SourceInfo, Tag};

/// Why something could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trouble {
    pub kind: String,
    pub message: String,
    pub url: String,
}

impl Trouble {
    pub fn new(kind: &str, message: impl Into<String>) -> Self {
        Trouble { kind: kind.to_string(), message: message.into(), url: String::new() }
    }

    pub fn cancelled() -> Self {
        Self::new("cancelled", "Cancelled")
    }

    /// What the person can do about it.
    pub fn advice(&self) -> &'static str {
        match self.kind.as_str() {
            "protected" => {
                "The site asked for a browser check. Check FlareSolverr in the source settings, \
                 open the site in your browser, or try another source."
            }
            "browser" => "This source only works inside a web browser. Try another source.",
            "auth" => "This source needs an account. Try another source.",
            "rate" => "Wait a minute, then try again.",
            "offline" => "Check your connection. The site may also be down or have moved.",
            "timeout" => "The site is slow or down. Try again, or try another source.",
            "missing" => "The site no longer has this. Another source may.",
            "parse" => {
                "The site has probably changed. Updating the sources in Settings may fix it, and \
                 another source may have the series."
            }
            "java" => "Install Java 17 or newer (adoptium.net has it), then start the app again.",
            _ => "Try again, or try another source.",
        }
    }

    /// Whether trying the very same thing again soon could work.
    pub fn may_pass(&self) -> bool {
        matches!(self.kind.as_str(), "timeout" | "network" | "rate" | "offline" | "engine")
    }
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

type Reply = Result<Value, Trouble>;
type Waiting = Arc<Mutex<Option<HashMap<u64, Sender<Reply>>>>>;

struct Process {
    child: Child,
    stdin: ChildStdin,
    /// Who waits for which answer; `None` once the process is gone.
    waiting: Waiting,
}

struct Shared {
    process: Mutex<Option<Process>>,
    next: AtomicU64,
    data: PathBuf,
    /// Tests and snapshots never start the process.
    enabled: bool,
}

#[derive(Clone)]
pub struct Bridge {
    shared: Arc<Shared>,
}

/// One page of a source's list.
#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct Listing {
    pub items: Vec<Manga>,
    pub next: usize,
}

/// What a source's list can be narrowed by.
#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct Filters {
    pub orders: Vec<String>,
    pub tags: Vec<Tag>,
    pub search: bool,
    pub many_tags: bool,
}

/// A setting of a source, such as which of its domains to use.
#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct SourceOption {
    pub key: String,
    pub value: String,
    pub default: String,
    #[serde(default)]
    pub options: Vec<String>,
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct Plugin {
    pub id: String,
    pub origin: String,
    pub version: i64,
    pub sources: usize,
    pub builtin: bool,
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct Plugins {
    pub active: Vec<Plugin>,
    #[serde(default)]
    pub problems: HashMap<String, String>,
    #[serde(default)]
    pub changed: bool,
}

/// What to ask a source for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Query {
    pub text: String,
    /// One of the source's own orders, or empty for its most popular first.
    pub order: String,
    /// Tag titles and keys.
    pub tags: Vec<(String, String)>,
}

impl Bridge {
    pub fn new(data: PathBuf, enabled: bool) -> Self {
        Bridge {
            shared: Arc::new(Shared {
                process: Mutex::new(None),
                next: AtomicU64::new(1),
                data,
                enabled,
            }),
        }
    }

    pub fn sources(&self) -> Result<Vec<SourceInfo>, Trouble> {
        self.ask("sources", json!({}), 60, None)
    }

    pub fn list(&self, source: &str, query: &Query, offset: usize) -> Result<Listing, Trouble> {
        let tags: Vec<Value> =
            query.tags.iter().map(|(title, key)| json!({"title": title, "key": key})).collect();
        self.ask(
            "list",
            json!({
                "source": source, "query": query.text, "order": query.order,
                "tags": tags, "offset": offset,
            }),
            40,
            None,
        )
    }

    pub fn filters(&self, source: &str) -> Result<Filters, Trouble> {
        self.ask("filters", json!({"source": source}), 40, None)
    }

    pub fn details(&self, manga: &Manga) -> Result<Manga, Trouble> {
        self.ask("details", json!({"source": manga.source, "manga": manga.seed()}), 60, None)
    }

    pub fn related(&self, manga: &Manga) -> Result<Vec<Manga>, Trouble> {
        self.ask("related", json!({"source": manga.source, "manga": manga.seed()}), 40, None)
    }

    pub fn pages(
        &self,
        source: &str,
        chapter: &Chapter,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Page>, Trouble> {
        self.ask("pages", json!({"source": source, "chapter": chapter}), 60, cancel)
    }

    /// Has the bridge fetch a page's image into `dest`, the way its source wants it fetched.
    pub fn page(
        &self,
        source: &str,
        page: &Page,
        dest: &Path,
        cancel: Option<&AtomicBool>,
    ) -> Result<(), Trouble> {
        let params = json!({"source": source, "page": page, "dest": dest});
        self.ask::<Value>("page", params, 45, cancel).map(drop)
    }

    pub fn image(&self, source: &str, url: &str, dest: &Path) -> Result<(), Trouble> {
        let params = json!({"source": source, "url": url, "dest": dest});
        self.ask::<Value>("image", params, 30, None).map(drop)
    }

    /// The series a web address points to, if any source knows it.
    pub fn resolve(&self, url: &str) -> Result<Option<Manga>, Trouble> {
        self.ask("resolve", json!({"url": url}), 60, None)
    }

    pub fn config(&self, source: &str) -> Result<Vec<SourceOption>, Trouble> {
        self.ask::<Value>("config", json!({"source": source}), 20, None).and_then(config_keys)
    }

    pub fn configure(&self, source: &str, key: &str, value: &str) -> Result<Vec<SourceOption>, Trouble> {
        let params = json!({"source": source, "key": key, "value": value});
        self.ask::<Value>("configure", params, 20, None).and_then(config_keys)
    }

    pub fn plugins(&self) -> Result<Plugins, Trouble> {
        self.ask("plugins", json!({}), 30, None)
    }

    pub fn plugin_update(&self) -> Result<Plugins, Trouble> {
        self.ask("plugin_update", json!({}), 180, None)
    }

    pub fn plugin_install(&self, from: &str) -> Result<Plugins, Trouble> {
        self.ask("plugin_install", json!({"from": from}), 180, None)
    }

    pub fn plugin_remove(&self, id: &str) -> Result<Plugins, Trouble> {
        self.ask("plugin_remove", json!({"id": id}), 60, None)
    }

    /// Sends a request and waits for its answer. Never call it on the window's thread.
    fn ask<T: DeserializeOwned>(
        &self,
        method: &str,
        mut params: Value,
        seconds: u64,
        cancel: Option<&AtomicBool>,
    ) -> Result<T, Trouble> {
        params["timeout_ms"] = json!(seconds * 1000);
        let mut answer = self.send(method, &params, seconds, cancel);
        // The process may have died since the last request; a new one starts for the second try.
        if answer.as_ref().is_err_and(|e| e.kind == "engine") {
            answer = self.send(method, &params, seconds, cancel);
        }
        serde_json::from_value(answer?)
            .map_err(|e| Trouble::new("parse", format!("Unexpected answer from the sources: {e}")))
    }

    fn send(
        &self,
        method: &str,
        params: &Value,
        seconds: u64,
        cancel: Option<&AtomicBool>,
    ) -> Reply {
        if !self.shared.enabled {
            return Err(Trouble::new("off", "Sources are off in this run"));
        }
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(Trouble::cancelled());
        }
        let id = self.shared.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        self.write(id, &json!({"id": id, "method": method, "params": params}), Some(tx))?;
        let answer = wait(&rx, Duration::from_secs(seconds + 5), cancel);
        if answer.as_ref().is_err_and(|e| e.kind == "cancelled" || e.kind == "timeout") {
            let _ = self.write(id, &json!({"method": "cancel", "params": {"id": id}}), None);
        }
        answer
    }

    fn write(&self, id: u64, line: &Value, reply: Option<Sender<Reply>>) -> Result<(), Trouble> {
        let mut slot = self.shared.process.lock().unwrap_or_else(|e| e.into_inner());
        let gone = slot
            .as_ref()
            .is_none_or(|p| p.waiting.lock().unwrap_or_else(|e| e.into_inner()).is_none());
        if gone {
            if reply.is_none() {
                return Ok(());
            }
            if let Some(mut old) = slot.take() {
                let _ = old.child.kill();
                let _ = old.child.wait();
            }
            *slot = Some(start(&self.shared.data)?);
        }
        let process = slot.as_mut().expect("it was just started");
        if let Some(reply) = reply {
            let mut waiting = process.waiting.lock().unwrap_or_else(|e| e.into_inner());
            match waiting.as_mut() {
                Some(map) => map.insert(id, reply),
                None => return Err(stopped(&self.shared.data)),
            };
        }
        process
            .stdin
            .write_all(format!("{line}\n").as_bytes())
            .and_then(|()| process.stdin.flush())
            .map_err(|_| stopped(&self.shared.data))
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        if let Some(process) = self.process.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            let _ = process.child.kill();
        }
    }
}

fn config_keys(answer: Value) -> Result<Vec<SourceOption>, Trouble> {
    serde_json::from_value(answer["keys"].clone())
        .map_err(|e| Trouble::new("parse", format!("Unexpected answer from the sources: {e}")))
}

fn wait(rx: &Receiver<Reply>, limit: Duration, cancel: Option<&AtomicBool>) -> Reply {
    let deadline = Instant::now() + limit;
    let step = if cancel.is_some() { Duration::from_millis(60) } else { limit };
    loop {
        match rx.recv_timeout(step.min(deadline.saturating_duration_since(Instant::now()))) {
            Ok(answer) => return answer,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Trouble::new("engine", "The source engine stopped"));
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(Trouble::cancelled());
        }
        if Instant::now() >= deadline {
            return Err(Trouble::new("timeout", "The site took too long to answer"));
        }
    }
}

fn log_path(data: &Path) -> PathBuf {
    data.join("bridge.log")
}

/// Says why the process is gone, from the last thing it wrote.
fn stopped(data: &Path) -> Trouble {
    let log = std::fs::read_to_string(log_path(data)).unwrap_or_default();
    if log.contains("UnsupportedClassVersionError") {
        return Trouble::new("java", "The installed Java is too old");
    }
    Trouble::new("engine", "The source engine stopped")
}

fn start(data: &Path) -> Result<Process, Trouble> {
    let (jar, java) = resolve_runtime(data)?;
    let _ = std::fs::create_dir_all(data);
    let log = std::fs::File::create(log_path(data)).map_or_else(|_| Stdio::null(), Stdio::from);
    let mut command = Command::new(java);
    command
        .args([
            "-Xmx768m",
            "-XX:+UseSerialGC",
            "-XX:TieredStopAtLevel=1",
            "-Dfile.encoding=UTF-8",
            "-Djava.awt.headless=true",
            // Fetch a certificate a site forgot to send, as browsers do.
            "-Dcom.sun.security.enableAIAcaIssuers=true",
            "-jar",
        ])
        .arg(jar)
        .arg("--data")
        .arg(data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|e| Trouble::new("java", format!("Java could not be started: {e}")))?;
    let stdin = child.stdin.take().expect("stdin is piped");
    let stdout = child.stdout.take().expect("stdout is piped");
    let waiting: Waiting = Arc::new(Mutex::new(Some(HashMap::new())));
    let readers = Arc::clone(&waiting);
    let folder = data.to_path_buf();
    std::thread::Builder::new()
        .name("bridge-reader".into())
        .spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let Ok(answer) = serde_json::from_str::<Value>(&line) else { continue };
                deliver(&readers, answer);
            }
            // Whoever still waits hears that it stopped, rather than waiting for the timeout.
            let left = readers.lock().unwrap_or_else(|e| e.into_inner()).take();
            for reply in left.into_iter().flat_map(HashMap::into_values) {
                let _ = reply.send(Err(stopped(&folder)));
            }
        })
        .map_err(|e| Trouble::new("engine", e.to_string()))?;
    Ok(Process { child, stdin, waiting })
}

fn deliver(waiting: &Waiting, mut answer: Value) {
    let Some(id) = answer["id"].as_u64() else { return };
    let reply = {
        let mut waiting = waiting.lock().unwrap_or_else(|e| e.into_inner());
        waiting.as_mut().and_then(|map| map.remove(&id))
    };
    let Some(reply) = reply else { return };
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let _ = reply.send(if answer["ok"] == true {
        Ok(answer["result"].take())
    } else {
        Err(Trouble {
            kind: text(&answer["kind"]),
            message: text(&answer["error"]),
            url: text(&answer["url"]),
        })
    });
}

#[cfg(feature = "bundle")]
fn resolve_runtime(data: &Path) -> Result<(PathBuf, PathBuf), Trouble> {
    let (bundled_jar, bundled_java) = crate::bundle::ensure_extracted(data)?;
    let jar = std::env::var_os("OTAKU_BRIDGE")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .unwrap_or(bundled_jar);
    Ok((jar, bundled_java))
}

#[cfg(not(feature = "bundle"))]
fn resolve_runtime(_data: &Path) -> Result<(PathBuf, PathBuf), Trouble> {
    let jar = find_jar()
        .ok_or_else(|| Trouble::new("setup", "otaku-bridge.jar is missing. Run scripts/build.ps1"))?;
    let java =
        find_java().ok_or_else(|| Trouble::new("java", "Java is needed to read sources"))?;
    Ok((jar, java))
}

#[cfg(not(feature = "bundle"))]
fn beside_app(name: &str) -> Option<PathBuf> {
    let path = std::env::current_exe().ok()?.parent()?.join(name);
    path.exists().then_some(path)
}

#[cfg(not(feature = "bundle"))]
fn find_jar() -> Option<PathBuf> {
    const NAME: &str = "otaku-bridge.jar";
    std::env::var_os("OTAKU_BRIDGE")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| beside_app(NAME))
        .or_else(|| {
            let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("bridge/dist").join(NAME);
            built.is_file().then_some(built)
        })
}

#[cfg(not(feature = "bundle"))]
fn find_java() -> Option<PathBuf> {
    let program = if cfg!(windows) { "java.exe" } else { "java" };
    if let Some(java) = beside_app("runtime").map(|r| r.join("bin").join(program)) {
        if java.is_file() {
            return Some(java);
        }
    }
    let home = std::env::var_os("JAVA_HOME").map(|home| PathBuf::from(home).join("bin"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    home.into_iter()
        .chain(std::env::split_paths(&path))
        .map(|dir| dir.join(program))
        .find(|java| java.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_reach_whoever_asked() {
        let waiting: Waiting = Arc::new(Mutex::new(Some(HashMap::new())));
        let (tx, rx) = channel();
        waiting.lock().unwrap().as_mut().unwrap().insert(7, tx);
        deliver(&waiting, json!({"id": 8, "ok": true, "result": 1}));
        assert!(rx.try_recv().is_err(), "another request's answer is not ours");
        deliver(
            &waiting,
            json!({"id": 7, "ok": false, "kind": "protected", "error": "no", "url": "u"}),
        );
        let trouble = rx.recv().unwrap().unwrap_err();
        assert_eq!((trouble.kind.as_str(), trouble.url.as_str()), ("protected", "u"));
    }

    #[test]
    fn a_cancelled_wait_ends_at_once() {
        let (_tx, rx) = channel();
        let cancel = AtomicBool::new(true);
        let started = Instant::now();
        let answer = wait(&rx, Duration::from_secs(30), Some(&cancel));
        assert_eq!(answer.unwrap_err().kind, "cancelled");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_disabled_bridge_says_so() {
        let bridge = Bridge::new(std::env::temp_dir(), false);
        assert_eq!(bridge.sources().unwrap_err().kind, "off");
    }

    /// Needs Java, the built jar and the network: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn reads_a_real_page_from_a_real_source() {
        let dir = std::env::temp_dir().join(format!("otaku-bridge-test-{}", std::process::id()));
        let bridge = Bridge::new(dir.clone(), true);
        assert!(bridge.sources().unwrap().len() > 500);
        let query = Query { text: "solo leveling".into(), ..Default::default() };
        let found = bridge.list("WEEBCENTRAL", &query, 0).unwrap().items;
        let manga = bridge.details(&found[0]).unwrap();
        let pages = bridge.pages("WEEBCENTRAL", &manga.chapters[0], None).unwrap();
        let dest = dir.join("page.img");
        bridge.page("WEEBCENTRAL", &pages[0], &dest, None).unwrap();
        assert!(crate::picture::validate(&std::fs::read(&dest).unwrap()).is_ok());
        drop(bridge);
        let _ = std::fs::remove_dir_all(dir);
    }
}
