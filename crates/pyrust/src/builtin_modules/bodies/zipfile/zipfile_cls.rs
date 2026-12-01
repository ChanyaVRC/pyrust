//! `ZipFile`, `PyZipFile`, and CLI `main()` matching CPython 3.12.3 `Lib/zipfile/__init__.py`.

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::zlib::crc32_bytes;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, Value, ValueKind};

use super::compress::check_compression_i64;
use super::format::{
    find_end_rec, pack_central_dir_header, pack_end_central_dir, pack_zip64_end_central_dir,
    pack_zip64_locator, parse_central_dir_header, parse_local_header, strip_extra,
};
use super::streams::{make_zip_ext_file, make_zip_write_file};
use super::support::{
    BZIP2_VERSION, LZMA_VERSION, MASK_COMPRESS_OPTION_1, MASK_COMPRESSED_PATCH, MASK_ENCRYPTED,
    MASK_STRONG_ENCRYPTION, MASK_USE_DATA_DESCRIPTOR, MAX_EXTRACT_VERSION, SIZE_CENTRAL_DIR,
    SIZE_LOCAL_HEADER, SIZE_ZIP64_END_CENTRAL_DIR, SIZE_ZIP64_LOCATOR, ZIP_BZIP2, ZIP_DEFLATED,
    ZIP_FILECOUNT_LIMIT, ZIP_LZMA, ZIP_MAX_COMMENT, ZIP_STORED, ZIP64_LIMIT, ZIP64_VERSION,
    attr_truthy, bad_zip_file, builtin_exc_class, bytes_like, call, call_kw, compare,
    current_localtime_tuple, date_time_tuple_from_val, decode_dos_date_time, decode_filename_bytes,
    encode_dos_date_time, extract_bytes_strict, fspath_str, get_attr_bytes, get_attr_i64,
    get_attr_str, get_attr_u64, getattr_opt, global, global_class, hasattr, int_i64,
    is_instance_of, is_pathlike_or_str, key_error, large_zip_file, make_dt_tuple, method,
    method_kw, method_truthy, not_implemented_error, repr_of, runtime_error, set_attr, str_text,
    truthy, try_except_classes, type_error, u64_to_value, value_error, warn_msg,
};
use super::zipinfo::{
    decode_extra_impl, encode_filename_flags_raw, file_header_bytes, is_dir_bool,
};

// ===========================================================================
// ZipFile signatures
// ===========================================================================

const SIG_ZF_INIT: Sig = Sig {
    qualname: "ZipFile.__init__",
    params: &[
        "self",
        "file",
        "mode",
        "compression",
        "allowZip64",
        "compresslevel",
    ],
    defaults: 4,
    kwonly: &["strict_timestamps", "metadata_encoding"],
    var_kw: false,
};

