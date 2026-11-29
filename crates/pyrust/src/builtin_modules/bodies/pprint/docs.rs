//! Docstrings of `pprint`, verbatim from CPython 3.12.3 `Lib/pprint.py`.

pub(super) const MODULE_DOC: &str = "Support to pretty-print lists, tuples, & dictionaries recursively.\n\nVery simple, but useful, especially in debugging data structures.\n\nClasses\n-------\n\nPrettyPrinter()\n    Handle pretty-printing operations onto a stream using a configured\n    set of formatting parameters.\n\nFunctions\n---------\n\npformat()\n    Format a Python object into a pretty-printed representation.\n\npprint()\n    Pretty-print a Python object to a stream [default is sys.stdout].\n\nsaferepr()\n    Generate a 'standard' repr()-like value, but protect against recursive\n    data structures.\n\n";

pub(super) const SAFE_KEY_DOC: &str = "Helper function for key functions when sorting unorderable objects.\n\n    The wrapped-object will fallback to a Py2.x style comparison for\n    unorderable types (sorting first comparing the type name and then by\n    the obj ids).  Does not work recursively, so dict.items() must have\n    _safe_key applied to both the key and the value.\n\n    ";

const INIT_DOC: &str = "Handle pretty printing operations onto a stream using a set of\n        configured parameters.\n\n        indent\n            Number of spaces to indent for each level of nesting.\n\n        width\n            Attempted maximum number of columns in the output.\n\n        depth\n            The maximum depth to print out nested structures.\n\n        stream\n            The desired output stream.  If omitted (or false), the standard\n            output stream available at construction will be used.\n\n        compact\n            If true, several items will be combined in one line.\n\n        sort_dicts\n            If true, dict keys are sorted.\n\n        underscore_numbers\n            If true, digit groups are separated with underscores.\n\n        ";

const FORMAT_DOC: &str = "Format object for a specific context, returning a string\n        and flags indicating whether the representation is 'readable'\n        and whether the object represents a recursive construct.\n        ";

/// The docstring of a native `pprint` callable, by registry name: `Some(None)`
/// for the `def`s CPython leaves undocumented.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("pprint.")?;
    let doc = match name {
        "pprint" => "Pretty-print a Python object to a stream [default is sys.stdout].",
        "pformat" => "Format a Python object into a pretty-printed representation.",
        "pp" => "Pretty-print a Python object",
        "saferepr" => "Version of repr() which can handle recursive data structures.",
        "isreadable" => "Determine if saferepr(object) is readable by eval().",
        "isrecursive" => "Determine if object requires a recursive representation.",
        "_safe_tuple" => "Helper function for comparing 2-tuples",
        "PrettyPrinter.__init__" => INIT_DOC,
        "PrettyPrinter.format" => FORMAT_DOC,
        "_recursion" | "_wrap_bytes_repr" | "_safe_key.__init__" | "_safe_key.__lt__" => {
            return Some(None);
        }
        _ if name.starts_with("PrettyPrinter.") => return Some(None),
        _ => return None,
    };
    Some(Some(doc))
}
