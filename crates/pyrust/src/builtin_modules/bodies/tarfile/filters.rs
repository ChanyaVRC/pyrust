//! PEP 706 extraction filters (`fully_trusted_filter`, `tar_filter`,
//! `data_filter`, `_get_filtered_attrs`) and filter exception `__init__`
//! implementations matching CPython 3.12.3 `Lib/tarfile.py`.

use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{
    call_expanded, fspath_to_str, int_i64, method_truthy, os_path_call, os_sep, raise_mod_exc,
    repr_of, str_text, truthy,
};

const fn sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

const SIG_EXC_ONE: Sig = sig("__init__", &["self", "tarinfo"], 0);
const SIG_EXC_TWO: Sig = sig("__init__", &["self", "tarinfo", "path"], 0);
const SIG_FILTER: Sig = sig("filter", &["member", "dest_path"], 0);
const SIG_GET_FILTERED_ATTRS: Sig = sig(
    "_get_filtered_attrs",
    &["member", "dest_path", "for_data"],
    1,
);

// ---------------------------------------------------------------------------
// PEP 706 FilterError subclass `__init__` methods
// ---------------------------------------------------------------------------

pub(super) fn absolute_path_error_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_EXC_ONE, args)?;
    let this = b.take_or_none(0);
    let tarinfo = b.take_or_none(1);
    interp.assign_attr(this.clone(), "tarinfo", tarinfo.clone())?;
    let name = interp.get_attr(&tarinfo, "name")?;
    let name_repr = repr_of(interp, &name)?;
    let msg = format!("member {name_repr} has an absolute path");
    interp.assign_attr(this, "args", Value::tuple(vec![Value::string(msg)]))?;
    Ok(Value::none())
}

pub(super) fn outside_destination_error_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_EXC_TWO, args)?;
    let this = b.take_or_none(0);
    let tarinfo = b.take_or_none(1);
    let path = b.take_or_none(2);
    interp.assign_attr(this.clone(), "tarinfo", tarinfo.clone())?;
    interp.assign_attr(this.clone(), "_path", path.clone())?;
    let name = interp.get_attr(&tarinfo, "name")?;
    let name_repr = repr_of(interp, &name)?;
    let path_repr = repr_of(interp, &path)?;
    let msg =
        format!("{name_repr} would be extracted to {path_repr}, which is outside the destination");
    interp.assign_attr(this, "args", Value::tuple(vec![Value::string(msg)]))?;
    Ok(Value::none())
}

pub(super) fn special_file_error_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_EXC_ONE, args)?;
    let this = b.take_or_none(0);
    let tarinfo = b.take_or_none(1);
    interp.assign_attr(this.clone(), "tarinfo", tarinfo.clone())?;
    let name = interp.get_attr(&tarinfo, "name")?;
    let name_repr = repr_of(interp, &name)?;
    let msg = format!("{name_repr} is a special file");
    interp.assign_attr(this, "args", Value::tuple(vec![Value::string(msg)]))?;
    Ok(Value::none())
}

pub(super) fn absolute_link_error_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_EXC_ONE, args)?;
    let this = b.take_or_none(0);
    let tarinfo = b.take_or_none(1);
    interp.assign_attr(this.clone(), "tarinfo", tarinfo.clone())?;
    let name = interp.get_attr(&tarinfo, "name")?;
    let name_repr = repr_of(interp, &name)?;
    let msg = format!("{name_repr} is a link to an absolute path");
    interp.assign_attr(this, "args", Value::tuple(vec![Value::string(msg)]))?;
    Ok(Value::none())
}