const SIG_ZF_NOARG: Sig = Sig {
    qualname: "ZipFile",
    params: &["self"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_ZF_EXIT: Sig = Sig {
    qualname: "ZipFile.__exit__",
    params: &["self", "type", "value", "traceback"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_ZF_FPCLOSE: Sig = Sig {
    qualname: "ZipFile._fpclose",
    params: &["self", "fp"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_ZF_PRINTDIR: Sig = Sig {
    qualname: "ZipFile.printdir",
    params: &["self", "file"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

const SIG_ZF_GETINFO: Sig = Sig {
    qualname: "ZipFile.getinfo",
    params: &["self", "name"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_ZF_SETPASSWORD: Sig = Sig {
    qualname: "ZipFile.setpassword",
    params: &["self", "pwd"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_ZF_READ: Sig = Sig {
    qualname: "ZipFile.read",
    params: &["self", "name", "pwd"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

const SIG_ZF_OPEN: Sig = Sig {
    qualname: "ZipFile.open",
    params: &["self", "name", "mode", "pwd"],
    defaults: 2,
    kwonly: &["force_zip64"],
    var_kw: false,
};

const SIG_ZF_OPEN_TO_WRITE: Sig = Sig {
    qualname: "ZipFile._open_to_write",
    params: &["self", "zinfo"],
    defaults: 0,
    kwonly: &["force_zip64"],
    var_kw: false,
};

const SIG_ZF_EXTRACT: Sig = Sig {
    qualname: "ZipFile.extract",
    params: &["self", "member", "path", "pwd"],
    defaults: 2,
    kwonly: &[],
    var_kw: false,
};

const SIG_ZF_EXTRACTALL: Sig = Sig {
    qualname: "ZipFile.extractall",
    params: &["self", "path", "members", "pwd"],
    defaults: 3,
    kwonly: &[],
    var_kw: false,
};

const SIG_ZF_EXTRACT_MEMBER: Sig = Sig {
    qualname: "ZipFile._extract_member",
    params: &["self", "member", "targetpath", "pwd"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_ZF_SANITIZE_WIN: Sig = Sig {
    qualname: "ZipFile._sanitize_windows_name",
    params: &["cls", "arcname", "pathsep"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_ZF_WRITECHECK: Sig = Sig {
    qualname: "ZipFile._writecheck",
    params: &["self", "zinfo"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_ZF_WRITE: Sig = Sig {
    qualname: "ZipFile.write",
    params: &[
        "self",
        "filename",
        "arcname",
        "compress_type",
        "compresslevel",
    ],
    defaults: 3,
    kwonly: &[],
    var_kw: false,
};

const SIG_ZF_WRITESTR: Sig = Sig {
    qualname: "ZipFile.writestr",
    params: &[
        "self",
        "zinfo_or_arcname",
        "data",
        "compress_type",
        "compresslevel",
    ],
    defaults: 2,
    kwonly: &[],
    var_kw: false,
};

const SIG_ZF_MKDIR: Sig = Sig {
    qualname: "ZipFile.mkdir",
    params: &["self", "zinfo_or_directory_name", "mode"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

const SIG_PYZF_INIT: Sig = Sig {
    qualname: "PyZipFile.__init__",
    params: &[
        "self",
        "file",
        "mode",
        "compression",
        "allowZip64",
        "optimize",
    ],
    defaults: 4,
    kwonly: &[],
    var_kw: false,
};

const SIG_PYZF_WRITEPY: Sig = Sig {
    qualname: "PyZipFile.writepy",
    params: &["self", "pathname", "basename", "filterfunc"],
    defaults: 2,
    kwonly: &[],
    var_kw: false,
};

const SIG_PYZF_GET_CODENAME: Sig = Sig {
    qualname: "PyZipFile._get_codename",
    params: &["self", "pathname", "basename"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_MAIN: Sig = Sig {
    qualname: "main",
    params: &["args"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

// ===========================================================================
// ZipFile methods
// ===========================================================================

fn open_disk_file_with_fallback(
    interp: &mut Interpreter,
    path_s: &str,
    mode: &str,
) -> Result<Value> {
    let os_err = builtin_exc_class("OSError")?;
    let mut filemode = match mode {
        "r" => "rb",
        "w" => "w+b",
        "x" => "x+b",
        "a" => "r+b",
        _ => return Err(value_error("ZipFile requires mode 'r', 'w', 'x', or 'a'")),
    };
    loop {
        let attempt = try_except_classes(interp, std::slice::from_ref(&os_err), |interp| {
            call(
                interp,
                Value::builtin_function("open"),
                &[Value::string(path_s), Value::string(filemode)],
            )
        })?;
        match attempt {
            Ok(fp) => return Ok(fp),
            Err(err) => {
                let next = match filemode {
                    "r+b" => Some("w+b"),
                    "w+b" => Some("wb"),
                    "x+b" => Some("xb"),
                    _ => None,
                };
                if let Some(m) = next {
                    filemode = m;
                } else {
                    return Err(err);
                }
            }
        }
    }
}

pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_INIT, args)?;
    let self_val = b.take_or_none(0);
    let file_val = b.take_or_none(1);
    let mode_val = b.take_or(2, || Value::string("r"));
    let comp_val = b.take_or(3, || Value::int(ZIP_STORED));
    let allow_z64_val = b.take_or(4, || Value::bool_(true));
    let level_val = b.take_or_none(5);
    let strict_val = b.take_or(6, || Value::bool_(true));
    let meta_enc_val = b.take_or_none(7);

    let mode = str_text(&mode_val)
        .ok_or_else(|| value_error("ZipFile requires mode 'r', 'w', 'x', or 'a'"))?;
    if !matches!(mode.as_str(), "r" | "w" | "x" | "a") {
        return Err(value_error("ZipFile requires mode 'r', 'w', 'x', or 'a'"));
    }

    let compression = int_i64(&comp_val)
        .ok_or_else(|| not_implemented_error("That compression method is not supported"))?;
    check_compression_i64(compression)?;

    let allow_zip64 = truthy(interp, &allow_z64_val)?;
    let strict_timestamps = truthy(interp, &strict_val)?;

    if !meta_enc_val.is_none() && truthy(interp, &meta_enc_val)? && mode != "r" {
        return Err(value_error(
            "metadata_encoding is only supported for reading files",
        ));
    }

    set_attr(interp, &self_val, "_allowZip64", Value::bool_(allow_zip64))?;
    set_attr(interp, &self_val, "_didModify", Value::bool_(false))?;
    set_attr(interp, &self_val, "debug", Value::int(0))?;
    set_attr(
        interp,
        &self_val,
        "NameToInfo",
        Value::dict(PyDict::default()),
    )?;
    set_attr(interp, &self_val, "filelist", Value::list(Vec::new()))?;
    set_attr(interp, &self_val, "compression", Value::int(compression))?;
    set_attr(interp, &self_val, "compresslevel", level_val)?;
    set_attr(interp, &self_val, "mode", Value::string(mode.clone()))?;
    set_attr(interp, &self_val, "pwd", Value::none())?;
    set_attr(interp, &self_val, "_comment", Value::bytes(Vec::new()))?;
    set_attr(
        interp,
        &self_val,
        "_strict_timestamps",
        Value::bool_(strict_timestamps),
    )?;
    set_attr(interp, &self_val, "metadata_encoding", meta_enc_val)?;
    set_attr(interp, &self_val, "_fileRefCnt", Value::int(1))?;
    set_attr(interp, &self_val, "_seekable", Value::bool_(true))?;
    set_attr(interp, &self_val, "_writing", Value::bool_(false))?;
    set_attr(interp, &self_val, "start_dir", Value::int(0))?;

    let is_path = is_pathlike_or_str(interp, &file_val)?;
    if is_path {
        let path_s = fspath_str(interp, &file_val)?;
        set_attr(interp, &self_val, "_filePassed", Value::int(0))?;
        set_attr(interp, &self_val, "filename", Value::string(path_s.clone()))?;
        let fp = open_disk_file_with_fallback(interp, &path_s, &mode)?;
        set_attr(interp, &self_val, "fp", fp)?;
    } else {
        set_attr(interp, &self_val, "_filePassed", Value::int(1))?;
        set_attr(interp, &self_val, "fp", file_val.clone())?;
        let fname = getattr_opt(interp, &file_val, "name")?.unwrap_or_else(Value::none);
        set_attr(interp, &self_val, "filename", fname)?;
    }

    let setup_res: Result<()> = (|| {
        match mode.as_str() {
            "r" => {
                method(interp, &self_val, "_RealGetContents", &[])?;
            }
            "w" | "x" => {
                set_attr(interp, &self_val, "_didModify", Value::bool_(true))?;
                let fp = interp.get_attr(&self_val, "fp")?;
                let os_err = builtin_exc_class("OSError")?;
                let attr_err = builtin_exc_class("AttributeError")?;
                let tell_attempt =
                    try_except_classes(interp, &[os_err.clone(), attr_err.clone()], |interp| {
                        method(interp, &fp, "tell", &[])
                    })?;
                match tell_attempt {
                    Ok(pos) => {
                        set_attr(interp, &self_val, "start_dir", pos.clone())?;
                        let seek_attempt =
                            try_except_classes(interp, &[os_err, attr_err], |interp| {
                                method(interp, &fp, "seek", &[pos])
                            })?;
                        if seek_attempt.is_err() {
                            set_attr(interp, &self_val, "_seekable", Value::bool_(false))?;
                        }
                    }
                    Err(_) => {
                        set_attr(interp, &self_val, "start_dir", Value::int(0))?;
                        set_attr(interp, &self_val, "_seekable", Value::bool_(false))?;
                    }
                }
            }
            "a" => {
                let bad_zip_cls = global_class("BadZipFile")?;
                let res = try_except_classes(interp, &[bad_zip_cls], |interp| {
                    method(interp, &self_val, "_RealGetContents", &[])?;
                    let fp = interp.get_attr(&self_val, "fp")?;
                    let start_dir = interp.get_attr(&self_val, "start_dir")?;
                    method(interp, &fp, "seek", &[start_dir])?;
                    Ok(())
                })?;
                if res.is_err() {
                    let fp = interp.get_attr(&self_val, "fp")?;
                    method(interp, &fp, "seek", &[Value::int(0), Value::int(2)])?;
                    let end_pos = method(interp, &fp, "tell", &[])?;
                    set_attr(interp, &self_val, "start_dir", end_pos)?;
                    set_attr(interp, &self_val, "_didModify", Value::bool_(true))?;
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    })();

    if let Err(err) = setup_res {
        let fp = interp
            .get_attr(&self_val, "fp")
            .unwrap_or_else(|_| Value::none());
        let _ = set_attr(interp, &self_val, "fp", Value::none());
        let _ = method(interp, &self_val, "_fpclose", &[fp]);
        return Err(err);
    }

    Ok(Value::none())
}

pub(super) fn enter(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_NOARG, args)?;
    Ok(b.take_or_none(0))
}

pub(super) fn exit(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_EXIT, args)?;
    let self_val = b.take_or_none(0);
    method(interp, &self_val, "close", &[])?;
    Ok(Value::none())
}

pub(super) fn repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_NOARG, args)?;
    let self_val = b.take_or_none(0);
    let cls = interp.get_attr(&self_val, "__class__")?;
    let mod_name = get_attr_str(interp, &cls, "__module__")?;
    let qual_name = get_attr_str(interp, &cls, "__qualname__")?;
    let fp = interp.get_attr(&self_val, "fp")?;

    let mut out = format!("<{mod_name}.{qual_name}");
    if !fp.is_none() {
        let file_passed = interp
            .get_attr(&self_val, "_filePassed")
            .ok()
            .and_then(|v| int_i64(&v))
            .unwrap_or(0);
        if file_passed != 0 {
            let fp_r = repr_of(interp, &fp)?;
            out.push_str(&format!(" file={fp_r}"));
        } else {
            let fname = interp.get_attr(&self_val, "filename")?;
            if !fname.is_none() {
                let fn_r = repr_of(interp, &fname)?;
                out.push_str(&format!(" filename={fn_r}"));
            }
        }
        let mode = interp.get_attr(&self_val, "mode")?;
        let mode_r = repr_of(interp, &mode)?;
        out.push_str(&format!(" mode={mode_r}"));
    } else {
        out.push_str(" [closed]");
    }
    out.push('>');
    Ok(Value::string(out))
}

pub(super) fn fpclose(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_FPCLOSE, args)?;
    let self_val = b.take_or_none(0);
    let fp = b.take_or_none(1);
    let ref_cnt = get_attr_i64(interp, &self_val, "_fileRefCnt").unwrap_or(1);
    let new_cnt = (ref_cnt - 1).max(0);
    set_attr(interp, &self_val, "_fileRefCnt", Value::int(new_cnt))?;
    let file_passed = get_attr_i64(interp, &self_val, "_filePassed").unwrap_or(0);
    if new_cnt == 0 && file_passed == 0 && !fp.is_none() {
        let _ = method(interp, &fp, "close", &[]);
    }
    Ok(Value::none())
}

pub(super) fn real_get_contents(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_ZF_NOARG, args)?;
    let self_val = b.take_or_none(0);
    let fp = interp.get_attr(&self_val, "fp")?;
    let os_err = builtin_exc_class("OSError")?;

    let endrec_opt =
        match try_except_classes(interp, &[os_err], |interp| find_end_rec(interp, &fp))? {
            Ok(Some(rec)) => rec,
            Ok(None) | Err(_) => return Err(bad_zip_file(interp, "File is not a zip file")),
        };

    let size_cd = endrec_opt.cd_size;
    let offset_cd = endrec_opt.cd_offset;
    set_attr(
        interp,
        &self_val,
        "_comment",
        Value::bytes(endrec_opt.comment.clone()),
    )?;

    let mut concat = (endrec_opt.eocd_location as i128) - (size_cd as i128) - (offset_cd as i128);
    if endrec_opt.is_zip64 {
        concat -= (SIZE_ZIP64_END_CENTRAL_DIR + SIZE_ZIP64_LOCATOR) as i128;
    }
    let start_dir_i128 = (offset_cd as i128) + concat;
    if start_dir_i128 < 0 {
        return Err(bad_zip_file(interp, "Bad offset for central directory"));
    }
    let start_dir = start_dir_i128 as u64;
    set_attr(interp, &self_val, "start_dir", u64_to_value(start_dir))?;

    if start_dir.saturating_add(size_cd) > endrec_opt.eocd_location {
        return Err(bad_zip_file(interp, "Truncated central directory"));
    }

    method(
        interp,
        &fp,
        "seek",
        &[u64_to_value(start_dir), Value::int(0)],
    )?;
    let data_val = method(interp, &fp, "read", &[u64_to_value(size_cd)])?;
    let data = match data_val.kind() {
        ValueKind::Bytes(bytes) => bytes.to_vec(),
        _ => return Err(bad_zip_file(interp, "Truncated central directory")),
    };
    if data.len() as u64 != size_cd {
        return Err(bad_zip_file(interp, "Truncated central directory"));
    }

    let meta_enc_val = interp.get_attr(&self_val, "metadata_encoding")?;
    let meta_enc = if meta_enc_val.is_none() {
        None
    } else {
        str_text(&meta_enc_val)
    };

    let zipinfo_cls = global("ZipInfo")?;
    let filelist = interp.get_attr(&self_val, "filelist")?;
    let name_to_info = interp.get_attr(&self_val, "NameToInfo")?;

    let mut pos = 0usize;
    let total_len = data.len();
    let mut entries: Vec<(u64, Value)> = Vec::new();

    while pos < total_len {
        if pos + SIZE_CENTRAL_DIR > total_len {
            return Err(bad_zip_file(interp, "Truncated central directory"));
        }
        let cd = parse_central_dir_header(interp, &data[pos..pos + SIZE_CENTRAL_DIR])?;
        pos += SIZE_CENTRAL_DIR;

        let fn_len = cd.fname_len as usize;
        let ex_len = cd.extra_len as usize;
        let cm_len = cd.comment_len as usize;
        if pos + fn_len + ex_len + cm_len > total_len {
            return Err(bad_zip_file(interp, "Truncated central directory"));
        }

        let fname_bytes = &data[pos..pos + fn_len];
        pos += fn_len;
        let extra_bytes = &data[pos..pos + ex_len];
        pos += ex_len;
        let comment_bytes = &data[pos..pos + cm_len];
        pos += cm_len;

        if i64::from(cd.extract_version) > MAX_EXTRACT_VERSION {
            return Err(not_implemented_error(format!(
                "zip file version {:.1}",
                f64::from(cd.extract_version) / 10.0
            )));
        }

        let orig_fname_crc = crc32_bytes(fname_bytes, 0);
        let filename =
            decode_filename_bytes(interp, fname_bytes, cd.flag_bits, meta_enc.as_deref())?;
        let dt = decode_dos_date_time(cd.dosdate, cd.dostime);

        let zinfo = call(interp, zipinfo_cls.clone(), &[Value::string(filename)])?;
        set_attr(interp, &zinfo, "date_time", make_dt_tuple(dt))?;
        set_attr(
            interp,
            &zinfo,
            "_raw_time",
            Value::int(i64::from(cd.dostime)),
        )?;
        set_attr(
            interp,
            &zinfo,
            "create_version",
            Value::int(i64::from(cd.create_version)),
        )?;
        set_attr(
            interp,
            &zinfo,
            "create_system",
            Value::int(i64::from(cd.create_system)),
        )?;
        set_attr(
            interp,
            &zinfo,
            "extract_version",
            Value::int(i64::from(cd.extract_version)),
        )?;
        set_attr(
            interp,
            &zinfo,
            "reserved",
            Value::int(i64::from(cd.reserved)),
        )?;
        set_attr(
            interp,
            &zinfo,
            "flag_bits",
            Value::int(i64::from(cd.flag_bits)),
        )?;
        set_attr(
            interp,
            &zinfo,
            "compress_type",
            Value::int(i64::from(cd.compress_type)),
        )?;
        set_attr(interp, &zinfo, "CRC", Value::int(i64::from(cd.crc)))?;
        set_attr(
            interp,
            &zinfo,
            "compress_size",
            u64_to_value(u64::from(cd.compress_size)),
        )?;
        set_attr(
            interp,
            &zinfo,
            "file_size",
            u64_to_value(u64::from(cd.file_size)),
        )?;
        set_attr(interp, &zinfo, "extra", Value::bytes(extra_bytes.to_vec()))?;
        set_attr(
            interp,
            &zinfo,
            "comment",
            Value::bytes(comment_bytes.to_vec()),
        )?;
        set_attr(interp, &zinfo, "volume", Value::int(i64::from(cd.volume)))?;
        set_attr(
            interp,
            &zinfo,
            "internal_attr",
            Value::int(i64::from(cd.internal_attr)),
        )?;
        set_attr(
            interp,
            &zinfo,
            "external_attr",
            u64_to_value(u64::from(cd.external_attr)),
        )?;
        set_attr(
            interp,
            &zinfo,
            "header_offset",
            u64_to_value(u64::from(cd.header_offset)),
        )?;

        decode_extra_impl(interp, &zinfo, Some(orig_fname_crc))?;

        let decoded_off = get_attr_u64(interp, &zinfo, "header_offset")?;
        let final_off = ((decoded_off as i128) + concat).max(0) as u64;
        set_attr(interp, &zinfo, "header_offset", u64_to_value(final_off))?;

        let final_fname = interp.get_attr(&zinfo, "filename")?;
        method(interp, &filelist, "append", std::slice::from_ref(&zinfo))?;
        method(
            interp,
            &name_to_info,
            "__setitem__",
            &[final_fname, zinfo.clone()],
        )?;
        entries.push((final_off, zinfo));
    }

    // Compute `_end_offset` for overlap detection (matching CPython 3.12.3).
    entries.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut end_offset = start_dir;
    for (off, zinfo) in entries {
        set_attr(interp, &zinfo, "_end_offset", u64_to_value(end_offset))?;
        end_offset = off;
    }

    Ok(Value::none())
}

pub(super) fn comment_get(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    interp.get_attr(self_val, "_comment")
}

pub(super) fn comment_set(
    interp: &mut Interpreter,
    self_val: &Value,
    val: &Value,
) -> Result<Value> {
    let mut raw = extract_bytes_strict(val, "comment")?;
    if raw.len() > ZIP_MAX_COMMENT as usize {
        warn_msg(
            interp,
            &format!("Archive comment is too long; truncating to {ZIP_MAX_COMMENT} bytes"),
            2,
        );
        raw.truncate(ZIP_MAX_COMMENT as usize);
    }
    set_attr(interp, self_val, "_comment", Value::bytes(raw))?;
    set_attr(interp, self_val, "_didModify", Value::bool_(true))?;
    Ok(Value::none())
}

pub(super) fn namelist(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_NOARG, args)?;
    let self_val = b.take_or_none(0);
    let filelist = interp.get_attr(&self_val, "filelist")?;
    let items = interp.collect_iterable(&filelist)?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(interp.get_attr(&item, "filename")?);
    }
    Ok(Value::list(out))
}

pub(super) fn infolist(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_NOARG, args)?;
    let self_val = b.take_or_none(0);
    interp.get_attr(&self_val, "filelist")
}

pub(super) fn printdir(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_PRINTDIR, args)?;
    let self_val = b.take_or_none(0);
    let file_val = b.take_or_none(1);

    let header = format!("{:<46} {:>19} {:>12}", "File Name", "Modified    ", "Size");
    call_kw(
        interp,
        Value::builtin_function("print"),
        &[Value::string(header)],
        &[("file", file_val.clone())],
    )?;

    let filelist = interp.get_attr(&self_val, "filelist")?;
    let items = interp.collect_iterable(&filelist)?;
    for zinfo in items {
        let fname = get_attr_str(interp, &zinfo, "filename")?;
        let dt_val = interp.get_attr(&zinfo, "date_time")?;
        let dt = date_time_tuple_from_val(interp, &dt_val)?;
        let fsize = get_attr_u64(interp, &zinfo, "file_size")?;
        let date = format!(
            "{}-{:02}-{:02} {:02}:{:02}:{:02}",
            dt.0, dt.1, dt.2, dt.3, dt.4, dt.5
        );
        let line = format!("{fname:<46} {date} {fsize:>12}");
        call_kw(
            interp,
            Value::builtin_function("print"),
            &[Value::string(line)],
            &[("file", file_val.clone())],
        )?;
    }
    Ok(Value::none())
}

pub(super) fn getinfo(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_GETINFO, args)?;
    let self_val = b.take_or_none(0);
    let name = b.take_or_none(1);
    let name_to_info = interp.get_attr(&self_val, "NameToInfo")?;
    let info = method(interp, &name_to_info, "get", std::slice::from_ref(&name))?;
    if info.is_none() {
        let name_r = repr_of(interp, &name)?;
        return Err(key_error(format!(
            "There is no item named {name_r} in the archive"
        )));
    }
    Ok(info)
}

pub(super) fn setpassword(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_SETPASSWORD, args)?;
    let self_val = b.take_or_none(0);
    let pwd = b.take_or_none(1);
    if truthy(interp, &pwd)? {
        let _ = extract_bytes_strict(&pwd, "pwd")?;
        set_attr(interp, &self_val, "pwd", pwd)?;
    } else {
        set_attr(interp, &self_val, "pwd", Value::none())?;
    }
    Ok(Value::none())
}

pub(super) fn open(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_OPEN, args)?;
    let self_val = b.take_or_none(0);
    let name_val = b.take_or_none(1);
    let mode_val = b.take_or(2, || Value::string("r"));
    let pwd_val = b.take_or_none(3);
    let force_z64_val = b.take_or(4, || Value::bool_(false));

    let mode =
        str_text(&mode_val).ok_or_else(|| value_error("open() requires mode \"r\" or \"w\""))?;
    if mode != "r" && mode != "w" {
        return Err(value_error("open() requires mode \"r\" or \"w\""));
    }
    if truthy(interp, &pwd_val)? && mode == "w" {
        return Err(value_error("pwd is only supported for reading files"));
    }
    let fp = interp.get_attr(&self_val, "fp")?;
    if !truthy(interp, &fp)? {
        return Err(value_error(
            "Attempt to use ZIP archive that was already closed",
        ));
    }

    let zipinfo_cls = global_class("ZipInfo")?;
    let zinfo = if is_instance_of(&name_val, &zipinfo_cls) {
        name_val.clone()
    } else if mode == "w" {
        let z = call(
            interp,
            Value::py_class(zipinfo_cls),
            std::slice::from_ref(&name_val),
        )?;
        let comp = interp.get_attr(&self_val, "compression")?;
        let level = interp.get_attr(&self_val, "compresslevel")?;
        set_attr(interp, &z, "compress_type", comp)?;
        set_attr(interp, &z, "_compresslevel", level)?;
        z
    } else {
        method(
            interp,
            &self_val,
            "getinfo",
            std::slice::from_ref(&name_val),
        )?
    };

    if mode == "w" {
        return method_kw(
            interp,
            &self_val,
            "_open_to_write",
            &[zinfo],
            &[("force_zip64", force_z64_val)],
        );
    }

    let writing = attr_truthy(interp, &self_val, "_writing")?;
    if writing {
        return Err(value_error(
            "Can't read from the ZIP file while there is an open writing handle on it. \
             Close the writing handle before trying to read.",
        ));
    }

    // Read local file header and compressed entry bytes.
    let header_offset = get_attr_u64(interp, &zinfo, "header_offset")?;
    method(
        interp,
        &fp,
        "seek",
        &[u64_to_value(header_offset), Value::int(0)],
    )?;
    let fheader_val = method(interp, &fp, "read", &[Value::int(SIZE_LOCAL_HEADER as i64)])?;
    let fheader_bytes = match fheader_val.kind() {
        ValueKind::Bytes(bytes) => bytes.to_vec(),
        _ => return Err(bad_zip_file(interp, "Truncated file header")),
    };
    let lh = parse_local_header(interp, &fheader_bytes)?;

    let fname_raw_val = method(interp, &fp, "read", &[Value::int(i64::from(lh.fname_len))])?;
    let fname_raw = match fname_raw_val.kind() {
        ValueKind::Bytes(bytes) => bytes.to_vec(),
        _ => return Err(bad_zip_file(interp, "Truncated file header")),
    };
    if lh.extra_len > 0 {
        let data_pos = header_offset
            + SIZE_LOCAL_HEADER as u64
            + u64::from(lh.fname_len)
            + u64::from(lh.extra_len);
        method(
            interp,
            &fp,
            "seek",
            &[u64_to_value(data_pos), Value::int(0)],
        )?;
    }

    let zinfo_flags = get_attr_i64(interp, &zinfo, "flag_bits")? as u16;
    if zinfo_flags & MASK_COMPRESSED_PATCH != 0 {
        return Err(not_implemented_error(
            "compressed patched data (flag bit 5)",
        ));
    }
    if zinfo_flags & MASK_STRONG_ENCRYPTION != 0 {
        return Err(not_implemented_error("strong encryption (flag bit 6)"));
    }

    let meta_enc_val = interp.get_attr(&self_val, "metadata_encoding")?;
    let meta_enc = if meta_enc_val.is_none() {
        None
    } else {
        str_text(&meta_enc_val)
    };
    let fname_str = decode_filename_bytes(interp, &fname_raw, lh.flag_bits, meta_enc.as_deref())?;
    let orig_filename = get_attr_str(interp, &zinfo, "orig_filename")?;
    if fname_str != orig_filename {
        let orig_r = repr_of(interp, &Value::string(orig_filename))?;
        let hdr_r = repr_of(interp, &Value::bytes(fname_raw))?;
        return Err(bad_zip_file(
            interp,
            format!("File name in directory {orig_r} and header {hdr_r} differ."),
        ));
    }

    let compress_size = get_attr_u64(interp, &zinfo, "compress_size")?;
    let data_start = header_offset
        + SIZE_LOCAL_HEADER as u64
        + u64::from(lh.fname_len)
        + u64::from(lh.extra_len);
    let end_off_val = interp.get_attr(&zinfo, "_end_offset")?;
    if !end_off_val.is_none()
        && let Some(end_off) = int_i64(&end_off_val)
        && data_start.saturating_add(compress_size) > end_off as u64
    {
        let orig_r = repr_of(interp, &Value::string(orig_filename))?;
        return Err(bad_zip_file(
            interp,
            format!("Overlapped entries: {orig_r} (possible zip bomb)"),
        ));
    }

    // Handle password for encrypted entries.
    let effective_pwd = if zinfo_flags & MASK_ENCRYPTED != 0 {
        let p = if truthy(interp, &pwd_val)? {
            pwd_val
        } else {
            interp.get_attr(&self_val, "pwd")?
        };
        if truthy(interp, &p)? {
            Some(extract_bytes_strict(&p, "pwd")?)
        } else {
            let name_r = repr_of(interp, &name_val)?;
            return Err(runtime_error(format!(
                "File {name_r} is encrypted, password required for extraction"
            )));
        }
    } else {
        None
    };

    let raw_val = method(interp, &fp, "read", &[u64_to_value(compress_size)])?;
    let raw_data = match raw_val.kind() {
        ValueKind::Bytes(bytes) => bytes.to_vec(),
        _ => Vec::new(),
    };
    if raw_data.len() as u64 != compress_size {
        let fname = get_attr_str(interp, &zinfo, "filename")?;
        return Err(bad_zip_file(
            interp,
            format!("Truncated compressed data for {fname:?}"),
        ));
    }

    make_zip_ext_file(interp, raw_data, &zinfo, mode, effective_pwd)
}

pub(super) fn open_to_write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_OPEN_TO_WRITE, args)?;
    let self_val = b.take_or_none(0);
    let zinfo = b.take_or_none(1);
    let force_z64_val = b.take_or(2, || Value::bool_(false));
    let force_zip64 = truthy(interp, &force_z64_val)?;

    let allow_zip64 = attr_truthy(interp, &self_val, "_allowZip64")?;
    if force_zip64 && !allow_zip64 {
        return Err(value_error(
            "force_zip64 is True, but allowZip64 was False when opening the ZIP file.",
        ));
    }
    if attr_truthy(interp, &self_val, "_writing")? {
        return Err(value_error(
            "Can't write to the ZIP file while there is another write handle open on it. \
             Close the first handle before opening another.",
        ));
    }

    set_attr(interp, &zinfo, "compress_size", Value::int(0))?;
    set_attr(interp, &zinfo, "CRC", Value::int(0))?;

    let compress_type = get_attr_i64(interp, &zinfo, "compress_type")?;
    let seekable = attr_truthy(interp, &self_val, "_seekable")?;
    let mut flag_bits: u16 = 0;
    if compress_type == ZIP_LZMA {
        flag_bits |= MASK_COMPRESS_OPTION_1;
    }
    if !seekable {
        flag_bits |= MASK_USE_DATA_DESCRIPTOR;
    }
    set_attr(
        interp,
        &zinfo,
        "flag_bits",
        Value::int(i64::from(flag_bits)),
    )?;

    let ext_attr = get_attr_u64(interp, &zinfo, "external_attr")?;
    if ext_attr == 0 {
        set_attr(interp, &zinfo, "external_attr", Value::int(0o600 << 16))?;
    }

    let file_size = get_attr_u64(interp, &zinfo, "file_size")?;
    let zip64 = force_zip64 || ((file_size as f64) * 1.05 > (ZIP64_LIMIT as f64));
    if !allow_zip64 && zip64 {
        return Err(large_zip_file(
            interp,
            "Filesize would require ZIP64 extensions",
        ));
    }

    let fp = interp.get_attr(&self_val, "fp")?;
    if seekable {
        let start_dir = interp.get_attr(&self_val, "start_dir")?;
        method(interp, &fp, "seek", &[start_dir])?;
    }
    let header_offset = method(interp, &fp, "tell", &[]).unwrap_or_else(|_| {
        interp
            .get_attr(&self_val, "start_dir")
            .unwrap_or_else(|_| Value::int(0))
    });
    set_attr(interp, &zinfo, "header_offset", header_offset)?;

    method(
        interp,
        &self_val,
        "_writecheck",
        std::slice::from_ref(&zinfo),
    )?;

    // Validate & construct the write handle BEFORE writing the header/setting `_writing`,
    // so an invalid `compresslevel` raises cleanly without leaving `_writing = True`.
    let wf = make_zip_write_file(interp, self_val.clone(), zinfo.clone(), zip64)?;

    set_attr(interp, &self_val, "_didModify", Value::bool_(true))?;
    let hdr = file_header_bytes(interp, &zinfo, Some(zip64))?;
    method(interp, &fp, "write", &[Value::bytes(hdr)])?;
    set_attr(interp, &self_val, "_writing", Value::bool_(true))?;
    Ok(wf)
}

pub(super) fn read(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_READ, args)?;
    let self_val = b.take_or_none(0);
    let name = b.take_or_none(1);
    let pwd = b.take_or_none(2);
    let member = method(interp, &self_val, "open", &[name, Value::string("r"), pwd])?;
    let res = method(interp, &member, "read", &[]);
    let close_res = method(interp, &member, "close", &[]);
    let data = res?;
    close_res?;
    Ok(data)
}

pub(super) fn testzip(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_NOARG, args)?;
    let self_val = b.take_or_none(0);
    let filelist = interp.get_attr(&self_val, "filelist")?;
    let items = interp.collect_iterable(&filelist)?;
    let bad_zip_cls = global_class("BadZipFile")?;
    let chunk_size = Value::int(1 << 20);

    for zinfo in items {
        let fname = interp.get_attr(&zinfo, "filename")?;
        let attempt = try_except_classes(interp, std::slice::from_ref(&bad_zip_cls), |interp| {
            let member = method(
                interp,
                &self_val,
                "open",
                &[zinfo.clone(), Value::string("r")],
            )?;
            let read_res: Result<()> = (|| {
                loop {
                    let chunk = method(interp, &member, "read", std::slice::from_ref(&chunk_size))?;
                    if !truthy(interp, &chunk)? {
                        break;
                    }
                }
                Ok(())
            })();
            let _ = method(interp, &member, "close", &[]);
            read_res
        })?;
        if attempt.is_err() {
            return Ok(fname);
        }
    }
    Ok(Value::none())
}

pub(super) fn writecheck(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_WRITECHECK, args)?;
    let self_val = b.take_or_none(0);
    let zinfo = b.take_or_none(1);

    let fname = interp.get_attr(&zinfo, "filename")?;
    let name_to_info = interp.get_attr(&self_val, "NameToInfo")?;
    if method_truthy(
        interp,
        &name_to_info,
        "__contains__",
        std::slice::from_ref(&fname),
    )? {
        let fn_r = repr_of(interp, &fname)?;
        warn_msg(interp, &format!("Duplicate name: {fn_r}"), 3);
    }

    let mode = get_attr_str(interp, &self_val, "mode")?;
    if !matches!(mode.as_str(), "w" | "x" | "a") {
        return Err(value_error("write() requires mode 'w', 'x', or 'a'"));
    }
    let fp = interp.get_attr(&self_val, "fp")?;
    if !truthy(interp, &fp)? {
        return Err(value_error(
            "Attempt to write ZIP archive that was already closed",
        ));
    }

    let ct = get_attr_i64(interp, &zinfo, "compress_type")?;
    check_compression_i64(ct)?;

    let allow_zip64 = attr_truthy(interp, &self_val, "_allowZip64")?;
    if !allow_zip64 {
        let filelist = interp.get_attr(&self_val, "filelist")?;
        let count = interp.collect_iterable(&filelist)?.len() as i64;
        let fsize = get_attr_u64(interp, &zinfo, "file_size")?;
        let hoff = get_attr_u64(interp, &zinfo, "header_offset")?;
        if count >= ZIP_FILECOUNT_LIMIT {
            return Err(large_zip_file(
                interp,
                "Files count would require ZIP64 extensions",
            ));
        }
        if fsize > ZIP64_LIMIT as u64 {
            return Err(large_zip_file(
                interp,
                "Filesize would require ZIP64 extensions",
            ));
        }
        if hoff > ZIP64_LIMIT as u64 {
            return Err(large_zip_file(
                interp,
                "Zipfile size would require ZIP64 extensions",
            ));
        }
    }
    Ok(Value::none())
}

pub(super) fn writestr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_WRITESTR, args)?;
    let self_val = b.take_or_none(0);
    let zinfo_or_arc = b.take_or_none(1);
    let data_val = b.take_or_none(2);
    let ct_val = b.take_or_none(3);
    let lvl_val = b.take_or_none(4);

    let data_bytes = if let Some(s) = str_text(&data_val) {
        s.into_bytes()
    } else {
        bytes_like(interp, &data_val)?
    };

    let zipinfo_cls = global_class("ZipInfo")?;
    let zinfo = if is_instance_of(&zinfo_or_arc, &zipinfo_cls) {
        zinfo_or_arc
    } else {
        let dt = current_localtime_tuple(interp)?;
        let z = call(interp, Value::py_class(zipinfo_cls), &[zinfo_or_arc, dt])?;
        let comp = interp.get_attr(&self_val, "compression")?;
        let level = interp.get_attr(&self_val, "compresslevel")?;
        set_attr(interp, &z, "compress_type", comp)?;
        set_attr(interp, &z, "_compresslevel", level)?;
        let fname = get_attr_str(interp, &z, "filename")?;
        if fname.ends_with('/') {
            set_attr(
                interp,
                &z,
                "external_attr",
                Value::int((0o40775_i64 << 16) | 0x10),
            )?;
        } else {
            set_attr(interp, &z, "external_attr", Value::int(0o600_i64 << 16))?;
        }
        z
    };

    let fp = interp.get_attr(&self_val, "fp")?;
    if !truthy(interp, &fp)? {
        return Err(value_error(
            "Attempt to write to ZIP archive that was already closed",
        ));
    }
    if attr_truthy(interp, &self_val, "_writing")? {
        return Err(value_error(
            "Can't write to ZIP archive while an open writing handle exists.",
        ));
    }

    if !ct_val.is_none() {
        set_attr(interp, &zinfo, "compress_type", ct_val)?;
    }
    if !lvl_val.is_none() {
        set_attr(interp, &zinfo, "_compresslevel", lvl_val)?;
    }
    set_attr(
        interp,
        &zinfo,
        "file_size",
        u64_to_value(data_bytes.len() as u64),
    )?;

    let dest = method(interp, &self_val, "open", &[zinfo, Value::string("w")])?;
    let write_res = method(interp, &dest, "write", &[Value::bytes(data_bytes)]);
    let close_res = method(interp, &dest, "close", &[]);
    write_res?;
    close_res?;
    Ok(Value::none())
}

pub(super) fn write(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_WRITE, args)?;
    let self_val = b.take_or_none(0);
    let filename = b.take_or_none(1);
    let arcname = b.take_or_none(2);
    let ct_val = b.take_or_none(3);
    let lvl_val = b.take_or_none(4);

    let fp = interp.get_attr(&self_val, "fp")?;
    if !truthy(interp, &fp)? {
        return Err(value_error(
            "Attempt to write to ZIP archive that was already closed",
        ));
    }
    if attr_truthy(interp, &self_val, "_writing")? {
        return Err(value_error(
            "Can't write to ZIP archive while an open writing handle exists",
        ));
    }

    let strict = interp.get_attr(&self_val, "_strict_timestamps")?;
    let zipinfo_cls = global("ZipInfo")?;
    let zinfo = method_kw(
        interp,
        &zipinfo_cls,
        "from_file",
        &[filename.clone(), arcname],
        &[("strict_timestamps", strict)],
    )?;

    if is_dir_bool(interp, &zinfo)? {
        set_attr(interp, &zinfo, "compress_size", Value::int(0))?;
        set_attr(interp, &zinfo, "CRC", Value::int(0))?;
        method(interp, &self_val, "mkdir", &[zinfo])?;
    } else {
        let comp = if ct_val.is_none() {
            interp.get_attr(&self_val, "compression")?
        } else {
            ct_val
        };
        let level = if lvl_val.is_none() {
            interp.get_attr(&self_val, "compresslevel")?
        } else {
            lvl_val
        };
        set_attr(interp, &zinfo, "compress_type", comp)?;
        set_attr(interp, &zinfo, "_compresslevel", level)?;

        let path_s = fspath_str(interp, &filename)?;
        let src = call(
            interp,
            Value::builtin_function("open"),
            &[Value::string(path_s), Value::string("rb")],
        )?;
        let copy_res: Result<()> = (|| {
            let dest = method(interp, &self_val, "open", &[zinfo, Value::string("w")])?;
            let inner: Result<()> = (|| {
                let chunk_sz = Value::int(64 * 1024);
                loop {
                    let buf = method(interp, &src, "read", std::slice::from_ref(&chunk_sz))?;
                    if !truthy(interp, &buf)? {
                        break;
                    }
                    method(interp, &dest, "write", &[buf])?;
                }
                Ok(())
            })();
            let close_dest = method(interp, &dest, "close", &[]);
            inner?;
            close_dest?;
            Ok(())
        })();
        let close_src = method(interp, &src, "close", &[]);
        copy_res?;
        close_src?;
    }
    Ok(Value::none())
}

pub(super) fn mkdir(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_MKDIR, args)?;
    let self_val = b.take_or_none(0);
    let zinfo_or_dir = b.take_or_none(1);
    let mode_val = b.take_or(2, || Value::int(511));

    let zipinfo_cls = global_class("ZipInfo")?;
    let zinfo = if is_instance_of(&zinfo_or_dir, &zipinfo_cls) {
        if !is_dir_bool(interp, &zinfo_or_dir)? {
            return Err(value_error(
                "The given ZipInfo does not describe a directory",
            ));
        }
        zinfo_or_dir
    } else if let Some(mut dname) = str_text(&zinfo_or_dir) {
        if !dname.ends_with('/') {
            dname.push('/');
        }
        let mode = int_i64(&mode_val).ok_or_else(|| type_error("mode must be an integer"))?;
        let z = call(
            interp,
            Value::py_class(zipinfo_cls),
            &[Value::string(dname)],
        )?;
        set_attr(interp, &z, "compress_size", Value::int(0))?;
        set_attr(interp, &z, "CRC", Value::int(0))?;
        set_attr(interp, &z, "file_size", Value::int(0))?;
        let ext_attr = (((0o40000_i64 | mode) & 0xFFFF) << 16) | 0x10;
        set_attr(interp, &z, "external_attr", Value::int(ext_attr))?;
        z
    } else {
        return Err(type_error("Expected type str or ZipInfo"));
    };

    let fp = interp.get_attr(&self_val, "fp")?;
    if !truthy(interp, &fp)? {
        return Err(value_error(
            "Attempt to write ZIP archive that was already closed",
        ));
    }
    let seekable = attr_truthy(interp, &self_val, "_seekable")?;
    if seekable {
        let start_dir = interp.get_attr(&self_val, "start_dir")?;
        method(interp, &fp, "seek", &[start_dir])?;
    }
    let header_offset = method(interp, &fp, "tell", &[]).unwrap_or_else(|_| Value::int(0));
    set_attr(interp, &zinfo, "header_offset", header_offset)?;

    let ct = get_attr_i64(interp, &zinfo, "compress_type")?;
    if ct == ZIP_LZMA {
        let fb = get_attr_i64(interp, &zinfo, "flag_bits")? as u16;
        set_attr(
            interp,
            &zinfo,
            "flag_bits",
            Value::int(i64::from(fb | MASK_COMPRESS_OPTION_1)),
        )?;
    }

    method(
        interp,
        &self_val,
        "_writecheck",
        std::slice::from_ref(&zinfo),
    )?;
    set_attr(interp, &self_val, "_didModify", Value::bool_(true))?;

    let hdr = file_header_bytes(interp, &zinfo, Some(false))?;
    method(interp, &fp, "write", &[Value::bytes(hdr)])?;
    let new_pos = method(interp, &fp, "tell", &[]).unwrap_or_else(|_| Value::int(0));
    set_attr(interp, &self_val, "start_dir", new_pos)?;

    let filelist = interp.get_attr(&self_val, "filelist")?;
    method(interp, &filelist, "append", std::slice::from_ref(&zinfo))?;
    let name_to_info = interp.get_attr(&self_val, "NameToInfo")?;
    let fname = interp.get_attr(&zinfo, "filename")?;
    method(interp, &name_to_info, "__setitem__", &[fname, zinfo])?;
    Ok(Value::none())
}

fn sanitize_windows_name_str(arcname: &str, pathsep: &str) -> String {
    let illegal = ":<>|\"?*";
    let mut out_parts = Vec::new();
    for part in arcname.split(pathsep) {
        let cleaned: String = part
            .chars()
            .map(|ch| {
                if illegal.contains(ch) || (ch as u32) < 32 {
                    '_'
                } else {
                    ch
                }
            })
            .collect();
        let trimmed = cleaned.trim_end_matches(['.', ' ']);
        if !trimmed.is_empty() {
            out_parts.push(trimmed.to_string());
        }
    }
    out_parts.join(pathsep)
}

pub(super) fn sanitize_windows_name(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_ZF_SANITIZE_WIN, args)?;
    let _cls = b.take_or_none(0);
    let arcname = str_text(&b.take_or_none(1)).ok_or_else(|| type_error("arcname must be str"))?;
    let pathsep = str_text(&b.take_or_none(2)).ok_or_else(|| type_error("pathsep must be str"))?;
    Ok(Value::string(sanitize_windows_name_str(&arcname, &pathsep)))
}

pub(super) fn extract_member(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_EXTRACT_MEMBER, args)?;
    let self_val = b.take_or_none(0);
    let member_arg = b.take_or_none(1);
    let targetpath_val = b.take_or_none(2);
    let pwd = b.take_or_none(3);

    let zipinfo_cls = global_class("ZipInfo")?;
    let member = if is_instance_of(&member_arg, &zipinfo_cls) {
        member_arg
    } else {
        method(interp, &self_val, "getinfo", &[member_arg])?
    };

    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let sep = get_attr_str(interp, &os_path, "sep")?;
    let altsep = interp
        .get_attr(&os_path, "altsep")
        .ok()
        .and_then(|v| str_text(&v));
    let curdir = get_attr_str(interp, &os_mod, "curdir")?;
    let pardir = get_attr_str(interp, &os_mod, "pardir")?;

    let mut arcname = get_attr_str(interp, &member, "filename")?.replace('/', &sep);
    if let Some(ref asep) = altsep {
        arcname = arcname.replace(asep.as_str(), &sep);
    }

    let split_res = method(interp, &os_path, "splitdrive", &[Value::string(arcname)])?;
    let split_items = interp.collect_iterable(&split_res)?;
    let tail = split_items.get(1).and_then(str_text).unwrap_or_default();

    let filtered: Vec<&str> = tail
        .split(&sep)
        .filter(|x| !x.is_empty() && *x != curdir.as_str() && *x != pardir.as_str())
        .collect();
    let mut clean_arc = filtered.join(&sep);
    if sep == "\\" {
        clean_arc = sanitize_windows_name_str(&clean_arc, &sep);
    }

    let isdir = is_dir_bool(interp, &member)?;
    if clean_arc.is_empty() && !isdir {
        return Err(value_error("Empty filename."));
    }

    let joined = method(
        interp,
        &os_path,
        "join",
        &[targetpath_val, Value::string(clean_arc)],
    )?;
    let targetpath = method(interp, &os_path, "normpath", &[joined])?;

    let upperdirs = method(
        interp,
        &os_path,
        "dirname",
        std::slice::from_ref(&targetpath),
    )?;
    if truthy(interp, &upperdirs)?
        && !method_truthy(interp, &os_path, "exists", std::slice::from_ref(&upperdirs))?
    {
        method_kw(
            interp,
            &os_mod,
            "makedirs",
            &[upperdirs],
            &[("exist_ok", Value::bool_(true))],
        )?;
    }

    if isdir {
        if !method_truthy(interp, &os_path, "isdir", std::slice::from_ref(&targetpath))? {
            method_kw(
                interp,
                &os_mod,
                "makedirs",
                std::slice::from_ref(&targetpath),
                &[("exist_ok", Value::bool_(true))],
            )?;
        }
        return Ok(targetpath);
    }

    let source = method(
        interp,
        &self_val,
        "open",
        &[member, Value::string("r"), pwd],
    )?;
    let copy_res: Result<()> = (|| {
        let target = call(
            interp,
            Value::builtin_function("open"),
            &[targetpath.clone(), Value::string("wb")],
        )?;
        let write_res: Result<()> = (|| {
            let chunk_sz = Value::int(64 * 1024);
            loop {
                let buf = method(interp, &source, "read", std::slice::from_ref(&chunk_sz))?;
                if !truthy(interp, &buf)? {
                    break;
                }
                method(interp, &target, "write", &[buf])?;
            }
            Ok(())
        })();
        let close_t = method(interp, &target, "close", &[]);
        write_res?;
        close_t?;
        Ok(())
    })();
    let close_s = method(interp, &source, "close", &[]);
    copy_res?;
    close_s?;
    Ok(targetpath)
}

pub(super) fn extract(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_EXTRACT, args)?;
    let self_val = b.take_or_none(0);
    let member = b.take_or_none(1);
    let path_val = b.take_or_none(2);
    let pwd = b.take_or_none(3);

    let target_dir = if path_val.is_none() {
        let os_mod = interp.load_module("os")?;
        method(interp, &os_mod, "getcwd", &[])?
    } else {
        Value::string(fspath_str(interp, &path_val)?)
    };
    method(
        interp,
        &self_val,
        "_extract_member",
        &[member, target_dir, pwd],
    )
}

pub(super) fn extractall(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_EXTRACTALL, args)?;
    let self_val = b.take_or_none(0);
    let path_val = b.take_or_none(1);
    let members_val = b.take_or_none(2);
    let pwd = b.take_or_none(3);

    let members = if members_val.is_none() {
        method(interp, &self_val, "namelist", &[])?
    } else {
        members_val
    };
    let target_dir = if path_val.is_none() {
        let os_mod = interp.load_module("os")?;
        method(interp, &os_mod, "getcwd", &[])?
    } else {
        Value::string(fspath_str(interp, &path_val)?)
    };

    let items = interp.collect_iterable(&members)?;
    for item in items {
        method(
            interp,
            &self_val,
            "_extract_member",
            &[item, target_dir.clone(), pwd.clone()],
        )?;
    }
    Ok(Value::none())
}

pub(super) fn write_end_record(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_ZF_NOARG, args)?;
    let self_val = b.take_or_none(0);
    let fp = interp.get_attr(&self_val, "fp")?;
    let allow_zip64 = attr_truthy(interp, &self_val, "_allowZip64")?;
    let filelist = interp.get_attr(&self_val, "filelist")?;
    let items = interp.collect_iterable(&filelist)?;

    let start_dir_before = method(interp, &fp, "tell", &[])
        .ok()
        .and_then(|v| int_i64(&v))
        .unwrap_or_else(|| get_attr_i64(interp, &self_val, "start_dir").unwrap_or(0))
        as u64;
    set_attr(
        interp,
        &self_val,
        "start_dir",
        u64_to_value(start_dir_before),
    )?;

    for zinfo in &items {
        let dt_val = interp.get_attr(zinfo, "date_time")?;
        let dt = date_time_tuple_from_val(interp, &dt_val)?;
        let (dosdate, dostime) = encode_dos_date_time(dt);

        let fsize = get_attr_u64(interp, zinfo, "file_size")?;
        let csize = get_attr_u64(interp, zinfo, "compress_size")?;
        let hoff = get_attr_u64(interp, zinfo, "header_offset")?;

        let mut z64_vals: Vec<u64> = Vec::new();
        let (out_fsize, out_csize) = if fsize > ZIP64_LIMIT as u64 || csize > ZIP64_LIMIT as u64 {
            z64_vals.push(fsize);
            z64_vals.push(csize);
            (0xFFFF_FFFF_u32, 0xFFFF_FFFF_u32)
        } else {
            (fsize as u32, csize as u32)
        };
        let out_hoff = if hoff > ZIP64_LIMIT as u64 {
            z64_vals.push(hoff);
            0xFFFF_FFFF_u32
        } else {
            hoff as u32
        };

        let mut extra_data = strip_extra(&get_attr_bytes(interp, zinfo, "extra")?, &[1]);
        let mut min_version = 0_i64;
        if !z64_vals.is_empty() {
            if !allow_zip64 {
                return Err(large_zip_file(
                    interp,
                    "Filesize would require ZIP64 extensions",
                ));
            }
            extra_data.extend_from_slice(&1u16.to_le_bytes());
            extra_data.extend_from_slice(&((z64_vals.len() * 8) as u16).to_le_bytes());
            for v in z64_vals {
                extra_data.extend_from_slice(&v.to_le_bytes());
            }
            min_version = ZIP64_VERSION;
        }

        let compress_type = get_attr_i64(interp, zinfo, "compress_type")?;
        if compress_type == ZIP_BZIP2 {
            min_version = min_version.max(BZIP2_VERSION);
        } else if compress_type == ZIP_LZMA {
            min_version = min_version.max(LZMA_VERSION);
        }

        let extract_version = get_attr_i64(interp, zinfo, "extract_version")?.max(min_version);
        let create_version = get_attr_i64(interp, zinfo, "create_version")?.max(min_version);
        let create_system = get_attr_i64(interp, zinfo, "create_system")? as u8;
        let reserved = get_attr_i64(interp, zinfo, "reserved")? as u8;
        let crc = get_attr_u64(interp, zinfo, "CRC")? as u32;
        let internal_attr = get_attr_i64(interp, zinfo, "internal_attr")? as u16;
        let external_attr = get_attr_u64(interp, zinfo, "external_attr")? as u32;
        let comment = get_attr_bytes(interp, zinfo, "comment")?;
        let (fname_bytes, flag_bits) = encode_filename_flags_raw(interp, zinfo)?;

        let cd = pack_central_dir_header(
            create_version as u8,
            create_system,
            extract_version as u8,
            reserved,
            flag_bits,
            compress_type as u16,
            dostime,
            dosdate,
            crc,
            out_csize,
            out_fsize,
            fname_bytes.len() as u16,
            extra_data.len() as u16,
            comment.len() as u16,
            0,
            internal_attr,
            external_attr,
            out_hoff,
        );

        let mut rec =
            Vec::with_capacity(cd.len() + fname_bytes.len() + extra_data.len() + comment.len());
        rec.extend_from_slice(&cd);
        rec.extend_from_slice(&fname_bytes);
        rec.extend_from_slice(&extra_data);
        rec.extend_from_slice(&comment);
        method(interp, &fp, "write", &[Value::bytes(rec)])?;
    }

    let pos2 = method(interp, &fp, "tell", &[])
        .ok()
        .and_then(|v| int_i64(&v))
        .unwrap_or(start_dir_before as i64) as u64;
    let cd_count = items.len() as u64;
    let cd_size = pos2.saturating_sub(start_dir_before);
    let cd_offset = start_dir_before;

    let requires_zip64 = if cd_count > ZIP_FILECOUNT_LIMIT as u64 {
        Some("Files count")
    } else if cd_offset > ZIP64_LIMIT as u64 {
        Some("Central directory offset")
    } else if cd_size > ZIP64_LIMIT as u64 {
        Some("Central directory size")
    } else {
        None
    };

    let (eocd_count, eocd_size, eocd_offset) = if let Some(reason) = requires_zip64 {
        if !allow_zip64 {
            return Err(large_zip_file(
                interp,
                format!("{reason} would require ZIP64 extensions"),
            ));
        }
        let z64_end = pack_zip64_end_central_dir(cd_count, cd_count, cd_size, cd_offset);
        let z64_loc = pack_zip64_locator(pos2);
        let mut z64_buf = Vec::with_capacity(z64_end.len() + z64_loc.len());
        z64_buf.extend_from_slice(&z64_end);
        z64_buf.extend_from_slice(&z64_loc);
        method(interp, &fp, "write", &[Value::bytes(z64_buf)])?;
        (
            cd_count.min(0xFFFF) as u16,
            cd_size.min(0xFFFF_FFFF) as u32,
            cd_offset.min(0xFFFF_FFFF) as u32,
        )
    } else {
        (cd_count as u16, cd_size as u32, cd_offset as u32)
    };

    let comment = get_attr_bytes(interp, &self_val, "_comment")?;
    let eocd = pack_end_central_dir(
        eocd_count,
        eocd_count,
        eocd_size,
        eocd_offset,
        comment.len() as u16,
    );
    let mut tail = Vec::with_capacity(eocd.len() + comment.len());
    tail.extend_from_slice(&eocd);
    tail.extend_from_slice(&comment);
    method(interp, &fp, "write", &[Value::bytes(tail)])?;

    let mode = get_attr_str(interp, &self_val, "mode")?;
    if mode == "a" && hasattr(interp, &fp, "truncate")? {
        let _ = method(interp, &fp, "truncate", &[]);
    }
    if hasattr(interp, &fp, "flush")? {
        method(interp, &fp, "flush", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn close(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_ZF_NOARG, args)?;
    let self_val = b.take_or_none(0);
    let fp = interp.get_attr(&self_val, "fp")?;
    if fp.is_none() {
        return Ok(Value::none());
    }
    if attr_truthy(interp, &self_val, "_writing")? {
        return Err(value_error(
            "Can't close the ZIP file while there is an open writing handle on it. \
             Close the writing handle before closing the zip.",
        ));
    }

    let write_res: Result<()> = (|| {
        let mode = get_attr_str(interp, &self_val, "mode")?;
        let did_modify = attr_truthy(interp, &self_val, "_didModify")?;
        if matches!(mode.as_str(), "w" | "x" | "a") && did_modify {
            let seekable = attr_truthy(interp, &self_val, "_seekable")?;
            if seekable {
                let start_dir = interp.get_attr(&self_val, "start_dir")?;
                method(interp, &fp, "seek", &[start_dir])?;
            }
            method(interp, &self_val, "_write_end_record", &[])?;
        }
        Ok(())
    })();

    let _ = set_attr(interp, &self_val, "fp", Value::none());
    let close_res = method(interp, &self_val, "_fpclose", &[fp]);
    write_res?;
    close_res?;
    Ok(Value::none())
}

// ===========================================================================
// PyZipFile(ZipFile)
// ===========================================================================

pub(super) fn pyzf_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PYZF_INIT, args)?;
    let self_val = b.take_or_none(0);
    let file_val = b.take_or_none(1);
    let mode_val = b.take_or(2, || Value::string("r"));
    let comp_val = b.take_or(3, || Value::int(ZIP_STORED));
    let allow_z64_val = b.take_or(4, || Value::bool_(true));
    let optimize_val = b.take_or(5, || Value::int(-1));

    let zf_cls = global("ZipFile")?;
    method_kw(
        interp,
        &zf_cls,
        "__init__",
        &[self_val.clone(), file_val],
        &[
            ("mode", mode_val),
            ("compression", comp_val),
            ("allowZip64", allow_z64_val),
        ],
    )?;
    set_attr(interp, &self_val, "_optimize", optimize_val)?;
    Ok(Value::none())
}

