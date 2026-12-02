//! CPython 3.12.3 docstrings for the native `weakref` module.

pub(super) const MODULE_DOC: &str = "Weak reference support for Python.\n\nThis module is an implementation of PEP 205:\n\nhttps://peps.python.org/pep-0205/\n";

pub(super) const WEAK_METHOD_DOC: &str = "\n    A custom `weakref.ref` subclass which simulates a weak reference to\n    a bound method, working around the lifetime problem of bound methods.\n    ";

pub(super) const KEYED_REF_DOC: &str = "Specialized reference that includes a key corresponding to the value.\n\n    This is used in the WeakValueDictionary to avoid having to create\n    a function object for each key stored in the mapping.  A shared\n    callback object can use the 'key' attribute of a KeyedRef instead\n    of getting a reference to the key from an enclosing scope.\n\n    ";

pub(super) const WEAK_VALUE_DICTIONARY_DOC: &str = "Mapping class that references values weakly.\n\n    Entries in the dictionary will be discarded when no strong\n    reference to the value exists anymore\n    ";

pub(super) const WEAK_KEY_DICTIONARY_DOC: &str = " Mapping class that references keys weakly.\n\n    Entries in the dictionary will be discarded when there is no\n    longer a strong reference to the key. This can be used to\n    associate additional data with an object owned by other parts of\n    an application without adding attributes to those objects. This\n    can be especially useful with objects that override attribute\n    accesses.\n    ";

pub(super) const FINALIZE_DOC: &str = "Class for finalization of weakrefable objects\n\n    finalize(obj, func, *args, **kwargs) returns a callable finalizer\n    object which will be called when obj is garbage collected. The\n    first time the finalizer is called it evaluates func(*arg, **kwargs)\n    and returns the result. After this the finalizer is dead, and\n    calling it just returns None.\n\n    When the program exits any remaining finalizers for which the\n    atexit attribute is true will be run in reverse order of creation.\n    By default atexit is true.\n    ";

const VALUEREFS_DOC: &str = "Return a list of weak references to the values.\n\n        The references are not guaranteed to be 'live' at the time\n        they are used, so the result of calling the references needs\n        to be checked before being used.  This can be used to avoid\n        creating references that will cause the garbage collector to\n        keep the values around longer than needed.\n\n        ";

const ITERVALUEREFS_DOC: &str = "Return an iterator that yields the weak references to the values.\n\n        The references are not guaranteed to be 'live' at the time\n        they are used, so the result of calling the references needs\n        to be checked before being used.  This can be used to avoid\n        creating references that will cause the garbage collector to\n        keep the values around longer than needed.\n\n        ";

const KEYREFS_DOC: &str = "Return a list of weak references to the keys.\n\n        The references are not guaranteed to be 'live' at the time\n        they are used, so the result of calling the references needs\n        to be checked before being used.  This can be used to avoid\n        creating references that will cause the garbage collector to\n        keep the keys around longer than needed.\n\n        ";

/// Lookup table for `native_callable_doc` (`weakref.<name>`).
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let short = registry_key.strip_prefix("weakref.")?;
    let doc = match short {
        "getweakrefcount" => Some("Return the number of weak references to 'object'."),
        "getweakrefs" => Some("Return a list of all weak reference objects pointing to 'object'."),
        "proxy" => Some(
            "Create a proxy object that weakly references 'object'.\n\n'callback', if given, is called with a reference to the\nproxy when 'object' is about to be finalized.",
        ),
        "_remove_dead_weakref" => {
            Some("Atomically remove key from dict if it points to a dead weakref.")
        }
        "WeakValueDictionary.valuerefs" => Some(VALUEREFS_DOC),
        "WeakValueDictionary.itervaluerefs" => Some(ITERVALUEREFS_DOC),
        "WeakKeyDictionary.keyrefs" => Some(KEYREFS_DOC),
        "finalize.__call__" => Some(
            "If alive then mark as dead and return func(*args, **kwargs);\n        otherwise return None",
        ),
        "finalize.detach" => Some(
            "If alive then mark as dead and return (obj, func, args, kwargs);\n        otherwise return None",
        ),
        "finalize.peek" => {
            Some("If alive then return (obj, func, args, kwargs);\n        otherwise return None")
        }
        "finalize.alive.__get__" => Some("Whether finalizer is alive"),
        "finalize.atexit.__get__" => Some("Whether finalizer should be called at exit"),
        _ => return None,
    };
    Some(doc)
}
