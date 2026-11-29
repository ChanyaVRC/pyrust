//! `self.<method>` resolution for the native `HTMLParser` and
//! `_markupbase.ParserBase` methods.
//!
//! The CPython sources reach every step through `self` (`self.parse_starttag`,
//! `self.updatepos`, `self.handle_data`, `self._scan_name`, ...), so a
//! subclass overriding any of them changes everything built on top.
//! [`resolve`] performs that attribute lookup and reports when it still finds
//! one of this port's own native methods, which the callers then run
//! directly instead of making a Python-level call (the default `handle_*`
//! hooks are no-ops, so those calls disappear entirely).

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::{PyClass, PyModule, Value};

/// A native method of `ParserBase` (`Pb*` and the `_markupbase`-only names)
/// or of `HTMLParser`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Id {
    PbInit,
    PbReset,
    Getpos,
    Updatepos,
    ParseDeclaration,
    ParseMarkedSection,
    ParseComment,
    ParseDoctypeSubset,
    ParseDoctypeElement,
    ParseDoctypeAttlist,
    ParseDoctypeNotation,
    ParseDoctypeEntity,
    ScanName,
    PbUnknownDecl,
    Init,
    Reset,
    Feed,
    Close,
    GetStarttagText,
    SetCdataMode,
    ClearCdataMode,
    Goahead,
    ParseHtmlDeclaration,
    ParseBogusComment,
    ParsePi,
    ParseStarttag,
    CheckForWholeStartTag,
    ParseEndtag,
    HandleStartendtag,
    HandleStarttag,
    HandleEndtag,
    HandleCharref,
    HandleEntityref,
    HandleData,
    HandleComment,
    HandleDecl,
    HandlePi,
    UnknownDecl,
}

/// Number of [`Id`]s.
pub(crate) const COUNT: usize = 38;

/// Every native method with its attribute name, indexed by [`Id`]; the
/// `ParserBase` rows come first, each class in its `__dict__` order.
pub(crate) const METHODS: [(&str, Id); COUNT] = [
    ("__init__", Id::PbInit),
    ("reset", Id::PbReset),
    ("getpos", Id::Getpos),
    ("updatepos", Id::Updatepos),
    ("parse_declaration", Id::ParseDeclaration),
    ("parse_marked_section", Id::ParseMarkedSection),
    ("parse_comment", Id::ParseComment),
    ("_parse_doctype_subset", Id::ParseDoctypeSubset),
    ("_parse_doctype_element", Id::ParseDoctypeElement),
    ("_parse_doctype_attlist", Id::ParseDoctypeAttlist),
    ("_parse_doctype_notation", Id::ParseDoctypeNotation),
    ("_parse_doctype_entity", Id::ParseDoctypeEntity),
    ("_scan_name", Id::ScanName),
    ("unknown_decl", Id::PbUnknownDecl),
    ("__init__", Id::Init),
    ("reset", Id::Reset),
    ("feed", Id::Feed),
    ("close", Id::Close),
    ("get_starttag_text", Id::GetStarttagText),
    ("set_cdata_mode", Id::SetCdataMode),
    ("clear_cdata_mode", Id::ClearCdataMode),
    ("goahead", Id::Goahead),
    ("parse_html_declaration", Id::ParseHtmlDeclaration),
    ("parse_bogus_comment", Id::ParseBogusComment),
    ("parse_pi", Id::ParsePi),
    ("parse_starttag", Id::ParseStarttag),
    ("check_for_whole_start_tag", Id::CheckForWholeStartTag),
    ("parse_endtag", Id::ParseEndtag),
    ("handle_startendtag", Id::HandleStartendtag),
    ("handle_starttag", Id::HandleStarttag),
    ("handle_endtag", Id::HandleEndtag),
    ("handle_charref", Id::HandleCharref),
    ("handle_entityref", Id::HandleEntityref),
    ("handle_data", Id::HandleData),
    ("handle_comment", Id::HandleComment),
    ("handle_decl", Id::HandleDecl),
    ("handle_pi", Id::HandlePi),
    ("unknown_decl", Id::UnknownDecl),
];