fn compile_py_file(
    interp: &mut Interpreter,
    self_val: &Value,
    file: &str,
    optimize: i64,
) -> Result<bool> {
    let py_compile = interp.load_module("py_compile")?;
    let debug = get_attr_i64(interp, self_val, "debug").unwrap_or(0);
    if debug != 0 {
        let _ = call(
            interp,
            Value::builtin_function("print"),
            &[Value::string("Compiling"), Value::string(file)],
        );
    }
    let err_cls = super::support::class_of(
        Some(interp.get_attr(&py_compile, "PyCompileError")?),
        "PyCompileError",
    )?;
    let attempt = try_except_classes(interp, &[err_cls], |interp| {
        method_kw(
            interp,
            &py_compile,
            "compile",
            &[Value::string(file)],
            &[
                ("doraise", Value::bool_(true)),
                ("optimize", Value::int(optimize)),
            ],
        )
    })?;
    match attempt {
        Ok(_) => Ok(true),
        Err(err) => {
            if let Ok(exc) = interp.materialize_pyerror(err)
                && let Ok(msg) = interp.get_attr(&exc, "msg")
            {
                let _ = call(interp, Value::builtin_function("print"), &[msg]);
            }
            Ok(false)
        }
    }
}

fn is_fresh_pyc(
    interp: &mut Interpreter,
    os_mod: &Value,
    os_path: &Value,
    pyc: &str,
    py: &str,
) -> Result<bool> {
    if !method_truthy(interp, os_path, "isfile", &[Value::string(pyc)])? {
        return Ok(false);
    }
    let st_pyc = method(interp, os_mod, "stat", &[Value::string(pyc)])?;
    let st_py = method(interp, os_mod, "stat", &[Value::string(py)])?;
    let m_pyc = interp.get_attr(&st_pyc, "st_mtime")?;
    let m_py = interp.get_attr(&st_py, "st_mtime")?;
    compare(interp, &m_pyc, BinaryOp::Ge, &m_py)
}

