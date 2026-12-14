//! Indexing, slicing, assignment, and equality helpers for `memoryview`.

use std::rc::Rc;

use pyrust_core::{BuiltinState, BuiltinTypeOps, PyError, Result, Value, ValueKind};

use super::format::{NativeFormat, pack_element, unpack_element};
use super::{BufferBacking, MEMORYVIEW_OPS, MemoryViewState, is_memoryview_ops, released_error};

#[inline]
fn is_index_key(key: &Value) -> bool {
    matches!(
        key.kind(),
        ValueKind::Int(_) | ValueKind::Bool(_) | ValueKind::BigInt(_)
    )
}

fn value_to_i64_index(key: &Value) -> Result<i64> {
    match key.kind() {
        ValueKind::Int(n) => Ok(n),
        ValueKind::Bool(b) => Ok(i64::from(b)),
        ValueKind::BigInt(_) => Err(PyError::named(
            "IndexError",
            "cannot fit 'int' into an index-sized integer".to_string(),
        )),
        _ => Err(PyError::named(
            "TypeError",
            "memoryview: invalid slice key".to_string(),
        )),
    }
}

fn normalize_raw_index(raw: i64, dim_len: usize, dim_1based: usize) -> Result<usize> {
    if raw < 0 {
        let from_end = raw.unsigned_abs();
        if from_end > dim_len as u64 {
            return Err(PyError::named(
                "IndexError",
                format!("index out of bounds on dimension {dim_1based}"),
            ));
        }
        Ok(dim_len - from_end as usize)
    } else {
        let u = raw as u64;
        if u >= dim_len as u64 {
            return Err(PyError::named(
                "IndexError",
                format!("index out of bounds on dimension {dim_1based}"),
            ));
        }
        Ok(u as usize)
    }
}

fn normalize_nd_index(key: &Value, dim_len: usize, dim_1based: usize) -> Result<usize> {
    let raw = value_to_i64_index(key)?;
    normalize_raw_index(raw, dim_len, dim_1based)
}

fn slice_count(start: i64, stop: i64, step: i64) -> usize {
    let span = i128::from(stop) - i128::from(start);
    let step128 = i128::from(step);
    let count = if step > 0 {
        if span > 0 {
            ((span - 1) / step128) + 1
        } else {
            0
        }
    } else if span < 0 {
        ((span + 1) / step128) + 1
    } else {
        0
    };
    count.max(0) as usize
}

#[cold]
#[inline(never)]
fn dim1_index_out_of_bounds() -> PyError {
    PyError::named(
        "IndexError",
        "index out of bounds on dimension 1".to_string(),
    )
}

/// Fast integer indexing for contiguous 1-D unsigned-byte (`format == "B"`)
/// `memoryview` objects (#4131).
///
/// Called directly from the VM's `exec_get_item` fast integer path without
/// constructing a key `Value` or dispatching through `eval_index`.  Returns
/// `None` for any non-memoryview, released view, non-1D view, non-`'B'`
/// format, or non-unit stride so the caller falls through to `eval_index` with
/// 100% identical semantics and diagnostics.
#[inline(never)]
pub fn try_fast_byte_index(
    ops: &dyn BuiltinTypeOps,
    state: &BuiltinState,
    raw_i: i64,
) -> Option<Result<Value>> {
    if !is_memoryview_ops(ops) {
        return None;
    }
    let borrow = state.borrow();
    let mv = borrow.downcast_ref::<MemoryViewState>()?;
    if mv.released
        || mv.shape.len() != 1
        || !mv.parsed_format.is_unsigned_byte()
        || mv.itemsize != 1
        || mv.strides.first() != Some(&1)
    {
        return None;
    }
    let len = mv.shape[0];
    let j = if raw_i < 0 {
        raw_i + (len as i64)
    } else {
        raw_i
    };
    if j < 0 || (j as usize) >= len {
        return Some(Err(dim1_index_out_of_bounds()));
    }
    let pos = (mv.offset + (j as isize)) as usize;
    let byte = mv.with_bytes(|buf| buf[pos]);
    Some(Ok(Value::int(i64::from(byte))))
}

