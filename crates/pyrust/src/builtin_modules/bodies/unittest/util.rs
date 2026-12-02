//! Native Rust implementation of `unittest.util`.

use crate::error::Result;
use crate::interpreter::Interpreter;
use crate::value::Value;

use super::support::{
    call, getattr_opt, method, py_eq, py_gt, py_lt, repr_of, str_of, try_catch, with_state,
};

pub(super) const MAX_LENGTH: usize = 80;
pub(super) const PLACEHOLDER_LEN: usize = 12;
pub(super) const MIN_BEGIN_LEN: usize = 5;
pub(super) const MIN_END_LEN: usize = 5;
pub(super) const MIN_COMMON_LEN: usize = 5;
pub(super) const MIN_DIFF_LEN: usize =
    MAX_LENGTH - (MIN_BEGIN_LEN + PLACEHOLDER_LEN + MIN_COMMON_LEN + PLACEHOLDER_LEN + MIN_END_LEN);

/// Character-safe string shortening matching `unittest.util._shorten`.
pub(super) fn shorten_str(s: &str, prefixlen: usize, suffixlen: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    let total = chars.len();
    let skip = total as isize - prefixlen as isize - suffixlen as isize;
    if skip > PLACEHOLDER_LEN as isize {
        let prefix: String = chars[..prefixlen.min(total)].iter().collect();
        let suffix_start = total.saturating_sub(suffixlen);
        let suffix: String = chars[suffix_start..].iter().collect();
        format!("{prefix}[{skip} chars]{suffix}")
    } else {
        s.to_string()
    }
}

pub(super) fn py_shorten(s: &str, prefixlen: i64, suffixlen: i64) -> String {
    let chars: Vec<char> = s.chars().collect();
    let total = chars.len() as isize;
    let skip = total - prefixlen as isize - suffixlen as isize;
    if skip > PLACEHOLDER_LEN as isize {
        let p = prefixlen.max(0) as usize;
        let p = p.min(chars.len());
        let suffix_start = (total - suffixlen as isize).max(0) as usize;
        let suffix_start = suffix_start.min(chars.len());
        let prefix: String = chars[..p].iter().collect();
        let suffix: String = chars[suffix_start..].iter().collect();
        format!("{prefix}[{skip} chars]{suffix}")
    } else {
        s.to_string()
    }
}

/// `unittest.util.safe_repr(obj, short=False)`.
pub(super) fn safe_repr_str(interp: &mut Interpreter, obj: &Value, short: bool) -> Result<String> {
    let result = match try_catch(interp, |interp| repr_of(interp, obj))? {
        Ok(s) => s,
        Err(caught) => {
            if caught.is_exception() {
                caught.leave();
                let obj_cls = super::support::primitive_type("object")?;
                let obj_repr = interp.get_attr(&obj_cls, "__repr__")?;
                let r = call(interp, obj_repr, std::slice::from_ref(obj))?;
                str_of(interp, &r)?
            } else {
                return Err(caught.reraise());
            }
        }
    };
    if !short || result.chars().count() < MAX_LENGTH {
        return Ok(result);
    }
    let truncated: String = result.chars().take(MAX_LENGTH).collect();
    Ok(format!("{truncated} [truncated]..."))
}

/// Longest common character prefix of a slice of strings (equivalent to `os.path.commonprefix`).
fn common_char_prefix(strings: &[String]) -> String {
    let Some(first) = strings.first() else {
        return String::new();
    };
    let mut prefix: Vec<char> = first.chars().collect();
    for s in &strings[1..] {
        let mut matched = 0usize;
        for (a, b) in prefix.iter().zip(s.chars()) {
            if *a == b {
                matched += 1;
            } else {
                break;
            }
        }
        prefix.truncate(matched);
        if prefix.is_empty() {
            break;
        }
    }
    prefix.into_iter().collect()
}

