// `_locale` module — 100% native Rust port of CPython 3.12.3's
// `Modules/_localemodule.c` (issue #3539).
//
// The C module wraps the C library's `setlocale` / `localeconv` /
// `wcscoll` / `wcsxfrm`.  pyrust does not touch the process-wide C locale:
// it emulates a C library with the `C` / `POSIX` / `C.UTF-8` locales and a
// fixed set of installed locales (`SUPPORTED_LANGS`; `localeconv` data for
// the ones in `PRESETS`), keeping one setting per category in per-interpreter
// state.  The emulated library follows glibc on Linux (12 categories, a
// strict composite `LC_ALL` name) and the UCRT on Windows (5 categories, a
// lenient composite name).  The argument checks and error messages are the
// C module's.  `nl_langinfo`, the `gettext` family and
// `_getdefaultlocale` are not provided (`locale` then takes its POSIX
// fallbacks).
//
// Reference: CPython 3.12 `Modules/_localemodule.c`

#[path = "_locale/docs.rs"]
mod docs;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::_bz2::c_int_arg;
use crate::builtin_modules::bz2::support::{ClassRc, str_text, type_error};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{PyDict, PyKey, PyModule, Value, ValueKind};

/// The docstring of a native `_locale` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

// ── Categories ───────────────────────────────────────────────────────────────

#[cfg(unix)]
pub(crate) const LC_CTYPE: i64 = libc::LC_CTYPE as i64;
#[cfg(unix)]
pub(crate) const LC_NUMERIC: i64 = libc::LC_NUMERIC as i64;
#[cfg(unix)]
pub(crate) const LC_TIME: i64 = libc::LC_TIME as i64;
#[cfg(unix)]
pub(crate) const LC_COLLATE: i64 = libc::LC_COLLATE as i64;
#[cfg(unix)]
pub(crate) const LC_MONETARY: i64 = libc::LC_MONETARY as i64;
#[cfg(unix)]
pub(crate) const LC_MESSAGES: i64 = libc::LC_MESSAGES as i64;
#[cfg(unix)]
pub(crate) const LC_ALL: i64 = libc::LC_ALL as i64;

#[cfg(not(unix))]
pub(crate) const LC_ALL: i64 = 0;
#[cfg(not(unix))]
pub(crate) const LC_COLLATE: i64 = 1;
#[cfg(not(unix))]
pub(crate) const LC_CTYPE: i64 = 2;
#[cfg(not(unix))]
pub(crate) const LC_MONETARY: i64 = 3;
#[cfg(not(unix))]
pub(crate) const LC_NUMERIC: i64 = 4;
#[cfg(not(unix))]
pub(crate) const LC_TIME: i64 = 5;

pub(crate) const CHAR_MAX: i64 = 127;

/// The categories of the emulated C library, in the order its composite
/// `LC_ALL` name lists them.  glibc also has six categories Python has no
/// constant for; they change with `LC_ALL` only.
#[cfg(target_os = "linux")]
const CATEGORIES: &[(i64, &str)] = &[
    (LC_CTYPE, "LC_CTYPE"),
    (LC_NUMERIC, "LC_NUMERIC"),
    (LC_TIME, "LC_TIME"),
    (LC_COLLATE, "LC_COLLATE"),
    (LC_MONETARY, "LC_MONETARY"),
    (LC_MESSAGES, "LC_MESSAGES"),
    (7, "LC_PAPER"),
    (8, "LC_NAME"),
    (9, "LC_ADDRESS"),
    (10, "LC_TELEPHONE"),
    (11, "LC_MEASUREMENT"),
    (12, "LC_IDENTIFICATION"),
];

#[cfg(all(unix, not(target_os = "linux")))]
const CATEGORIES: &[(i64, &str)] = &[
    (LC_CTYPE, "LC_CTYPE"),
    (LC_NUMERIC, "LC_NUMERIC"),
    (LC_TIME, "LC_TIME"),
    (LC_COLLATE, "LC_COLLATE"),
    (LC_MONETARY, "LC_MONETARY"),
    (LC_MESSAGES, "LC_MESSAGES"),
];