pub(super) fn pyzf_get_codename(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_PYZF_GET_CODENAME, args)?;
    let self_val = b.take_or_none(0);
    let pathname =
        str_text(&b.take_or_none(1)).ok_or_else(|| type_error("pathname must be str"))?;
    let basename =
        str_text(&b.take_or_none(2)).ok_or_else(|| type_error("basename must be str"))?;

    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let imp_util = interp.load_module("importlib.util")?;
    let sys_mod = interp.load_module("sys")?;

    let file_py = format!("{pathname}.py");
    let file_pyc = format!("{pathname}.pyc");

    let pycache_opt0 = str_text(&method_kw(
        interp,
        &imp_util,
        "cache_from_source",
        &[Value::string(&file_py)],
        &[("optimization", Value::string(""))],
    )?)
    .unwrap_or_default();
    let pycache_opt1 = str_text(&method_kw(
        interp,
        &imp_util,
        "cache_from_source",
        &[Value::string(&file_py)],
        &[("optimization", Value::int(1))],
    )?)
    .unwrap_or_default();
    let pycache_opt2 = str_text(&method_kw(
        interp,
        &imp_util,
        "cache_from_source",
        &[Value::string(&file_py)],
        &[("optimization", Value::int(2))],
    )?)
    .unwrap_or_default();

    let optimize = get_attr_i64(interp, &self_val, "_optimize").unwrap_or(-1);
    let (fname, arcname) = if optimize == -1 {
        if is_fresh_pyc(interp, &os_mod, &os_path, &file_pyc, &file_py)? {
            (file_pyc.clone(), file_pyc.clone())
        } else if is_fresh_pyc(interp, &os_mod, &os_path, &pycache_opt0, &file_py)? {
            (pycache_opt0, file_pyc)
        } else if is_fresh_pyc(interp, &os_mod, &os_path, &pycache_opt1, &file_py)? {
            (pycache_opt1, file_pyc)
        } else if is_fresh_pyc(interp, &os_mod, &os_path, &pycache_opt2, &file_py)? {
            (pycache_opt2, file_pyc)
        } else if compile_py_file(interp, &self_val, &file_py, -1)? {
            let flags = interp.get_attr(&sys_mod, "flags")?;
            let sys_opt = get_attr_i64(interp, &flags, "optimize").unwrap_or(0);
            let f = match sys_opt {
                0 => pycache_opt0,
                1 => pycache_opt1,
                _ => pycache_opt2,
            };
            (f, file_pyc)
        } else {
            (file_py.clone(), file_py)
        }
    } else {
        let target = match optimize {
            0 => pycache_opt0,
            1 => pycache_opt1,
            2 => pycache_opt2,
            other => {
                return Err(value_error(format!(
                    "invalid value for 'optimize': {other}"
                )));
            }
        };
        if is_fresh_pyc(interp, &os_mod, &os_path, &target, &file_py)?
            || compile_py_file(interp, &self_val, &file_py, optimize)?
        {
            (target, file_pyc)
        } else {
            (file_py.clone(), file_py)
        }
    };

    let split_res = method(interp, &os_path, "split", &[Value::string(arcname)])?;
    let parts = interp.collect_iterable(&split_res)?;
    let mut archivename = parts.get(1).and_then(str_text).unwrap_or_default();
    if !basename.is_empty() {
        archivename = format!("{basename}/{archivename}");
    }
    Ok(Value::tuple(vec![
        Value::string(fname),
        Value::string(archivename),
    ]))
}