/// First `HTMLParser` row of [`METHODS`].
const FIRST_HTML_PARSER: usize = Id::Init as usize;

impl Id {
    /// The attribute name of this method.
    pub(crate) fn name(self) -> &'static str {
        METHODS[self as usize].0
    }

    /// The other class's method of the same name (`reset`, `__init__`,
    /// `unknown_decl` exist on both).
    fn twin(self) -> Option<Id> {
        match self {
            Id::PbInit => Some(Id::Init),
            Id::Init => Some(Id::PbInit),
            Id::PbReset => Some(Id::Reset),
            Id::Reset => Some(Id::PbReset),
            Id::PbUnknownDecl => Some(Id::UnknownDecl),
            Id::UnknownDecl => Some(Id::PbUnknownDecl),
            _ => None,
        }
    }
}

/// What one import of `_markupbase` or `html.parser` created.
pub(crate) struct Generation {
    /// `ParserBase` or `HTMLParser`.
    pub(crate) class: Rc<RefCell<PyClass>>,
    /// The module whose globals the methods read.
    pub(crate) module: Rc<RefCell<PyModule>>,
    /// The class's native function objects, indexed by [`Id`] (`None` for
    /// the other class's rows).
    methods: Vec<Value>,
    /// `html.parser.interesting_normal` as created at import (`None` for
    /// `_markupbase`).
    pub(crate) interesting_normal: Value,
    /// The native `html.unescape` the module imported (`None` for
    /// `_markupbase`).
    pub(crate) unescape: Value,
}

// Per-interpreter state (`gil_local!`):
// (a) Why: deciding whether `self.handle_data` (etc.) is still the native
//     method needs the function objects stored in the class dictionaries,
//     and the methods read their module's globals (`interesting_normal`,
//     `unescape`, `re`, `ParserBase`).
// (b) One entry per module generation: a re-import after
//     `del sys.modules["html.parser"]` creates a new class, and instances of
//     the old one keep working.  The entries are the modules, their classes
//     and their own builtin functions, which live as long as the interpreter
//     anyway; they pin no user data.
pyrust_core::gil_local! {
    static MARKUPBASE: RefCell<Vec<Rc<Generation>>> = const { RefCell::new(Vec::new()) };
    static HTML_PARSER: RefCell<Vec<Rc<Generation>>> = const { RefCell::new(Vec::new()) };
}

fn collect_methods(class: &Rc<RefCell<PyClass>>, rows: std::ops::Range<usize>) -> Vec<Value> {
    let class = class.borrow();
    METHODS
        .iter()
        .enumerate()
        .map(|(index, (name, _))| {
            if rows.contains(&index) {
                class.attrs.get(*name).cloned().unwrap_or_else(Value::none)
            } else {
                Value::none()
            }
        })
        .collect()
}

/// Record one `_markupbase` import.
pub(crate) fn register_markupbase(class: Rc<RefCell<PyClass>>, module: Rc<RefCell<PyModule>>) {
    let methods = collect_methods(&class, 0..FIRST_HTML_PARSER);
    let generation = Generation {
        class,
        module,
        methods,
        interesting_normal: Value::none(),
        unescape: Value::none(),
    };
    MARKUPBASE.with(|all| all.borrow_mut().push(Rc::new(generation)));
}

/// Record one `html.parser` import.
pub(crate) fn register_html_parser(
    class: Rc<RefCell<PyClass>>,
    module: Rc<RefCell<PyModule>>,
    interesting_normal: Value,
    unescape: Value,
) {
    let methods = collect_methods(&class, FIRST_HTML_PARSER..COUNT);
    let generation = Generation {
        class,
        module,
        methods,
        interesting_normal,
        unescape,
    };
    HTML_PARSER.with(|all| all.borrow_mut().push(Rc::new(generation)));
}

fn class_of(this: &Value) -> Option<Rc<RefCell<PyClass>>> {
    this.as_py_instance_rc()
        .map(|instance| Rc::clone(&instance.borrow().class))
}