#[cfg(not(unix))]
const CATEGORIES: &[(i64, &str)] = &[
    (LC_COLLATE, "LC_COLLATE"),
    (LC_CTYPE, "LC_CTYPE"),
    (LC_MONETARY, "LC_MONETARY"),
    (LC_NUMERIC, "LC_NUMERIC"),
    (LC_TIME, "LC_TIME"),
];

/// Whether a composite `LC_ALL` name must name every category (glibc) or
/// may name some and ignore unknown ones (the UCRT).
const STRICT_COMPOSITE: bool = cfg!(unix);

/// Whether `setlocale(LC_ALL, name)` reads `name` as a composite
/// `CATEGORY=value;...` name: glibc looks for a `;`, the UCRT for a leading
/// `LC_`.
fn is_composite(name: &str) -> bool {
    if STRICT_COMPOSITE {
        name.contains(';')
    } else {
        name.starts_with("LC_")
    }
}

fn category_index(category: i64) -> Option<usize> {
    CATEGORIES.iter().position(|(id, _)| *id == category)
}

// ── The emulated locale database ─────────────────────────────────────────────

/// The `localeconv()` of the `C` locale, in `_localemodule.c`'s key order.
struct Conv {
    int_curr_symbol: &'static str,
    currency_symbol: &'static str,
    mon_decimal_point: &'static str,
    mon_thousands_sep: &'static str,
    mon_grouping: &'static [i64],
    positive_sign: &'static str,
    negative_sign: &'static str,
    int_frac_digits: i64,
    frac_digits: i64,
    p_cs_precedes: i64,
    p_sep_by_space: i64,
    n_cs_precedes: i64,
    n_sep_by_space: i64,
    p_sign_posn: i64,
    n_sign_posn: i64,
    decimal_point: &'static str,
    thousands_sep: &'static str,
    grouping: &'static [i64],
}

const C_CONV: Conv = Conv {
    int_curr_symbol: "",
    currency_symbol: "",
    mon_decimal_point: "",
    mon_thousands_sep: "",
    mon_grouping: &[],
    positive_sign: "",
    negative_sign: "",
    int_frac_digits: CHAR_MAX,
    frac_digits: CHAR_MAX,
    p_cs_precedes: CHAR_MAX,
    p_sep_by_space: CHAR_MAX,
    n_cs_precedes: CHAR_MAX,
    n_sep_by_space: CHAR_MAX,
    p_sign_posn: CHAR_MAX,
    n_sign_posn: CHAR_MAX,
    decimal_point: ".",
    thousands_sep: "",
    grouping: &[],
};