pub(super) fn get_item(state: &BuiltinState, mv: &MemoryViewState, key: &Value) -> Result<Value> {
    if mv.released {
        return Err(released_error());
    }
    let ndim = mv.shape.len();

    // 0-dimensional memoryview: only `mv[()]` (scalar) and `mv[...]` (self) are valid.
    if ndim == 0 {
        if matches!(key.kind(), ValueKind::Tuple(items) if items.is_empty()) {
            return mv.read_element_at(mv.offset);
        }
        if matches!(key.kind(), ValueKind::Ellipsis) {
            return Ok(Value::builtin_object_shared(
                MEMORYVIEW_OPS,
                Rc::clone(state),
            ));
        }
        return Err(PyError::named(
            "TypeError",
            "invalid indexing of 0-dim memory".to_string(),
        ));
    }

    // Slice subscript on dimension 0 (works for any ndim >= 1, matching CPython 3.12.3).
    if let ValueKind::BuiltinObject {
        ops,
        state: slice_state,
    } = key.kind()
        && crate::slice::is_slice_ops(ops)
    {
        let sb = slice_state.borrow();
        let sl = sb
            .downcast_ref::<crate::slice::SliceState>()
            .expect("slice state");
        let len = mv.shape[0] as i64;
        let (start, stop, step) =
            crate::slice::compute_indices(len, &sl.start, &sl.stop, &sl.step)?;
        drop(sb);
        let new_len = slice_count(start, stop, step);
        let new_offset = if new_len == 0 {
            mv.offset
        } else {
            mv.offset + (start as isize) * mv.strides[0]
        };
        let mut new_shape = mv.shape.clone();
        new_shape[0] = new_len;
        let mut new_strides = mv.strides.clone();
        new_strides[0] = mv.strides[0].wrapping_mul(step as isize);
        let derived = mv.derive_view(super::ViewLayout {
            readonly: mv.readonly,
            format: mv.format.clone(),
            parsed_format: mv.parsed_format,
            itemsize: mv.itemsize,
            offset: new_offset,
            shape: new_shape,
            strides: new_strides,
        });
        return Ok(Value::builtin_object(MEMORYVIEW_OPS, Box::new(derived)));
    }

    // Tuple subscript (1D `mv[(i,)]`, ND `mv[i, j, ...]`)
    if let ValueKind::Tuple(items) = key.kind() {
        if !items.is_empty() && items.iter().all(crate::slice::is_slice) {
            return Err(PyError::named(
                "NotImplementedError",
                "multi-dimensional slicing is not implemented".to_string(),
            ));
        }
        if !items.iter().all(is_index_key) {
            return Err(PyError::named(
                "TypeError",
                "memoryview: invalid slice key".to_string(),
            ));
        }
        if items.len() < ndim {
            return Err(PyError::named(
                "NotImplementedError",
                "sub-views are not implemented".to_string(),
            ));
        }
        if items.len() > ndim {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "cannot index {ndim}-dimension view with {}-element tuple",
                    items.len()
                ),
            ));
        }
        let mut byte_off = mv.offset;
        for (d, (idx_val, (&dim_len, &stride))) in items
            .iter()
            .zip(mv.shape.iter().zip(mv.strides.iter()))
            .enumerate()
        {
            let idx = normalize_nd_index(idx_val, dim_len, d + 1)?;
            byte_off += (idx as isize) * stride;
        }
        return mv.read_element_at(byte_off);
    }

    // Scalar integer subscript: validate key type and index-size fit before ndim > 1 check
    // (matches CPython 3.12.3 `memory_subscr` error precedence).
    let raw = value_to_i64_index(key)?;
    if ndim > 1 {
        return Err(PyError::named(
            "NotImplementedError",
            "multi-dimensional sub-views are not implemented".to_string(),
        ));
    }
    let idx = normalize_raw_index(raw, mv.shape[0], 1)?;
    let byte_off = mv.offset + (idx as isize) * mv.strides[0];
    mv.read_element_at(byte_off)
}

/// Extract (format, itemsize, ndim, shape, packed C-order bytes) from a RHS buffer
/// for memoryview slice assignment.
struct RhsBuffer {
    format: NativeFormat,
    itemsize: usize,
    shape: Vec<usize>,
    bytes: Vec<u8>,
}

fn extract_rhs_buffer(val: &Value) -> Result<RhsBuffer> {
    match val.kind() {
        ValueKind::Bytes(rc) => Ok(RhsBuffer {
            format: NativeFormat::UnsignedChar,
            itemsize: 1,
            shape: vec![rc.len()],
            bytes: rc.as_ref().clone(),
        }),
        ValueKind::BuiltinObject { ops, state: _ }
            if ops.canonical_class_tag() == Some(pyrust_core::CanonicalClassTag::Bytearray) =>
        {
            let snap = crate::bytearray::as_bytearray_snapshot(val).unwrap_or_default();
            let len = snap.len();
            Ok(RhsBuffer {
                format: NativeFormat::UnsignedChar,
                itemsize: 1,
                shape: vec![len],
                bytes: snap,
            })
        }
        ValueKind::BuiltinObject { ops, state } if is_memoryview_ops(ops) => {
            let borrow = state.borrow();
            let rhs = borrow
                .downcast_ref::<MemoryViewState>()
                .expect("memoryview state");
            if rhs.released {
                return Err(released_error());
            }
            Ok(RhsBuffer {
                format: rhs.parsed_format,
                itemsize: rhs.itemsize,
                shape: rhs.shape.clone(),
                bytes: rhs.tobytes_order('C')?,
            })
        }
        _ => Err(PyError::named(
            "TypeError",
            format!(
                "memoryview: a bytes-like object is required, not '{}'",
                pyrust_core::builtin_type_name(val)
            ),
        )),
    }
}

