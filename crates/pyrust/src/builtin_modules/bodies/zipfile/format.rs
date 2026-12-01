//! ZIP binary record parsing & serialization (EOCD, ZIP64 EOCD & Locator,
//! Central Directory, Local File Header, Extra fields) and `is_zipfile`.

use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::support::{
    SIG_CENTRAL_DIR, SIG_END_CENTRAL_DIR, SIG_LOCAL_FILE_HEADER, SIG_ZIP64_END_CENTRAL_DIR,
    SIG_ZIP64_LOCATOR, SIZE_CENTRAL_DIR, SIZE_END_CENTRAL_DIR, SIZE_LOCAL_HEADER,
    SIZE_ZIP64_END_CENTRAL_DIR, SIZE_ZIP64_LOCATOR, ZIP_MAX_COMMENT, bad_zip_file,
    builtin_exc_class, call, fspath_str, global_class, hasattr, int_i64, method,
    try_except_classes, u64_to_value,
};

#[derive(Clone, Debug)]
pub(super) struct EndRec {
    pub(super) signature: [u8; 4],
    pub(super) disk_num: u32,
    pub(super) disk_cd: u32,
    pub(super) entries_this_disk: u64,
    pub(super) entries_total: u64,
    pub(super) cd_size: u64,
    pub(super) cd_offset: u64,
    pub(super) comment_len: u16,
    pub(super) comment: Vec<u8>,
    pub(super) eocd_location: u64,
    pub(super) is_zip64: bool,
}

#[derive(Clone, Debug)]
pub(super) struct LocalHeader {
    pub(super) flag_bits: u16,
    pub(super) fname_len: u16,
    pub(super) extra_len: u16,
}

#[derive(Clone, Debug)]
pub(super) struct CentralDirHeader {
    pub(super) create_version: u8,
    pub(super) create_system: u8,
    pub(super) extract_version: u8,
    pub(super) reserved: u8,
    pub(super) flag_bits: u16,
    pub(super) compress_type: u16,
    pub(super) dostime: u16,
    pub(super) dosdate: u16,
    pub(super) crc: u32,
    pub(super) compress_size: u32,
    pub(super) file_size: u32,
    pub(super) fname_len: u16,
    pub(super) extra_len: u16,
    pub(super) comment_len: u16,
    pub(super) volume: u16,
    pub(super) internal_attr: u16,
    pub(super) external_attr: u32,
    pub(super) header_offset: u32,
}

#[inline]
fn rd_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

#[inline]
fn rd_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn rd_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