/// glibc's `localeconv()` data for the installed locales that have any.
const PRESETS: &[(&str, Conv)] = &[
    (
        "en_US",
        Conv {
            int_curr_symbol: "USD ",
            currency_symbol: "$",
            mon_decimal_point: ".",
            mon_thousands_sep: ",",
            mon_grouping: &[3, 3, 0],
            positive_sign: "",
            negative_sign: "-",
            int_frac_digits: 2,
            frac_digits: 2,
            p_cs_precedes: 1,
            p_sep_by_space: 0,
            n_cs_precedes: 1,
            n_sep_by_space: 0,
            p_sign_posn: 1,
            n_sign_posn: 1,
            decimal_point: ".",
            thousands_sep: ",",
            grouping: &[3, 3, 0],
        },
    ),
    (
        "en_GB",
        Conv {
            int_curr_symbol: "GBP ",
            currency_symbol: "\u{a3}",
            mon_decimal_point: ".",
            mon_thousands_sep: ",",
            mon_grouping: &[3, 3, 0],
            positive_sign: "",
            negative_sign: "-",
            int_frac_digits: 2,
            frac_digits: 2,
            p_cs_precedes: 1,
            p_sep_by_space: 0,
            n_cs_precedes: 1,
            n_sep_by_space: 0,
            p_sign_posn: 1,
            n_sign_posn: 1,
            decimal_point: ".",
            thousands_sep: ",",
            grouping: &[3, 3, 0],
        },
    ),
    (
        "de_DE",
        Conv {
            int_curr_symbol: "EUR ",
            currency_symbol: "\u{20ac}",
            mon_decimal_point: ",",
            mon_thousands_sep: ".",
            mon_grouping: &[3, 3, 0],
            positive_sign: "",
            negative_sign: "-",
            int_frac_digits: 2,
            frac_digits: 2,
            p_cs_precedes: 0,
            p_sep_by_space: 1,
            n_cs_precedes: 0,
            n_sep_by_space: 1,
            p_sign_posn: 1,
            n_sign_posn: 1,
            decimal_point: ",",
            thousands_sep: ".",
            grouping: &[3, 3, 0],
        },
    ),
    (
        "fr_FR",
        Conv {
            int_curr_symbol: "EUR ",
            currency_symbol: "\u{20ac}",
            mon_decimal_point: ",",
            mon_thousands_sep: " ",
            mon_grouping: &[3, 0],
            positive_sign: "",
            negative_sign: "-",
            int_frac_digits: 2,
            frac_digits: 2,
            p_cs_precedes: 0,
            p_sep_by_space: 1,
            n_cs_precedes: 0,
            n_sep_by_space: 1,
            p_sign_posn: 1,
            n_sign_posn: 1,
            decimal_point: ",",
            thousands_sep: " ",
            grouping: &[3, 0],
        },
    ),
    (
        "ja_JP",
        Conv {
            int_curr_symbol: "JPY ",
            currency_symbol: "\u{ffe5}",
            mon_decimal_point: ".",
            mon_thousands_sep: ",",
            mon_grouping: &[3, 0],
            positive_sign: "",
            negative_sign: "-",
            int_frac_digits: 0,
            frac_digits: 0,
            p_cs_precedes: 1,
            p_sep_by_space: 0,
            n_cs_precedes: 1,
            n_sep_by_space: 0,
            p_sign_posn: 1,
            n_sign_posn: 4,
            decimal_point: ".",
            thousands_sep: ",",
            grouping: &[3, 0],
        },
    ),
];

/// The language codes of the emulated installed locales (any encoding or
/// modifier is accepted for them).
const SUPPORTED_LANGS: &[&str] = &[
    "C", "POSIX", "en_US", "en_GB", "de_DE", "fr_FR", "ja_JP", "en_AU", "en_CA", "es_ES", "it_IT",
    "pt_BR", "pt_PT", "ru_RU", "zh_CN", "zh_TW", "ko_KR", "nl_NL", "pl_PL", "sv_SE",
];

/// The `C` locale under any of its spellings.
fn is_c_name(name: &str) -> bool {
    matches!(name, "C" | "POSIX" | "C.UTF-8")
}

/// The language code of a locale name: `normalize(name)` up to its encoding
/// or modifier.
fn language_of(name: &str) -> String {
    let norm = crate::builtin_modules::locale::normalize_static(name);
    let base = norm.split('@').next().unwrap_or_default();
    base.split('.').next().unwrap_or_default().to_string()
}

fn preset_of(name: &str) -> Option<&'static Conv> {
    if is_c_name(name) {
        return None;
    }
    let lang = language_of(name);
    PRESETS
        .iter()
        .find(|(code, _)| *code == lang)
        .map(|(_, conv)| conv)
}

/// The name the emulated `setlocale` reports for a valid locale name (the
/// name itself, as glibc reports it, but `C` for `POSIX`), or `None` when no
/// such locale is installed.
fn validate(name: &str) -> Option<String> {
    if name == "C" || name == "POSIX" {
        return Some("C".to_string());
    }
    if matches!(
        name.to_ascii_uppercase().as_str(),
        "C.UTF-8" | "C.UTF8" | "POSIX.UTF-8" | "POSIX.UTF8"
    ) {
        return Some(name.to_string());
    }
    if crate::builtin_modules::locale::normalize_static(name) == "C" {
        return Some("C".to_string());
    }
    let lang = language_of(name);
    SUPPORTED_LANGS
        .contains(&lang.as_str())
        .then(|| name.to_string())
}