/// `unittest.util._common_shorten_repr(*args)` returning Rust `Vec<String>`.
pub(super) fn common_shorten_repr_vec(
    interp: &mut Interpreter,
    args: &[Value],
) -> Result<Vec<String>> {
    if args.is_empty() {
        return Ok(Vec::new());
    }
    let mut reprs = Vec::with_capacity(args.len());
    let mut maxlen = 0usize;
    for a in args {
        let r = safe_repr_str(interp, a, false)?;
        let len = r.chars().count();
        if len > maxlen {
            maxlen = len;
        }
        reprs.push(r);
    }
    if maxlen <= MAX_LENGTH {
        return Ok(reprs);
    }

    let prefix = common_char_prefix(&reprs);
    let prefixlen = prefix.chars().count();

    let common_len = MAX_LENGTH as isize
        - (maxlen as isize - prefixlen as isize
            + MIN_BEGIN_LEN as isize
            + PLACEHOLDER_LEN as isize);
    if common_len > MIN_COMMON_LEN as isize {
        let short_prefix = shorten_str(&prefix, MIN_BEGIN_LEN, common_len as usize);
        return Ok(reprs
            .into_iter()
            .map(|s| {
                let tail: String = s.chars().skip(prefixlen).collect();
                format!("{short_prefix}{tail}")
            })
            .collect());
    }

    let short_prefix = shorten_str(&prefix, MIN_BEGIN_LEN, MIN_COMMON_LEN);
    Ok(reprs
        .into_iter()
        .map(|s| {
            let tail: String = s.chars().skip(prefixlen).collect();
            let short_tail = shorten_str(&tail, MIN_DIFF_LEN, MIN_END_LEN);
            format!("{short_prefix}{short_tail}")
        })
        .collect())
}

pub(super) fn common_shorten_repr_pair(
    interp: &mut Interpreter,
    first: &Value,
    second: &Value,
) -> Result<(String, String)> {
    let mut v = common_shorten_repr_vec(interp, &[first.clone(), second.clone()])?;
    let b = v.pop().unwrap_or_default();
    let a = v.pop().unwrap_or_default();
    Ok((a, b))
}

/// `unittest.util.strclass(cls)`.
pub(super) fn strclass_str(interp: &mut Interpreter, cls: &Value) -> Result<String> {
    let module = interp.get_attr(cls, "__module__")?;
    let qualname = interp.get_attr(cls, "__qualname__")?;
    let m = str_of(interp, &module)?;
    let q = str_of(interp, &qualname)?;
    Ok(format!("{m}.{q}"))
}

/// `unittest.util.sorted_list_difference(expected, actual)`.
pub(super) fn sorted_list_difference(
    interp: &mut Interpreter,
    expected: &Value,
    actual: &Value,
) -> Result<Value> {
    let exp_items = interp.collect_iterable(expected)?;
    let act_items = interp.collect_iterable(actual)?;
    let mut i = 0usize;
    let mut j = 0usize;
    let mut missing = Vec::new();
    let mut unexpected = Vec::new();
    while i < exp_items.len() && j < act_items.len() {
        let e = &exp_items[i];
        let a = &act_items[j];
        if py_lt(interp, e, a)? {
            missing.push(e.clone());
            i += 1;
            while i < exp_items.len() && py_eq(interp, &exp_items[i], e)? {
                i += 1;
            }
        } else if py_gt(interp, e, a)? {
            unexpected.push(a.clone());
            j += 1;
            while j < act_items.len() && py_eq(interp, &act_items[j], a)? {
                j += 1;
            }
        } else {
            i += 1;
            while i < exp_items.len() && py_eq(interp, &exp_items[i], e)? {
                i += 1;
            }
            j += 1;
            while j < act_items.len() && py_eq(interp, &act_items[j], a)? {
                j += 1;
            }
        }
    }
    missing.extend(exp_items[i..].iter().cloned());
    unexpected.extend(act_items[j..].iter().cloned());
    Ok(Value::tuple(vec![
        Value::list(missing),
        Value::list(unexpected),
    ]))
}

/// `unittest.util.unorderable_list_difference(expected, actual)`.
/// Mutates `expected` and `actual` in place (exact CPython semantics).
pub(super) fn unorderable_list_difference(
    interp: &mut Interpreter,
    expected: &Value,
    actual: &Value,
) -> Result<Value> {
    let mut missing = Vec::new();
    loop {
        if !super::support::truthy(interp, expected)? {
            break;
        }
        let item = method(interp, expected, "pop", &[])?;
        match try_catch(interp, |interp| {
            method(interp, actual, "remove", std::slice::from_ref(&item))
        })? {
            Ok(_) => {}
            Err(caught) if caught.is_builtin("ValueError") => {
                caught.leave();
                missing.push(item);
            }
            Err(caught) => return Err(caught.reraise()),
        }
    }
    Ok(Value::tuple(vec![Value::list(missing), actual.clone()]))
}

/// `unittest.util.three_way_cmp(x, y)`.
pub(super) fn three_way_cmp(interp: &mut Interpreter, x: &Value, y: &Value) -> Result<i64> {
    let gt = i64::from(py_gt(interp, x, y)?);
    let lt = i64::from(py_lt(interp, x, y)?);
    Ok(gt - lt)
}

