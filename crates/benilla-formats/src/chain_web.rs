//! The browser's format Chain: a mandatory name index plus per-file HTTP reads.
//! Native archive semantics remain in the pinned chain module, apart from its
//! explicitly enabled build-time read trace.
use anyhow::{anyhow, bail, ensure, Context, Result};
use benilla_mpq::Archive;
use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::{Arc, Mutex, OnceLock},
};

use crate::Locale;

/// One entry from the data service, matching the native Chain's public shape.
pub struct ChainEntry {
    pub name: String,
    pub size: u64,
}

struct WebIndex {
    entries: Vec<(String, u64)>,
    by_name: HashMap<String, usize>,
}

/// No browser handles live in this Send + Sync object. Fetches run on its caller's
/// browser thread, while immutable index data can be shared with existing loaders.
pub struct Chain {
    base: String,
    index: Arc<WebIndex>,
    locale: Locale,
}

type IndexCache = Mutex<HashMap<String, Arc<WebIndex>>>;
static INDICES: OnceLock<IndexCache> = OnceLock::new();

// An isolated Worker captures the exact source bytes it needed. Installation
// seeds this bounded cache, so source attachments/portraits never re-fetch the
// same M2 synchronously on the Window thread after region decoding completes.
const RAW_CACHE_LIMIT: usize = 128 * 1024 * 1024;
#[derive(Default)]
struct RawCache {
    bytes: usize,
    files: HashMap<String, Vec<u8>>,
    order: VecDeque<String>,
}
static RAW: OnceLock<Mutex<RawCache>> = OnceLock::new();

fn cache_read(url: &str) -> Option<Vec<u8>> {
    RAW.get_or_init(Mutex::default)
        .lock()
        .ok()?
        .files
        .get(url)
        .cloned()
}
pub fn install_cached_file(url: String, bytes: Vec<u8>) {
    if bytes.len() > RAW_CACHE_LIMIT {
        return;
    }
    if let Ok(mut cache) = RAW.get_or_init(Mutex::default).lock() {
        if let Some(old) = cache.files.remove(&url) {
            cache.bytes -= old.len();
        }
        cache.order.retain(|key| key != &url);
        while cache.bytes + bytes.len() > RAW_CACHE_LIMIT {
            let Some(old) = cache.order.pop_front() else {
                break;
            };
            if let Some(bytes) = cache.files.remove(&old) {
                cache.bytes -= bytes.len();
            }
        }
        cache.bytes += bytes.len();
        cache.order.push_back(url.clone());
        cache.files.insert(url, bytes);
    }
}
pub fn take_cached_files() -> Vec<(String, Vec<u8>)> {
    RAW.get_or_init(Mutex::default)
        .lock()
        .map(|mut cache| {
            cache.bytes = 0;
            cache.order.clear();
            cache.files.drain().collect()
        })
        .unwrap_or_default()
}

fn index_key(name: &str) -> String {
    name.replace('/', "\\").to_ascii_lowercase()
}

impl WebIndex {
    fn parse(bytes: &[u8]) -> Result<Self> {
        let value: serde_json::Value =
            serde_json::from_slice(bytes).context("parse web asset index JSON")?;
        let records = value
            .as_array()
            .or_else(|| value.get("files").and_then(serde_json::Value::as_array))
            .context("web asset index must be an array, or an object with a files array")?;
        let mut entries = Vec::with_capacity(records.len());
        let mut by_name = HashMap::with_capacity(records.len());
        for value in records {
            let (name, size) = if let Some(name) = value.as_str() {
                (name, 0)
            } else {
                let name = value
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .context("web asset index entry is missing its string name")?;
                let size = match value.get("size") {
                    Some(value) => value
                        .as_u64()
                        .context("web asset index size must be an unsigned integer")?,
                    None => 0,
                };
                (name, size)
            };
            ensure!(
                !name.is_empty() && !name.contains(['\0', '\r', '\n']),
                "web asset index contains an invalid name"
            );
            let key = index_key(name);
            if let std::collections::hash_map::Entry::Vacant(slot) = by_name.entry(key) {
                slot.insert(entries.len());
                entries.push((name.to_string(), size));
            }
        }
        Ok(Self { entries, by_name })
    }

    fn entry(&self, name: &str) -> Option<&(String, u64)> {
        self.by_name
            .get(&index_key(name))
            .map(|index| &self.entries[*index])
    }
}