/// The locale `setlocale(category, "")` selects: the first non-empty one of
/// `LC_ALL`, the category's variable and `LANG`, else `C`.
fn environment_locale(category_name: &str) -> String {
    for var in ["LC_ALL", category_name, "LANG"] {
        if let Some(value) = std::env::var_os(var)
            && let Some(value) = value.to_str()
            && !value.is_empty()
        {
            return value.to_string();
        }
    }
    "C".to_string()
}

/// `name` resolved for `category_name` (`""` selects the environment's
/// locale), validated.
fn resolve(category_name: &str, name: &str) -> Option<String> {
    if name.is_empty() {
        validate(&environment_locale(category_name))
    } else {
        validate(name)
    }
}

// ── Per-interpreter state ────────────────────────────────────────────────────

/// The emulated C library's current setting of every category.
struct LocaleState {
    names: Vec<String>,
}

impl LocaleState {
    /// The settings at startup: everything is `C` but `LC_CTYPE`, which the
    /// interpreter sets from the environment (`C.UTF-8` on POSIX when that is
    /// the `C` locale, per PEP 538).
    fn startup() -> Self {
        let mut names = vec!["C".to_string(); CATEGORIES.len()];
        if let Some(index) = category_index(LC_CTYPE) {
            let ctype = resolve("LC_CTYPE", "").filter(|name| name != "C");
            names[index] =
                ctype.unwrap_or_else(|| if cfg!(windows) { "C" } else { "C.UTF-8" }.to_string());
        }
        Self { names }
    }

    fn name(&self, category: i64) -> &str {
        category_index(category).map_or("C", |index| &self.names[index])
    }

    /// `setlocale(LC_ALL, NULL)`.
    fn all(&self) -> String {
        if self.names.iter().all(|name| *name == self.names[0]) {
            return self.names[0].clone();
        }
        CATEGORIES
            .iter()
            .zip(&self.names)
            .map(|((_, category), name)| format!("{category}={name}"))
            .collect::<Vec<_>>()
            .join(";")
    }

    /// `setlocale(LC_ALL, name)`; `None` leaves every setting unchanged.
    fn set_all(&mut self, name: &str) -> Option<String> {
        let mut names = self.names.clone();
        if is_composite(name) {
            let mut given = vec![false; CATEGORIES.len()];
            for clause in name.split(';') {
                let (category, value) = clause.split_once('=')?;
                match CATEGORIES.iter().position(|(_, c)| *c == category) {
                    Some(index) => {
                        names[index] = resolve(category, value)?;
                        given[index] = true;
                    }
                    None if STRICT_COMPOSITE => return None,
                    None => {}
                }
            }
            if STRICT_COMPOSITE && given.contains(&false) {
                return None;
            }
        } else {
            for (slot, (_, category)) in names.iter_mut().zip(CATEGORIES) {
                *slot = resolve(category, name)?;
            }
        }
        self.names = names;
        Some(self.all())
    }

    /// `setlocale(category, name)` for one category.
    fn set_one(&mut self, index: usize, name: &str) -> Option<String> {
        let value = resolve(CATEGORIES[index].1, name)?;
        self.names[index].clone_from(&value);
        Some(value)
    }
}

// Per-interpreter state (`gil_local!`):
// (a) Why: the emulated C library locale is the state `setlocale` changes and
//     every other function reads; the C module's `Error` class is raised from
//     functions that do not see the module.
// (b) Each interpreter (GIL context) has its own slots.  Like the C library's
//     locale, the settings outlive a re-import of `_locale`; the first module
//     generation's `Error` class wins, so `except locale.Error` keeps
//     matching what every generation raises.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<LocaleState>> = const { RefCell::new(None) };
    static ERROR_CLASS: RefCell<Option<ClassRc>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut LocaleState) -> R) -> R {
    STATE.with(|slot| {
        let mut slot = slot.borrow_mut();
        f(slot.get_or_insert_with(LocaleState::startup))
    })
}

