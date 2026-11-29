//! `self.<method>` resolution for the native `difflib` classes.
//!
//! `Lib/difflib.py` reaches every step through `self`
//! (`self.find_longest_match`, `self.get_matching_blocks`, `self._dump`,
//! `self._fancy_replace`, `self._format_line`, ...), so a subclass overriding
//! any of them changes everything built on top.  [`resolve`] performs that
//! attribute lookup and reports when it still finds this module's own native
//! method, which the callers then run directly instead of making a
//! Python-level call.

use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

/// A native method that a lookup on `self` can find.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum NativeId {
    SetSeqs,
    SetSeq1,
    SetSeq2,
    ChainB,
    FindLongestMatch,
    GetMatchingBlocks,
    GetOpcodes,
    Dump,
    PlainReplace,
    FancyReplace,
    FancyHelper,
    Qformat,
    MakeTable,
    TabNewlineReplace,
    SplitLine,
    LineWrapper,
    CollectLines,
    FormatLine,
    MakePrefix,
    ConvertFlags,
}

impl NativeId {
    /// `(attribute name, registry name)` of this method.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::SetSeqs => ("set_seqs", "difflib.SequenceMatcher.set_seqs"),
            Self::SetSeq1 => ("set_seq1", "difflib.SequenceMatcher.set_seq1"),
            Self::SetSeq2 => ("set_seq2", "difflib.SequenceMatcher.set_seq2"),
            Self::ChainB => (
                "_SequenceMatcher__chain_b",
                "difflib.SequenceMatcher._SequenceMatcher__chain_b",
            ),
            Self::FindLongestMatch => (
                "find_longest_match",
                "difflib.SequenceMatcher.find_longest_match",
            ),
            Self::GetMatchingBlocks => (
                "get_matching_blocks",
                "difflib.SequenceMatcher.get_matching_blocks",
            ),
            Self::GetOpcodes => ("get_opcodes", "difflib.SequenceMatcher.get_opcodes"),
            Self::Dump => ("_dump", "difflib.Differ._dump"),
            Self::PlainReplace => ("_plain_replace", "difflib.Differ._plain_replace"),
            Self::FancyReplace => ("_fancy_replace", "difflib.Differ._fancy_replace"),
            Self::FancyHelper => ("_fancy_helper", "difflib.Differ._fancy_helper"),
            Self::Qformat => ("_qformat", "difflib.Differ._qformat"),
            Self::MakeTable => ("make_table", "difflib.HtmlDiff.make_table"),
            Self::TabNewlineReplace => (
                "_tab_newline_replace",
                "difflib.HtmlDiff._tab_newline_replace",
            ),
            Self::SplitLine => ("_split_line", "difflib.HtmlDiff._split_line"),
            Self::LineWrapper => ("_line_wrapper", "difflib.HtmlDiff._line_wrapper"),
            Self::CollectLines => ("_collect_lines", "difflib.HtmlDiff._collect_lines"),
            Self::FormatLine => ("_format_line", "difflib.HtmlDiff._format_line"),
            Self::MakePrefix => ("_make_prefix", "difflib.HtmlDiff._make_prefix"),
            Self::ConvertFlags => ("_convert_flags", "difflib.HtmlDiff._convert_flags"),
        }
    }

    pub(super) fn name(self) -> &'static str {
        self.names().0
    }
}

/// The class attribute `raw` is this module's native `id` method.
///
/// Native methods are keyed by their registry name, so the check holds for
/// every generation of the module.
fn is_native(raw: &Value, id: NativeId) -> bool {
    matches!(raw.kind(), ValueKind::BuiltinFunction(name) if name == id.names().1)
}

/// `self.<name of id>`: `None` when the instance dictionary does not shadow
/// the name and the class attribute the MRO finds is the native `id` method
/// (the caller runs it natively), otherwise the bound attribute to call.
pub(super) fn resolve(
    interp: &mut Interpreter,
    this: &Value,
    id: NativeId,
) -> Result<Option<Value>> {
    let name = id.name();
    if let Some(instance) = this.as_py_instance_rc() {
        let class = {
            let instance = instance.borrow();
            (!instance.attrs.contains_key(name)).then(|| Rc::clone(&instance.class))
        };
        if let Some(raw) =
            class.and_then(|class| crate::interpreter::lookup_class_attr(&class, name))
            && is_native(&raw, id)
        {
            return Ok(None);
        }
    }
    Ok(Some(interp.get_attr(this, name)?))
}

/// `value` is the module's own `IS_CHARACTER_JUNK` function.
pub(super) fn is_stock_character_junk(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::BuiltinFunction(name) if name == "difflib.IS_CHARACTER_JUNK")
}

/// `value` is the module's own `IS_LINE_JUNK` function.
pub(super) fn is_stock_line_junk(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::BuiltinFunction(name) if name == "difflib.IS_LINE_JUNK")
}

/// `value` is the module's own `_mdiff` function.
pub(super) fn is_stock_mdiff(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::BuiltinFunction(name) if name == "difflib._mdiff")
}

/// `value` is the module's own `ndiff` function.
pub(super) fn is_stock_ndiff(value: &Value) -> bool {
    matches!(value.kind(), ValueKind::BuiltinFunction(name) if name == "difflib.ndiff")
}
