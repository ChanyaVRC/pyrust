//! Generated CPython 3.12.3 `__doc__` docstrings for stdlib modules, classes,
//! functions, methods, and properties (issues #3989, #4010).
//!
//! All docstrings live in a single deterministic two-level binary blob
//! (`stdlib_doc/docstrings.bin`, magic `PRDOC2`) produced by
//! `tools/generate_stdlib_docstrings.py` and embedded via `include_bytes!`:
//! - an uncompressed header + chunk index `(first_key, comp_off, comp_len,
//!   raw_len)`, sorted in `str::cmp` (UTF-8 byte) order,
//! - `C` independently raw-DEFLATEd chunks, each a compact arena + sorted
//!   entry slice for a contiguous run of keys (16-32 KiB raw).
//!
//! A lookup binary-searches the index, lazily inflates **only** the single
//! matching chunk into a per-chunk [`OnceLock`], then binary-searches that
//! chunk.  Consequences:
//! - zero startup time or memory overhead when stdlib docstrings are not read,
//! - a first `__doc__` read inflates ~1/200 of the table instead of all of it
//!   (the monolithic U57 table cost ~20-26 ms and ~5-7 MiB of working set),
//! - keys sorting before the first chunk's first key resolve with no inflate,
//! - zero LLVM IR / fat-LTO bloat from giant string-literal match trees,
//! - O(log C + log chunk) lookups returning `&'static str` with zero
//!   per-lookup allocations, thread-safe via `OnceLock`.

use std::sync::OnceLock;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

const MAGIC: &[u8; 8] = b"PRDOC2\0\0";
/// Fixed header: magic, `chunk_count`, `entry_count`, `index_len`.
const HEADER_LEN: usize = 20;
/// Fixed per-chunk index prefix: `comp_off`, `comp_len`, `raw_len`, `first_key_len`.
const INDEX_ENTRY_FIXED_LEN: usize = 14;
/// Per-chunk raw header: `num_docs`, `docs_len`, `num_entries`, `keys_len`.
const CHUNK_HEADER_LEN: usize = 16;

static COMPRESSED_BLOB: &[u8] = include_bytes!("stdlib_doc/docstrings.bin");
static TABLE: OnceLock<StdlibDocTable> = OnceLock::new();

#[derive(Copy, Clone)]
struct Entry {
    key_off: u32,
    key_len: u16,
    doc_idx: u16,
}

/// One decoded chunk: unique docstrings followed by sorted keys.
struct ChunkTable {
    /// Concatenated unique docstrings followed by concatenated sorted keys.
    text: Box<str>,
    /// Byte `(offset, length)` into `text` for each unique docstring.
    docs: Box<[(u32, u32)]>,
    /// Sorted by key UTF-8 bytes for binary search.
    entries: Box<[Entry]>,
}

/// Uncompressed index record for one compressed chunk.
#[derive(Copy, Clone)]
struct ChunkMeta {
    first_key: &'static str,
    comp: &'static [u8],
    raw_len: usize,
}

struct StdlibDocTable {
    /// Sorted by `first_key` (strictly increasing, UTF-8 byte order).
    index: Box<[ChunkMeta]>,
    /// Lazily inflated chunks, parallel to `index`.
    chunks: Box<[OnceLock<ChunkTable>]>,
    /// Total number of `(key, doc)` entries declared by the header.
    #[cfg_attr(not(test), allow(dead_code))]
    entry_count: usize,
    /// Number of chunk inflations performed by this table (laziness lock).
    #[cfg(test)]
    decoded: AtomicUsize,
}

