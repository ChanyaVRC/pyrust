//! `ZipInfo` class matching CPython 3.12.3 `zipfile.ZipInfo`.

use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::format::pack_local_header;
use super::support::{
    BZIP2_VERSION, DEFAULT_VERSION, LZMA_VERSION, MASK_USE_DATA_DESCRIPTOR, MASK_UTF_FILENAME,
    S_IFDIR, S_IFMT, ZIP_BZIP2, ZIP_DEFLATED, ZIP_LZMA, ZIP_STORED, ZIP64_LIMIT, ZIP64_VERSION,
    bad_zip_file, call, compressor_name, date_time_tuple_from_val, encode_dos_date_time,
    fspath_str, get_attr_bytes, get_attr_i64, get_attr_str, get_attr_u64, int_i64, make_dt_tuple,
    method, repr_of, sanitize_filename, set_attr, str_text, truthy, type_error, u64_to_value,
    value_error, warn_msg,
};

const SIG_INIT: Sig = Sig {
    qualname: "ZipInfo.__init__",
    params: &["self", "filename", "date_time"],
    defaults: 2,
    kwonly: &[],
    var_kw: false,
};

const SIG_REPR: Sig = Sig {
    qualname: "ZipInfo.__repr__",
    params: &["self"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_IS_DIR: Sig = Sig {
    qualname: "ZipInfo.is_dir",
    params: &["self"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_FILE_HEADER: Sig = Sig {
    qualname: "ZipInfo.FileHeader",
    params: &["self", "zip64"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

const SIG_ENCODE_FILENAME_FLAGS: Sig = Sig {
    qualname: "ZipInfo._encodeFilenameFlags",
    params: &["self"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_DECODE_EXTRA: Sig = Sig {
    qualname: "ZipInfo._decodeExtra",
    params: &["self", "filename_crc"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

const SIG_FROM_FILE: Sig = Sig {
    qualname: "ZipInfo.from_file",
    params: &["cls", "filename", "arcname"],
    defaults: 1,
    kwonly: &["strict_timestamps"],
    var_kw: false,
};

pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_INIT, args)?;
    let self_val = b.take_or_none(0);
    let filename_val = b.take_or(1, || Value::string("NoName"));
    let dt_val = b.take_or(2, || make_dt_tuple((1980, 1, 1, 0, 0, 0)));

    let orig_filename =
        str_text(&filename_val).ok_or_else(|| type_error("filename must be a str"))?;
    let dt = date_time_tuple_from_val(interp, &dt_val)?;
    if dt.0 < 1980 {
        return Err(value_error("ZIP does not support timestamps before 1980"));
    }

    let clean_name = sanitize_filename(&orig_filename);
    let create_system = if cfg!(windows) { 0 } else { 3 };

    set_attr(
        interp,
        &self_val,
        "orig_filename",
        Value::string(orig_filename),
    )?;
    set_attr(interp, &self_val, "filename", Value::string(clean_name))?;
    set_attr(interp, &self_val, "date_time", dt_val)?;
    set_attr(interp, &self_val, "compress_type", Value::int(ZIP_STORED))?;
    set_attr(interp, &self_val, "_compresslevel", Value::none())?;
    set_attr(interp, &self_val, "comment", Value::bytes(Vec::new()))?;
    set_attr(interp, &self_val, "extra", Value::bytes(Vec::new()))?;
    set_attr(
        interp,
        &self_val,
        "create_system",
        Value::int(create_system),
    )?;
    set_attr(
        interp,
        &self_val,
        "create_version",
        Value::int(DEFAULT_VERSION),
    )?;
    set_attr(
        interp,
        &self_val,
        "extract_version",
        Value::int(DEFAULT_VERSION),
    )?;
    set_attr(interp, &self_val, "reserved", Value::int(0))?;
    set_attr(interp, &self_val, "flag_bits", Value::int(0))?;
    set_attr(interp, &self_val, "volume", Value::int(0))?;
    set_attr(interp, &self_val, "internal_attr", Value::int(0))?;
    set_attr(interp, &self_val, "external_attr", Value::int(0))?;
    set_attr(interp, &self_val, "header_offset", Value::int(0))?;
    set_attr(interp, &self_val, "CRC", Value::int(0))?;
    set_attr(interp, &self_val, "compress_size", Value::int(0))?;
    set_attr(interp, &self_val, "file_size", Value::int(0))?;
    set_attr(interp, &self_val, "_raw_time", Value::int(0))?;
    set_attr(interp, &self_val, "_end_offset", Value::none())?;
    Ok(Value::none())
}

pub(super) fn is_dir_bool(interp: &mut Interpreter, zinfo: &Value) -> Result<bool> {
    let fname = get_attr_str(interp, zinfo, "filename")?;
    if fname.ends_with('/') {
        return Ok(true);
    }
    if cfg!(windows) && fname.ends_with('\\') {
        return Ok(true);
    }
    Ok(false)
}

pub(super) fn is_dir(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_IS_DIR, args)?;
    let self_val = b.take_or_none(0);
    Ok(Value::bool_(is_dir_bool(interp, &self_val)?))
}

pub(super) fn repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_REPR, args)?;
    let self_val = b.take_or_none(0);

    let cls = interp.get_attr(&self_val, "__class__")?;
    let cls_name = get_attr_str(interp, &cls, "__name__")?;
    let fname_val = interp.get_attr(&self_val, "filename")?;
    let fname_repr = repr_of(interp, &fname_val)?;
    let compress_type = get_attr_i64(interp, &self_val, "compress_type")?;
    let external_attr = get_attr_u64(interp, &self_val, "external_attr")?;
    let file_size = get_attr_u64(interp, &self_val, "file_size")?;
    let compress_size = get_attr_u64(interp, &self_val, "compress_size")?;

    let mut out = format!("<{cls_name} filename={fname_repr}");
    if compress_type != ZIP_STORED {
        match compressor_name(compress_type) {
            Some(name) => out.push_str(&format!(" compress_type={name}")),
            None => out.push_str(&format!(" compress_type={compress_type}")),
        }
    }

    let hi = external_attr >> 16;
    let lo = external_attr & 0xFFFF;
    if hi != 0
        && let Ok(stat_mod) = interp.load_module("stat")
        && let Ok(fm) = method(interp, &stat_mod, "filemode", &[u64_to_value(hi)])
        && let Ok(fm_repr) = repr_of(interp, &fm)
    {
        out.push_str(&format!(" filemode={fm_repr}"));
    }
    if lo != 0 {
        out.push_str(&format!(" external_attr={lo:#x}"));
    }

    let isdir = is_dir_bool(interp, &self_val)?;
    if !isdir || file_size != 0 {
        out.push_str(&format!(" file_size={file_size}"));
    }
    if (!isdir || compress_size != 0) && (compress_type != ZIP_STORED || file_size != compress_size)
    {
        out.push_str(&format!(" compress_size={compress_size}"));
    }
    out.push('>');
    Ok(Value::string(out))
}

pub(super) fn encode_filename_flags_raw(
    interp: &mut Interpreter,
    zinfo: &Value,
) -> Result<(Vec<u8>, u16)> {
    let fname = get_attr_str(interp, zinfo, "filename")?;
    let flag_bits = get_attr_i64(interp, zinfo, "flag_bits")? as u16;
    if fname.is_ascii() {
        Ok((fname.into_bytes(), flag_bits))
    } else {
        Ok((fname.into_bytes(), flag_bits | MASK_UTF_FILENAME))
    }
}

pub(super) fn encode_filename_flags(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_ENCODE_FILENAME_FLAGS, args)?;
    let self_val = b.take_or_none(0);
    let (fname_bytes, flags) = encode_filename_flags_raw(interp, &self_val)?;
    Ok(Value::tuple(vec![
        Value::bytes(fname_bytes),
        Value::int(i64::from(flags)),
    ]))
}

pub(super) fn decode_extra_impl(
    interp: &mut Interpreter,
    zinfo: &Value,
    filename_crc: Option<u32>,
) -> Result<()> {
    let extra = get_attr_bytes(interp, zinfo, "extra")?;
    let mut file_size = get_attr_u64(interp, zinfo, "file_size")?;
    let mut compress_size = get_attr_u64(interp, zinfo, "compress_size")?;
    let mut header_offset = get_attr_u64(interp, zinfo, "header_offset")?;

    let mut pos = 0;
    let n = extra.len();
    while pos + 4 <= n {
        let tp = u16::from_le_bytes([extra[pos], extra[pos + 1]]);
        let ln = u16::from_le_bytes([extra[pos + 2], extra[pos + 3]]) as usize;
        if pos + 4 + ln > n {
            return Err(bad_zip_file(
                interp,
                format!("Corrupt extra field {tp:04x} (size={ln})"),
            ));
        }
        let data = &extra[pos + 4..pos + 4 + ln];
        if tp == 0x0001 {
            let mut idx = 0;
            if file_size == 0xFFFF_FFFF || file_size == 0xFFFF_FFFF_FFFF_FFFF {
                if idx + 8 > data.len() {
                    return Err(bad_zip_file(
                        interp,
                        "Corrupt zip64 extra field. File size not found.",
                    ));
                }
                file_size = u64::from_le_bytes(data[idx..idx + 8].try_into().unwrap());
                idx += 8;
            }
            if compress_size == 0xFFFF_FFFF {
                if idx + 8 > data.len() {
                    return Err(bad_zip_file(
                        interp,
                        "Corrupt zip64 extra field. Compress size not found.",
                    ));
                }
                compress_size = u64::from_le_bytes(data[idx..idx + 8].try_into().unwrap());
                idx += 8;
            }
            if header_offset == 0xFFFF_FFFF {
                if idx + 8 > data.len() {
                    return Err(bad_zip_file(
                        interp,
                        "Corrupt zip64 extra field. Header offset not found.",
                    ));
                }
                header_offset = u64::from_le_bytes(data[idx..idx + 8].try_into().unwrap());
            }
        } else if tp == 0x7075
            && let Some(expected_crc) = filename_crc
        {
            if data.len() < 5 {
                return Err(bad_zip_file(
                    interp,
                    "Corrupt unicode path extra field (0x7075)",
                ));
            }
            let up_version = data[0];
            let up_name_crc = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
            if up_version == 1 && up_name_crc == expected_crc {
                let up_name = std::str::from_utf8(&data[5..]).map_err(|_| {
                    bad_zip_file(
                        interp,
                        "Corrupt unicode path extra field (0x7075): invalid utf-8 bytes",
                    )
                })?;
                if !up_name.is_empty() {
                    set_attr(
                        interp,
                        zinfo,
                        "filename",
                        Value::string(sanitize_filename(up_name)),
                    )?;
                } else {
                    warn_msg(interp, "Empty unicode path extra field (0x7075)", 2);
                }
            }
        }
        pos += 4 + ln;
    }

    set_attr(interp, zinfo, "file_size", u64_to_value(file_size))?;
    set_attr(interp, zinfo, "compress_size", u64_to_value(compress_size))?;
    set_attr(interp, zinfo, "header_offset", u64_to_value(header_offset))?;
    Ok(())
}

pub(super) fn decode_extra(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_DECODE_EXTRA, args)?;
    let self_val = b.take_or_none(0);
    let crc_val = b.take_or_none(1);
    let crc = if crc_val.is_none() {
        None
    } else {
        int_i64(&crc_val).map(|n| n as u32)
    };
    decode_extra_impl(interp, &self_val, crc)?;
    Ok(Value::none())
}

pub(super) fn file_header_bytes(
    interp: &mut Interpreter,
    zinfo: &Value,
    zip64_opt: Option<bool>,
) -> Result<Vec<u8>> {
    let dt_val = interp.get_attr(zinfo, "date_time")?;
    let dt = date_time_tuple_from_val(interp, &dt_val)?;
    let (dosdate, dostime) = encode_dos_date_time(dt);

    let flag_bits_orig = get_attr_i64(interp, zinfo, "flag_bits")? as u16;
    let (crc, mut compress_size, mut file_size) = if flag_bits_orig & MASK_USE_DATA_DESCRIPTOR != 0
    {
        (0u32, 0u64, 0u64)
    } else {
        (
            get_attr_u64(interp, zinfo, "CRC")? as u32,
            get_attr_u64(interp, zinfo, "compress_size")?,
            get_attr_u64(interp, zinfo, "file_size")?,
        )
    };

    let mut extra = get_attr_bytes(interp, zinfo, "extra")?;
    let compress_type = get_attr_i64(interp, zinfo, "compress_type")?;
    let mut min_version = 0_i64;

    let use_zip64 =
        zip64_opt.unwrap_or(file_size > ZIP64_LIMIT as u64 || compress_size > ZIP64_LIMIT as u64);
    if use_zip64 {
        extra.extend_from_slice(&1u16.to_le_bytes());
        extra.extend_from_slice(&16u16.to_le_bytes());
        extra.extend_from_slice(&file_size.to_le_bytes());
        extra.extend_from_slice(&compress_size.to_le_bytes());
        file_size = 0xFFFF_FFFF;
        compress_size = 0xFFFF_FFFF;
        min_version = ZIP64_VERSION;
    }

    if compress_type == ZIP_DEFLATED {
        min_version = min_version.max(DEFAULT_VERSION);
    } else if compress_type == ZIP_BZIP2 {
        min_version = min_version.max(BZIP2_VERSION);
    } else if compress_type == ZIP_LZMA {
        min_version = min_version.max(LZMA_VERSION);
    }

    let extract_version = get_attr_i64(interp, zinfo, "extract_version")?.max(min_version);
    let create_version = get_attr_i64(interp, zinfo, "create_version")?.max(min_version);
    set_attr(
        interp,
        zinfo,
        "extract_version",
        Value::int(extract_version),
    )?;
    set_attr(interp, zinfo, "create_version", Value::int(create_version))?;

    let reserved = get_attr_i64(interp, zinfo, "reserved")? as u8;
    let (fname_bytes, flag_bits) = encode_filename_flags_raw(interp, zinfo)?;

    let hdr = pack_local_header(
        extract_version as u8,
        reserved,
        flag_bits,
        compress_type as u16,
        dostime,
        dosdate,
        crc,
        compress_size as u32,
        file_size as u32,
        fname_bytes.len() as u16,
        extra.len() as u16,
    );

    let mut out = Vec::with_capacity(hdr.len() + fname_bytes.len() + extra.len());
    out.extend_from_slice(&hdr);
    out.extend_from_slice(&fname_bytes);
    out.extend_from_slice(&extra);
    Ok(out)
}

pub(super) fn file_header(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FILE_HEADER, args)?;
    let self_val = b.take_or_none(0);
    let zip64_val = b.take_or_none(1);
    let zip64_opt = if zip64_val.is_none() {
        None
    } else {
        Some(truthy(interp, &zip64_val)?)
    };
    let bytes = file_header_bytes(interp, &self_val, zip64_opt)?;
    Ok(Value::bytes(bytes))
}

pub(super) fn from_file(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_FROM_FILE, args)?;
    let cls = b.take_or_none(0);
    let filename_val = b.take_or_none(1);
    let arcname_val = b.take_or_none(2);
    let strict_val = b.take_or(3, || Value::bool_(true));
    let strict_timestamps = truthy(interp, &strict_val)?;

    let path_s = fspath_str(interp, &filename_val)?;
    let os_mod = interp.load_module("os")?;
    let st = method(interp, &os_mod, "stat", &[Value::string(path_s.clone())])?;
    let st_mode = get_attr_i64(interp, &st, "st_mode")?;
    let st_mtime = interp.get_attr(&st, "st_mtime")?;
    let st_size = get_attr_u64(interp, &st, "st_size")?;
    let isdir = (st_mode & S_IFMT) == S_IFDIR;

    let time_mod = interp.load_module("time")?;
    let lt = method(interp, &time_mod, "localtime", &[st_mtime])?;
    let mut dt = date_time_tuple_from_val(interp, &lt)?;
    if !strict_timestamps {
        if dt.0 < 1980 {
            dt = (1980, 1, 1, 0, 0, 0);
        } else if dt.0 > 2107 {
            dt = (2107, 12, 31, 23, 59, 59);
        }
    }

    let raw_arc = if arcname_val.is_none() {
        path_s
    } else {
        fspath_str(interp, &arcname_val)?
    };
    let os_path = interp.get_attr(&os_mod, "path")?;
    let split_res = method(interp, &os_path, "splitdrive", &[Value::string(raw_arc)])?;
    let split_items = interp.collect_iterable(&split_res)?;
    let tail_val = split_items
        .get(1)
        .cloned()
        .unwrap_or_else(|| Value::string(""));
    let normed_val = method(interp, &os_path, "normpath", &[tail_val])?;
    let mut arcname = str_text(&normed_val).unwrap_or_default();
    while arcname.starts_with('/') || arcname.starts_with('\\') {
        arcname.remove(0);
    }
    if std::path::MAIN_SEPARATOR != '/' {
        arcname = arcname.replace(std::path::MAIN_SEPARATOR, "/");
    }
    if isdir && !arcname.ends_with('/') {
        arcname.push('/');
    }

    let zinfo = call(interp, cls, &[Value::string(arcname), make_dt_tuple(dt)])?;
    let mut ext_attr = ((st_mode as u64) & 0xFFFF) << 16;
    if isdir {
        set_attr(interp, &zinfo, "file_size", Value::int(0))?;
        ext_attr |= 0x10;
    } else {
        set_attr(interp, &zinfo, "file_size", u64_to_value(st_size))?;
    }
    set_attr(interp, &zinfo, "external_attr", u64_to_value(ext_attr))?;
    Ok(zinfo)
}