impl Chain {
    /// `path` is an absolute or page-relative data-service URL, e.g. `./data`.
    /// The index is required up front: an unavailable service is an error, not
    /// an empty install that silently discards every optional resource.
    pub fn open(path: &Path) -> Result<Self> {
        let base = crate::web::data_base(path)?;
        let cache = INDICES.get_or_init(Mutex::default);
        let cached = cache
            .lock()
            .map_err(|_| anyhow!("web asset index cache poisoned"))?
            .get(&base)
            .cloned();
        let index = match cached {
            Some(index) => index,
            None => {
                let url = format!("{base}/__index");
                let bytes = match cache_read(&url) {
                    Some(bytes) => bytes,
                    None => crate::web::fetch_sync(&url)
                        .with_context(|| format!("fetch web asset index from {base}"))?,
                };
                let index = Arc::new(WebIndex::parse(&bytes)?);
                cache
                    .lock()
                    .map_err(|_| anyhow!("web asset index cache poisoned"))?
                    .insert(base.clone(), Arc::clone(&index));
                index
            }
        };
        let mut chain = Self {
            base,
            index,
            locale: Locale::default(),
        };
        if chain.contains("Wow.ini") {
            // Keep source locale parsing, but do not hide HTTP failures as the
            // default locale when the authoritative index says the file exists.
            chain.locale = crate::wow_ini::locale_from_ini(&chain.read("Wow.ini")?);
        }
        Ok(chain)
    }

    pub fn locale(&self) -> Locale {
        self.locale
    }

    #[cfg(test)]
    pub(crate) fn with_locale(mut self, locale: Locale) -> Self {
        self.locale = locale;
        self
    }

    pub fn contains(&self, name: &str) -> bool {
        self.index.entry(name).is_some()
    }

    /// There is one HTTP source, not a browser filesystem archive path.
    pub fn find_file_archive(&self, name: &str) -> Option<&Path> {
        self.contains(name).then(|| Path::new(&self.base))
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        let url = self
            .url_for_name(name)
            .ok_or_else(|| anyhow!("file not in patch chain: {name}"))?;
        if let Some(bytes) = cache_read(&url) {
            return Ok(bytes);
        }
        let bytes = crate::web::fetch_sync(&url)
            .with_context(|| format!("read web asset {name} from {url}"))?;
        install_cached_file(url, bytes.clone());
        Ok(bytes)
    }

    pub fn read_file(&mut self, name: &str) -> Result<Vec<u8>> {
        self.read(name)
    }

    pub fn list(&self) -> Result<Vec<ChainEntry>> {
        Ok(self
            .index
            .entries
            .iter()
            .map(|(name, size)| ChainEntry {
                name: name.clone(),
                size: *size,
            })
            .collect())
    }

    /// A browser has no native archive stream; callers must use read bytes or
    /// fetch `url_for_name` asynchronously (particularly long audio tracks).
    pub fn archive_for(&self, name: &str) -> Result<Archive> {
        bail!("native MPQ archive streaming is unsupported in the browser: {name}")
    }

    pub fn url_for_name(&self, name: &str) -> Option<String> {
        self.index
            .entry(name)
            .map(|(canonical, _)| format!("{}/{}", self.base, crate::web::encode_name(canonical)))
    }

    /// Browser hosting supplies the mounted package's resolved list, not the
    /// native archive slot history. Preserve the original prefix comparison
    /// and .md5 omission over that deterministic list.
    pub fn enumerate_archive_files(&self, prefix: &str) -> Vec<String> {
        self.index
            .entries
            .iter()
            .filter_map(|(name, _)| {
                let under = name
                    .as_bytes()
                    .get(..prefix.len())
                    .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()));
                let md5 = name
                    .rsplit('.')
                    .next()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("md5"));
                (under && !md5).then(|| name.clone())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_preserves_order_sizes_and_mpq_name_equivalence() {
        let index = WebIndex::parse(
            br#"[{"name":"Interface\\Icons\\A.blp","size":123},"interface/icons/a.blp","Wow.ini"]"#,
        )
        .unwrap();
        assert_eq!(index.entries.len(), 2);
        assert_eq!(index.entry("INTERFACE/ICONS/A.BLP").unwrap().1, 123);
        assert_eq!(index.entries[1].0, "Wow.ini");
    }

    #[test]
    fn malformed_index_is_not_an_empty_install() {
        for invalid in [
            b"<!doctype html>".as_slice(),
            br#"{}"#,
            br#"[7]"#,
            br#"[{"name":"A","size":-1}]"#,
            br#"[""]"#,
        ] {
            assert!(WebIndex::parse(invalid).is_err());
        }
    }
}