impl ChunkTable {
    #[cold]
    #[inline(never)]
    fn decode(meta: ChunkMeta) -> Self {
        let mut raw = crate::builtin_modules::zlib::raw_inflate(meta.comp)
            .expect("embedded stdlib docstrings chunk must inflate cleanly");
        assert_eq!(
            raw.len(),
            meta.raw_len,
            "embedded stdlib docstrings chunk has unexpected inflated length"
        );
        assert!(
            raw.len() >= CHUNK_HEADER_LEN,
            "embedded stdlib docstrings chunk is truncated"
        );

        let read_u32 = |off: usize| -> u32 {
            u32::from_le_bytes(raw[off..off + 4].try_into().expect("u32 slice"))
        };
        let read_u16 = |off: usize| -> u16 {
            u16::from_le_bytes(raw[off..off + 2].try_into().expect("u16 slice"))
        };

        let num_docs = read_u32(0) as usize;
        let docs_blob_len = read_u32(4) as usize;
        let num_entries = read_u32(8) as usize;
        let keys_blob_len = read_u32(12) as usize;

        let mut cursor = CHUNK_HEADER_LEN;
        let mut docs = Vec::with_capacity(num_docs);
        let mut doc_off: u32 = 0;
        for _ in 0..num_docs {
            let len = read_u32(cursor);
            cursor += 4;
            docs.push((doc_off, len));
            doc_off = doc_off
                .checked_add(len)
                .expect("stdlib docstrings offset overflow");
        }
        assert_eq!(doc_off as usize, docs_blob_len);

        let keys_base = u32::try_from(docs_blob_len).expect("docs blob fits in u32");
        let mut entries = Vec::with_capacity(num_entries);
        let mut key_off = keys_base;
        for _ in 0..num_entries {
            let key_len = read_u16(cursor);
            let doc_idx = read_u16(cursor + 2);
            cursor += 4;
            assert!((doc_idx as usize) < num_docs);
            entries.push(Entry {
                key_off,
                key_len,
                doc_idx,
            });
            key_off = key_off
                .checked_add(u32::from(key_len))
                .expect("stdlib docstrings key offset overflow");
        }
        assert_eq!((key_off - keys_base) as usize, keys_blob_len);

        let text_len = docs_blob_len + keys_blob_len;
        assert_eq!(cursor + text_len, raw.len());
        raw.drain(..cursor);
        let text = String::from_utf8(raw)
            .expect("embedded stdlib docstrings text must be valid UTF-8")
            .into_boxed_str();

        let chunk = Self {
            text,
            docs: docs.into_boxed_slice(),
            entries: entries.into_boxed_slice(),
        };
        assert!(
            chunk
                .entries
                .first()
                .is_some_and(|e| chunk.key_str(*e) == meta.first_key),
            "embedded stdlib docstrings chunk first key disagrees with the index"
        );
        chunk
    }

    #[inline]
    fn key_str(&self, entry: Entry) -> &str {
        let start = entry.key_off as usize;
        let end = start + usize::from(entry.key_len);
        &self.text[start..end]
    }

    #[inline]
    fn doc_str(&self, doc_idx: u16) -> &str {
        let (off, len) = self.docs[usize::from(doc_idx)];
        let start = off as usize;
        let end = start + len as usize;
        &self.text[start..end]
    }

    fn lookup(&self, key: &str) -> Option<&str> {
        let idx = self
            .entries
            .binary_search_by(|entry| self.key_str(*entry).cmp(key))
            .ok()?;
        Some(self.doc_str(self.entries[idx].doc_idx))
    }
}