pub(super) fn set_item(mv: &MemoryViewState, key: &Value, value: Value) -> Result<()> {
    if mv.released {
        return Err(released_error());
    }
    if mv.readonly {
        return Err(PyError::named(
            "TypeError",
            "cannot modify read-only memory".to_string(),
        ));
    }
    let ndim = mv.shape.len();

    // 0-dimensional assignment: only `mv[()] = v` and `mv[...] = v` are valid.
    if ndim == 0 {
        if matches!(key.kind(), ValueKind::Tuple(items) if items.is_empty())
            || matches!(key.kind(), ValueKind::Ellipsis)
        {
            let packed = pack_element(mv.parsed_format, &mv.format, &value)?;
            return mv.write_bytes_at(mv.offset, &packed);
        }
        return Err(PyError::named(
            "TypeError",
            "invalid indexing of 0-dim memory".to_string(),
        ));
    }

    // Slice assignment: `mv[a:b:step] = rhs`
    if let ValueKind::BuiltinObject {
        ops,
        state: slice_state,
    } = key.kind()
        && crate::slice::is_slice_ops(ops)
    {
        if ndim > 1 {
            return Err(PyError::named(
                "NotImplementedError",
                "memoryview slice assignments are currently restricted to ndim = 1".to_string(),
            ));
        }
        let sb = slice_state.borrow();
        let sl = sb
            .downcast_ref::<crate::slice::SliceState>()
            .expect("slice state");
        let len = mv.shape[0] as i64;
        let (start, stop, step) =
            crate::slice::compute_indices(len, &sl.start, &sl.stop, &sl.step)?;
        drop(sb);
        let target_len = slice_count(start, stop, step);
        let rhs = extract_rhs_buffer(&value)?;
        if rhs.shape.len() != 1
            || rhs.shape[0] != target_len
            || rhs.itemsize != mv.itemsize
            || rhs.format != mv.parsed_format
        {
            return Err(PyError::named(
                "ValueError",
                "memoryview assignment: lvalue and rvalue have different structures".to_string(),
            ));
        }
        if target_len == 0 {
            return Ok(());
        }
        let first_offset = mv.offset + (start as isize) * mv.strides[0];
        let elem_stride = mv.strides[0].wrapping_mul(step as isize);
        mv.write_1d_strided(first_offset, elem_stride, target_len, &rhs.bytes)?;
        return Ok(());
    }

    // Tuple assignment: `mv[(i,)] = v` or `mv[i, j] = v`
    if let ValueKind::Tuple(items) = key.kind() {
        if !items.is_empty() && items.iter().all(crate::slice::is_slice) {
            return Err(PyError::named(
                "NotImplementedError",
                "memoryview slice assignments are currently restricted to ndim = 1".to_string(),
            ));
        }
        if !items.iter().all(is_index_key) {
            return Err(PyError::named(
                "TypeError",
                "memoryview: invalid slice key".to_string(),
            ));
        }
        if items.len() < ndim {
            return Err(PyError::named(
                "NotImplementedError",
                "sub-views are not implemented".to_string(),
            ));
        }
        if items.len() > ndim {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "cannot index {ndim}-dimension view with {}-element tuple",
                    items.len()
                ),
            ));
        }
        let mut byte_off = mv.offset;
        for (d, (idx_val, (&dim_len, &stride))) in items
            .iter()
            .zip(mv.shape.iter().zip(mv.strides.iter()))
            .enumerate()
        {
            let idx = normalize_nd_index(idx_val, dim_len, d + 1)?;
            byte_off += (idx as isize) * stride;
        }
        let packed = pack_element(mv.parsed_format, &mv.format, &value)?;
        return mv.write_bytes_at(byte_off, &packed);
    }

    // Scalar integer assignment
    if !is_index_key(key) {
        return Err(PyError::named(
            "TypeError",
            "memoryview: invalid slice key".to_string(),
        ));
    }
    if ndim > 1 {
        return Err(PyError::named(
            "NotImplementedError",
            "sub-views are not implemented".to_string(),
        ));
    }
    let idx = normalize_nd_index(key, mv.shape[0], 1)?;
    let byte_off = mv.offset + (idx as isize) * mv.strides[0];
    let packed = pack_element(mv.parsed_format, &mv.format, &value)?;
    mv.write_bytes_at(byte_off, &packed)
}