fn make_mismatch(
    interp: &mut Interpreter,
    cnt_act: usize,
    cnt_exp: usize,
    elem: Value,
) -> Result<Value> {
    let mismatch_cls = with_state(|s| s.mismatch_cls.clone())?;
    call(
        interp,
        mismatch_cls,
        &[Value::int(cnt_act as i64), Value::int(cnt_exp as i64), elem],
    )
}

/// `unittest.util._count_diff_all_purpose(actual, expected)`.
pub(super) fn count_diff_all_purpose(
    interp: &mut Interpreter,
    actual: &Value,
    expected: &Value,
) -> Result<Vec<Value>> {
    let s_vals = interp.collect_iterable(actual)?;
    let t_vals = interp.collect_iterable(expected)?;
    let mut s: Vec<Option<Value>> = s_vals.into_iter().map(Some).collect();
    let mut t: Vec<Option<Value>> = t_vals.into_iter().map(Some).collect();
    let m = s.len();
    let n = t.len();
    let mut result = Vec::new();

    for i in 0..m {
        let Some(elem) = s[i].clone() else {
            continue;
        };
        let mut cnt_s = 0usize;
        let mut cnt_t = 0usize;
        for slot in s.iter_mut().skip(i) {
            if let Some(other) = slot
                && py_eq(interp, other, &elem)?
            {
                cnt_s += 1;
                *slot = None;
            }
        }
        for slot in &mut t {
            if let Some(other) = slot
                && py_eq(interp, other, &elem)?
            {
                cnt_t += 1;
                *slot = None;
            }
        }
        if cnt_s != cnt_t {
            result.push(make_mismatch(interp, cnt_s, cnt_t, elem)?);
        }
    }

    for i in 0..n {
        let Some(elem) = t[i].clone() else {
            continue;
        };
        let mut cnt_t = 0usize;
        for slot in t.iter_mut().skip(i) {
            if let Some(other) = slot
                && py_eq(interp, other, &elem)?
            {
                cnt_t += 1;
                *slot = None;
            }
        }
        result.push(make_mismatch(interp, 0, cnt_t, elem)?);
    }
    Ok(result)
}

/// `unittest.util._count_diff_hashable(actual, expected)`.
pub(super) fn count_diff_hashable(
    interp: &mut Interpreter,
    actual: &Value,
    expected: &Value,
) -> Result<Vec<Value>> {
    let collections_mod = interp.load_module("collections")?;
    let counter_cls = interp.get_attr(&collections_mod, "Counter")?;
    let s = call(interp, counter_cls.clone(), std::slice::from_ref(actual))?;
    let t = call(interp, counter_cls, std::slice::from_ref(expected))?;

    let mut result = Vec::new();
    let s_items_val = method(interp, &s, "items", &[])?;
    let s_items = interp.collect_iterable(&s_items_val)?;
    for pair in s_items {
        let parts = interp.collect_iterable(&pair)?;
        if parts.len() != 2 {
            continue;
        }
        let elem = &parts[0];
        let cnt_s = &parts[1];
        let cnt_t = method(interp, &t, "get", &[elem.clone(), Value::int(0)])?;
        if !py_eq(interp, cnt_s, &cnt_t)? {
            let mismatch_cls = with_state(|st| st.mismatch_cls.clone())?;
            result.push(call(
                interp,
                mismatch_cls,
                &[cnt_s.clone(), cnt_t, elem.clone()],
            )?);
        }
    }
    let t_items_val = method(interp, &t, "items", &[])?;
    let t_items = interp.collect_iterable(&t_items_val)?;
    for pair in t_items {
        let parts = interp.collect_iterable(&pair)?;
        if parts.len() != 2 {
            continue;
        }
        let elem = &parts[0];
        let cnt_t = &parts[1];
        if !super::support::py_contains(interp, elem, &s)? {
            let mismatch_cls = with_state(|st| st.mismatch_cls.clone())?;
            result.push(call(
                interp,
                mismatch_cls,
                &[Value::int(0), cnt_t.clone(), elem.clone()],
            )?);
        }
    }
    Ok(result)
}

/// Helper used by `unittest.case` to safely read `getattr(obj, "__name__", None)`.
pub(super) fn getattr_name_or_str(interp: &mut Interpreter, obj: &Value) -> Result<String> {
    if let Some(name) = getattr_opt(interp, obj, "__name__")? {
        return str_of(interp, &name);
    }
    str_of(interp, obj)
}
