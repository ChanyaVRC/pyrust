// `_codecs_jp` module — 100% native Rust port of CPython 3.12.3's
// `Modules/cjkcodecs/_codecs_jp.c` (issue #3912): `getcodec(name)` returns the
// `_multibytecodec.MultibyteCodec` of shift_jis, cp932, euc_jp, shift_jis_2004,
// euc_jis_2004, euc_jisx0213 and shift_jisx0213.  The codecs themselves live in
// `pyrust_builtins::cjk`.
//
// Reference: CPython 3.12 `Modules/cjkcodecs/cjkcodecs.h`

use pyrust_builtins::cjk::Module;
use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::ExpandedCallArg;
use crate::value::Value;

pyrust_module! {
    fn getcodec(args) -> Result<Value> {
        crate::builtin_modules::codecs::cjk::getcodec(_interp, Module::Jp, args)
    }
}
