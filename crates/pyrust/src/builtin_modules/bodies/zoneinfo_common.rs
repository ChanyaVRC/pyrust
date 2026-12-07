// `zoneinfo._common` — 100% native-Rust port of CPython 3.12.3's
// `Lib/zoneinfo/_common.py` (issue #3975).
//
// Re-exports exact `ZoneInfoNotFoundError` from `zoneinfo` and provides
// `_TZifHeader`, `load_tzdata`, and `load_data`.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn read_exact_bytes(interp: &mut Interpreter, fobj: &Value, n: usize) -> Result<Vec<u8>> {
    let read_fn = interp.get_attr(fobj, "read")?;
    let chunk = call_pos(interp, read_fn, &[Value::int(n as i64)])?;
    match chunk.kind() {
        ValueKind::Bytes(b) => Ok(b.to_vec()),
        _ => Err(PyError::named("TypeError", "fobj.read() must return bytes")),
    }
}

fn read_all_bytes(interp: &mut Interpreter, fobj: &Value) -> Result<Vec<u8>> {
    let read_fn = interp.get_attr(fobj, "read")?;
    let chunk = call_pos(interp, read_fn, &[])?;
    match chunk.kind() {
        ValueKind::Bytes(b) => Ok(b.to_vec()),
        _ => Err(PyError::named("TypeError", "fobj.read() must return bytes")),
    }
}