/// The current setting of `category` (`setlocale(category, NULL)` for a
/// single category).
#[cfg(not(windows))]
pub(crate) fn current(category: i64) -> String {
    with_state(|state| state.name(category).to_string())
}

/// `PyErr_SetString(state->Error, msg)`.
pub(crate) fn locale_error(msg: &str) -> PyError {
    match ERROR_CLASS.with(|slot| slot.borrow().clone()) {
        Some(class) => PyError::raised(crate::interpreter::instantiate_exception(
            class,
            vec![Value::string(msg)],
        )),
        None => PyError::runtime(msg.to_string()),
    }
}

// ── Argument conversion ──────────────────────────────────────────────────────

/// The positional arguments of a `METH_FASTCALL` function without keywords.
fn no_keywords<'a>(args: &'a [ExpandedCallArg], name: &str) -> Result<Vec<&'a Value>> {
    if args.iter().any(|a| a.name.is_some()) {
        return Err(type_error(format!(
            "_locale.{name}() takes no keyword arguments"
        )));
    }
    Ok(args.iter().map(|a| &a.value).collect())
}

/// `_PyArg_CheckPositional(name, nargs, min, max)`.
fn check_positional(name: &str, nargs: usize, min: usize, max: usize) -> Result<()> {
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    if nargs < min {
        let which = if min == max { "" } else { "at least " };
        return Err(type_error(format!(
            "{name} expected {which}{min} argument{}, got {nargs}",
            plural(min)
        )));
    }
    if nargs > max {
        let which = if min == max { "" } else { "at most " };
        return Err(type_error(format!(
            "{name} expected {which}{max} argument{}, got {nargs}",
            plural(max)
        )));
    }
    Ok(())
}

/// A `METH_NOARGS` call.
fn no_args(args: &[ExpandedCallArg], name: &str) -> Result<()> {
    let positional = no_keywords(args, name)?;
    if !positional.is_empty() {
        return Err(type_error(format!(
            "_locale.{name}() takes no arguments ({} given)",
            positional.len()
        )));
    }
    Ok(())
}

/// The text of a `str` argument the C code converts to a C (wide) string.
fn c_string(value: &Value) -> Option<Result<String>> {
    let text = str_text(value)?;
    if text.contains('\0') {
        return Some(Err(PyError::named("ValueError", "embedded null character")));
    }
    Some(Ok(text))
}

/// A `unicode` argument converted with `PyUnicode_AsWideCharString`.
fn unicode_arg(value: &Value, fname: &str, which: &str) -> Result<String> {
    c_string(value).unwrap_or_else(|| {
        Err(type_error(format!(
            "{fname}() argument{which} must be str, not {}",
            value_type_name_str(value)
        )))
    })
}

// ── Functions ────────────────────────────────────────────────────────────────

/// `_locale.setlocale(category, locale=None, /)`.
pub(crate) fn setlocale_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let positional = no_keywords(args, "setlocale")?;
    check_positional("setlocale", positional.len(), 1, 2)?;
    let category = c_int_arg(interp, positional[0])?;
    let locale = match positional.get(1) {
        None => None,
        Some(value) if value.is_none() => None,
        Some(value) => Some(c_string(value).unwrap_or_else(|| {
            Err(type_error(format!(
                "setlocale() argument 2 must be str or None, not {}",
                value_type_name_str(value)
            )))
        })?),
    };
    setlocale_impl(category, locale.as_deref()).map(Value::string)
}

/// `_locale_setlocale_impl`: query (`locale` is `None`) or set a category.
pub(crate) fn setlocale_impl(category: i64, locale: Option<&str>) -> Result<String> {
    let index = category_index(category);
    if cfg!(windows) && index.is_none() && category != LC_ALL {
        return Err(locale_error("invalid locale category"));
    }
    with_state(|state| match locale {
        None if category == LC_ALL => Ok(state.all()),
        None => match index {
            Some(index) => Ok(state.names[index].clone()),
            None => Err(locale_error("locale query failed")),
        },
        Some(name) => {
            let result = if category == LC_ALL {
                state.set_all(name)
            } else {
                index.and_then(|index| state.set_one(index, name))
            };
            result.ok_or_else(|| locale_error("unsupported locale setting"))
        }
    })
}

