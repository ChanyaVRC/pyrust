//! Catalog discovery and the global domain API: `_expand_lang`, `find`,
//! `translation`, `install`, `textdomain`, `bindtextdomain` and the
//! `[d][n][p]gettext` functions.
//!
//! The module-level state is the module's own globals (`_translations`,
//! `_localedirs`, `_current_domain`, `_default_localedir`), and the functions
//! the source calls by name (`find`, `translation`, `dgettext`, ...) are
//! looked up in the module namespace at call time, as in CPython.

use crate::builtin_modules::json::args::Sig;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{
    attr, bind_args, call, call_builtin, call_global, collect, equal, equals_str, frame, global,
    kw, method, pos, set_global, setitem, sig, str_text, truthy, try_except,
};

const EXPAND_LANG: Sig = sig("_expand_lang", &["loc"], 0);
const FIND: Sig = sig("find", &["domain", "localedir", "languages", "all"], 3);
const TRANSLATION: Sig = sig(
    "translation",
    &["domain", "localedir", "languages", "class_", "fallback"],
    4,
);
const INSTALL: Sig = Sig {
    qualname: "install",
    params: &["domain", "localedir"],
    defaults: 1,
    kwonly: &["names"],
    var_kw: false,
};
const TEXTDOMAIN: Sig = sig("textdomain", &["domain"], 1);
const BINDTEXTDOMAIN: Sig = sig("bindtextdomain", &["domain", "localedir"], 1);
const DGETTEXT: Sig = sig("dgettext", &["domain", "message"], 0);
const DNGETTEXT: Sig = sig("dngettext", &["domain", "msgid1", "msgid2", "n"], 0);
const DPGETTEXT: Sig = sig("dpgettext", &["domain", "context", "message"], 0);
const DNPGETTEXT: Sig = sig(
    "dnpgettext",
    &["domain", "context", "msgid1", "msgid2", "n"],
    0,
);
const GETTEXT: Sig = sig("gettext", &["message"], 0);
const NGETTEXT: Sig = sig("ngettext", &["msgid1", "msgid2", "n"], 0);
const PGETTEXT: Sig = sig("pgettext", &["context", "message"], 0);
const NPGETTEXT: Sig = sig("npgettext", &["context", "msgid1", "msgid2", "n"], 0);

fn bound<const N: usize>(sig: &Sig, args: &[ExpandedCallArg]) -> Result<[Value; N]> {
    let mut b = bind_args(sig, args)?;
    Ok(std::array::from_fn(|i| b.take_or_none(i)))
}

/// `os.path.<name>(*args)` through the module's `os` global.
fn os_path(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let os = global("os")?;
    let path = attr(interp, &os, "path")?;
    method(interp, &path, name, args)
}

// ---------------------------------------------------------------------------
// _expand_lang
// ---------------------------------------------------------------------------

const COMPONENT_CODESET: u32 = 1 << 0;
const COMPONENT_TERRITORY: u32 = 1 << 1;
const COMPONENT_MODIFIER: u32 = 1 << 2;

/// `_expand_lang(loc)`.
pub(super) fn expand_lang(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [loc] = bound(&EXPAND_LANG, args)?;
    let _frame = frame(interp)?;
    let locale = interp.load_module("locale")?;
    let loc = method(interp, &locale, "normalize", &[loc])?;
    let Some(loc) = str_text(&loc) else {
        return Err(PyError::named(
            "AttributeError",
            format!(
                "'{}' object has no attribute 'find'",
                crate::interpreter::value_type_name_str(&loc)
            ),
        ));
    };
    // split up the locale into its base components
    let mut mask = 0;
    let mut rest = loc.as_str();
    let mut take = |sep: char, bit: u32, rest: &mut &str| -> String {
        match rest.find(sep) {
            Some(pos) => {
                let component = rest[pos..].to_string();
                *rest = &rest[..pos];
                mask |= bit;
                component
            }
            None => String::new(),
        }
    };
    let modifier = take('@', COMPONENT_MODIFIER, &mut rest);
    let codeset = take('.', COMPONENT_CODESET, &mut rest);
    let territory = take('_', COMPONENT_TERRITORY, &mut rest);
    let language = rest;
    let mut ret = Vec::new();
    for i in 0..=mask {
        if i & !mask == 0 {
            // if all components for this combo exist ...
            let mut val = language.to_string();
            if i & COMPONENT_TERRITORY != 0 {
                val.push_str(&territory);
            }
            if i & COMPONENT_CODESET != 0 {
                val.push_str(&codeset);
            }
            if i & COMPONENT_MODIFIER != 0 {
                val.push_str(&modifier);
            }
            ret.push(Value::string(val));
        }
    }
    ret.reverse();
    Ok(Value::list(ret))
}

