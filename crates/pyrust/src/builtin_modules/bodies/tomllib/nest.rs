//! `Flags` and `NestedDict` of CPython 3.12.3's `Lib/tomllib/_parser.py`,
//! kept as index arenas so that arbitrarily deep documents (a `[a.a.a...]`
//! header nests one table per key part without any Python-level recursion)
//! neither recurse nor drop recursively in Rust.
//!
//! Every method is a Python `def` in CPython, so each one counts one native
//! frame against the recursion limit (`support::frame`).

use std::collections::HashMap;

use indexmap::IndexMap;

use super::support::frame;
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{PyDict, PyKey, Value};

/// `Flags.FROZEN`: an immutable namespace (inline array or inline table).
pub(super) const FROZEN: u8 = 1;
/// `Flags.EXPLICIT_NEST`: a nest that was explicitly created and can no
/// longer be opened with the `[table]` syntax.
pub(super) const EXPLICIT_NEST: u8 = 2;

// ---------------------------------------------------------------------------
// Flags
// ---------------------------------------------------------------------------

/// One `{"flags": set(), "recursive_flags": set(), "nested": {}}` entry.
#[derive(Default)]
struct FlagNode {
    flags: u8,
    recursive_flags: u8,
    /// Flags `add_pending` queued for this key, applied by
    /// `finalize_pending`.
    pending: u8,
    nested: HashMap<String, usize>,
}

/// `Flags`: node 0 is the root (`self._flags`).
///
/// `add_pending` creates the key's node right away and queues its id
/// instead of the key.  That is unobservable: an entry without flags never
/// changes what `is_` answers, and `unset_all` (the only removal) runs only
/// right after `finalize_pending`, when nothing is queued.
pub(super) struct Flags {
    nodes: Vec<FlagNode>,
    pending: Vec<usize>,
}

impl Flags {
    pub(super) fn new() -> Self {
        Self {
            nodes: vec![FlagNode::default()],
            pending: Vec::new(),
        }
    }

    /// The node of `key`, creating the missing entries along the way.
    fn node_or_create(&mut self, key: &[&str]) -> usize {
        let mut cont = 0;
        for k in key {
            cont = match self.nodes[cont].nested.get(*k) {
                Some(&child) => child,
                None => {
                    let child = self.nodes.len();
                    self.nodes.push(FlagNode::default());
                    self.nodes[cont].nested.insert((*k).to_string(), child);
                    child
                }
            };
        }
        cont
    }

    pub(super) fn add_pending(
        &mut self,
        interp: &Interpreter,
        key: &[&str],
        flag: u8,
    ) -> Result<()> {
        let _frame = frame(interp)?;
        let id = self.node_or_create(key);
        let node = &mut self.nodes[id];
        if node.pending == 0 {
            self.pending.push(id);
        }
        node.pending |= flag;
        Ok(())
    }

    pub(super) fn finalize_pending(&mut self, interp: &Interpreter) -> Result<()> {
        let _frame = frame(interp)?;
        if !self.pending.is_empty() {
            // `self.set(key, flag, recursive=False)` for each queued key.
            let _set = frame(interp)?;
        }
        for id in std::mem::take(&mut self.pending) {
            let node = &mut self.nodes[id];
            node.flags |= node.pending;
            node.pending = 0;
        }
        Ok(())
    }

    pub(super) fn unset_all(&mut self, interp: &Interpreter, key: &[&str]) -> Result<()> {
        let _frame = frame(interp)?;
        let Some((stem, parent)) = key.split_last() else {
            return Ok(());
        };
        let mut cont = 0;
        for k in parent {
            match self.nodes[cont].nested.get(*k) {
                Some(&child) => cont = child,
                None => return Ok(()),
            }
        }
        self.nodes[cont].nested.remove(*stem);
        Ok(())
    }

    pub(super) fn set(
        &mut self,
        interp: &Interpreter,
        key: &[&str],
        flag: u8,
        recursive: bool,
    ) -> Result<()> {
        let _frame = frame(interp)?;
        let id = self.node_or_create(key);
        let node = &mut self.nodes[id];
        if recursive {
            node.recursive_flags |= flag;
        } else {
            node.flags |= flag;
        }
        Ok(())
    }

    pub(super) fn is_(&self, interp: &Interpreter, key: &[&str], flag: u8) -> Result<bool> {
        let _frame = frame(interp)?;
        let Some((stem, parent)) = key.split_last() else {
            return Ok(false); // document root has no flags
        };
        let mut cont = 0;
        for k in parent {
            let Some(&inner) = self.nodes[cont].nested.get(*k) else {
                return Ok(false);
            };
            if self.nodes[inner].recursive_flags & flag != 0 {
                return Ok(true);
            }
            cont = inner;
        }
        Ok(match self.nodes[cont].nested.get(*stem) {
            Some(&node) => (self.nodes[node].flags | self.nodes[node].recursive_flags) & flag != 0,
            None => false,
        })
    }
}

// ---------------------------------------------------------------------------
// NestedDict
// ---------------------------------------------------------------------------

/// A parsed TOML value: a Python object, or a `dict` / `list` still being
/// filled in, by arena index.
#[derive(Clone)]
pub(super) enum Item {
    Scalar(Value),
    Table(usize),
    Array(usize),
}

impl Item {
    /// `isinstance(value, (dict, list))` (`parse_float` may not return
    /// either, so scalars never are).
    pub(super) fn is_container(&self) -> bool {
        !matches!(self, Item::Scalar(_))
    }
}

