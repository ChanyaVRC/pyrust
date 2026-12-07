//! `TZPATH` management, key path validation, file discovery, `tzdata` fallback,
//! and `available_timezones()` (CPython 3.12.3 `Lib/zoneinfo/_tzpath.py`).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, render_value_repr, value_type_name_str};
use crate::value::{PyKey, PySet, Value, ValueKind};

use super::state::{
    get_tzpath_snapshot, invalid_tzpath_warning_value, not_found_error, set_tzpath, type_error,
    value_error,
};
use super::tzif::{
    BUILTIN_ZONES, TzData, load_tzif_from_path, load_tzif_from_pyfile, lookup_builtin_zone,
};

#[cfg(not(windows))]
const DEFAULT_UNIX_TZPATH: &[&str] = &[
    "/usr/share/zoneinfo",
    "/usr/lib/zoneinfo",
    "/usr/share/lib/zoneinfo",
    "/etc/zoneinfo",
];

#[cfg(windows)]
const PATH_SEP: char = ';';
#[cfg(not(windows))]
const PATH_SEP: char = ':';

/// Platform-native absolute-path check matching `os.path.isabs`.
pub(super) fn is_abs_path(p: &str) -> bool {
    #[cfg(windows)]
    {
        let bytes = p.as_bytes();
        if bytes.starts_with(b"\\") || bytes.starts_with(b"/") {
            return true;
        }
        bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
    }
    #[cfg(not(windows))]
    {
        p.starts_with('/')
    }
}

fn has_windows_drive(p: &str) -> bool {
    let bytes = p.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Normalize a POSIX-style path (matching `posixpath.normpath`).
fn posix_normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let initial_slashes: usize = if path.starts_with('/') {
        if path.starts_with("//") && !path.starts_with("///") {
            2
        } else {
            1
        }
    } else {
        0
    };
    let mut new_comps: Vec<&str> = Vec::new();
    for comp in path.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp != ".."
            || (initial_slashes == 0 && new_comps.is_empty())
            || new_comps.last().copied() == Some("..")
        {
            new_comps.push(comp);
        } else if !new_comps.is_empty() {
            new_comps.pop();
        }
    }
    let mut result = "/".repeat(initial_slashes);
    result.push_str(&new_comps.join("/"));
    if result.is_empty() {
        ".".to_string()
    } else {
        result
    }
}

/// Validate a `ZoneInfo` key (CPython `_tzpath._validate_tzfile_path`).
pub(super) fn validate_tzfile_path(key: &str) -> Result<()> {
    if key.contains('\0') {
        return Err(value_error(format!(
            "ZoneInfo keys may not contain NUL bytes, got: {key:?}"
        )));
    }
    if key.starts_with('/') || is_abs_path(key) || has_windows_drive(key) {
        return Err(value_error(format!(
            "ZoneInfo keys may not be absolute paths, got: {key}"
        )));
    }
    #[cfg(windows)]
    {
        // On Windows, `\` is a path separator: normalize with `/` so trailing,
        // doubled, or traversal backslashes match `ntpath.normpath` length checks.
        if key.contains('\\') {
            let slash_key = key.replace('\\', "/");
            if slash_key == ".." || slash_key.starts_with("../") {
                return Err(value_error(format!(
                    "ZoneInfo keys must refer to subdirectories of TZPATH, got: {key}"
                )));
            }
            let norm = posix_normpath(&slash_key);
            if norm == ".." || norm.starts_with("../") {
                return Err(value_error(format!(
                    "ZoneInfo keys must refer to subdirectories of TZPATH, got: {key}"
                )));
            }
            if norm.len() != key.len() {
                return Err(value_error(format!(
                    "ZoneInfo keys must be normalized relative paths, got: {key}"
                )));
            }
            return Ok(());
        }
    }
    if key == ".." || key.starts_with("../") {
        return Err(value_error(format!(
            "ZoneInfo keys must refer to subdirectories of TZPATH, got: {key}"
        )));
    }
    let norm = posix_normpath(key);
    if norm == ".." || norm.starts_with("../") {
        return Err(value_error(format!(
            "ZoneInfo keys must refer to subdirectories of TZPATH, got: {key}"
        )));
    }
    if norm != key || key.is_empty() || key == "." {
        return Err(value_error(format!(
            "ZoneInfo keys must be normalized relative paths, got: {key}"
        )));
    }
    Ok(())
}