// ---------------------------------------------------------------------------
// find / translation / install
// ---------------------------------------------------------------------------

/// `find(domain, localedir=None, languages=None, all=False)`.
pub(super) fn find(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [domain, localedir, languages, all] = {
        let mut b = bind_args(&FIND, args)?;
        let all = b.take_or(3, || Value::bool_(false));
        [b.take_or_none(0), b.take_or_none(1), b.take_or_none(2), all]
    };
    let _frame = frame(interp)?;
    // Get some reasonable defaults for arguments that were not supplied
    let localedir = if localedir.is_none() {
        global("_default_localedir")?
    } else {
        localedir
    };
    let languages = if languages.is_none() {
        let os = global("os")?;
        let environ = attr(interp, &os, "environ")?;
        let mut languages = Vec::new();
        for envar in ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"] {
            let val = method(interp, &environ, "get", &[Value::string(envar)])?;
            if truthy(interp, &val)? {
                let parts = method(interp, &val, "split", &[Value::string(":")])?;
                languages = collect(interp, &parts)?;
                break;
            }
        }
        let mut has_c = false;
        for lang in &languages {
            if equals_str(interp, lang, "C")? {
                has_c = true;
                break;
            }
        }
        if !has_c {
            languages.push(Value::string("C"));
        }
        languages
    } else {
        collect(interp, &languages)?
    };
    // now normalize and expand the languages
    let mut nelangs: Vec<Value> = Vec::new();
    for lang in languages {
        let expanded = call_global(interp, "_expand_lang", expand_lang, &pos(&[lang]))?;
        for nelang in collect(interp, &expanded)? {
            let mut seen = false;
            for known in &nelangs {
                if equal(interp, known, &nelang)? {
                    seen = true;
                    break;
                }
            }
            if !seen {
                nelangs.push(nelang);
            }
        }
    }
    // select a language
    let mut result = if truthy(interp, &all)? {
        Some(Vec::new())
    } else {
        None
    };
    for lang in nelangs {
        if equals_str(interp, &lang, "C")? {
            break;
        }
        let file_name = match domain.as_str() {
            Some(d) => Value::string(format!("{d}.mo")),
            None => interp.eval_binary(
                Value::string("%s.mo"),
                crate::ast::BinaryOp::Mod,
                domain.clone(),
            )?,
        };
        let mofile = os_path(
            interp,
            "join",
            &[
                localedir.clone(),
                lang,
                Value::string("LC_MESSAGES"),
                file_name,
            ],
        )?;
        let exists = os_path(interp, "exists", std::slice::from_ref(&mofile))?;
        if truthy(interp, &exists)? {
            if truthy(interp, &all)? {
                match &mut result {
                    Some(found) => found.push(mofile),
                    None => {
                        return Err(PyError::named(
                            "AttributeError",
                            "'NoneType' object has no attribute 'append'",
                        ));
                    }
                }
            } else {
                return Ok(mofile);
            }
        }
    }
    Ok(match result {
        Some(found) => Value::list(found),
        None => Value::none(),
    })
}

/// `with open(mofile, 'rb') as fp: t = _translations.setdefault(key, class_(fp))`.
fn load_translation(
    interp: &mut Interpreter,
    mofile: &Value,
    key: &Value,
    class: &Value,
) -> Result<Value> {
    let manager = call_builtin(interp, "open", &[mofile.clone(), Value::string("rb")])?;
    let fp = method(interp, &manager, "__enter__", &[])?;
    let body = (|| {
        let translations = global("_translations")?;
        let setdefault = attr(interp, &translations, "setdefault")?;
        let instance = call(interp, class.clone(), &[fp])?;
        call(interp, setdefault, &[key.clone(), instance])
    })();
    match body {
        Ok(t) => {
            method(
                interp,
                &manager,
                "__exit__",
                &[Value::none(), Value::none(), Value::none()],
            )?;
            Ok(t)
        }
        Err(err) => {
            let exc = interp.materialize_pyerror(err.clone())?;
            let exc_type = call_builtin(interp, "type", std::slice::from_ref(&exc))?;
            let traceback = attr(interp, &exc, "__traceback__").unwrap_or_else(|_| Value::none());
            let suppress = method(interp, &manager, "__exit__", &[exc_type, exc, traceback])?;
            if truthy(interp, &suppress)? {
                Ok(Value::none())
            } else {
                Err(err)
            }
        }
    }
}