pub(super) fn link_outside_destination_error_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_EXC_TWO, args)?;
    let this = b.take_or_none(0);
    let tarinfo = b.take_or_none(1);
    let path = b.take_or_none(2);
    interp.assign_attr(this.clone(), "tarinfo", tarinfo.clone())?;
    interp.assign_attr(this.clone(), "_path", path.clone())?;
    let name = interp.get_attr(&tarinfo, "name")?;
    let name_repr = repr_of(interp, &name)?;
    let path_repr = repr_of(interp, &path)?;
    let msg = format!("{name_repr} would link to {path_repr}, which is outside the destination");
    interp.assign_attr(this, "args", Value::tuple(vec![Value::string(msg)]))?;
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// Core PEP 706 filter logic matching CPython 3.12.3 lines 755-831
// ---------------------------------------------------------------------------

fn get_filtered_attrs_vec(
    interp: &mut Interpreter,
    member: &Value,
    dest_path: &Value,
    for_data: bool,
) -> Result<Vec<(String, Value)>> {
    let mut new_attrs: Vec<(String, Value)> = Vec::new();
    let name_val = interp.get_attr(member, "name")?;
    let mut name = str_text(&name_val).unwrap_or_default();

    let dest_str = fspath_to_str(interp, dest_path)?;
    let dest_real_val = os_path_call(interp, "realpath", &[Value::string(dest_str)])?;
    let dest_real = str_text(&dest_real_val).unwrap_or_default();
    let sep = os_sep(interp)?;

    // Strip leading '/' (tar's directory separator) and os.sep from filenames.
    if name.starts_with('/') || (!sep.is_empty() && name.starts_with(&sep)) {
        let path_val = interp.get_attr(member, "path")?;
        let path_s = str_text(&path_val).unwrap_or_default();
        let stripped = path_s
            .trim_start_matches(|c: char| c == '/' || sep.chars().any(|sc| sc == c))
            .to_string();
        name = stripped.clone();
        new_attrs.push(("name".to_string(), Value::string(stripped)));
    }

    let is_abs_val = os_path_call(interp, "isabs", &[Value::string(name.clone())])?;
    if truthy(interp, &is_abs_val)? {
        return Err(raise_mod_exc(
            interp,
            "AbsolutePathError",
            std::slice::from_ref(member),
        ));
    }

    // Ensure we stay inside the destination directory.
    let joined = os_path_call(
        interp,
        "join",
        &[
            Value::string(dest_real.clone()),
            Value::string(name.clone()),
        ],
    )?;
    let target_path_val = os_path_call(interp, "realpath", &[joined])?;
    let common_val = os_path_call(
        interp,
        "commonpath",
        &[Value::list(vec![
            target_path_val.clone(),
            Value::string(dest_real.clone()),
        ])],
    )?;
    let common = str_text(&common_val).unwrap_or_default();
    if common != dest_real {
        return Err(raise_mod_exc(
            interp,
            "OutsideDestinationError",
            &[member.clone(), target_path_val],
        ));
    }

    // Limit permissions (no high bits, and go-w).
    let mode_val = interp.get_attr(member, "mode")?;
    if !mode_val.is_none() {
        let orig_mode = int_i64(&mode_val).unwrap_or(0);
        let mut mode_opt: Option<i64> = Some(orig_mode & 0o755);
        if for_data {
            let is_reg = method_truthy(interp, member, "isreg", &[])?;
            let is_lnk = method_truthy(interp, member, "islnk", &[])?;
            let is_dir = method_truthy(interp, member, "isdir", &[])?;
            let is_sym = method_truthy(interp, member, "issym", &[])?;
            if is_reg || is_lnk {
                let mut m = mode_opt.unwrap();
                if (m & 0o100) == 0 {
                    // Clear executable bits if not executable by user
                    m &= !0o111;
                }
                // Ensure owner can read & write
                m |= 0o600;
                mode_opt = Some(m);
            } else if is_dir || is_sym {
                // Ignore mode for directories & symlinks
                mode_opt = None;
            } else {
                // Reject special files
                return Err(raise_mod_exc(
                    interp,
                    "SpecialFileError",
                    std::slice::from_ref(member),
                ));
            }
        }
        match mode_opt {
            Some(m) if m != orig_mode => {
                new_attrs.push(("mode".to_string(), Value::int(m)));
            }
            None => {
                new_attrs.push(("mode".to_string(), Value::none()));
            }
            _ => {}
        }
    }

    if for_data {
        // Ignore ownership for 'data'
        for attr in ["uid", "gid", "uname", "gname"] {
            let val = interp.get_attr(member, attr)?;
            if !val.is_none() {
                new_attrs.push((attr.to_string(), Value::none()));
            }
        }

        // Check link destination for 'data'
        let is_lnk = method_truthy(interp, member, "islnk", &[])?;
        let is_sym = method_truthy(interp, member, "issym", &[])?;
        if is_lnk || is_sym {
            let linkname_val = interp.get_attr(member, "linkname")?;
            let is_link_abs = os_path_call(interp, "isabs", std::slice::from_ref(&linkname_val))?;
            if truthy(interp, &is_link_abs)? {
                return Err(raise_mod_exc(
                    interp,
                    "AbsoluteLinkError",
                    std::slice::from_ref(member),
                ));
            }
            let joined_link = if is_sym {
                let dir = os_path_call(interp, "dirname", &[Value::string(name)])?;
                os_path_call(
                    interp,
                    "join",
                    &[Value::string(dest_real.clone()), dir, linkname_val],
                )?
            } else {
                os_path_call(
                    interp,
                    "join",
                    &[Value::string(dest_real.clone()), linkname_val],
                )?
            };
            let link_target_val = os_path_call(interp, "realpath", &[joined_link])?;
            let link_common_val = os_path_call(
                interp,
                "commonpath",
                &[Value::list(vec![
                    link_target_val.clone(),
                    Value::string(dest_real.clone()),
                ])],
            )?;
            let link_common = str_text(&link_common_val).unwrap_or_default();
            if link_common != dest_real {
                return Err(raise_mod_exc(
                    interp,
                    "LinkOutsideDestinationError",
                    &[member.clone(), link_target_val],
                ));
            }
        }
    }

    Ok(new_attrs)
}

