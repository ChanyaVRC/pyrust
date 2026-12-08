//! Generated CPython 3.12.3 `__doc__` docstrings for stdlib modules, classes,
//! functions, methods, and properties (issue #3989).
//!
//! All docstrings live in a single deterministic raw-DEFLATE binary blob
//! (`stdlib_doc/docstrings.bin`) produced by `tools/generate_stdlib_docstrings.py`
//! and embedded via `include_bytes!`.  The blob is decoded lazily on the first
//! stdlib `__doc__` lookup into a [`OnceLock`]-backed compact arena + sorted
//! index slice:
//! - zero startup time or memory overhead when stdlib docstrings are not read,
//! - zero LLVM IR / fat-LTO bloat from giant string-literal match trees,
//! - O(log N) binary-search lookups returning `&'static str` with zero
//!   per-lookup allocations.

use std::sync::OnceLock;

const MAGIC: &[u8; 8] = b"PRDOC1\0\0";

static COMPRESSED_BLOB: &[u8] = include_bytes!("stdlib_doc/docstrings.bin");
static TABLE: OnceLock<StdlibDocTable> = OnceLock::new();

#[derive(Copy, Clone)]
struct Entry {
    key_off: u32,
    key_len: u16,
    doc_idx: u16,
}

struct StdlibDocTable {
    /// Concatenated unique docstrings followed by concatenated sorted keys.
    text: Box<str>,
    /// Byte `(offset, length)` into `text` for each unique docstring.
    docs: Box<[(u32, u32)]>,
    /// Sorted by key UTF-8 bytes for binary search.
    entries: Box<[Entry]>,
}

impl StdlibDocTable {
    #[cold]
    #[inline(never)]
    fn decode() -> Self {
        let raw = crate::builtin_modules::zlib::raw_inflate(COMPRESSED_BLOB)
            .expect("embedded stdlib docstrings blob must inflate cleanly");
        assert!(
            raw.len() >= 24 && &raw[..8] == MAGIC,
            "embedded stdlib docstrings blob has invalid header"
        );

        let read_u32 = |off: usize| -> u32 {
            u32::from_le_bytes(raw[off..off + 4].try_into().expect("u32 slice"))
        };
        let read_u16 = |off: usize| -> u16 {
            u16::from_le_bytes(raw[off..off + 2].try_into().expect("u16 slice"))
        };

        let num_docs = read_u32(8) as usize;
        let docs_blob_len = read_u32(12) as usize;
        let num_entries = read_u32(16) as usize;
        let keys_blob_len = read_u32(20) as usize;

        let mut cursor = 24;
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
            debug_assert!((doc_idx as usize) < num_docs);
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
        let text = String::from_utf8(raw[cursor..cursor + text_len].to_vec())
            .expect("embedded stdlib docstrings text must be valid UTF-8")
            .into_boxed_str();

        Self {
            text,
            docs: docs.into_boxed_slice(),
            entries: entries.into_boxed_slice(),
        }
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

#[cold]
fn table() -> &'static StdlibDocTable {
    TABLE.get_or_init(StdlibDocTable::decode)
}

/// Module-level `__doc__` for a native stdlib module (`"math"`, `"sys"`,
/// `"urllib.parse"`, ...).  Returns `None` for non-native modules without
/// inflating the table.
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
/// Bare builtin names without a dot are skipped without inflating the table.
#[cold]
pub(crate) fn for_registry_key(registry_key: &str) -> Option<&'static str> {
    if !registry_key.contains('.') {
        return None;
    }
    let key = registry_key
        .strip_suffix(".__get__")
        .unwrap_or(registry_key);
    table().lookup(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_decodes_sorted_and_resolves_representative_entries() {
        let tbl = table();
        assert!(tbl.entries.len() > 10_000, "entries={}", tbl.entries.len());
        assert!(
            tbl.entries
                .windows(2)
                .all(|pair| tbl.key_str(pair[0]) < tbl.key_str(pair[1])),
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
    }
}