fn grouping_list(grouping: &[i64]) -> Value {
    Value::list(grouping.iter().copied().map(Value::int).collect())
}

/// `_locale.localeconv()`: the dict `_localemodule.c` builds, from the
/// `LC_MONETARY` and `LC_NUMERIC` settings.
pub(crate) fn localeconv_dict() -> Result<Value> {
    let (numeric, monetary) = with_state(|state| {
        (
            preset_of(state.name(LC_NUMERIC)),
            preset_of(state.name(LC_MONETARY)),
        )
    });
    let num = numeric.unwrap_or(&C_CONV);
    let mon = monetary.unwrap_or(&C_CONV);
    let dict = Value::dict(PyDict::default());
    let entries: [(&str, Value); 18] = [
        ("int_curr_symbol", Value::string(mon.int_curr_symbol)),
        ("currency_symbol", Value::string(mon.currency_symbol)),
        ("mon_decimal_point", Value::string(mon.mon_decimal_point)),
        ("mon_thousands_sep", Value::string(mon.mon_thousands_sep)),
        ("mon_grouping", grouping_list(mon.mon_grouping)),
        ("positive_sign", Value::string(mon.positive_sign)),
        ("negative_sign", Value::string(mon.negative_sign)),
        ("int_frac_digits", Value::int(mon.int_frac_digits)),
        ("frac_digits", Value::int(mon.frac_digits)),
        ("p_cs_precedes", Value::int(mon.p_cs_precedes)),
        ("p_sep_by_space", Value::int(mon.p_sep_by_space)),
        ("n_cs_precedes", Value::int(mon.n_cs_precedes)),
        ("n_sep_by_space", Value::int(mon.n_sep_by_space)),
        ("p_sign_posn", Value::int(mon.p_sign_posn)),
        ("n_sign_posn", Value::int(mon.n_sign_posn)),
        ("decimal_point", Value::string(num.decimal_point)),
        ("thousands_sep", Value::string(num.thousands_sep)),
        ("grouping", grouping_list(num.grouping)),
    ];
    for (key, value) in entries {
        dict.dict_insert(PyKey::str_from(key), value)?;
    }
    Ok(dict)
}

