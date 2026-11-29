//! `self.<method>` resolution for the native `configparser` methods.
//!
//! The CPython source reaches almost every step through an attribute lookup
//! (`self.optionxform`, `self._read`, `self._interpolation.before_get`,
//! `parser.get`, `self._parser.has_option`, ...), so a subclass or an
//! instance attribute overriding any of them changes everything built on
//! top (`cp.optionxform = str` is the classic example).  [`resolve`]
//! performs that lookup and reports when it still finds one of this port's
//! own native methods, which the callers then run directly instead of
//! making a Python-level call.
//!
//! Native class methods are `ValueKind::BuiltinFunction("configparser.<Class>.<name>")`,
//! so a registry name identifies the method across module generations.

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::{PyClass, Value, ValueKind};

use super::support::{ClassAttr, class_attr};

/// A native method of one of the module's classes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Id {
    // Interpolation and subclasses.
    IBeforeGet,
    IBeforeSet,
    IBeforeRead,
    IBeforeWrite,
    BiBeforeGet,
    BiBeforeSet,
    BiInterpolateSome,
    EiBeforeGet,
    EiBeforeSet,
    EiInterpolateSome,
    LiBeforeGet,
    LiBeforeSet,
    // RawConfigParser.
    Init,
    Defaults,
    Sections,
    AddSection,
    HasSection,
    Options,
    Read,
    ReadFile,
    ReadString,
    ReadDict,
    Get,
    GetPrivate,
    GetConv,
    GetInt,
    GetFloat,
    GetBoolean,
    Items,
    Popitem,
    Optionxform,
    HasOption,
    Set,
    Write,
    WriteSection,
    RemoveOption,
    RemoveSection,
    GetItem,
    SetItem,
    DelItem,
    Contains,
    Len,
    Iter,
    ReadPrivate,
    JoinMultilineValues,
    ReadDefaults,
    HandleError,
    UnifyValues,
    ConvertToBoolean,
    ValidateValueTypes,
    // ConfigParser.
    CpSet,
    CpAddSection,
    CpReadDefaults,
    // SectionProxy.
    SpGetItem,
    SpSetItem,
    SpDelItem,
    SpContains,
    SpLen,
    SpIter,
    SpOptions,
    SpGet,
}

/// Every dispatchable native method: registry name and [`Id`].
const METHODS: &[(&str, Id)] = &[
    ("configparser.Interpolation.before_get", Id::IBeforeGet),
    ("configparser.Interpolation.before_set", Id::IBeforeSet),
    ("configparser.Interpolation.before_read", Id::IBeforeRead),
    ("configparser.Interpolation.before_write", Id::IBeforeWrite),
    (
        "configparser.BasicInterpolation.before_get",
        Id::BiBeforeGet,
    ),
    (
        "configparser.BasicInterpolation.before_set",
        Id::BiBeforeSet,
    ),
    (
        "configparser.BasicInterpolation._interpolate_some",
        Id::BiInterpolateSome,
    ),
    (
        "configparser.ExtendedInterpolation.before_get",
        Id::EiBeforeGet,
    ),
    (
        "configparser.ExtendedInterpolation.before_set",
        Id::EiBeforeSet,
    ),
    (
        "configparser.ExtendedInterpolation._interpolate_some",
        Id::EiInterpolateSome,
    ),
    (
        "configparser.LegacyInterpolation.before_get",
        Id::LiBeforeGet,
    ),
    (
        "configparser.LegacyInterpolation.before_set",
        Id::LiBeforeSet,
    ),
    ("configparser.RawConfigParser.__init__", Id::Init),
    ("configparser.RawConfigParser.defaults", Id::Defaults),
    ("configparser.RawConfigParser.sections", Id::Sections),
    ("configparser.RawConfigParser.add_section", Id::AddSection),
    ("configparser.RawConfigParser.has_section", Id::HasSection),
    ("configparser.RawConfigParser.options", Id::Options),
    ("configparser.RawConfigParser.read", Id::Read),
    ("configparser.RawConfigParser.read_file", Id::ReadFile),
    ("configparser.RawConfigParser.read_string", Id::ReadString),
    ("configparser.RawConfigParser.read_dict", Id::ReadDict),
    ("configparser.RawConfigParser.get", Id::Get),
    ("configparser.RawConfigParser._get", Id::GetPrivate),
    ("configparser.RawConfigParser._get_conv", Id::GetConv),
    ("configparser.RawConfigParser.getint", Id::GetInt),
    ("configparser.RawConfigParser.getfloat", Id::GetFloat),
    ("configparser.RawConfigParser.getboolean", Id::GetBoolean),
    ("configparser.RawConfigParser.items", Id::Items),
    ("configparser.RawConfigParser.popitem", Id::Popitem),
    ("configparser.RawConfigParser.optionxform", Id::Optionxform),
    ("configparser.RawConfigParser.has_option", Id::HasOption),
    ("configparser.RawConfigParser.set", Id::Set),
    ("configparser.RawConfigParser.write", Id::Write),
    (
        "configparser.RawConfigParser._write_section",
        Id::WriteSection,
    ),
    (
        "configparser.RawConfigParser.remove_option",
        Id::RemoveOption,
    ),
    (
        "configparser.RawConfigParser.remove_section",
        Id::RemoveSection,
    ),
    ("configparser.RawConfigParser.__getitem__", Id::GetItem),
    ("configparser.RawConfigParser.__setitem__", Id::SetItem),
    ("configparser.RawConfigParser.__delitem__", Id::DelItem),
    ("configparser.RawConfigParser.__contains__", Id::Contains),
    ("configparser.RawConfigParser.__len__", Id::Len),
    ("configparser.RawConfigParser.__iter__", Id::Iter),
    ("configparser.RawConfigParser._read", Id::ReadPrivate),
    (
        "configparser.RawConfigParser._join_multiline_values",
        Id::JoinMultilineValues,
    ),
    (
        "configparser.RawConfigParser._read_defaults",
        Id::ReadDefaults,
    ),
    (
        "configparser.RawConfigParser._handle_error",
        Id::HandleError,
    ),
    (
        "configparser.RawConfigParser._unify_values",
        Id::UnifyValues,
    ),
    (
        "configparser.RawConfigParser._convert_to_boolean",
        Id::ConvertToBoolean,
    ),
    (
        "configparser.RawConfigParser._validate_value_types",
        Id::ValidateValueTypes,
    ),
    ("configparser.ConfigParser.set", Id::CpSet),
    ("configparser.ConfigParser.add_section", Id::CpAddSection),
    (
        "configparser.ConfigParser._read_defaults",
        Id::CpReadDefaults,
    ),
    ("configparser.SectionProxy.__getitem__", Id::SpGetItem),
    ("configparser.SectionProxy.__setitem__", Id::SpSetItem),
    ("configparser.SectionProxy.__delitem__", Id::SpDelItem),
    ("configparser.SectionProxy.__contains__", Id::SpContains),
    ("configparser.SectionProxy.__len__", Id::SpLen),
    ("configparser.SectionProxy.__iter__", Id::SpIter),
    ("configparser.SectionProxy._options", Id::SpOptions),
    ("configparser.SectionProxy.get", Id::SpGet),
];

