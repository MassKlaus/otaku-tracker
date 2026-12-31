//! Covers and site icons: asked for by the view, fetched and decoded by a few threads, and let go
//! again when many others have been asked for since.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use rune::{AppHandle, Pixels};

use crate::bridge::Bridge;
use crate::store::{self, CoverEffect};
use crate::{State, cache, picture};

/// Wide enough for a cover at the largest size a grid draws it, on a dense screen.
const COVER_WIDTH: u32 = 340;
/// About 150 MB of decoded covers at most.
const KEPT: usize = 260;
const WORKERS: usize = 8;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Key {
    Cover { source: String, url: String, effect: CoverEffect },
    CustomCover { id: i64, effect: CoverEffect },
    Icon { host: String },
    Mark { id: u64 },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Waiting,
    Ready,
    Missing,
}

struct Slot {
    pixels: Pixels,
    status: Status,
    /// When it was last drawn, in requests.
    used: u64,
}

#[derive(Default)]
struct Inner {
    slots: HashMap<Key, Slot>,
    /// Newest last: what is on screen now comes before what was scrolled past.
    jobs: Vec<Key>,
    clock: u64,
}

pub struct Images {
    inner: Mutex<Inner>,
    wake: Condvar,
    enabled: bool,
}

impl Images {
    pub fn new(handle: Option<AppHandle<State>>, bridge: Bridge) -> Arc<Self> {
        let images = Arc::new(Images {
            inner: Mutex::new(Inner::default()),
            wake: Condvar::new(),
            enabled: handle.is_some(),
        });
        let Some(handle) = handle else { return images };
        for n in 0..WORKERS {
            let (images, handle, bridge) = (Arc::clone(&images), handle.clone(), bridge.clone());
            let _ = std::thread::Builder::new().name(format!("images-{n}")).spawn(move || {
                loop {
                    images.work(&bridge);
                    // The picture is in place; the window only has to draw again.
                    handle.update(|_, _| {});
                }
            });
        }
        images
    }

    /// A series' cover, if it is there. Asking for one that isn't starts fetching it.
    pub fn cover(&self, source: &str, url: &str) -> Option<Pixels> {
        self.cover_with_effect(source, url, CoverEffect::Normal)
    }

    /// A series' cover with an optional visual effect applied.
    pub fn cover_with_effect(&self, source: &str, url: &str, effect: CoverEffect) -> Option<Pixels> {
        if url.is_empty() || effect == CoverEffect::Hidden {
            return None;
        }
        self.get(Key::Cover { source: source.to_string(), url: url.to_string(), effect })
    }

    /// A series' user-chosen local custom cover, with an optional visual effect applied.
    pub fn custom_cover(&self, id: i64, effect: CoverEffect) -> Option<Pixels> {
        if effect == CoverEffect::Hidden {
            return None;
        }
        self.get(Key::CustomCover { id, effect })
    }

    /// Drops cached decoded slots for a series' custom cover after it is changed or reset.
    pub fn invalidate_custom_cover(&self, id: i64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.slots.retain(|k, _| !matches!(k, Key::CustomCover { id: k_id, .. } if *k_id == id));
    }

    /// A site's icon, if it is there.
    pub fn icon(&self, host: &str) -> Option<Pixels> {
        if host.is_empty() {
            return None;
        }
        self.get(Key::Icon { host: host.to_string() })
    }

    /// The picture of a bookmark, if it is there.
    pub fn mark(&self, id: u64) -> Option<Pixels> {
        self.get(Key::Mark { id })
    }