fn parse_be_i32(b: &[u8]) -> i32 {
    i32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn parse_be_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn parse_be_i64(b: &[u8]) -> i64 {
    i64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let struct_mod = interp.load_module("struct")?;
    let zi_mod = interp.load_module("zoneinfo")?;
    let not_found = interp.get_attr(&zi_mod, "ZoneInfoNotFoundError")?;

    let mut m = module.borrow_mut();
    m.insert_attr("struct".to_string(), struct_mod);
    m.insert_attr("ZoneInfoNotFoundError".to_string(), not_found);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("zoneinfo"),
    }

    class _TZifHeader {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            version: PyValue,
            isutcnt: PyValue,
            isstdcnt: PyValue,
            leapcnt: PyValue,
            timecnt: PyValue,
            typecnt: PyValue,
            charcnt: PyValue,
        ) -> Result<Value> {
            for (k, v) in [
                ("version", version.0),
                ("isutcnt", isutcnt.0),
                ("isstdcnt", isstdcnt.0),
                ("leapcnt", leapcnt.0),
                ("timecnt", timecnt.0),
                ("typecnt", typecnt.0),
                ("charcnt", charcnt.0),
            ] {
                _interp.assign_attr(self_val.0.clone(), k, v)?;
            }
            Ok(Value::none())
        }

        #[classmethod]
        fn from_file(
            #[positional_only] cls: PyValueRef<'_>,
            stream: PyValue,
        ) -> Result<Value> {
            let buf = read_exact_bytes(_interp, &stream.0, 44)?;
            if buf.len() < 44 || &buf[0..4] != b"TZif" {
                return Err(PyError::named("ValueError", "Invalid TZif file: magic not found"));
            }
            let version: i64 = match buf[4] {
                0 => 1,
                b'2' => 2,
                b'3' => 3,
                b'4' => 4,
                _ => {
                    return Err(PyError::named(
                        "ValueError",
                        format!("Unsupported TZif version: {}", buf[4] as char),
                    ));
                }
            };
            let isutcnt = i64::from(parse_be_i32(&buf[20..24]));
            let isstdcnt = i64::from(parse_be_i32(&buf[24..28]));
            let leapcnt = i64::from(parse_be_i32(&buf[28..32]));
            let timecnt = i64::from(parse_be_i32(&buf[32..36]));
            let typecnt = i64::from(parse_be_i32(&buf[36..40]));
            let charcnt = i64::from(parse_be_i32(&buf[40..44]));
            call_pos(
                _interp,
                cls.0.clone(),
                &[
                    Value::int(version),
                    Value::int(isutcnt),
                    Value::int(isstdcnt),
                    Value::int(leapcnt),
                    Value::int(timecnt),
                    Value::int(typecnt),
                    Value::int(charcnt),
                ],
            )
        }
    }

    fn load_tzdata(key: PyStr<'_>) -> Result<Value> {
        let components: Vec<&str> = key.0.split('/').collect();
        let (resource_name, prefix) = match components.split_last() {
            Some((last, rest)) => (*last, rest),
            None => ("", &[][..]),
        };
        let mut pkg_parts = vec!["tzdata.zoneinfo"];
        pkg_parts.extend_from_slice(prefix);
        let package_name = pkg_parts.join(".");

        let res_mod = _interp.load_module("importlib.resources")?;
        let files_fn = _interp.get_attr(&res_mod, "files")?;
        let attempt = (|| -> Result<Value> {
            let root = call_pos(_interp, files_fn, &[Value::string(&package_name)])?;
            let joinpath = _interp.get_attr(&root, "joinpath")?;
            let target = call_pos(_interp, joinpath, &[Value::string(resource_name)])?;
            let open_fn = _interp.get_attr(&target, "open")?;
            call_pos(_interp, open_fn, &[Value::string("rb")])
        })();
        match attempt {
            Ok(v) => Ok(v),
            Err(_) => {
                let zi_mod = _interp.load_module("zoneinfo")?;
                let exc_cls = _interp.get_attr(&zi_mod, "ZoneInfoNotFoundError")?;
                let exc = call_pos(
                    _interp,
                    exc_cls,
                    &[Value::string(format!("No time zone found with key {}", &*key.0))],
                )?;
                Err(PyError::raised(exc))
            }
        }
    }

    fn load_data(fobj: PyValue) -> Result<Value> {
        let common_mod = _interp.load_module("zoneinfo._common")?;
        let hdr_cls = _interp.get_attr(&common_mod, "_TZifHeader")?;
        let from_file = _interp.get_attr(&hdr_cls, "from_file")?;
        let mut header = call_pos(_interp, from_file.clone(), std::slice::from_ref(&fobj.0))?;
        let version = _interp.get_attr(&header, "version")?.as_int().unwrap_or(1);

        let time_size: usize;
        if version == 1 {
            time_size = 4;
        } else {
            time_size = 8;
            let timecnt = _interp.get_attr(&header, "timecnt")?.as_int().unwrap_or(0) as usize;
            let typecnt = _interp.get_attr(&header, "typecnt")?.as_int().unwrap_or(0) as usize;
            let charcnt = _interp.get_attr(&header, "charcnt")?.as_int().unwrap_or(0) as usize;
            let leapcnt = _interp.get_attr(&header, "leapcnt")?.as_int().unwrap_or(0) as usize;
            let isstdcnt = _interp.get_attr(&header, "isstdcnt")?.as_int().unwrap_or(0) as usize;
            let isutcnt = _interp.get_attr(&header, "isutcnt")?.as_int().unwrap_or(0) as usize;
            let skip_bytes = timecnt * 5 + typecnt * 6 + charcnt + leapcnt * 8 + isstdcnt + isutcnt;
            let _ = read_exact_bytes(_interp, &fobj.0, skip_bytes)?;
            header = call_pos(_interp, from_file, std::slice::from_ref(&fobj.0))?;
        }

        let timecnt = _interp.get_attr(&header, "timecnt")?.as_int().unwrap_or(0) as usize;
        let typecnt = _interp.get_attr(&header, "typecnt")?.as_int().unwrap_or(0) as usize;
        let charcnt = _interp.get_attr(&header, "charcnt")?.as_int().unwrap_or(0) as usize;
        let leapcnt = _interp.get_attr(&header, "leapcnt")?.as_int().unwrap_or(0) as usize;
        let isstdcnt = _interp.get_attr(&header, "isstdcnt")?.as_int().unwrap_or(0) as usize;
        let isutcnt = _interp.get_attr(&header, "isutcnt")?.as_int().unwrap_or(0) as usize;

        let trans_bytes = read_exact_bytes(_interp, &fobj.0, timecnt * time_size)?;
        let mut trans_list_utc: Vec<Value> = Vec::with_capacity(timecnt);
        for i in 0..timecnt {
            let off = i * time_size;
            let t = if time_size == 4 {
                i64::from(parse_be_i32(&trans_bytes[off..off + 4]))
            } else {
                parse_be_i64(&trans_bytes[off..off + 8])
            };
            trans_list_utc.push(Value::int(t));
        }

        let idx_bytes = read_exact_bytes(_interp, &fobj.0, timecnt)?;
        let trans_idx: Vec<Value> = idx_bytes.iter().map(|&b| Value::int(i64::from(b))).collect();

        let mut utcoff_list: Vec<Value> = Vec::with_capacity(typecnt);
        let mut isdst_list: Vec<bool> = Vec::with_capacity(typecnt);
        let mut abbr_idx: Vec<usize> = Vec::with_capacity(typecnt);
        let ttinfo_bytes = read_exact_bytes(_interp, &fobj.0, typecnt * 6)?;
        for i in 0..typecnt {
            let off = i * 6;
            let gmtoff = i64::from(parse_be_i32(&ttinfo_bytes[off..off + 4]));
            let isdst = ttinfo_bytes[off + 4] != 0;
            let idx = ttinfo_bytes[off + 5] as usize;
            utcoff_list.push(Value::int(gmtoff));
            isdst_list.push(isdst);
            abbr_idx.push(idx);
        }

        let abbr_bytes = read_exact_bytes(_interp, &fobj.0, charcnt)?;
        let mut tzname_list: Vec<Value> = Vec::with_capacity(typecnt);
        for &idx in &abbr_idx {
            let slice = abbr_bytes.get(idx..).unwrap_or(&[]);
            let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
            let name = String::from_utf8_lossy(&slice[..end]).into_owned();
            tzname_list.push(Value::string(name));
        }

        let skip_tail = leapcnt * (time_size + 4) + isstdcnt + isutcnt;
        let _ = read_exact_bytes(_interp, &fobj.0, skip_tail)?;

        let tz_after = if version >= 2 {
            let rest = read_all_bytes(_interp, &fobj.0)?;
            let trimmed = rest.strip_prefix(b"\n").unwrap_or(&rest);
            let trimmed = trimmed.strip_suffix(b"\n").unwrap_or(trimmed);
            if trimmed.is_empty() {
                Value::none()
            } else {
                Value::bytes(trimmed.to_vec())
            }
        } else {
            Value::none()
        };

        // Compute dstoff list (0 for standard time; difference from nearest std offset for DST).
        let mut dstoff_list: Vec<Value> = vec![Value::int(0); typecnt];
        let utcoff_i64: Vec<i64> = utcoff_list
            .iter()
            .map(|v| v.as_int().unwrap_or(0))
            .collect();
        let mut std_off: Option<i64> = None;
        for (i, &isdst) in isdst_list.iter().enumerate() {
            if !isdst {
                std_off = Some(utcoff_i64[i]);
                break;
            }
        }
        for (i, &isdst) in isdst_list.iter().enumerate() {
            if isdst {
                let d = std_off.map(|s| utcoff_i64[i] - s).unwrap_or(3600);
                dstoff_list[i] = Value::int(d);
            }
        }

        let _ = parse_be_u32;
        Ok(Value::tuple(vec![
            Value::tuple(trans_idx),
            Value::tuple(trans_list_utc),
            Value::tuple(utcoff_list),
            Value::tuple(dstoff_list),
            Value::tuple(tzname_list),
            tz_after,
        ]))
    }
}