impl StdlibDocTable {
    /// Parse the uncompressed header and chunk index of `blob`.  No chunk is
    /// inflated here.
    #[cold]
    #[inline(never)]
    fn load(blob: &'static [u8]) -> Self {
        assert!(
            blob.len() >= HEADER_LEN && &blob[..8] == MAGIC,
            "embedded stdlib docstrings blob has invalid header"
        );
        let read_u32 = |off: usize| -> usize {
            u32::from_le_bytes(blob[off..off + 4].try_into().expect("u32 slice")) as usize
        };
        let chunk_count = read_u32(8);
        let entry_count = read_u32(12);
        let index_len = read_u32(16);
        let data_base = HEADER_LEN + index_len;
        assert!(
            chunk_count > 0 && data_base <= blob.len(),
            "embedded stdlib docstrings index is truncated"
        );
        let data = &blob[data_base..];

        let mut index: Vec<ChunkMeta> = Vec::with_capacity(chunk_count);
        let mut cursor = HEADER_LEN;
        let mut next_off = 0usize;
        for _ in 0..chunk_count {
            let comp_off = read_u32(cursor);
            let comp_len = read_u32(cursor + 4);
            let raw_len = read_u32(cursor + 8);
            let key_len = usize::from(u16::from_le_bytes(
                blob[cursor + 12..cursor + 14]
                    .try_into()
                    .expect("u16 slice"),
            ));
            cursor += INDEX_ENTRY_FIXED_LEN;
            let first_key = std::str::from_utf8(&blob[cursor..cursor + key_len])
                .expect("embedded stdlib docstrings chunk key must be valid UTF-8");
            cursor += key_len;
            assert_eq!(
                comp_off, next_off,
                "stdlib docstrings chunks not contiguous"
            );
            next_off = comp_off + comp_len;
            assert!(
                index.last().is_none_or(|prev| prev.first_key < first_key),
                "stdlib docstrings chunk index must be strictly sorted"
            );
            index.push(ChunkMeta {
                first_key,
                comp: &data[comp_off..next_off],
                raw_len,
            });
        }
        assert_eq!(cursor, data_base);
        assert_eq!(next_off, data.len());

        let chunks = (0..chunk_count).map(|_| OnceLock::new()).collect();
        Self {
            index: index.into_boxed_slice(),
            chunks,
            entry_count,
            #[cfg(test)]
            decoded: AtomicUsize::new(0),
        }
    }

    /// Index of the only chunk that can contain `key`, or `None` when `key`
    /// sorts before the first chunk's first key.
    #[inline]
    fn chunk_index(&self, key: &str) -> Option<usize> {
        self.index
            .partition_point(|meta| meta.first_key <= key)
            .checked_sub(1)
    }

    /// Lazily inflate chunk `idx` (hard failure on a corrupt blob).
    #[inline]
    fn chunk(&'static self, idx: usize) -> &'static ChunkTable {
        self.chunks[idx].get_or_init(|| {
            #[cfg(test)]
            self.decoded.fetch_add(1, Ordering::Relaxed);
            ChunkTable::decode(self.index[idx])
        })
    }

    fn lookup(&'static self, key: &str) -> Option<&'static str> {
        let idx = self.chunk_index(key)?;
        self.chunk(idx).lookup(key)
    }
}

#[cold]
fn table() -> &'static StdlibDocTable {
    TABLE.get_or_init(|| StdlibDocTable::load(COMPRESSED_BLOB))
}

/// Module-level `__doc__` for a native stdlib module (`"math"`, `"sys"`,
/// `"urllib.parse"`, ...).  Returns `None` for non-native modules without
/// inflating any chunk.
#[cold]
pub(crate) fn module_doc(module_name: &str) -> Option<&'static str> {
    if module_name == "builtins" || !crate::builtin_modules::is_builtin_module(module_name) {
        return None;
    }
    table().lookup(module_name)
}

/// Class-level `__doc__` for a native stdlib class (`module_name`, `qualname`,
/// `short_name`).  Returns `None` for non-native modules without inflating the
/// table.
#[cold]
pub(crate) fn lookup_class(
    module_name: &str,
    qualname: &str,
    short_name: &str,
) -> Option<&'static str> {
    if module_name == "builtins" || !crate::builtin_modules::is_builtin_module(module_name) {
        return None;
    }
    let tbl = table();
    let key = format!("{module_name}.{qualname}");
    if let Some(doc) = tbl.lookup(&key) {
        return Some(doc);
    }
    if qualname != short_name {
        let short_key = format!("{module_name}.{short_name}");
        return tbl.lookup(&short_key);
    }
    None
}