/// `translation(domain, localedir=None, languages=None, class_=None,
/// fallback=False)`.
pub(super) fn translation(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [domain, localedir, languages, class, fallback] = {
        let mut b = bind_args(&TRANSLATION, args)?;
        let fallback = b.take_or(4, || Value::bool_(false));
        [
            b.take_or_none(0),
            b.take_or_none(1),
            b.take_or_none(2),
            b.take_or_none(3),
            fallback,
        ]
    };
    let _frame = frame(interp)?;
    let class = if class.is_none() {
        global("GNUTranslations")?
    } else {
        class
    };
    let mut find_args = pos(&[domain.clone(), localedir, languages]);
    find_args.push(kw("all", Value::bool_(true)));
    let mofiles = call_global(interp, "find", find, &find_args)?;
    if !truthy(interp, &mofiles)? {
        if truthy(interp, &fallback)? {
            let null = global("NullTranslations")?;
            return call(interp, null, &[]);
        }
        let errno = interp.load_module("errno")?;
        let enoent = attr(interp, &errno, "ENOENT")?;
        return Err(super::support::raise_new(
            interp,
            "FileNotFoundError",
            &[
                enoent,
                Value::string("No translation file found for domain"),
                domain,
            ],
        ));
    }
    // Avoid opening, reading, and parsing the .mo file after it's been done
    // once.
    let mut result: Option<Value> = None;
    for mofile in collect(interp, &mofiles)? {
        let abspath = os_path(interp, "abspath", std::slice::from_ref(&mofile))?;
        let key = Value::tuple(vec![class.clone(), abspath]);
        let translations = global("_translations")?;
        let mut t = method(interp, &translations, "get", std::slice::from_ref(&key))?;
        if t.is_none() {
            t = load_translation(interp, &mofile, &key, &class)?;
        }
        // Copy the translation object to allow setting fallbacks and
        // output charset. All other instance data is shared with the
        // cached object.
        let copy = interp.load_module("copy")?;
        let t = method(interp, &copy, "copy", &[t])?;
        match &result {
            Some(first) if !first.is_none() => {
                method(interp, first, "add_fallback", &[t])?;
            }
            _ => result = Some(t),
        }
    }
    Ok(result.unwrap_or_else(Value::none))
}

/// `install(domain, localedir=None, *, names=None)`.
pub(super) fn install(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [domain, localedir, names] = bound(&INSTALL, args)?;
    let _frame = frame(interp)?;
    let mut translation_args = pos(&[domain, localedir]);
    translation_args.push(kw("fallback", Value::bool_(true)));
    let t = call_global(interp, "translation", translation, &translation_args)?;
    method(interp, &t, "install", &[names])?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// The global domain API
// ---------------------------------------------------------------------------

/// `textdomain(domain=None)`.
pub(super) fn textdomain(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [domain] = bound(&TEXTDOMAIN, args)?;
    let _frame = frame(interp)?;
    if !domain.is_none() {
        set_global("_current_domain", domain)?;
    }
    global("_current_domain")
}

/// `bindtextdomain(domain, localedir=None)`.
pub(super) fn bindtextdomain(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [domain, localedir] = bound(&BINDTEXTDOMAIN, args)?;
    let _frame = frame(interp)?;
    if !localedir.is_none() {
        let localedirs = global("_localedirs")?;
        setitem(interp, &localedirs, domain.clone(), localedir)?;
    }
    let localedirs = global("_localedirs")?;
    let default = global("_default_localedir")?;
    method(interp, &localedirs, "get", &[domain, default])
}

/// `translation(domain, _localedirs.get(domain, None))`, or `None` for an
/// `OSError`.
fn domain_translation(interp: &mut Interpreter, domain: &Value) -> Result<Option<Value>> {
    let outcome = try_except(interp, "OSError", |interp| {
        let callee = global("translation")?;
        let localedirs = global("_localedirs")?;
        let localedir = method(interp, &localedirs, "get", &[domain.clone(), Value::none()])?;
        let args = pos(&[domain.clone(), localedir]);
        if matches!(
            callee.kind(),
            crate::value::ValueKind::BuiltinFunction("gettext.translation")
        ) {
            translation(interp, &args)
        } else {
            interp.call_function_expanded(callee, &args)
        }
    })?;
    Ok(outcome.ok())
}

/// `msgid1 if n == 1 else msgid2`.
fn pick(interp: &mut Interpreter, msgid1: Value, msgid2: Value, n: &Value) -> Result<Value> {
    Ok(if equal(interp, n, &Value::int(1))? {
        msgid1
    } else {
        msgid2
    })
}

/// `dgettext(domain, message)`.
pub(super) fn dgettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [domain, message] = bound(&DGETTEXT, args)?;
    let _frame = frame(interp)?;
    match domain_translation(interp, &domain)? {
        Some(t) => method(interp, &t, "gettext", &[message]),
        None => Ok(message),
    }
}