fn invalid_paths_message(paths: &[String]) -> String {
    let mut msg = String::from("Paths should be absolute but found the following relative paths:");
    for p in paths {
        msg.push_str("\n    ");
        msg.push_str(p);
    }
    msg
}

fn emit_invalid_tzpath_warning(
    interp: &mut Interpreter,
    invalid: &[String],
    stacklevel: i64,
) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings, "warn")?;
    let category = match invalid_tzpath_warning_value() {
        Some(cls) => cls,
        None => {
            let builtins = interp.load_module("builtins")?;
            interp.get_attr(&builtins, "RuntimeWarning")?
        }
    };
    let msg = format!(
        "Invalid paths specified in PYTHONTZPATH environment variable. {}",
        invalid_paths_message(invalid)
    );
    interp.call_function_expanded(
        warn_fn,
        &[
            ExpandedCallArg {
                name: None,
                value: Value::string(msg),
            },
            ExpandedCallArg {
                name: None,
                value: category,
            },
            ExpandedCallArg {
                name: Some("stacklevel".to_string()),
                value: Value::int(stacklevel),
            },
        ],
    )?;
    Ok(())
}

fn read_python_tzpath_env(interp: &mut Interpreter) -> Result<Option<String>> {
    let os_mod = interp.load_module("os")?;
    let environ = interp.get_attr(&os_mod, "environ")?;
    let get_fn = interp.get_attr(&environ, "get")?;
    let val = interp.call_function_expanded(
        get_fn,
        &[ExpandedCallArg {
            name: None,
            value: Value::string("PYTHONTZPATH"),
        }],
    )?;
    if val.is_none() {
        Ok(None)
    } else if let Some(s) = val.as_str() {
        Ok(Some(s.to_string()))
    } else {
        Ok(None)
    }
}

fn fspath_to_str(interp: &mut Interpreter, item: &Value) -> Result<String> {
    if let Some(s) = item.as_str() {
        return Ok(s.to_string());
    }
    let os_mod = interp.load_module("os")?;
    let fspath_fn = interp.get_attr(&os_mod, "fspath")?;
    let res = interp.call_function_expanded(
        fspath_fn,
        &[ExpandedCallArg {
            name: None,
            value: item.clone(),
        }],
    )?;
    if let Some(s) = res.as_str() {
        Ok(s.to_string())
    } else {
        Err(type_error(
            "All elements of a tzpath sequence must be strings or os.PathLike objects which convert to strings.",
        ))
    }
}

/// Synchronize `zoneinfo._tzpath.TZPATH` if `zoneinfo._tzpath` has already
/// been imported into `sys.modules` (never eagerly imports it).
fn sync_tzpath_submodule(interp: &mut Interpreter) {
    let Ok(sys_mod) = interp.load_module("sys") else {
        return;
    };
    let Ok(modules) = interp.get_attr(&sys_mod, "modules") else {
        return;
    };
    let existing = modules.as_dict().and_then(|d| {
        d.get(&crate::value::PyKey::str_from("zoneinfo._tzpath"))
            .cloned()
    });
    if let Some(sub_mod) = existing {
        let tup = super::state::get_tzpath_tuple();
        let _ = interp.assign_attr(sub_mod, "TZPATH", tup);
    }
}