/// Class-attribute (method / descriptor / property) `__doc__` for a native
/// stdlib class.
#[cold]
pub(crate) fn lookup_class_attr(
    module_name: &str,
    qualname: &str,
    short_name: &str,
    attr_name: &str,
) -> Option<&'static str> {
    if module_name == "builtins" || !crate::builtin_modules::is_builtin_module(module_name) {
        return None;
    }
    let tbl = table();
    let key = format!("{module_name}.{qualname}.{attr_name}");
    if let Some(doc) = tbl.lookup(&key) {
        return Some(doc);
    }
    if qualname != short_name {
        let short_key = format!("{module_name}.{short_name}.{attr_name}");
        return tbl.lookup(&short_key);
    }
    None
}

/// Lookup for a PyRust `BuiltinFunction` registry key (`"math.sin"`,
/// `"itertools.chain.from_iterable"`, `"pathlib.Path.parent.__get__"`).
/// Bare builtin names without a dot are skipped without inflating any chunk.
#[cold]
pub(crate) fn for_registry_key(registry_key: &str) -> Option<&'static str> {
    if !registry_key.contains('.') {
        return None;
    }
    let key = registry_key
        .strip_suffix(".__get__")
        .unwrap_or(registry_key);
    let tbl = table();
    if let Some(doc) = tbl.lookup(key) {
        return Some(doc);
    }
    // Property getters registered as `<mod>.<Class>._get_<field>` (e.g.
    // `collections.deque._get_maxlen`, `collections.defaultdict._get_default_factory`).
    if let Some((prefix, attr)) = key.rsplit_once("._get_") {
        let field_key = format!("{prefix}.{attr}");
        if let Some(doc) = tbl.lookup(&field_key) {
            return Some(doc);
        }
    }
    // Module functions given a synthetic `._module.` infix so they bind as
    // methods when attached to classes (e.g. `enum._module.global_str`).
    if let Some(rest) = key.strip_prefix("enum._module.") {
        let flat_key = format!("enum.{rest}");
        if let Some(doc) = tbl.lookup(&flat_key) {
            return Some(doc);
        }
    }
    // Re-homed stdlib classes whose Rust registration module differs from
    // CPython's defining module (`importlib.machinery.*` -> `_frozen_importlib_external.*`,
    // `hashlib.HASH*` -> `_hashlib.HASH*`, `csv.Writer.*` -> `_csv.writer.*`,
    // `asyncio.{Process,SubprocessStreamProtocol,_SubprocessTransport}.*`).
    const PREFIX_REMAPS: &[(&str, &str)] = &[
        ("importlib.machinery.", "_frozen_importlib_external."),
        ("hashlib.HASH", "_hashlib.HASH"),
        ("csv.Writer.", "_csv.writer."),
        ("asyncio.Process.", "asyncio.subprocess.Process."),
        (
            "asyncio.SubprocessStreamProtocol.",
            "asyncio.subprocess.SubprocessStreamProtocol.",
        ),
        (
            "asyncio._SubprocessTransport.",
            "asyncio.base_subprocess.BaseSubprocessTransport.",
        ),
    ];
    for &(from, to) in PREFIX_REMAPS {
        if let Some(rest) = key.strip_prefix(from) {
            let alt = format!("{to}{rest}");
            if let Some(doc) = tbl.lookup(&alt) {
                return Some(doc);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    /// SHA-256 over the sorted `(key, doc)` stream of the generated `PRDOC2`
    /// blob (`u32le len | key | u32le len | doc` per entry), computed with
    /// `tools/generate_stdlib_docstrings.py --digest` (issues #4010, #4056).
    const EXPECTED_DIGEST: &str =
        "f4233edbfbe3e910c67554ab843aa04ad04f7765febe6316a80ddd1b6b1422e3";
    const EXPECTED_ENTRY_COUNT: usize = 43_329;

    /// A fresh, independent table (own `OnceLock`s and decode counter) so the
    /// laziness and concurrency tests are not affected by other tests having
    /// already touched the process-wide [`TABLE`].
    fn fresh_table() -> &'static StdlibDocTable {
        Box::leak(Box::new(StdlibDocTable::load(COMPRESSED_BLOB)))
    }

    fn decoded(tbl: &StdlibDocTable) -> usize {
        tbl.decoded.load(Ordering::Relaxed)
    }

    /// Every `(key, doc)` pair in table order, decoding every chunk.
    fn all_rows(tbl: &'static StdlibDocTable) -> Vec<(&'static str, &'static str)> {
        let mut rows = Vec::new();
        for idx in 0..tbl.index.len() {
            let chunk = tbl.chunk(idx);
            for entry in chunk.entries.iter() {
                rows.push((chunk.key_str(*entry), chunk.doc_str(entry.doc_idx)));
            }
        }
        rows
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn blob_decodes_sorted_and_resolves_representative_entries() {
        let tbl = fresh_table();
        let rows = all_rows(tbl);
        assert!(rows.len() > 10_000, "entries={}", rows.len());
        assert!(
            rows.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "entries must be strictly sorted by UTF-8 key bytes"
        );

        assert!(module_doc("math").is_some_and(|d| d.contains("mathematical functions")));
        assert!(module_doc("sys").is_some_and(|d| d.contains("objects used or maintained")));
        assert!(
            module_doc("json").is_some_and(|d| d.contains("JSON (JavaScript Object Notation)"))
        );
        assert_eq!(
            for_registry_key("math.sin"),
            Some("Return the sine of x (measured in radians).")
        );
        assert!(
            for_registry_key("pathlib.PurePath.parent.__get__")
                .is_some_and(|d| d.contains("logical parent"))
        );
        assert!(
            lookup_class("datetime", "datetime", "datetime")
                .is_some_and(|d| d.starts_with("datetime(year, month, day"))
        );
        assert!(
            lookup_class_attr("collections", "Counter", "Counter", "most_common")
                .is_some_and(|d| d.contains("most common elements"))
        );
        assert_eq!(module_doc("builtins"), None);
        assert_eq!(module_doc("definitely_not_a_stdlib_module"), None);
        assert_eq!(for_registry_key("len"), None);
        // Issue #4056 coverage: encodings.*, internal shims, Wave L, typing special forms,
        // and remapped registry keys.
        assert!(module_doc("encodings.utf_8").is_some_and(|d| d.contains("utf-8")));
        assert!(module_doc("_abc").is_some_and(|d| d.contains("ABCMeta")));
        assert!(module_doc("aifc").is_some_and(|d| d.contains("AIFF")));
        assert!(
            lookup_class("typing", "Optional", "Optional")
                .is_some_and(|d| d.contains("Union[X, None]"))
        );
        assert!(
            for_registry_key("collections.deque._get_maxlen")
                .is_some_and(|d| d.contains("maximum size"))
        );
        assert!(
            for_registry_key("enum._module.global_str").is_some_and(|d| d.contains("enum_name"))
        );
        assert!(
            for_registry_key("importlib.machinery.FileLoader.get_data")
                .is_some_and(|d| d.contains("raw bytes"))
        );
    }

    /// Exhaustive integrity proof for the chunked `PRDOC2` blob: entry count,
    /// strict global sort, chunk-boundary consistency, SHA-256 over the full
    /// sorted `(key, doc)` stream, and per-key lookup round-trip through the
    /// public search path.
    #[test]
    fn chunked_blob_integrity_and_round_trip() {
        let tbl = fresh_table();
        assert_eq!(tbl.entry_count, EXPECTED_ENTRY_COUNT);
        assert!(tbl.index.len() > 1, "expected a multi-chunk blob");

        // Chunk-local invariants: index first_key == chunk's first key, and the
        // whole sequence is strictly sorted across chunk boundaries.
        let mut prev_last: Option<&str> = None;
        let mut stream: Vec<u8> = Vec::new();
        let mut total = 0usize;
        for idx in 0..tbl.index.len() {
            let chunk = tbl.chunk(idx);
            assert!(!chunk.entries.is_empty());
            let first = chunk.key_str(chunk.entries[0]);
            let last = chunk.key_str(*chunk.entries.last().unwrap());
            assert_eq!(first, tbl.index[idx].first_key, "chunk {idx} first key");
            assert!(
                chunk
                    .entries
                    .windows(2)
                    .all(|p| chunk.key_str(p[0]) < chunk.key_str(p[1])),
                "chunk {idx} keys must be strictly sorted"
            );
            if let Some(prev) = prev_last {
                assert!(
                    prev < first,
                    "chunk {idx} must sort after chunk {}",
                    idx - 1
                );
            }
            prev_last = Some(last);
            for entry in chunk.entries.iter() {
                let key = chunk.key_str(*entry);
                let doc = chunk.doc_str(entry.doc_idx);
                stream.extend_from_slice(&(key.len() as u32).to_le_bytes());
                stream.extend_from_slice(key.as_bytes());
                stream.extend_from_slice(&(doc.len() as u32).to_le_bytes());
                stream.extend_from_slice(doc.as_bytes());
                total += 1;
            }
        }
        assert_eq!(total, EXPECTED_ENTRY_COUNT);
        let digest = crate::builtin_modules::hashlib::sha256_digest_chunks(&[&stream]);
        assert_eq!(hex(&digest), EXPECTED_DIGEST, "(key, doc) stream digest");

        // Every key resolves through the index + chunk binary searches to the
        // exact doc it was stored with (same `&'static str` bytes and pointer).
        for (key, doc) in all_rows(tbl) {
            let got = tbl.lookup(key).unwrap_or_else(|| panic!("missing {key:?}"));
            assert_eq!(got, doc, "doc mismatch for {key:?}");
            assert!(std::ptr::eq(got, doc), "pointer mismatch for {key:?}");
        }
    }

    #[test]
    fn chunk_boundary_lookups() {
        let tbl = fresh_table();
        let chunk_count = tbl.index.len();

        // Key strictly below chunk 0's first key: no chunk may be decoded.
        let first0 = tbl.index[0].first_key;
        for below in ["", "\0", "\0\0zz"] {
            assert!(below < first0);
            assert_eq!(tbl.lookup(below), None);
        }
        assert_eq!(decoded(tbl), 0, "keys < first_key[0] must decode no chunk");
        assert_eq!(tbl.chunk_index(""), None);

        for idx in 0..chunk_count {
            let first = tbl.index[idx].first_key;
            assert_eq!(tbl.chunk_index(first), Some(idx));
            let chunk = tbl.chunk(idx);
            let last = chunk.key_str(*chunk.entries.last().unwrap());
            assert_eq!(tbl.chunk_index(last), Some(idx));
            assert_eq!(
                tbl.lookup(first),
                Some(chunk.doc_str(chunk.entries[0].doc_idx))
            );
            assert_eq!(
                tbl.lookup(last),
                Some(chunk.doc_str(chunk.entries.last().unwrap().doc_idx))
            );
            // Non-existent key right after the chunk's last key: falls in this
            // chunk (or the key space gap before the next chunk) and misses.
            let gap = format!("{last}\0");
            assert_eq!(tbl.lookup(&gap), None, "gap key after chunk {idx}");
            if idx + 1 < chunk_count {
                assert!(gap.as_str() < tbl.index[idx + 1].first_key);
                assert_eq!(tbl.chunk_index(&gap), Some(idx));
            }
        }

        // Key beyond the very last key.
        let last_chunk = tbl.chunk(chunk_count - 1);
        let very_last = last_chunk.key_str(*last_chunk.entries.last().unwrap());
        assert_eq!(tbl.lookup(&format!("{very_last}\0")), None);
        assert_eq!(tbl.lookup("\u{10ffff}\u{10ffff}"), None);
        assert_eq!(
            decoded(tbl),
            chunk_count,
            "each chunk inflates exactly once"
        );
    }

    /// Laziness lock: representative single-module lookups touch a handful of
    /// chunks, never the whole table.
    #[test]
    fn lookups_decode_only_the_matching_chunk() {
        let tbl = fresh_table();
        assert_eq!(decoded(tbl), 0, "loading the index must not inflate chunks");

        assert!(tbl.lookup("urllib.parse").is_some());
        assert_eq!(decoded(tbl), 1);
        assert!(tbl.lookup("urllib.parse").is_some());
        assert_eq!(decoded(tbl), 1, "repeat lookups reuse the decoded chunk");

        // `import urllib.parse` touches the module doc plus a few of its
        // classes/functions: all adjacent keys, so at most two chunks.
        for key in [
            "urllib.parse.quote",
            "urllib.parse.urlparse",
            "urllib.parse.DefragResult.__add__",
            "urllib.parse.urljoin",
        ] {
            assert!(tbl.lookup(key).is_some(), "{key}");
        }
        assert!(
            decoded(tbl) <= 2,
            "urllib.parse decoded {} chunks",
            decoded(tbl)
        );

        // Other representative single-module lookups.
        for key in ["math", "socket", "json", "tokenize", "linecache", "inspect"] {
            let fresh = fresh_table();
            assert!(fresh.lookup(key).is_some(), "{key}");
            assert_eq!(decoded(fresh), 1, "{key}");
        }
        assert!(
            decoded(tbl) * 10 < tbl.index.len(),
            "table must stay lazy: {} of {} chunks decoded",
            decoded(tbl),
            tbl.index.len()
        );
    }

    #[test]
    fn concurrent_first_touch_is_race_free_and_decodes_each_chunk_once() {
        let reference = fresh_table();
        let keys: Vec<&'static str> = {
            let rows = all_rows(reference);
            // Spread across the whole table so threads hit many distinct chunks.
            rows.iter().step_by(97).map(|(k, _)| *k).collect()
        };
        assert!(keys.len() > 100);
        let expected: Vec<(&'static str, &'static str)> = keys
            .iter()
            .map(|k| (*k, reference.lookup(k).unwrap()))
            .collect();

        let tbl = fresh_table();
        let threads = 8;
        let barrier = Arc::new(Barrier::new(threads));
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                let barrier = Arc::clone(&barrier);
                let expected = expected.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    // Overlapping (everyone walks the same keys from a
                    // different rotation) and distinct (rotation differs)
                    // first-touch orders.
                    let n = expected.len();
                    let mut out = Vec::with_capacity(n);
                    for i in 0..n {
                        let (key, doc) = expected[(i + t * 13) % n];
                        let got = tbl.lookup(key).expect("key must resolve");
                        assert_eq!(got, doc);
                        out.push((key, got.as_ptr() as usize));
                    }
                    out.sort_unstable();
                    out
                })
            })
            .collect();
        let results: Vec<_> = handles
            .into_iter()
            .map(|h| h.join().expect("lookup thread must not panic"))
            .collect();
        for r in &results[1..] {
            assert_eq!(
                r, &results[0],
                "all threads must see identical &'static str"
            );
        }
        let touched: std::collections::BTreeSet<usize> = keys
            .iter()
            .map(|k| tbl.chunk_index(k).expect("chunk"))
            .collect();
        assert_eq!(
            decoded(tbl),
            touched.len(),
            "each touched chunk must be inflated exactly once across threads"
        );
    }
}