fn apply_filter(
    interp: &mut Interpreter,
    member: Value,
    dest_path: &Value,
    for_data: bool,
) -> Result<Value> {
    let mut new_attrs = get_filtered_attrs_vec(interp, &member, dest_path, for_data)?;
    if new_attrs.is_empty() {
        return Ok(member);
    }
    new_attrs.push(("deep".to_string(), Value::bool_(false)));
    let replace_fn = interp.get_attr(&member, "replace")?;
    call_expanded(interp, replace_fn, &[], &new_attrs)
}

// ---------------------------------------------------------------------------
// Python entry points
// ---------------------------------------------------------------------------

pub(super) fn get_filtered_attrs_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_GET_FILTERED_ATTRS, args)?;
    let member = b.take_or_none(0);
    let dest_path = b.take_or_none(1);
    let for_data_val = b.take_or(2, || Value::bool_(true));
    let for_data = truthy(interp, &for_data_val)?;
    let attrs = get_filtered_attrs_vec(interp, &member, &dest_path, for_data)?;
    let dict = Value::dict(crate::value::PyDict::default());
    for (k, v) in attrs {
        dict.dict_insert(crate::value::PyKey::str_from(k), v)?;
    }
    Ok(dict)
}

pub(super) fn fully_trusted_filter_entry(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_FILTER, args)?;
    let member = b.take_or_none(0);
    let _dest_path = b.take_or_none(1);
    Ok(member)
}

pub(super) fn tar_filter_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_FILTER, args)?;
    let member = b.take_or_none(0);
    let dest_path = b.take_or_none(1);
    apply_filter(interp, member, &dest_path, false)
}

pub(super) fn data_filter_entry(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_FILTER, args)?;
    let member = b.take_or_none(0);
    let dest_path = b.take_or_none(1);
    apply_filter(interp, member, &dest_path, true)
}