/// Implementation of `zoneinfo.reset_tzpath(to=None)`.
pub(super) fn reset_tzpath_impl(
    interp: &mut Interpreter,
    to: Option<Value>,
    stacklevel: i64,
) -> Result<()> {
    if let Some(to_val) = to
        && !to_val.is_none()
    {
        if matches!(to_val.kind(), ValueKind::Str(_) | ValueKind::Bytes(_)) {
            let repr = render_value_repr(interp, &to_val)?;
            return Err(type_error(format!(
                "tzpaths must be a list or tuple, not <class '{}'>: {repr}",
                value_type_name_str(&to_val)
            )));
        }
        let items = interp.collect_iterable(&to_val)?;
        let mut valid = Vec::with_capacity(items.len());
        let mut invalid = Vec::new();
        for item in &items {
            let p = fspath_to_str(interp, item)?;
            if is_abs_path(&p) {
                valid.push(p);
            } else {
                invalid.push(p);
            }
        }
        if !invalid.is_empty() {
            return Err(value_error(invalid_paths_message(&invalid)));
        }
        set_tzpath(valid, false);
        sync_tzpath_submodule(interp);
        return Ok(());
    }

    if let Some(env_var) = read_python_tzpath_env(interp)? {
        if env_var.is_empty() {
            set_tzpath(Vec::new(), false);
            sync_tzpath_submodule(interp);
            return Ok(());
        }
        let mut valid = Vec::new();
        let mut invalid = Vec::new();
        for raw in env_var.split(PATH_SEP) {
            if raw.is_empty() {
                continue;
            }
            if is_abs_path(raw) {
                valid.push(raw.to_string());
            } else {
                invalid.push(raw.to_string());
            }
        }
        if !invalid.is_empty() {
            emit_invalid_tzpath_warning(interp, &invalid, stacklevel)?;
        }
        set_tzpath(valid, false);
    } else {
        #[cfg(windows)]
        let default_paths: Vec<String> = Vec::new();
        #[cfg(not(windows))]
        let default_paths: Vec<String> = DEFAULT_UNIX_TZPATH
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        set_tzpath(default_paths, true);
    }
    sync_tzpath_submodule(interp);
    Ok(())
}

/// Locate a TZif file on `TZPATH` for a validated key.
fn find_tzfile_on_tzpath(key: &str, tzpath: &[String]) -> Option<PathBuf> {
    for base in tzpath {
        let mut candidate = PathBuf::from(base);
        for part in key.split('/') {
            candidate.push(part);
        }
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Try loading a zone file from an installed Python `tzdata` package via
/// `importlib.resources` (matching CPython `_common.load_tzdata`).
fn try_load_from_tzdata_pkg(interp: &mut Interpreter, key: &str) -> Result<Option<TzData>> {
    // Fast check: try importing `tzdata` first so we avoid extra work when absent.
    if interp.load_module("tzdata").is_err() {
        return Ok(None);
    }
    let parts: Vec<&str> = key.split('/').collect();
    let (resource_name, pkg_parts) = match parts.split_last() {
        Some((last, rest)) => (*last, rest),
        None => return Ok(None),
    };
    let mut package_name = String::from("tzdata.zoneinfo");
    for p in pkg_parts {
        package_name.push('.');
        package_name.push_str(p);
    }

    let resources = interp.load_module("importlib.resources")?;
    let files_fn = interp.get_attr(&resources, "files")?;
    let pkg_traversable = match interp.call_function_expanded(
        files_fn,
        &[ExpandedCallArg {
            name: None,
            value: Value::string(package_name),
        }],
    ) {
        Ok(v) => v,
        Err(e) if is_tzdata_miss(&e) => return Ok(None),
        Err(e) => return Err(e),
    };

    let joinpath = interp.get_attr(&pkg_traversable, "joinpath")?;
    let target = interp.call_function_expanded(
        joinpath,
        &[ExpandedCallArg {
            name: None,
            value: Value::string(resource_name),
        }],
    )?;
    if let Ok(is_dir_fn) = interp.get_attr(&target, "is_dir")
        && let Ok(is_dir_val) = interp.call_function_expanded(is_dir_fn, &[])
        && interp.truthy_value(&is_dir_val).unwrap_or(false)
    {
        return Ok(None);
    }

    let open_fn = interp.get_attr(&target, "open")?;
    let fobj = match interp.call_function_expanded(
        open_fn,
        &[ExpandedCallArg {
            name: None,
            value: Value::string("rb"),
        }],
    ) {
        Ok(f) => f,
        Err(e) if is_tzdata_miss(&e) => return Ok(None),
        Err(e) => return Err(e),
    };

    let parsed = load_tzif_from_pyfile(interp, &fobj);
    if let Ok(close_fn) = interp.get_attr(&fobj, "close") {
        let _ = interp.call_function_expanded(close_fn, &[]);
    }
    parsed.map(Some)
}

fn is_tzdata_miss(err: &PyError) -> bool {
    err.class_name_is("ImportError")
        || err.class_name_is("ModuleNotFoundError")
        || err.class_name_is("FileNotFoundError")
        || err.class_name_is("UnicodeEncodeError")
        || err.class_name_is("IsADirectoryError")
}

/// Load `TzData` for a validated `key` from `TZPATH`, optional `tzdata` package,
/// or built-in cross-platform IANA fallback rules.
pub(super) fn load_zone_data_by_key(interp: &mut Interpreter, key: &str) -> Result<TzData> {
    validate_tzfile_path(key)?;
    let (tzpath, is_default) = get_tzpath_snapshot();

    if let Some(fpath) = find_tzfile_on_tzpath(key, &tzpath) {
        return load_tzif_from_path(interp, &fpath);
    }

    if let Some(data) = try_load_from_tzdata_pkg(interp, key)? {
        return Ok(data);
    }

    // Cross-platform fallback when system zoneinfo & tzdata are unavailable
    // (only when TZPATH is still at its default configuration).
    if is_default && let Some(rule_str) = lookup_builtin_zone(key) {
        return TzData::from_posix_tz(rule_str);
    }

    Err(not_found_error(format!(
        "No time zone found with key {key}"
    )))
}

fn is_tzif_file(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).is_ok() && &magic == b"TZif"
}

fn walk_tz_dir(root: &Path, dir: &Path, is_top: bool, valid_zones: &mut PySet) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        if path.is_dir() {
            if is_top && matches!(name_str, "posix" | "right") {
                continue;
            }
            walk_tz_dir(root, &path, false, valid_zones);
        } else if path.is_file() {
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let mut key = String::new();
            for (idx, comp) in rel.components().enumerate() {
                if idx > 0 {
                    key.push('/');
                }
                if let Some(s) = comp.as_os_str().to_str() {
                    key.push_str(s);
                } else {
                    key.clear();
                    break;
                }
            }
            if key.is_empty() || key == "posixrules" {
                continue;
            }
            let py_key = PyKey::str_from(&key);
            if valid_zones.contains(&py_key) {
                continue;
            }
            if is_tzif_file(&path) {
                valid_zones.insert(py_key);
            }
        }
    }
}