pub(super) fn parse_local_header(interp: &mut Interpreter, data: &[u8]) -> Result<LocalHeader> {
    if data.len() != SIZE_LOCAL_HEADER {
        return Err(bad_zip_file(interp, "Truncated file header"));
    }
    if &data[0..4] != SIG_LOCAL_FILE_HEADER {
        return Err(bad_zip_file(interp, "Bad magic number for file header"));
    }
    Ok(LocalHeader {
        flag_bits: rd_u16(data, 6),
        fname_len: rd_u16(data, 26),
        extra_len: rd_u16(data, 28),
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn pack_local_header(
    extract_version: u8,
    reserved: u8,
    flag_bits: u16,
    compress_type: u16,
    dostime: u16,
    dosdate: u16,
    crc: u32,
    compress_size: u32,
    file_size: u32,
    fname_len: u16,
    extra_len: u16,
) -> [u8; SIZE_LOCAL_HEADER] {
    let mut out = [0u8; SIZE_LOCAL_HEADER];
    out[0..4].copy_from_slice(SIG_LOCAL_FILE_HEADER);
    out[4] = extract_version;
    out[5] = reserved;
    out[6..8].copy_from_slice(&flag_bits.to_le_bytes());
    out[8..10].copy_from_slice(&compress_type.to_le_bytes());
    out[10..12].copy_from_slice(&dostime.to_le_bytes());
    out[12..14].copy_from_slice(&dosdate.to_le_bytes());
    out[14..18].copy_from_slice(&crc.to_le_bytes());
    out[18..22].copy_from_slice(&compress_size.to_le_bytes());
    out[22..26].copy_from_slice(&file_size.to_le_bytes());
    out[26..28].copy_from_slice(&fname_len.to_le_bytes());
    out[28..30].copy_from_slice(&extra_len.to_le_bytes());
    out
}

pub(super) fn parse_central_dir_header(
    interp: &mut Interpreter,
    data: &[u8],
) -> Result<CentralDirHeader> {
    if data.len() != SIZE_CENTRAL_DIR {
        return Err(bad_zip_file(interp, "Truncated central directory"));
    }
    if &data[0..4] != SIG_CENTRAL_DIR {
        return Err(bad_zip_file(
            interp,
            "Bad magic number for central directory",
        ));
    }
    Ok(CentralDirHeader {
        create_version: data[4],
        create_system: data[5],
        extract_version: data[6],
        reserved: data[7],
        flag_bits: rd_u16(data, 8),
        compress_type: rd_u16(data, 10),
        dostime: rd_u16(data, 12),
        dosdate: rd_u16(data, 14),
        crc: rd_u32(data, 16),
        compress_size: rd_u32(data, 20),
        file_size: rd_u32(data, 24),
        fname_len: rd_u16(data, 28),
        extra_len: rd_u16(data, 30),
        comment_len: rd_u16(data, 32),
        volume: rd_u16(data, 34),
        internal_attr: rd_u16(data, 36),
        external_attr: rd_u32(data, 38),
        header_offset: rd_u32(data, 42),
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn pack_central_dir_header(
    create_version: u8,
    create_system: u8,
    extract_version: u8,
    reserved: u8,
    flag_bits: u16,
    compress_type: u16,
    dostime: u16,
    dosdate: u16,
    crc: u32,
    compress_size: u32,
    file_size: u32,
    fname_len: u16,
    extra_len: u16,
    comment_len: u16,
    volume: u16,
    internal_attr: u16,
    external_attr: u32,
    header_offset: u32,
) -> [u8; SIZE_CENTRAL_DIR] {
    let mut out = [0u8; SIZE_CENTRAL_DIR];
    out[0..4].copy_from_slice(SIG_CENTRAL_DIR);
    out[4] = create_version;
    out[5] = create_system;
    out[6] = extract_version;
    out[7] = reserved;
    out[8..10].copy_from_slice(&flag_bits.to_le_bytes());
    out[10..12].copy_from_slice(&compress_type.to_le_bytes());
    out[12..14].copy_from_slice(&dostime.to_le_bytes());
    out[14..16].copy_from_slice(&dosdate.to_le_bytes());
    out[16..20].copy_from_slice(&crc.to_le_bytes());
    out[20..24].copy_from_slice(&compress_size.to_le_bytes());
    out[24..28].copy_from_slice(&file_size.to_le_bytes());
    out[28..30].copy_from_slice(&fname_len.to_le_bytes());
    out[30..32].copy_from_slice(&extra_len.to_le_bytes());
    out[32..34].copy_from_slice(&comment_len.to_le_bytes());
    out[34..36].copy_from_slice(&volume.to_le_bytes());
    out[36..38].copy_from_slice(&internal_attr.to_le_bytes());
    out[38..42].copy_from_slice(&external_attr.to_le_bytes());
    out[42..46].copy_from_slice(&header_offset.to_le_bytes());
    out
}

pub(super) fn pack_end_central_dir(
    entries_this_disk: u16,
    entries_total: u16,
    cd_size: u32,
    cd_offset: u32,
    comment_len: u16,
) -> [u8; SIZE_END_CENTRAL_DIR] {
    let mut out = [0u8; SIZE_END_CENTRAL_DIR];
    out[0..4].copy_from_slice(SIG_END_CENTRAL_DIR);
    out[4..6].copy_from_slice(&0u16.to_le_bytes());
    out[6..8].copy_from_slice(&0u16.to_le_bytes());
    out[8..10].copy_from_slice(&entries_this_disk.to_le_bytes());
    out[10..12].copy_from_slice(&entries_total.to_le_bytes());
    out[12..16].copy_from_slice(&cd_size.to_le_bytes());
    out[16..20].copy_from_slice(&cd_offset.to_le_bytes());
    out[20..22].copy_from_slice(&comment_len.to_le_bytes());
    out
}

pub(super) fn pack_zip64_end_central_dir(
    entries_this_disk: u64,
    entries_total: u64,
    cd_size: u64,
    cd_offset: u64,
) -> [u8; SIZE_ZIP64_END_CENTRAL_DIR] {
    let mut out = [0u8; SIZE_ZIP64_END_CENTRAL_DIR];
    out[0..4].copy_from_slice(SIG_ZIP64_END_CENTRAL_DIR);
    out[4..12].copy_from_slice(&44u64.to_le_bytes());
    out[12..14].copy_from_slice(&45u16.to_le_bytes());
    out[14..16].copy_from_slice(&45u16.to_le_bytes());
    out[16..20].copy_from_slice(&0u32.to_le_bytes());
    out[20..24].copy_from_slice(&0u32.to_le_bytes());
    out[24..32].copy_from_slice(&entries_this_disk.to_le_bytes());
    out[32..40].copy_from_slice(&entries_total.to_le_bytes());
    out[40..48].copy_from_slice(&cd_size.to_le_bytes());
    out[48..56].copy_from_slice(&cd_offset.to_le_bytes());
    out
}

pub(super) fn pack_zip64_locator(z64_offset: u64) -> [u8; SIZE_ZIP64_LOCATOR] {
    let mut out = [0u8; SIZE_ZIP64_LOCATOR];
    out[0..4].copy_from_slice(SIG_ZIP64_LOCATOR);
    out[4..8].copy_from_slice(&0u32.to_le_bytes());
    out[8..16].copy_from_slice(&z64_offset.to_le_bytes());
    out[16..20].copy_from_slice(&1u32.to_le_bytes());
    out
}

/// Remove Extra Fields with specified IDs (CPython `_strip_extra`).
pub(super) fn strip_extra(extra: &[u8], xids: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(extra.len());
    let mut i = 0;
    while i + 4 <= extra.len() {
        let xid = rd_u16(extra, i);
        let xlen = rd_u16(extra, i + 2) as usize;
        let j = (i + 4 + xlen).min(extra.len());
        if !xids.contains(&xid) {
            out.extend_from_slice(&extra[i..j]);
        }
        i = j;
    }
    if i < extra.len() {
        out.extend_from_slice(&extra[i..]);
    }
    out
}

fn fp_read_bytes(interp: &mut Interpreter, fp: &Value, n: Option<usize>) -> Result<Vec<u8>> {
    let v = match n {
        Some(len) => method(interp, fp, "read", &[Value::int(len as i64)])?,
        None => method(interp, fp, "read", &[])?,
    };
    match v.kind() {
        ValueKind::Bytes(b) => Ok(b.to_vec()),
        _ => Ok(Vec::new()),
    }
}

fn parse_eocd_22(data: &[u8], comment: Vec<u8>, eocd_pos: u64) -> EndRec {
    EndRec {
        signature: *SIG_END_CENTRAL_DIR,
        disk_num: u32::from(rd_u16(data, 4)),
        disk_cd: u32::from(rd_u16(data, 6)),
        entries_this_disk: u64::from(rd_u16(data, 8)),
        entries_total: u64::from(rd_u16(data, 10)),
        cd_size: u64::from(rd_u32(data, 12)),
        cd_offset: u64::from(rd_u32(data, 16)),
        comment_len: rd_u16(data, 20),
        comment,
        eocd_location: eocd_pos,
        is_zip64: false,
    }
}

fn read_end_rec_64(
    interp: &mut Interpreter,
    fp: &Value,
    filesize: u64,
    mut endrec: EndRec,
) -> Result<EndRec> {
    if endrec.eocd_location < SIZE_ZIP64_LOCATOR as u64 {
        return Ok(endrec);
    }
    let loc_pos = endrec.eocd_location - SIZE_ZIP64_LOCATOR as u64;
    let os_err = builtin_exc_class("OSError")?;
    let seek_res = try_except_classes(interp, &[os_err], |interp| {
        method(interp, fp, "seek", &[u64_to_value(loc_pos), Value::int(0)])
    })?;
    if seek_res.is_err() {
        return Ok(endrec);
    }
    let loc_data = fp_read_bytes(interp, fp, Some(SIZE_ZIP64_LOCATOR))?;
    if loc_data.len() != SIZE_ZIP64_LOCATOR || &loc_data[0..4] != SIG_ZIP64_LOCATOR {
        return Ok(endrec);
    }
    let diskno = rd_u32(&loc_data, 4);
    let reloff = rd_u64(&loc_data, 8);
    let disks = rd_u32(&loc_data, 16);
    if diskno != 0 || disks > 1 {
        return Err(bad_zip_file(
            interp,
            "zipfiles that span multiple disks are not supported",
        ));
    }

    // Try standard position right before locator first, or fall back to reloff.
    let z64_pos = if loc_pos >= SIZE_ZIP64_END_CENTRAL_DIR as u64 {
        loc_pos - SIZE_ZIP64_END_CENTRAL_DIR as u64
    } else if reloff + SIZE_ZIP64_END_CENTRAL_DIR as u64 <= filesize {
        reloff
    } else {
        return Ok(endrec);
    };
    method(interp, fp, "seek", &[u64_to_value(z64_pos), Value::int(0)])?;
    let z64_data = fp_read_bytes(interp, fp, Some(SIZE_ZIP64_END_CENTRAL_DIR))?;
    if z64_data.len() != SIZE_ZIP64_END_CENTRAL_DIR || &z64_data[0..4] != SIG_ZIP64_END_CENTRAL_DIR
    {
        // Try reloff if different.
        if reloff != z64_pos && reloff + SIZE_ZIP64_END_CENTRAL_DIR as u64 <= filesize {
            method(interp, fp, "seek", &[u64_to_value(reloff), Value::int(0)])?;
            let alt = fp_read_bytes(interp, fp, Some(SIZE_ZIP64_END_CENTRAL_DIR))?;
            if alt.len() == SIZE_ZIP64_END_CENTRAL_DIR && &alt[0..4] == SIG_ZIP64_END_CENTRAL_DIR {
                endrec.signature = *SIG_ZIP64_END_CENTRAL_DIR;
                endrec.disk_num = rd_u32(&alt, 16);
                endrec.disk_cd = rd_u32(&alt, 20);
                endrec.entries_this_disk = rd_u64(&alt, 24);
                endrec.entries_total = rd_u64(&alt, 32);
                endrec.cd_size = rd_u64(&alt, 40);
                endrec.cd_offset = rd_u64(&alt, 48);
                endrec.is_zip64 = true;
                return Ok(endrec);
            }
        }
        return Ok(endrec);
    }

    endrec.signature = *SIG_ZIP64_END_CENTRAL_DIR;
    endrec.disk_num = rd_u32(&z64_data, 16);
    endrec.disk_cd = rd_u32(&z64_data, 20);
    endrec.entries_this_disk = rd_u64(&z64_data, 24);
    endrec.entries_total = rd_u64(&z64_data, 32);
    endrec.cd_size = rd_u64(&z64_data, 40);
    endrec.cd_offset = rd_u64(&z64_data, 48);
    endrec.is_zip64 = true;
    Ok(endrec)
}

/// Find and parse the End of Central Directory record (and ZIP64 EOCD if present).
pub(super) fn find_end_rec(interp: &mut Interpreter, fp: &Value) -> Result<Option<EndRec>> {
    method(interp, fp, "seek", &[Value::int(0), Value::int(2)])?;
    let filesize_val = method(interp, fp, "tell", &[])?;
    let filesize = match int_i64(&filesize_val) {
        Some(n) if n >= 0 => n as u64,
        _ => return Ok(None),
    };
    if filesize < SIZE_END_CENTRAL_DIR as u64 {
        return Ok(None);
    }

    // Fast path: no archive comment.
    let fast_pos = filesize - SIZE_END_CENTRAL_DIR as u64;
    method(interp, fp, "seek", &[u64_to_value(fast_pos), Value::int(0)])?;
    let data = fp_read_bytes(interp, fp, Some(SIZE_END_CENTRAL_DIR))?;
    if data.len() == SIZE_END_CENTRAL_DIR
        && &data[0..4] == SIG_END_CENTRAL_DIR
        && data[20] == 0
        && data[21] == 0
    {
        let rec = parse_eocd_22(&data, Vec::new(), fast_pos);
        return Ok(Some(read_end_rec_64(interp, fp, filesize, rec)?));
    }

    // Comment search path (up to 64 KiB + 22 bytes from EOF).
    let max_back = filesize.min((ZIP_MAX_COMMENT as u64) + 1 + SIZE_END_CENTRAL_DIR as u64);
    let max_start = filesize - max_back;
    method(
        interp,
        fp,
        "seek",
        &[u64_to_value(max_start), Value::int(0)],
    )?;
    let tail = fp_read_bytes(interp, fp, None)?;
    if tail.len() < SIZE_END_CENTRAL_DIR {
        return Ok(None);
    }

    // First look for an EOCD signature whose comment_len reaches exact EOF.
    let mut pos = tail.len() - SIZE_END_CENTRAL_DIR;
    loop {
        if &tail[pos..pos + 4] == SIG_END_CENTRAL_DIR {
            let comment_len = rd_u16(&tail, pos + 20) as usize;
            if pos + SIZE_END_CENTRAL_DIR + comment_len == tail.len() {
                let comment = tail[pos + SIZE_END_CENTRAL_DIR..].to_vec();
                let rec = parse_eocd_22(
                    &tail[pos..pos + SIZE_END_CENTRAL_DIR],
                    comment,
                    max_start + pos as u64,
                );
                return Ok(Some(read_end_rec_64(interp, fp, filesize, rec)?));
            }
        }
        if pos == 0 {
            break;
        }
        pos -= 1;
    }

    // Fallback matching CPython's `data.rfind(stringEndArchive)` for trailing garbage.
    let mut pos2 = tail.len() - SIZE_END_CENTRAL_DIR;
    loop {
        if &tail[pos2..pos2 + 4] == SIG_END_CENTRAL_DIR {
            let comment_len = rd_u16(&tail, pos2 + 20) as usize;
            let c_start = pos2 + SIZE_END_CENTRAL_DIR;
            let c_end = (c_start + comment_len).min(tail.len());
            let comment = tail[c_start..c_end].to_vec();
            let rec = parse_eocd_22(
                &tail[pos2..pos2 + SIZE_END_CENTRAL_DIR],
                comment,
                max_start + pos2 as u64,
            );
            return Ok(Some(read_end_rec_64(interp, fp, filesize, rec)?));
        }
        if pos2 == 0 {
            break;
        }
        pos2 -= 1;
    }

    Ok(None)
}

const SIG_END_REC_DATA: Sig = Sig {
    qualname: "_EndRecData",
    params: &["fpin"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

pub(super) fn end_rec_data_py(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_END_REC_DATA, args)?;
    let fpin = b.take_or_none(0);
    let Some(rec) = find_end_rec(interp, &fpin)? else {
        return Ok(Value::none());
    };
    Ok(Value::list(vec![
        Value::bytes(rec.signature.to_vec()),
        Value::int(i64::from(rec.disk_num)),
        Value::int(i64::from(rec.disk_cd)),
        u64_to_value(rec.entries_this_disk),
        u64_to_value(rec.entries_total),
        u64_to_value(rec.cd_size),
        u64_to_value(rec.cd_offset),
        Value::int(i64::from(rec.comment_len)),
        Value::bytes(rec.comment),
        u64_to_value(rec.eocd_location),
    ]))
}

const SIG_IS_ZIPFILE: Sig = Sig {
    qualname: "is_zipfile",
    params: &["filename"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

pub(super) fn is_zipfile_py(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_IS_ZIPFILE, args)?;
    let filename = b.take_or_none(0);

    let os_err = builtin_exc_class("OSError")?;
    let type_err = builtin_exc_class("TypeError")?;
    let bad_zip_cls = global_class("BadZipFile")?;
    let catch = [os_err, type_err, bad_zip_cls];

    let attempt = try_except_classes(interp, &catch, |interp| {
        if hasattr(interp, &filename, "read")? && hasattr(interp, &filename, "seek")? {
            let pos = method(interp, &filename, "tell", &[])?;
            let found = find_end_rec(interp, &filename);
            let _ = method(interp, &filename, "seek", &[pos]);
            Ok(found?.is_some())
        } else {
            let path_s = fspath_str(interp, &filename)?;
            let fp = call(
                interp,
                Value::builtin_function("open"),
                &[Value::string(path_s), Value::string("rb")],
            )?;
            let found = find_end_rec(interp, &fp);
            let _ = method(interp, &fp, "close", &[]);
            Ok(found?.is_some())
        }
    })?;

    Ok(Value::bool_(attempt.unwrap_or(false)))
}
