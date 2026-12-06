use std::collections::{HashMap, VecDeque};

use parking_lot::RwLock;
use sha2::{Digest, Sha256};

use crate::model::{OcrBlock, OcrEngineKind};

/// Computes lowercase hex SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Composite cache key tying OCR results to content hash, language set, engine tier, and geometry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub content_sha256: String,
    pub languages: Vec<String>,
    pub engine: OcrEngineKind,
    pub transform_fingerprint: String,
}

impl CacheKey {
    pub fn new(
        content_sha256: impl Into<String>,
        languages: &[String],
        engine: OcrEngineKind,
        transform_fingerprint: impl Into<String>,
    ) -> Self {
        let mut sorted = languages.to_vec();
        sorted.sort();
        sorted.dedup();
        Self {
            content_sha256: content_sha256.into(),
            languages: sorted,
            engine,
            transform_fingerprint: transform_fingerprint.into(),
        }
    }
}

#[derive(Debug)]
struct BoundedMap<V> {
    capacity: usize,
    order: VecDeque<CacheKey>,
    entries: HashMap<CacheKey, V>,
}

impl<V: Clone> BoundedMap<V> {
    fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            order: VecDeque::new(),
            entries: HashMap::new(),
        }
    }

    /// True LRU lookup: promotes accessed keys to the back so hot entries are never evicted.
    fn get(&mut self, key: &CacheKey) -> Option<V> {
        let val = self.entries.get(key).cloned()?;
        self.order.retain(|k| k != key);
        self.order.push_back(key.clone());
        Some(val)
    }

    fn insert(&mut self, key: CacheKey, value: V) {
        if self.entries.contains_key(&key) {
            self.order.retain(|k| k != &key);
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
        while self.order.len() > self.capacity {
            if let Some(old) = self.order.pop_front() {
                self.entries.remove(&old);
            }
        }
    }

    fn clear(&mut self) {
        self.order.clear();
        self.entries.clear();
    }

    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Bounded LRU in-memory cache for live screen-frame OCR results.
#[derive(Debug)]
pub struct FrameCache {
    inner: RwLock<BoundedMap<Vec<OcrBlock>>>,
}

impl Default for FrameCache {
    fn default() -> Self {
        Self::new(64)
    }
}

impl FrameCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: RwLock::new(BoundedMap::new(capacity)),
        }
    }

    pub fn get(&self, key: &CacheKey) -> Option<Vec<OcrBlock>> {
        self.inner.write().get(key)
    }

    pub fn insert(&self, key: CacheKey, blocks: Vec<OcrBlock>) {
        self.inner.write().insert(key, blocks);
    }

    pub fn invalidate_all(&self) {
        self.inner.write().clear();
    }

    pub fn len(&self) -> usize {
        self.inner.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Bounded LRU in-memory cache for inspected image-file OCR results.
#[derive(Debug)]
pub struct FileOcrCache {
    inner: RwLock<BoundedMap<Vec<OcrBlock>>>,
}

impl Default for FileOcrCache {
    fn default() -> Self {
        Self::new(128)
    }
}

impl FileOcrCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: RwLock::new(BoundedMap::new(capacity)),
        }
    }

    pub fn get(&self, key: &CacheKey) -> Option<Vec<OcrBlock>> {
        self.inner.write().get(key)
    }

    pub fn insert(&self, key: CacheKey, blocks: Vec<OcrBlock>) {
        self.inner.write().insert(key, blocks);
    }

    pub fn invalidate_all(&self) {
        self.inner.write().clear();
    }

    pub fn len(&self) -> usize {
        self.inner.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_evicts_and_invalidates_cleanly() {
        let cache = FrameCache::new(2);
        let k1 = CacheKey::new(sha256_hex(b"a"), &["eng".into()], OcrEngineKind::Auto, "t1");
        let k2 = CacheKey::new(sha256_hex(b"b"), &["eng".into()], OcrEngineKind::Auto, "t1");
        let k3 = CacheKey::new(sha256_hex(b"c"), &["eng".into()], OcrEngineKind::Auto, "t1");

        cache.insert(k1.clone(), vec![]);
        cache.insert(k2.clone(), vec![]);
        // Touch k1 -> k2 becomes LRU and gets evicted when k3 is inserted.
        assert!(cache.get(&k1).is_some());
        cache.insert(k3.clone(), vec![]);

        assert_eq!(cache.len(), 2);
        assert!(cache.get(&k1).is_some());
        assert!(cache.get(&k2).is_none());
        assert!(cache.get(&k3).is_some());

        cache.invalidate_all();
        assert!(cache.is_empty());
    }
}