fn try_collect_tzdata_zones(interp: &mut Interpreter, valid_zones: &mut PySet) {
    if interp.load_module("tzdata").is_err() {
        return;
    }
    let Ok(resources) = interp.load_module("importlib.resources") else {
        return;
    };
    let Ok(files_fn) = interp.get_attr(&resources, "files") else {
        return;
    };
    let Ok(pkg) = interp.call_function_expanded(
        files_fn,
        &[ExpandedCallArg {
            name: None,
            value: Value::string("tzdata"),
        }],
    ) else {
        return;
    };
    let Ok(joinpath) = interp.get_attr(&pkg, "joinpath") else {
        return;
    };
    let Ok(zones_file) = interp.call_function_expanded(
        joinpath,
        &[ExpandedCallArg {
            name: None,
            value: Value::string("zones"),
        }],
    ) else {
        return;
    };
    let Ok(open_fn) = interp.get_attr(&zones_file, "open") else {
        return;
    };
    let Ok(fobj) = interp.call_function_expanded(
        open_fn,
        &[
            ExpandedCallArg {
                name: None,
                value: Value::string("r"),
            },
            ExpandedCallArg {
                name: Some("encoding".to_string()),
                value: Value::string("utf-8"),
            },
        ],
    ) else {
        return;
    };
    if let Ok(read_fn) = interp.get_attr(&fobj, "read")
        && let Ok(text_val) = interp.call_function_expanded(read_fn, &[])
        && let Some(text) = text_val.as_str()
    {
        for line in text.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                valid_zones.insert(PyKey::str_from(trimmed));
            }
        }
    }
    if let Ok(close_fn) = interp.get_attr(&fobj, "close") {
        let _ = interp.call_function_expanded(close_fn, &[]);
    }
}

/// Implementation of `zoneinfo.available_timezones()`.
pub(super) fn available_timezones_impl(interp: &mut Interpreter) -> Result<Value> {
    let mut valid_zones = PySet::default();
    try_collect_tzdata_zones(interp, &mut valid_zones);

    let (tzpath, is_default) = get_tzpath_snapshot();
    for root in &tzpath {
        let root_path = Path::new(root);
        if root_path.is_dir() {
            walk_tz_dir(root_path, root_path, true, &mut valid_zones);
        }
    }

    if valid_zones.is_empty() && tzpath.is_empty() && is_default {
        for &(zone, _) in BUILTIN_ZONES {
            valid_zones.insert(PyKey::str_from(zone));
        }
    }

    Ok(Value::set(valid_zones))
}