/// Why `get_or_create_nest` / `append_nest_to_list` failed.
pub(super) enum NestError {
    /// `KeyError(msg)`, which the callers turn into
    /// `"Cannot overwrite a value"`.
    Key(&'static str),
    /// `cont[-1]` on an empty list: an uncaught `IndexError`.
    EmptyList,
}

impl NestError {
    pub(super) const NO_NEST: Self = NestError::Key("There is no nest behind this key");
    pub(super) const NOT_A_LIST: Self =
        NestError::Key("An object other than list found behind this key");
}

/// The `dict`s and `list`s of a document, by index.  Table 0 is the
/// document itself (`NestedDict.dict`); every inline table roots its own
/// `NestedDict` at a fresh table.
pub(super) struct Arena {
    tables: Vec<IndexMap<String, Item>>,
    arrays: Vec<Vec<Item>>,
}

/// The document table.
pub(super) const ROOT: usize = 0;

impl Arena {
    pub(super) fn new() -> Self {
        Self {
            tables: vec![IndexMap::new()],
            arrays: Vec::new(),
        }
    }

    pub(super) fn new_table(&mut self) -> usize {
        self.tables.push(IndexMap::new());
        self.tables.len() - 1
    }

    pub(super) fn new_array(&mut self, items: Vec<Item>) -> usize {
        self.arrays.push(items);
        self.arrays.len() - 1
    }

    pub(super) fn contains(&self, table: usize, key: &str) -> bool {
        self.tables[table].contains_key(key)
    }

    pub(super) fn insert(&mut self, table: usize, key: String, item: Item) {
        self.tables[table].insert(key, item);
    }

    /// `NestedDict.get_or_create_nest(key, access_lists=...)` on the
    /// `NestedDict` rooted at table `root`.
    pub(super) fn get_or_create_nest(
        &mut self,
        interp: &Interpreter,
        root: usize,
        key: &[&str],
        access_lists: bool,
    ) -> Result<std::result::Result<usize, NestError>> {
        let _frame = frame(interp)?;
        Ok(self.nest(root, key, access_lists))
    }

    fn nest(
        &mut self,
        root: usize,
        key: &[&str],
        access_lists: bool,
    ) -> std::result::Result<usize, NestError> {
        let mut cont = root;
        for k in key {
            let mut item = match self.tables[cont].get(*k) {
                Some(item) => item.clone(),
                None => {
                    let table = self.new_table();
                    self.tables[cont].insert((*k).to_string(), Item::Table(table));
                    Item::Table(table)
                }
            };
            if access_lists && let Item::Array(array) = item {
                item = self.arrays[array]
                    .last()
                    .cloned()
                    .ok_or(NestError::EmptyList)?;
            }
            match item {
                Item::Table(table) => cont = table,
                _ => return Err(NestError::NO_NEST),
            }
        }
        Ok(cont)
    }

    /// `NestedDict.append_nest_to_list(key)` on the document.
    pub(super) fn append_nest_to_list(
        &mut self,
        interp: &Interpreter,
        key: &[&str],
    ) -> Result<std::result::Result<(), NestError>> {
        let _frame = frame(interp)?;
        let Some((last_key, parent)) = key.split_last() else {
            return Ok(Ok(()));
        };
        let cont = match self.get_or_create_nest(interp, ROOT, parent, true)? {
            Ok(cont) => cont,
            Err(err) => return Ok(Err(err)),
        };
        match self.tables[cont].get(*last_key) {
            Some(Item::Array(array)) => {
                let array = *array;
                let table = self.new_table();
                self.arrays[array].push(Item::Table(table));
            }
            Some(_) => return Ok(Err(NestError::NOT_A_LIST)),
            None => {
                let table = self.new_table();
                let array = self.new_array(vec![Item::Table(table)]);
                self.tables[cont].insert((*last_key).to_string(), Item::Array(array));
            }
        }
        Ok(Ok(()))
    }

    /// The Python value of `item`, built bottom-up without recursion.
    pub(super) fn build(mut self, item: Item) -> Value {
        enum Task {
            Visit(Item),
            Table(usize),
            Array(usize),
        }
        let mut tasks = vec![Task::Visit(item)];
        let mut values: Vec<Value> = Vec::new();
        while let Some(task) = tasks.pop() {
            match task {
                Task::Visit(Item::Scalar(value)) => values.push(value),
                Task::Visit(Item::Table(table)) => {
                    tasks.push(Task::Table(table));
                    let children = self.tables[table].values().rev().cloned();
                    tasks.extend(children.map(Task::Visit));
                }
                Task::Visit(Item::Array(array)) => {
                    tasks.push(Task::Array(array));
                    let children = self.arrays[array].iter().rev().cloned();
                    tasks.extend(children.map(Task::Visit));
                }
                Task::Table(table) => {
                    let entries = std::mem::take(&mut self.tables[table]);
                    let children = values.split_off(values.len() - entries.len());
                    let mut dict = PyDict::default();
                    for (key, value) in entries.into_keys().zip(children) {
                        dict.insert(PyKey::Str(Value::string(key)), value);
                    }
                    values.push(Value::dict(dict));
                }
                Task::Array(array) => {
                    let len = std::mem::take(&mut self.arrays[array]).len();
                    let children = values.split_off(values.len() - len);
                    values.push(Value::list(children));
                }
            }
        }
        values.pop().unwrap_or_else(Value::none)
    }
}

/// `IndexError` for `NestError::EmptyList`.
pub(super) fn empty_list_error() -> PyError {
    PyError::named("IndexError", "list index out of range")
}