pub(super) fn pyzf_writepy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_PYZF_WRITEPY, args)?;
    let self_val = b.take_or_none(0);
    let pathname_val = b.take_or_none(1);
    let basename_val = b.take_or(2, || Value::string(""));
    let filterfunc = b.take_or_none(3);

    let pathname = fspath_str(interp, &pathname_val)?;
    let basename = str_text(&basename_val).ok_or_else(|| type_error("basename must be str"))?;
    let os_mod = interp.load_module("os")?;
    let os_path = interp.get_attr(&os_mod, "path")?;
    let debug = get_attr_i64(interp, &self_val, "debug").unwrap_or(0);

    if !filterfunc.is_none() {
        let keep = call(interp, filterfunc.clone(), &[Value::string(&pathname)])?;
        if !truthy(interp, &keep)? {
            if debug != 0 {
                let is_d = method_truthy(interp, &os_path, "isdir", &[Value::string(&pathname)])?;
                let label = if is_d { "path" } else { "file" };
                let _ = call(
                    interp,
                    Value::builtin_function("print"),
                    &[Value::string(format!(
                        "{label} {pathname:?} skipped by filterfunc"
                    ))],
                );
            }
            return Ok(Value::none());
        }
    }

    let split_res = method(interp, &os_path, "split", &[Value::string(&pathname)])?;
    let split_parts = interp.collect_iterable(&split_res)?;
    let name = split_parts.get(1).and_then(str_text).unwrap_or_default();

    let is_dir = method_truthy(interp, &os_path, "isdir", &[Value::string(&pathname)])?;
    if is_dir {
        let initname_val = method(
            interp,
            &os_path,
            "join",
            &[Value::string(&pathname), Value::string("__init__.py")],
        )?;
        let initname = str_text(&initname_val).unwrap_or_default();
        if method_truthy(interp, &os_path, "isfile", &[Value::string(&initname)])? {
            let pkg_base = if basename.is_empty() {
                name
            } else {
                format!("{basename}/{name}")
            };
            let stem = &initname[..initname.len().saturating_sub(3)];
            let pair = method(
                interp,
                &self_val,
                "_get_codename",
                &[Value::string(stem), Value::string(&pkg_base)],
            )?;
            let pair_items = interp.collect_iterable(&pair)?;
            method(interp, &self_val, "write", &pair_items[..2])?;

            let entries_val = method(interp, &os_mod, "listdir", &[Value::string(&pathname)])?;
            let mut dirlist: Vec<String> = interp
                .collect_iterable(&entries_val)?
                .into_iter()
                .filter_map(|v| str_text(&v))
                .filter(|s| s != "__init__.py")
                .collect();
            dirlist.sort();

            for filename in dirlist {
                let path = str_text(&method(
                    interp,
                    &os_path,
                    "join",
                    &[Value::string(&pathname), Value::string(&filename)],
                )?)
                .unwrap_or_default();
                if method_truthy(interp, &os_path, "isdir", &[Value::string(&path)])? {
                    let sub_init = method(
                        interp,
                        &os_path,
                        "join",
                        &[Value::string(&path), Value::string("__init__.py")],
                    )?;
                    if method_truthy(interp, &os_path, "isfile", &[sub_init])? {
                        method_kw(
                            interp,
                            &self_val,
                            "writepy",
                            &[Value::string(&path), Value::string(&pkg_base)],
                            &[("filterfunc", filterfunc.clone())],
                        )?;
                    }
                } else if filename.ends_with(".py") {
                    if !filterfunc.is_none() {
                        let keep = call(interp, filterfunc.clone(), &[Value::string(&path)])?;
                        if !truthy(interp, &keep)? {
                            continue;
                        }
                    }
                    let stem = &path[..path.len() - 3];
                    let pair = method(
                        interp,
                        &self_val,
                        "_get_codename",
                        &[Value::string(stem), Value::string(&pkg_base)],
                    )?;
                    let pair_items = interp.collect_iterable(&pair)?;
                    method(interp, &self_val, "write", &pair_items[..2])?;
                }
            }
        } else {
            let entries_val = method(interp, &os_mod, "listdir", &[Value::string(&pathname)])?;
            let mut dirlist: Vec<String> = interp
                .collect_iterable(&entries_val)?
                .into_iter()
                .filter_map(|v| str_text(&v))
                .collect();
            dirlist.sort();

            for filename in dirlist {
                if !filename.ends_with(".py") {
                    continue;
                }
                let path = str_text(&method(
                    interp,
                    &os_path,
                    "join",
                    &[Value::string(&pathname), Value::string(&filename)],
                )?)
                .unwrap_or_default();
                if !filterfunc.is_none() {
                    let keep = call(interp, filterfunc.clone(), &[Value::string(&path)])?;
                    if !truthy(interp, &keep)? {
                        continue;
                    }
                }
                let stem = &path[..path.len() - 3];
                let pair = method(
                    interp,
                    &self_val,
                    "_get_codename",
                    &[Value::string(stem), Value::string(&basename)],
                )?;
                let pair_items = interp.collect_iterable(&pair)?;
                method(interp, &self_val, "write", &pair_items[..2])?;
            }
        }
    } else {
        if !pathname.ends_with(".py") {
            return Err(runtime_error(
                "Files added with writepy() must end with \".py\"",
            ));
        }
        let stem = &pathname[..pathname.len() - 3];
        let pair = method(
            interp,
            &self_val,
            "_get_codename",
            &[Value::string(stem), Value::string(&basename)],
        )?;
        let pair_items = interp.collect_iterable(&pair)?;
        method(interp, &self_val, "write", &pair_items[..2])?;
    }

    Ok(Value::none())
}