/// The codepoint order `wcscoll` has in the emulated locales.
fn collate(a: &str, b: &str) -> i64 {
    match pyrust_core::cesu8_codepoints(a).cmp(pyrust_core::cesu8_codepoints(b)) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

/// `_locale.getencoding()`: on Windows, the active ANSI code page
/// (`cp{GetACP()}`), matching CPython 3.12's `_locale_getencoding_impl`;
/// elsewhere, the `LC_CTYPE` locale's encoding (or `"UTF-8"` when it names
/// none).
pub(crate) fn getencoding_str() -> String {
    #[cfg(windows)]
    {
        // CPython 3.12 `Modules/_localemodule.c` (`_locale_getencoding_impl`):
        // on Windows, `_locale.getencoding()` always returns `cp{GetACP()}`.
        pyrust_builtins::file::windows_ansi_encoding().unwrap_or_else(|| "utf-8".to_string())
    }
    #[cfg(not(windows))]
    {
        let ctype = current(LC_CTYPE);
        if let Some((_, rest)) = ctype.split_once('.') {
            let encoding = rest.split('@').next().unwrap_or_default();
            if !encoding.is_empty() {
                return encoding.to_string();
            }
        }
        "UTF-8".to_string()
    }
}

/// Share `Error` across module generations, name it `locale.Error` and put
/// `vars(_locale)` in the C module's order.
pub(crate) fn post_load_init(
    _interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let error = module.borrow().get_attr_value("Error");
    let Some(ValueKind::PyClass(error)) = error.as_ref().map(Value::kind) else {
        return Err(PyError::runtime("_locale: missing Error".into()));
    };
    let shared = ERROR_CLASS.with(|slot| {
        let mut slot = slot.borrow_mut();
        Rc::clone(slot.get_or_insert_with(|| Rc::clone(error)))
    });
    {
        // `PyErr_NewException("locale.Error", NULL, NULL)`.
        let mut class = shared.borrow_mut();
        class.error_name = Some("locale.Error");
        class
            .attrs
            .insert("__module__".to_string(), Value::string("locale"));
        class.attrs.insert("__doc__".to_string(), Value::none());
        class.bump_mutation_version();
    }
    let mut m = module.borrow_mut();
    m.insert_attr("Error".to_string(), Value::py_class(shared));
    for name in [
        "__doc__",
        "setlocale",
        "localeconv",
        "strcoll",
        "strxfrm",
        "getencoding",
        "LC_CTYPE",
        "LC_TIME",
        "LC_COLLATE",
        "LC_MONETARY",
        "LC_MESSAGES",
        "LC_NUMERIC",
        "LC_ALL",
        "CHAR_MAX",
        "Error",
    ] {
        if let Some(value) = m.attrs.shift_remove(name) {
            m.attrs.insert(name.to_string(), value);
        }
    }
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "LC_CTYPE" => Value::int(LC_CTYPE),
        "LC_TIME" => Value::int(LC_TIME),
        "LC_COLLATE" => Value::int(LC_COLLATE),
        "LC_MONETARY" => Value::int(LC_MONETARY),
        #[cfg(unix)]
        "LC_MESSAGES" => Value::int(LC_MESSAGES),
        "LC_NUMERIC" => Value::int(LC_NUMERIC),
        "LC_ALL" => Value::int(LC_ALL),
        "CHAR_MAX" => Value::int(CHAR_MAX),
    }

    exception Error;

    fn setlocale(args) -> Result<Value> {
        setlocale_call(_interp, args)
    }

    fn localeconv(args) -> Result<Value> {
        no_args(args, "localeconv")?;
        localeconv_dict()
    }

    fn strcoll(args) -> Result<Value> {
        let positional = no_keywords(args, "strcoll")?;
        check_positional("strcoll", positional.len(), 2, 2)?;
        let a = unicode_arg(positional[0], "strcoll", " 1")?;
        let b = unicode_arg(positional[1], "strcoll", " 2")?;
        Ok(Value::int(collate(&a, &b)))
    }

    fn strxfrm(args) -> Result<Value> {
        let positional = no_keywords(args, "strxfrm")?;
        if positional.len() != 1 {
            return Err(type_error(format!(
                "_locale.strxfrm() takes exactly one argument ({} given)",
                positional.len()
            )));
        }
        Ok(Value::string(unicode_arg(positional[0], "strxfrm", "")?))
    }

    fn getencoding(args) -> Result<Value> {
        no_args(args, "getencoding")?;
        Ok(Value::string(getencoding_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CATEGORIES, LC_CTYPE, LC_MONETARY, LC_NUMERIC, LocaleState, STRICT_COMPOSITE,
        category_index, preset_of, validate,
    };

    fn all_c() -> LocaleState {
        LocaleState {
            names: vec!["C".to_string(); CATEGORIES.len()],
        }
    }

    #[test]
    fn validate_reports_names_like_the_c_library() {
        assert_eq!(validate("C").as_deref(), Some("C"));
        assert_eq!(validate("POSIX").as_deref(), Some("C"));
        assert_eq!(validate("C.utf8").as_deref(), Some("C.utf8"));
        assert_eq!(validate("C.UTF-8").as_deref(), Some("C.UTF-8"));
        assert_eq!(validate("en_US.UTF-8").as_deref(), Some("en_US.UTF-8"));
        assert_eq!(validate("de_DE@euro").as_deref(), Some("de_DE@euro"));
        assert_eq!(validate("ja_JP.eucJP").as_deref(), Some("ja_JP.eucJP"));
        assert_eq!(validate("xx_YY.UTF-8"), None);
        assert_eq!(validate("no_such_locale_ZZ_9"), None);
        assert_eq!(validate("LC_CTYPE=C;LC_NUMERIC=C"), None);
    }

    #[test]
    fn categories_are_set_and_queried_individually_and_together() {
        let mut state = all_c();
        assert_eq!(state.all(), "C");
        let numeric = category_index(LC_NUMERIC).expect("LC_NUMERIC");
        assert_eq!(
            state.set_one(numeric, "de_DE.UTF-8").as_deref(),
            Some("de_DE.UTF-8")
        );
        assert_eq!(state.name(LC_NUMERIC), "de_DE.UTF-8");
        assert_eq!(state.name(LC_CTYPE), "C");
        let composite = state.all();
        assert!(
            composite.contains("LC_NUMERIC=de_DE.UTF-8;")
                || composite.ends_with("LC_NUMERIC=de_DE.UTF-8")
        );
        assert_eq!(composite.split(';').count(), CATEGORIES.len());
        // A failed setting changes nothing.
        assert_eq!(state.set_one(numeric, "no_such_locale"), None);
        assert_eq!(state.name(LC_NUMERIC), "de_DE.UTF-8");
        assert_eq!(state.set_all("no_such_locale"), None);
        assert_eq!(state.all(), composite);
        // The composite name round-trips.
        assert_eq!(state.set_all("C").as_deref(), Some("C"));
        assert_eq!(
            state.set_all(&composite).as_deref(),
            Some(composite.as_str())
        );
        assert_eq!(state.name(LC_NUMERIC), "de_DE.UTF-8");
        assert_eq!(state.set_all("fr_FR").as_deref(), Some("fr_FR"));
        assert_eq!(state.name(LC_MONETARY), "fr_FR");
    }

    #[test]
    fn composite_names_follow_the_platform_c_library() {
        let mut state = all_c();
        let partial = state.set_all("LC_CTYPE=C.UTF-8;LC_NUMERIC=C");
        let bogus = state.set_all("LC_BOGUS=C;LC_CTYPE=C");
        if STRICT_COMPOSITE {
            // glibc: every category must be named, and only real ones.
            assert_eq!(partial, None);
            assert_eq!(bogus, None);
            assert_eq!(state.all(), "C");
        } else {
            // The UCRT: unnamed categories are kept, unknown ones ignored.
            assert!(partial.is_some());
            assert!(bogus.is_some());
            assert_eq!(state.name(LC_CTYPE), "C");
        }
    }

    #[test]
    fn localeconv_presets_follow_the_numeric_and_monetary_languages() {
        assert!(preset_of("C").is_none());
        assert!(preset_of("C.UTF-8").is_none());
        assert!(preset_of("es_ES").is_none());
        let de = preset_of("de_DE.UTF-8").expect("de_DE preset");
        assert_eq!((de.decimal_point, de.thousands_sep), (",", "."));
        let ja = preset_of("ja_JP.eucJP").expect("ja_JP preset");
        assert_eq!((ja.frac_digits, ja.n_sign_posn), (0, 4));
        let us = preset_of("en_US").expect("en_US preset");
        assert_eq!(us.grouping, &[3, 3, 0]);
    }

    #[test]
    fn static_normalize_matches_cpython() {
        use crate::builtin_modules::locale::normalize_static;
        for (name, expected) in [
            ("en_US", "en_US.ISO8859-1"),
            ("en_US.utf8", "en_US.UTF-8"),
            ("sr_RS@latin", "sr_RS.UTF-8@latin"),
            ("de_DE.ISO8859-1@euro", "de_DE.ISO8859-15"),
            ("ja_JP.cp932", "ja_JP.cp932"),
            ("zh_TW.Big5", "zh_TW.big5"),
            ("C", "C"),
            ("POSIX", "C"),
            ("xx_YY", "xx_YY"),
        ] {
            assert_eq!(normalize_static(name), expected, "{name}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_getencoding_matches_win32_getacp() {
        let acp = unsafe { windows_sys::Win32::Globalization::GetACP() };
        assert_eq!(super::getencoding_str(), format!("cp{acp}"));
    }
}