/// The native method a class attribute is, if any.
pub(super) fn native_id(raw: &Value) -> Option<Id> {
    let ValueKind::BuiltinFunction(key) = raw.kind() else {
        return None;
    };
    if !key.starts_with("configparser.") {
        return None;
    }
    METHODS
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, id)| *id)
}

/// The outcome of looking up `self.<name>`.
pub(super) enum Resolved {
    /// The attribute found is this native method: run it directly.
    Native(Id),
    /// Anything else: the (bound) attribute to call.
    Python(Value),
}

fn class_of(this: &Value) -> Option<Rc<RefCell<PyClass>>> {
    this.as_py_instance_rc()
        .map(|instance| Rc::clone(&instance.borrow().class))
}

/// `self.<name>`: [`Resolved::Native`] when neither the instance nor a
/// subclass (nor a custom `__getattribute__`) shadows the native method found
/// in the class hierarchy.
pub(super) fn resolve(
    interp: &mut Interpreter,
    this: &Value,
    name: &'static str,
) -> Result<Resolved> {
    if let Some(instance) = this.as_py_instance_rc() {
        let class = {
            let instance = instance.borrow();
            (!instance.attrs.contains_key(name)).then(|| Rc::clone(&instance.class))
        };
        if let Some(class) = class
            && let ClassAttr::Found { value, .. } = class_attr(&class, name)
            && let Some(id) = native_id(&value)
        {
            return Ok(Resolved::Native(id));
        }
    }
    Ok(Resolved::Python(interp.get_attr(this, name)?))
}

/// The native method an operator on `this` (`key in self`, `self[key]`,
/// `len(self)`, ...) runs: special methods are looked up on the type only.
/// `None` means the caller must use the generic operator.
pub(super) fn resolve_dunder(this: &Value, name: &'static str) -> Option<Id> {
    let class = class_of(this)?;
    match class_attr(&class, name) {
        ClassAttr::Found { value, .. } => native_id(&value),
        // Operators bypass `__getattribute__`: look at the type itself.
        ClassAttr::Custom => crate::interpreter::lookup_class_attr(&class, name)
            .as_ref()
            .and_then(native_id),
        ClassAttr::Missing => None,
    }
}

/// `super(<below>, self).<name>`: [`Resolved::Native`] when the next
/// definition after `below` in `type(self).__mro__` is a native method.
pub(super) fn resolve_super(
    interp: &mut Interpreter,
    this: &Value,
    below: &Rc<RefCell<PyClass>>,
    name: &str,
) -> Result<Resolved> {
    if let Some(class) = class_of(this) {
        let mro = crate::interpreter::c3_linearize_classes(&class);
        if let Some(at) = mro.iter().position(|c| Rc::ptr_eq(c, below)) {
            let raw = mro[at + 1..]
                .iter()
                .find_map(|c| c.borrow().attrs.get(name).cloned());
            if let Some(id) = raw.as_ref().and_then(native_id) {
                return Ok(Resolved::Native(id));
            }
        }
    }
    let proxy = super::support::call_builtin(
        interp,
        "super",
        &[Value::py_class(Rc::clone(below)), this.clone()],
    )?;
    Ok(Resolved::Python(interp.get_attr(&proxy, name)?))
}

#[cfg(test)]
mod tests {
    use super::METHODS;

    #[test]
    fn registry_names_are_unique() {
        for (i, (name, id)) in METHODS.iter().enumerate() {
            assert!(name.starts_with("configparser."), "{name}");
            for (other, other_id) in &METHODS[i + 1..] {
                assert_ne!(name, other);
                assert_ne!(id, other_id, "{name} / {other}");
            }
        }
    }
}