// ===========================================================================
// CLI main(args=None)
// ===========================================================================

fn add_to_zip_recursive(
    interp: &mut Interpreter,
    os_mod: &Value,
    os_path: &Value,
    zf: &Value,
    path: &str,
    zippath: &str,
) -> Result<()> {
    if method_truthy(interp, os_path, "isfile", &[Value::string(path)])? {
        method(
            interp,
            zf,
            "write",
            &[
                Value::string(path),
                Value::string(zippath),
                Value::int(ZIP_DEFLATED),
            ],
        )?;
    } else if method_truthy(interp, os_path, "isdir", &[Value::string(path)])? {
        if !zippath.is_empty() {
            method(
                interp,
                zf,
                "write",
                &[Value::string(path), Value::string(zippath)],
            )?;
        }
        let entries_val = method(interp, os_mod, "listdir", &[Value::string(path)])?;
        let mut names: Vec<String> = interp
            .collect_iterable(&entries_val)?
            .into_iter()
            .filter_map(|v| str_text(&v))
            .collect();
        names.sort();
        for nm in names {
            let child_path = str_text(&method(
                interp,
                os_path,
                "join",
                &[Value::string(path), Value::string(&nm)],
            )?)
            .unwrap_or_default();
            let child_zip = str_text(&method(
                interp,
                os_path,
                "join",
                &[Value::string(zippath), Value::string(&nm)],
            )?)
            .unwrap_or_default();
            add_to_zip_recursive(interp, os_mod, os_path, zf, &child_path, &child_zip)?;
        }
    }
    Ok(())
}

