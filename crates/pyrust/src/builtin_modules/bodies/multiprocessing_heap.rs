// `multiprocessing.heap` — 100% native-Rust Python 3.12 shared-memory heap
// abstractions (`Arena`, `BufferWrapper`, `Heap`) (issue #3264).

use std::sync::Arc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::mp_rt::shm::OsSharedMem;
use crate::error::{PyError, Result};
use crate::interpreter::ExpandedCallArg;
use crate::interpreter::builtin_args::{PyIndex, PyValue, PyValueRef};
use crate::value::{Value, ValueKind};

struct ArenaState {
    shm: Arc<OsSharedMem>,
    size: usize,
}

struct BufferWrapperState {
    shm: Arc<OsSharedMem>,
    size: usize,
}

struct HeapState {
    alignment: usize,
    arena_size: usize,
    arenas: Vec<Value>,
    free_blocks: Vec<(Value, i64, i64)>,
}

fn roundup(n: i64, alignment: i64) -> i64 {
    let mask = alignment - 1;
    (n + mask) & !mask
}

pyrust_module! {
    constants {
        "__package__" => Value::string("multiprocessing"),
        "__all__" => Value::list(vec![Value::string("BufferWrapper")]),
    }

    #[native_state(ArenaState)]
    class Arena {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] size: PyIndex,
            #[default((-1_i64).into())] _fd: PyIndex,
        ) -> Result<Value> {
            let sz = size.expect_i64(FN_NAME, "size")?;
            if sz <= 0 {
                return Err(PyError::named("ValueError", "Arena size must be positive"));
            }
            let shm = OsSharedMem::open(None, true, sz as usize, true)?;
            set_state(
                self_val.0,
                ArenaState {
                    shm,
                    size: sz as usize,
                },
            )?;
            Ok(Value::none())
        }

        #[getter]
        fn size(#[state] st: &ArenaState) -> Result<Value> {
            Ok(Value::int(st.size as i64))
        }

        #[getter]
        fn name(#[state] st: &ArenaState) -> Result<Value> {
            Ok(Value::string(&st.shm.name))
        }
    }

    #[native_state(BufferWrapperState)]
    class BufferWrapper {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[positional_only] size: PyIndex,
        ) -> Result<Value> {
            let sz = size.expect_i64(FN_NAME, "size")?;
            if sz < 0 {
                return Err(PyError::named("ValueError", "BufferWrapper size must be >= 0"));
            }
            let shm = OsSharedMem::open(None, true, (sz as usize).max(1), true)?;
            set_state(
                self_val.0,
                BufferWrapperState {
                    shm,
                    size: sz as usize,
                },
            )?;
            Ok(Value::none())
        }

        fn create_memoryview(#[state] st: &BufferWrapperState) -> Result<Value> {
            let mut buf = vec![0u8; st.size];
            if st.size > 0 {
                st.shm.read_bytes(0, &mut buf)?;
            }
            Ok(Value::bytes(buf))
        }

        fn get_size(#[state] st: &BufferWrapperState) -> Result<Value> {
            Ok(Value::int(st.size as i64))
        }
    }

    #[native_state(HeapState)]
    class Heap {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(4096i64.into())] size: PyIndex,
        ) -> Result<Value> {
            let sz = size.expect_i64(FN_NAME, "size")?.max(4096) as usize;
            set_state(
                self_val.0,
                HeapState {
                    alignment: 8,
                    arena_size: sz,
                    arenas: Vec::new(),
                    free_blocks: Vec::new(),
                },
            )?;
            Ok(Value::none())
        }

        fn malloc(
            #[positional_only] self_val: PyValueRef<'_>,
            size: PyIndex,
        ) -> Result<Value> {
            let sz = size.expect_i64(FN_NAME, "size")?;
            if sz < 0 {
                return Err(PyError::named(
                    "ValueError",
                    format!("Size {sz} out of range"),
                ));
            }
            if sz == i64::MAX {
                return Err(PyError::named(
                    "OverflowError",
                    format!("Size {sz} too large"),
                ));
            }
            let (alignment, arena_size, reuse) = with_state_mut(self_val.0, |st| {
                let req = roundup(sz.max(1), st.alignment as i64);
                let found = st
                    .free_blocks
                    .iter()
                    .position(|(_, start, stop)| (*stop - *start) >= req)
                    .map(|idx| st.free_blocks.remove(idx));
                Ok((st.alignment as i64, st.arena_size as i64, found))
            })?;
            let req = roundup(sz.max(1), alignment);
            let (arena, start, stop) = if let Some(blk) = reuse {
                blk
            } else {
                let alloc_sz = req.max(arena_size);
                let heap_mod = _interp.load_module("multiprocessing.heap")?;
                let arena_cls = _interp.get_attr(&heap_mod, "Arena")?;
                let arena_obj = _interp.call_function_expanded(
                    arena_cls,
                    &[ExpandedCallArg {
                        name: None,
                        value: Value::int(alloc_sz),
                    }],
                )?;
                with_state_mut(self_val.0, |st| {
                    st.arenas.push(arena_obj.clone());
                    Ok(())
                })?;
                (arena_obj, 0, alloc_sz)
            };
            let real_stop = start + req;
            if real_stop < stop {
                with_state_mut(self_val.0, |st| {
                    st.free_blocks.push((arena.clone(), real_stop, stop));
                    Ok(())
                })?;
            }
            Ok(Value::tuple(vec![
                arena,
                Value::int(start),
                Value::int(real_stop),
            ]))
        }

        fn free(
            #[positional_only] self_val: PyValueRef<'_>,
            block: PyValue,
        ) -> Result<Value> {
            let ValueKind::Tuple(items) = block.0.kind() else {
                return Err(PyError::named(
                    "TypeError",
                    "free() argument must be a 3-tuple (arena, start, stop)",
                ));
            };
            if items.len() != 3 {
                return Err(PyError::named(
                    "ValueError",
                    "free() argument must be a 3-tuple (arena, start, stop)",
                ));
            }
            let arena = items[0].clone();
            let start = items[1]
                .as_int()
                .ok_or_else(|| PyError::named("TypeError", "block start must be int"))?;
            let stop = items[2]
                .as_int()
                .ok_or_else(|| PyError::named("TypeError", "block stop must be int"))?;
            with_state_mut(self_val.0, |st| {
                st.free_blocks.push((arena, start, stop));
                Ok(())
            })?;
            Ok(Value::none())
        }
    }
}