/// Run `f` on the generations of `_markupbase` (`html == false`) or
/// `html.parser`.
fn with_generations<R>(html: bool, f: impl FnOnce(&[Rc<Generation>]) -> R) -> R {
    if html {
        HTML_PARSER.with(|all| f(&all.borrow()))
    } else {
        MARKUPBASE.with(|all| f(&all.borrow()))
    }
}

fn generation_for(html: bool, this: &Value) -> Option<Rc<Generation>> {
    with_generations(html, |all| {
        if all.len() > 1
            && let Some(class) = class_of(this)
        {
            let mro = crate::interpreter::c3_linearize_classes(&class);
            for generation in all.iter().rev() {
                if mro.iter().any(|c| Rc::ptr_eq(c, &generation.class)) {
                    return Some(Rc::clone(generation));
                }
            }
        }
        all.last().cloned()
    })
}

/// The `html.parser` generation whose `HTMLParser` `this` derives from (the
/// latest one for an unrelated object).
pub(crate) fn html_parser_generation(this: &Value) -> Option<Rc<Generation>> {
    generation_for(true, this)
}

/// The `_markupbase` generation whose `ParserBase` `this` derives from.
pub(crate) fn markupbase_generation(this: &Value) -> Option<Rc<Generation>> {
    generation_for(false, this)
}

/// The native method `raw` is, among `id` and its same-named twin.
fn native_match(raw: &Value, id: Id) -> Option<Id> {
    let check = |id: Id| {
        let html = id as usize >= FIRST_HTML_PARSER;
        with_generations(html, |all| {
            all.iter()
                .any(|generation| generation.methods[id as usize].is_identical_to(raw))
        })
        .then_some(id)
    };
    check(id).or_else(|| id.twin().and_then(check))
}

/// The outcome of looking up `self.<name>`.
pub(crate) enum Resolved {
    /// The class attribute found is this native method: run it directly.
    Native(Id),
    /// Anything else: the bound attribute to call.
    Python(Value),
}

/// `self.<name of id>`.
pub(crate) fn resolve(interp: &mut Interpreter, this: &Value, id: Id) -> Result<Resolved> {
    let name = id.name();
    if let Some(instance) = this.as_py_instance_rc() {
        let class = {
            let instance = instance.borrow();
            (!instance.attrs.contains_key(name)).then(|| Rc::clone(&instance.class))
        };
        if let Some(raw) =
            class.and_then(|class| crate::interpreter::lookup_class_attr(&class, name))
            && let Some(native) = native_match(&raw, id)
        {
            return Ok(Resolved::Native(native));
        }
    }
    Ok(Resolved::Python(interp.get_attr(this, name)?))
}

/// `super(<class of generation>, self).<name of id>` as found in the MRO of
/// `type(self)`: `Native` when it is one of the native methods named like
/// `id`, otherwise `None` (the caller goes through the `super` builtin).
pub(crate) fn resolve_super(this: &Value, below: &Rc<RefCell<PyClass>>, id: Id) -> Option<Id> {
    let class = class_of(this)?;
    let mro = crate::interpreter::c3_linearize_classes(&class);
    let at = mro.iter().position(|c| Rc::ptr_eq(c, below))?;
    let name = id.name();
    let raw = mro[at + 1..]
        .iter()
        .find_map(|c| c.borrow().attrs.get(name).cloned())?;
    native_match(&raw, id)
}

#[cfg(test)]
mod tests {
    use super::{COUNT, FIRST_HTML_PARSER, Id, METHODS};

    #[test]
    fn methods_table_is_indexed_by_id() {
        for (index, (name, id)) in METHODS.iter().enumerate() {
            assert_eq!(*id as usize, index, "{name}");
            assert_eq!(id.name(), *name);
        }
        assert_eq!(Id::UnknownDecl as usize, COUNT - 1);
        assert_eq!(METHODS[FIRST_HTML_PARSER].1, Id::Init);
    }
}