    fn get(&self, key: Key) -> Option<Pixels> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.clock += 1;
        let now = inner.clock;
        if let Some(slot) = inner.slots.get_mut(&key) {
            slot.used = now;
            return (slot.status == Status::Ready).then(|| slot.pixels.clone());
        }
        if !self.enabled {
            return None;
        }
        inner.slots.insert(key.clone(), Slot { pixels: Pixels::new(), status: Status::Waiting, used: now });
        inner.jobs.push(key);
        self.wake.notify_one();
        None
    }

    /// Puts a picture in by hand, for snapshots and tests.
    pub fn set_cover(&self, source: &str, url: &str, bytes: &[u8]) {
        let Ok((w, h, rgba)) = picture::decode_small(bytes, COVER_WIDTH) else { return };
        let pixels = Pixels::new();
        pixels.set(w, h, rgba);
        let key = Key::Cover { source: source.to_string(), url: url.to_string(), effect: CoverEffect::Normal };
        let slot = Slot { pixels, status: Status::Ready, used: 0 };
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).slots.insert(key, slot);
    }

    /// Tries again what couldn't be fetched, such as after being offline.
    pub fn retry_missing(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.slots.retain(|_, slot| slot.status != Status::Missing);
    }

    fn work(&self, bridge: &Bridge) {
        let key = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(key) = inner.jobs.pop() {
                    break key;
                }
                inner = self.wake.wait(inner).unwrap_or_else(|e| e.into_inner());
            }
        };
        let picture = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fetch(&key, bridge)))
            .ok()
            .flatten();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = inner.slots.get_mut(&key) {
            slot.status = match picture {
                Some((w, h, rgba)) => {
                    slot.pixels.set(w, h, rgba);
                    Status::Ready
                }
                None => Status::Missing,
            };
        }
        inner.let_go();
    }
}

impl Inner {
    fn let_go(&mut self) {
        let ready = self.slots.values().filter(|s| s.status == Status::Ready).count();
        if ready <= KEPT {
            return;
        }
        let mut used: Vec<u64> =
            self.slots.values().filter(|s| s.status == Status::Ready).map(|s| s.used).collect();
        used.sort_unstable();
        let oldest_kept = used[ready - KEPT * 3 / 4];
        self.slots.retain(|_, s| s.status != Status::Ready || s.used >= oldest_kept);
    }
}

fn fetch(key: &Key, bridge: &Bridge) -> Option<(u32, u32, Vec<u8>)> {
    match key {
        Key::Mark { id } => {
            let bytes = std::fs::read(crate::marks::picture_path(*id)).ok()?;
            picture::decode_small(&bytes, COVER_WIDTH).ok()
        }
        Key::CustomCover { id, effect } => {
            let bytes = std::fs::read(store::custom_cover_path(*id)).ok()?;
            let (w, h, rgba) = picture::decode_small(&bytes, COVER_WIDTH).ok()?;
            Some(picture::apply_effect(w, h, rgba, *effect))
        }
        Key::Cover { source, url, effect } => {
            let path = cache::cover_path(source, url);
            let on_disk = || std::fs::read(&path).ok().and_then(|b| picture::decode_small(&b, COVER_WIDTH).ok());
            let (w, h, rgba) = on_disk().or_else(|| {
                bridge.image(source, url, &path).ok()?;
                let decoded = on_disk();
                if decoded.is_none() {
                    let _ = std::fs::remove_file(&path);
                }
                decoded
            })?;
            Some(picture::apply_effect(w, h, rgba, *effect))
        }
        Key::Icon { host } => {
            let path = cache::favicon_path(host);
            let decode = |bytes: &[u8]| {
                picture::decode_small(bytes, 64).ok().filter(|(w, h, _)| *w >= 8 && *h >= 8)
            };
            if let Some(icon) = std::fs::read(&path).ok().and_then(|b| decode(&b)) {
                return Some(icon);
            }
            for url in [
                format!("https://{host}/favicon.ico"),
                format!("https://www.google.com/s2/favicons?domain={host}&sz=64"),
            ] {
                let Some(bytes) = download(&url) else { continue };
                if let Some(icon) = decode(&bytes) {
                    cache::write_atomic(&path, &bytes);
                    return Some(icon);
                }
            }
            None
        }
    }
}

fn download(url: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    let answer = ureq::get(url).timeout(Duration::from_secs(8)).call().ok()?;
    let mut bytes = Vec::new();
    answer.into_reader().take(2 * 1024 * 1024).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_least_used_covers_are_let_go() {
        let mut inner = Inner::default();
        for n in 0..KEPT as u64 + 1 {
            let key = Key::Icon { host: n.to_string() };
            inner.slots.insert(key, Slot { pixels: Pixels::new(), status: Status::Ready, used: n });
        }
        inner.let_go();
        assert_eq!(inner.slots.len(), KEPT * 3 / 4 );
        assert!(!inner.slots.contains_key(&Key::Icon { host: "0".into() }));
        assert!(inner.slots.contains_key(&Key::Icon { host: KEPT.to_string() }));
    }
}