pub(super) fn main_impl(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_MAIN, args)?;
    let cli_args = b.take_or_none(0);

    let argparse = interp.load_module("argparse")?;
    let parser_cls = interp.get_attr(&argparse, "ArgumentParser")?;
    let parser = call_kw(
        interp,
        parser_cls,
        &[],
        &[(
            "description",
            Value::string("A simple command-line interface for zipfile module."),
        )],
    )?;
    let group = method_kw(
        interp,
        &parser,
        "add_mutually_exclusive_group",
        &[],
        &[("required", Value::bool_(true))],
    )?;
    let g_add = interp.get_attr(&group, "add_argument")?;
    call_kw(
        interp,
        g_add.clone(),
        &[Value::string("-l"), Value::string("--list")],
        &[
            ("metavar", Value::string("<zipfile>")),
            ("help", Value::string("Show listing of a zipfile")),
        ],
    )?;
    call_kw(
        interp,
        g_add.clone(),
        &[Value::string("-e"), Value::string("--extract")],
        &[
            ("nargs", Value::int(2)),
            (
                "metavar",
                Value::tuple(vec![
                    Value::string("<zipfile>"),
                    Value::string("<output_dir>"),
                ]),
            ),
            ("help", Value::string("Extract zipfile into target dir")),
        ],
    )?;
    call_kw(
        interp,
        g_add.clone(),
        &[Value::string("-c"), Value::string("--create")],
        &[
            ("nargs", Value::string("+")),
            (
                "metavar",
                Value::tuple(vec![Value::string("<name>"), Value::string("<file>")]),
            ),
            ("help", Value::string("Create zipfile from sources")),
        ],
    )?;
    call_kw(
        interp,
        g_add,
        &[Value::string("-t"), Value::string("--test")],
        &[
            ("metavar", Value::string("<zipfile>")),
            ("help", Value::string("Test if a zipfile is valid")),
        ],
    )?;
    let p_add = interp.get_attr(&parser, "add_argument")?;
    call_kw(
        interp,
        p_add,
        &[Value::string("--metadata-encoding")],
        &[
            ("metavar", Value::string("<encoding>")),
            (
                "help",
                Value::string("Specify encoding of member names for -l, -e and -t"),
            ),
        ],
    )?;

    let parsed = method(interp, &parser, "parse_args", &[cli_args])?;
    let encoding = interp.get_attr(&parsed, "metadata_encoding")?;
    let test_v = interp.get_attr(&parsed, "test")?;
    let list_v = interp.get_attr(&parsed, "list")?;
    let extract_v = interp.get_attr(&parsed, "extract")?;
    let create_v = interp.get_attr(&parsed, "create")?;
    let zf_cls = global("ZipFile")?;

    if !test_v.is_none() {
        let zf = call_kw(
            interp,
            zf_cls,
            &[test_v, Value::string("r")],
            &[("metadata_encoding", encoding)],
        )?;
        let badfile = method(interp, &zf, "testzip", &[]);
        let _ = method(interp, &zf, "close", &[]);
        let badfile = badfile?;
        if truthy(interp, &badfile)? {
            let br = repr_of(interp, &badfile)?;
            call(
                interp,
                Value::builtin_function("print"),
                &[Value::string(format!(
                    "The following enclosed file is corrupted: {br}"
                ))],
            )?;
        }
        call(
            interp,
            Value::builtin_function("print"),
            &[Value::string("Done testing")],
        )?;
    } else if !list_v.is_none() {
        let zf = call_kw(
            interp,
            zf_cls,
            &[list_v, Value::string("r")],
            &[("metadata_encoding", encoding)],
        )?;
        let res = method(interp, &zf, "printdir", &[]);
        let _ = method(interp, &zf, "close", &[]);
        res?;
    } else if !extract_v.is_none() {
        let items = interp.collect_iterable(&extract_v)?;
        let zf = call_kw(
            interp,
            zf_cls,
            &[items[0].clone(), Value::string("r")],
            &[("metadata_encoding", encoding)],
        )?;
        let res = method(interp, &zf, "extractall", &[items[1].clone()]);
        let _ = method(interp, &zf, "close", &[]);
        res?;
    } else if !create_v.is_none() {
        if truthy(interp, &encoding)? {
            let sys_mod = interp.load_module("sys")?;
            let stderr = interp.get_attr(&sys_mod, "stderr")?;
            call_kw(
                interp,
                Value::builtin_function("print"),
                &[Value::string(
                    "Non-conforming encodings not supported with -c.",
                )],
                &[("file", stderr)],
            )?;
            method(interp, &sys_mod, "exit", &[Value::int(1)])?;
            return Ok(Value::none());
        }
        let mut items = interp.collect_iterable(&create_v)?;
        let zip_name = items.remove(0);
        let os_mod = interp.load_module("os")?;
        let os_path = interp.get_attr(&os_mod, "path")?;
        let curdir = get_attr_str(interp, &os_mod, "curdir")?;
        let pardir = get_attr_str(interp, &os_mod, "pardir")?;
        let zf = call(interp, zf_cls, &[zip_name, Value::string("w")])?;
        let res: Result<()> = (|| {
            for p_val in items {
                let p = str_text(&p_val).unwrap_or_default();
                let mut zippath =
                    str_text(&method(interp, &os_path, "basename", &[Value::string(&p)])?)
                        .unwrap_or_default();
                if zippath.is_empty() {
                    let dn = method(interp, &os_path, "dirname", &[Value::string(&p)])?;
                    zippath =
                        str_text(&method(interp, &os_path, "basename", &[dn])?).unwrap_or_default();
                }
                if zippath.is_empty() || zippath == curdir || zippath == pardir {
                    zippath.clear();
                }
                add_to_zip_recursive(interp, &os_mod, &os_path, &zf, &p, &zippath)?;
            }
            Ok(())
        })();
        let close_r = method(interp, &zf, "close", &[]);
        res?;
        close_r?;
    }

    Ok(Value::none())
}