/// Compare an active `MemoryViewState` against raw unsigned byte slice (`bytes` / `bytearray`).
pub(super) fn eq_with_raw_bytes(mv: &MemoryViewState, other: &[u8]) -> bool {
    if mv.released {
        return false;
    }
    if mv.shape.len() != 1 || mv.shape[0] != other.len() {
        return false;
    }
    let n = other.len();
    if n == 0 {
        return true;
    }
    mv.with_bytes(|buf| {
        if mv.parsed_format.is_unsigned_byte() {
            if mv.strides[0] == 1 {
                let start = mv.offset as usize;
                return &buf[start..start + n] == other;
            }
            for (i, &b) in other.iter().enumerate() {
                let pos = (mv.offset + (i as isize) * mv.strides[0]) as usize;
                if buf[pos] != b {
                    return false;
                }
            }
            return true;
        }
        for (i, &b) in other.iter().enumerate() {
            let pos = (mv.offset + (i as isize) * mv.strides[0]) as usize;
            let elem = unpack_element(mv.parsed_format, &buf[pos..pos + mv.itemsize]);
            if elem != Value::int(i64::from(b)) {
                return false;
            }
        }
        true
    })
}

/// Compare two active `MemoryViewState`s by shape and element values (CPython 3.12 parity).
pub(super) fn eq_memoryviews(a: &MemoryViewState, b: &MemoryViewState) -> bool {
    if a.released || b.released {
        return false;
    }
    if a.shape.len() != b.shape.len() {
        return false;
    }
    let total_elems: usize = a.shape.iter().product();
    let b_total_elems: usize = b.shape.iter().product();
    if total_elems == 0 && b_total_elems == 0 {
        return true;
    }
    if a.shape != b.shape {
        return false;
    }
    // Fast path: both are contiguous unsigned bytes ('B')
    if a.parsed_format.is_unsigned_byte()
        && b.parsed_format.is_unsigned_byte()
        && a.is_c_contiguous()
        && b.is_c_contiguous()
    {
        let a_nbytes = a.nbytes();
        let a_off = a.offset as usize;
        let b_off = b.offset as usize;
        return a.with_bytes(|abuf| {
            b.with_bytes(|bbuf| abuf[a_off..a_off + a_nbytes] == bbuf[b_off..b_off + a_nbytes])
        });
    }
    // General path: compare element-by-element in C order.
    let a_bytes = match a.tobytes_order('C') {
        Ok(v) => v,
        Err(_) => return false,
    };
    let b_bytes = match b.tobytes_order('C') {
        Ok(v) => v,
        Err(_) => return false,
    };
    if a.parsed_format == b.parsed_format
        && !matches!(
            a.parsed_format,
            NativeFormat::Float16 | NativeFormat::Float32 | NativeFormat::Float64
        )
    {
        return a_bytes == b_bytes;
    }
    for i in 0..total_elems {
        let av = unpack_element(
            a.parsed_format,
            &a_bytes[i * a.itemsize..(i + 1) * a.itemsize],
        );
        let bv = unpack_element(
            b.parsed_format,
            &b_bytes[i * b.itemsize..(i + 1) * b.itemsize],
        );
        if av != bv {
            return false;
        }
    }
    true
}

/// Helper for comparing a `memoryview` with a `bytearray` without risking a
/// double borrow when both share the same `Rc<RefCell<Vec<u8>>>`.
pub(super) fn eq_with_bytearray(
    mv: &MemoryViewState,
    ba_rc: &Rc<std::cell::RefCell<Vec<u8>>>,
) -> bool {
    if mv.released {
        return false;
    }
    let same_rc = {
        let managed = mv.managed.borrow();
        matches!(&managed.backing, BufferBacking::Mutable { data, .. } if Rc::ptr_eq(data, ba_rc))
    };
    if same_rc {
        // Borrow once!
        let buf = ba_rc.borrow();
        if mv.shape.len() != 1 || mv.shape[0] != buf.len() {
            return false;
        }
        let n = buf.len();
        if n == 0 {
            return true;
        }
        if mv.parsed_format.is_unsigned_byte() {
            if mv.offset == 0 && mv.strides[0] == 1 {
                return true;
            }
            for i in 0..n {
                let pos = (mv.offset + (i as isize) * mv.strides[0]) as usize;
                if buf[pos] != buf[i] {
                    return false;
                }
            }
            return true;
        }
        for i in 0..n {
            let pos = (mv.offset + (i as isize) * mv.strides[0]) as usize;
            let elem = unpack_element(mv.parsed_format, &buf[pos..pos + mv.itemsize]);
            if elem != Value::int(i64::from(buf[i])) {
                return false;
            }
        }
        return true;
    }
    let other = ba_rc.borrow();
    eq_with_raw_bytes(mv, &other)
}