/// `dngettext(domain, msgid1, msgid2, n)`.
pub(super) fn dngettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [domain, msgid1, msgid2, n] = bound(&DNGETTEXT, args)?;
    let _frame = frame(interp)?;
    match domain_translation(interp, &domain)? {
        Some(t) => method(interp, &t, "ngettext", &[msgid1, msgid2, n]),
        None => pick(interp, msgid1, msgid2, &n),
    }
}

/// `dpgettext(domain, context, message)`.
pub(super) fn dpgettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [domain, context, message] = bound(&DPGETTEXT, args)?;
    let _frame = frame(interp)?;
    match domain_translation(interp, &domain)? {
        Some(t) => method(interp, &t, "pgettext", &[context, message]),
        None => Ok(message),
    }
}

/// `dnpgettext(domain, context, msgid1, msgid2, n)`.
pub(super) fn dnpgettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [domain, context, msgid1, msgid2, n] = bound(&DNPGETTEXT, args)?;
    let _frame = frame(interp)?;
    match domain_translation(interp, &domain)? {
        Some(t) => method(interp, &t, "npgettext", &[context, msgid1, msgid2, n]),
        None => pick(interp, msgid1, msgid2, &n),
    }
}

/// `<d-function>(_current_domain, *args)`.
fn in_current_domain(
    interp: &mut Interpreter,
    name: &str,
    native: super::support::NativeFn,
    args: Vec<Value>,
) -> Result<Value> {
    let callee = global(name)?;
    let mut call_args = vec![global("_current_domain")?];
    call_args.extend(args);
    let call_args = pos(&call_args);
    if matches!(callee.kind(), crate::value::ValueKind::BuiltinFunction(key) if key.strip_prefix("gettext.") == Some(name))
    {
        return native(interp, &call_args);
    }
    interp.call_function_expanded(callee, &call_args)
}

/// `gettext(message)`.
pub(super) fn gettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [message] = bound(&GETTEXT, args)?;
    let _frame = frame(interp)?;
    in_current_domain(interp, "dgettext", dgettext, vec![message])
}

/// `ngettext(msgid1, msgid2, n)`.
pub(super) fn ngettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [msgid1, msgid2, n] = bound(&NGETTEXT, args)?;
    let _frame = frame(interp)?;
    in_current_domain(interp, "dngettext", dngettext, vec![msgid1, msgid2, n])
}

/// `pgettext(context, message)`.
pub(super) fn pgettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [context, message] = bound(&PGETTEXT, args)?;
    let _frame = frame(interp)?;
    in_current_domain(interp, "dpgettext", dpgettext, vec![context, message])
}

/// `npgettext(context, msgid1, msgid2, n)`.
pub(super) fn npgettext(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [context, msgid1, msgid2, n] = bound(&NPGETTEXT, args)?;
    let _frame = frame(interp)?;
    in_current_domain(
        interp,
        "dnpgettext",
        dnpgettext,
        vec![context, msgid1, msgid2, n],
    )
}
