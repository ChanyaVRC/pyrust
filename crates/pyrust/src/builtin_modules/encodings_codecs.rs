//! Declarative macro generating all standard `encodings.<codec>` submodules
//! 100% natively in Rust (issue #3250).
//!
//! Each generated submodule delegates to PyRust's `codecs` registry and exposes:
//! `getregentry()`, `encode`, `decode`, `Codec`, `IncrementalEncoder`,
//! `IncrementalDecoder`, `StreamReader`, and `StreamWriter`.
//!
//! The CJK submodules (`encodings.shift_jis`, `encodings.hz`, ...) mirror
//! CPython's generated `encodings/<cjk>.py` shape instead: `codec` is the
//! `_codecs_<xx>.getcodec()` object and the classes derive from the native
//! `_multibytecodec` bases (issue #3912).  `encodings.charmap`,
//! `encodings.iso8859_1` and `encodings.undefined` follow their CPython modules
//! as well.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_core::cesu8_codepoints;
use pyrust_derive::pyrust_module;

use crate::builtin_modules::json::args::{Sig, bind};
use crate::builtin_modules::macros::link_class_bases;
use crate::builtin_registry::ModuleRegs;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyStr, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyDict, PyKey, PyModule, Value, ValueKind};

fn call_positional(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn lookup_codec_info(interp: &mut Interpreter, canonical_name: &str) -> Result<Value> {
    let codecs_mod = interp.load_module("codecs")?;
    let lookup_fn = interp.get_attr(&codecs_mod, "lookup")?;
    call_positional(interp, lookup_fn, &[Value::string(canonical_name)])
}

fn rot13_filter(interp: &mut Interpreter, infile: &Value, outfile: &Value) -> Result<Value> {
    let read_fn = interp.get_attr(infile, "read")?;
    let data = call_positional(interp, read_fn, &[])?;
    let codecs_mod = interp.load_module("codecs")?;
    let encode_fn = interp.get_attr(&codecs_mod, "encode")?;
    let encoded = call_positional(interp, encode_fn, &[data, Value::string("rot-13")])?;
    let write_fn = interp.get_attr(outfile, "write")?;
    call_positional(interp, write_fn, &[encoded])?;
    Ok(Value::none())
}

/// Single-byte charmap codecs whose CPython 3.12.3 `encodings/<name>.py`
/// exposes `decoding_map` + `encoding_map` (dicts) instead of `encoding_table`.
fn uses_charmap_dicts(canonical_name: &str) -> bool {
    matches!(
        canonical_name,
        "cp1125"
            | "cp437"
            | "cp737"
            | "cp775"
            | "cp850"
            | "cp852"
            | "cp855"
            | "cp857"
            | "cp858"
            | "cp860"
            | "cp861"
            | "cp862"
            | "cp863"
            | "cp864"
            | "cp865"
            | "cp866"
            | "cp869"
            | "mac-arabic"
    )
}

/// Derive CPython's `decoding_map` (`{byte: cp | None}`) and `encoding_map`
/// (`{cp: last_byte}` in ascending code point order) directly from the
/// 256-character `decoding_table`.
fn build_decoding_and_encoding_maps(table: &str) -> Result<(Value, Value)> {
    let decoding_map = Value::dict(PyDict::default());
    let mut enc_pairs: Vec<(u32, u8)> = Vec::with_capacity(256);
    for (i, cp) in cesu8_codepoints(table).enumerate() {
        let byte_val = i as i64;
        if cp == 0xFFFE {
            decoding_map.dict_insert(PyKey::Int(byte_val), Value::none())?;
        } else {
            decoding_map.dict_insert(PyKey::Int(byte_val), Value::int(i64::from(cp)))?;
            enc_pairs.push((cp, i as u8));
        }
    }
    // Stable sort by code point keeps equal code points in byte order; dedup
    // keeping the last byte matches CPython's `mac_arabic.encoding_map` and
    // every other generated `encoding_map` dict.
    enc_pairs.sort_by_key(|&(cp, _)| cp);
    let mut deduped: Vec<(u32, u8)> = Vec::with_capacity(enc_pairs.len());
    for pair in enc_pairs {
        match deduped.last_mut() {
            Some(last) if last.0 == pair.0 => *last = pair,
            _ => deduped.push(pair),
        }
    }
    let encoding_map = Value::dict(PyDict::default());
    for (cp, byte) in deduped {
        encoding_map.dict_insert(PyKey::Int(i64::from(cp)), Value::int(i64::from(byte)))?;
    }
    Ok((decoding_map, encoding_map))
}

/// Build `encodings.rot_13.rot13_map` matching CPython 3.12.3:
/// `codecs.make_identity_dict(range(256))` with ASCII letters rotated by 13.
fn build_rot13_map() -> Result<Value> {
    let dict = Value::dict(PyDict::default());
    for i in 0i64..256 {
        let mapped = match i {
            0x41..=0x5A => 0x41 + ((i - 0x41 + 13) % 26),
            0x61..=0x7A => 0x61 + ((i - 0x61 + 13) % 26),
            other => other,
        };
        dict.dict_insert(PyKey::Int(i), Value::int(mapped))?;
    }
    Ok(dict)
}

/// Build `StreamConverter(StreamWriter, StreamReader)` for `encodings.ascii`
/// and `encodings.latin_1`, with `encode` / `decode` swapped matching CPython.
fn build_stream_converter(
    module_name: &str,
    stream_writer: &Value,
    stream_reader: &Value,
    encode_fn: Value,
    decode_fn: Value,
) -> Result<Value> {
    let (ValueKind::PyClass(sw), ValueKind::PyClass(sr)) =
        (stream_writer.kind(), stream_reader.kind())
    else {
        return Err(PyError::runtime(format!(
            "{module_name}: StreamWriter/StreamReader must be classes"
        )));
    };
    let mut attrs = IndexMap::new();
    attrs.insert("__module__".to_string(), Value::string(module_name));
    attrs.insert("__qualname__".to_string(), Value::string("StreamConverter"));
    attrs.insert("__doc__".to_string(), Value::none());
    attrs.insert("encode".to_string(), decode_fn);
    attrs.insert("decode".to_string(), encode_fn);
    let cls = Rc::new(RefCell::new(PyClass::new(
        "StreamConverter",
        "StreamConverter",
        None,
        attrs,
    )));
    link_class_bases(&cls, vec![Rc::clone(sw), Rc::clone(sr)]);
    Ok(Value::py_class(cls))
}

fn populate_codec_submodule(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
    py_name: &str,
    canonical_name: &str,
) -> Result<()> {
    let info = lookup_codec_info(interp, canonical_name)?;
    let encode_fn = interp.get_attr(&info, "encode")?;
    let decode_fn = interp.get_attr(&info, "decode")?;
    let inc_enc = interp.get_attr(&info, "incrementalencoder")?;
    let inc_dec = interp.get_attr(&info, "incrementaldecoder")?;
    let stream_reader = interp.get_attr(&info, "streamreader")?;
    let stream_writer = interp.get_attr(&info, "streamwriter")?;

    // Link `Codec` base class to `codecs.Codec`.
    let codecs_mod = interp.load_module("codecs")?;
    let codecs_codec = interp.get_attr(&codecs_mod, "Codec")?;
    if let Some(local_codec) = module.borrow().get_attr_value("Codec")
        && let (ValueKind::PyClass(lc), ValueKind::PyClass(bc)) =
            (local_codec.kind(), codecs_codec.kind())
    {
        link_class_bases(lc, vec![Rc::clone(bc)]);
    }

    // Load any auxiliary modules/classes before borrowing `module` mutably.
    let mut extras: Vec<(&'static str, Value)> = Vec::new();
    match py_name {
        "encodings.utf_16" | "encodings.utf_32" => {
            extras.push(("sys", interp.load_module("sys")?));
        }
        "encodings.ascii" | "encodings.latin_1" => {
            let sc = build_stream_converter(
                py_name,
                &stream_writer,
                &stream_reader,
                encode_fn.clone(),
                decode_fn.clone(),
            )?;
            extras.push(("StreamConverter", sc));
        }
        "encodings.rot_13" => {
            extras.push(("rot13_map", build_rot13_map()?));
        }
        "encodings.base64_codec" => {
            extras.push(("base64", interp.load_module("base64")?));
            extras.push(("base64_encode", encode_fn.clone()));
            extras.push(("base64_decode", decode_fn.clone()));
        }
        "encodings.bz2_codec" => {
            extras.push(("bz2", interp.load_module("bz2")?));
            extras.push(("bz2_encode", encode_fn.clone()));
            extras.push(("bz2_decode", decode_fn.clone()));
        }
        "encodings.hex_codec" => {
            extras.push(("binascii", interp.load_module("binascii")?));
            extras.push(("hex_encode", encode_fn.clone()));
            extras.push(("hex_decode", decode_fn.clone()));
        }
        "encodings.quopri_codec" => {
            let io_mod = interp.load_module("io")?;
            let bytes_io = interp.get_attr(&io_mod, "BytesIO")?;
            extras.push(("quopri", interp.load_module("quopri")?));
            extras.push(("BytesIO", bytes_io));
            extras.push(("quopri_encode", encode_fn.clone()));
            extras.push(("quopri_decode", decode_fn.clone()));
        }
        "encodings.uu_codec" => {
            let io_mod = interp.load_module("io")?;
            let bytes_io = interp.get_attr(&io_mod, "BytesIO")?;
            extras.push(("binascii", interp.load_module("binascii")?));
            extras.push(("BytesIO", bytes_io));
            extras.push(("uu_encode", encode_fn.clone()));
            extras.push(("uu_decode", decode_fn.clone()));
        }
        "encodings.zlib_codec" => {
            extras.push(("zlib", interp.load_module("zlib")?));
            extras.push(("zlib_encode", encode_fn.clone()));
            extras.push(("zlib_decode", decode_fn.clone()));
        }
        _ => {}
    }

    let mut m = module.borrow_mut();
    m.insert_attr("codecs".to_string(), codecs_mod);
    m.insert_attr("encode".to_string(), encode_fn);
    m.insert_attr("decode".to_string(), decode_fn);
    m.insert_attr("IncrementalEncoder".to_string(), inc_enc);
    m.insert_attr("IncrementalDecoder".to_string(), inc_dec);
    m.insert_attr("StreamReader".to_string(), stream_reader);
    m.insert_attr("StreamWriter".to_string(), stream_writer);
    if let Some(table) = crate::builtin_modules::codecs::decoding_table_string(canonical_name) {
        if uses_charmap_dicts(canonical_name) {
            let (decoding_map, encoding_map) = build_decoding_and_encoding_maps(&table)?;
            m.insert_attr("decoding_table".to_string(), Value::string(table));
            m.insert_attr("decoding_map".to_string(), decoding_map);
            m.insert_attr("encoding_map".to_string(), encoding_map);
        } else {
            let encoding_table = crate::builtin_modules::codecs::charmap_build_from_str(&table)?;
            m.insert_attr("decoding_table".to_string(), Value::string(table));
            m.insert_attr("encoding_table".to_string(), encoding_table);
        }
    }
    for (name, val) in extras {
        m.insert_attr(name.to_string(), val);
    }
    Ok(())
}

#[cfg(windows)]
fn populate_windows_codec_submodule(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
    canonical_name: &str,
    enc_attr: &str,
    dec_attr: &str,
) -> Result<()> {
    let codecs_mod = interp.load_module("codecs")?;
    let low_enc = interp.get_attr(&codecs_mod, enc_attr)?;
    let low_dec = interp.get_attr(&codecs_mod, dec_attr)?;
    let info = lookup_codec_info(interp, canonical_name)?;
    let encode_fn = interp.get_attr(&info, "encode")?;
    let decode_fn = interp.get_attr(&info, "decode")?;
    let inc_enc = interp.get_attr(&info, "incrementalencoder")?;
    let inc_dec = interp.get_attr(&info, "incrementaldecoder")?;
    let stream_reader = interp.get_attr(&info, "streamreader")?;
    let stream_writer = interp.get_attr(&info, "streamwriter")?;

    let mut m = module.borrow_mut();
    m.insert_attr("codecs".to_string(), codecs_mod);
    m.insert_attr(enc_attr.to_string(), low_enc);
    m.insert_attr(dec_attr.to_string(), low_dec);
    m.insert_attr("encode".to_string(), encode_fn);
    m.insert_attr("decode".to_string(), decode_fn);
    m.insert_attr("IncrementalEncoder".to_string(), inc_enc);
    m.insert_attr("IncrementalDecoder".to_string(), inc_dec);
    m.insert_attr("StreamReader".to_string(), stream_reader);
    m.insert_attr("StreamWriter".to_string(), stream_writer);
    Ok(())
}

pub mod encodings_mbcs {
    use super::*;

    pyrust_module_identity!("encodings.mbcs");

    pyrust_module! {
        fn getregentry() -> Result<Value> {
            lookup_codec_info(_interp, "mbcs")
        }
    }
}

pub mod encodings_oem {
    use super::*;

    pyrust_module_identity!("encodings.oem");

    pyrust_module! {
        fn getregentry() -> Result<Value> {
            lookup_codec_info(_interp, "oem")
        }
    }
}

macro_rules! define_encoding_codec_submodules {
    (
        $(
            $mod_ident:ident => ($py_name:literal, $canonical:literal) $( with $extra_fn:ident => $extra_impl:ident )?
        ),* $(,)?
    ) => {
        $(
            pub mod $mod_ident {
                use super::*;

                pyrust_module_identity!($py_name);
                const CANONICAL_NAME: &str = $canonical;

                pyrust_module! {
                    class Codec {
                        fn encode(
                            #[positional_only] _self: PyValueRef<'_>,
                            input: PyValueRef<'_>,
                            #[default("strict".into())] errors: PyStr<'_>,
                        ) -> Result<Value> {
                            let info = lookup_codec_info(_interp, CANONICAL_NAME)?;
                            let enc = _interp.get_attr(&info, "encode")?;
                            call_positional(
                                _interp,
                                enc,
                                &[input.0.clone(), Value::string(&*errors)],
                            )
                        }

                        fn decode(
                            #[positional_only] _self: PyValueRef<'_>,
                            input: PyValueRef<'_>,
                            #[default("strict".into())] errors: PyStr<'_>,
                        ) -> Result<Value> {
                            let info = lookup_codec_info(_interp, CANONICAL_NAME)?;
                            let dec = _interp.get_attr(&info, "decode")?;
                            call_positional(
                                _interp,
                                dec,
                                &[input.0.clone(), Value::string(&*errors)],
                            )
                        }
                    }

                    fn getregentry() -> Result<Value> {
                        lookup_codec_info(_interp, CANONICAL_NAME)
                    }

                    $(
                        fn $extra_fn(infile: PyValueRef<'_>, outfile: PyValueRef<'_>) -> Result<Value> {
                            $extra_impl(_interp, infile.0, outfile.0)
                        }
                    )?
                }
            }
        )*

        /// Registry rows for the generated codec submodules.
        pub(crate) static MODULE_REGS: &[ModuleRegs] = &[
            $(
                ModuleRegs {
                    name: $mod_ident::MODULE_NAME,
                    regs: $mod_ident::REGS,
                },
            )*
            ModuleRegs {
                name: encodings_mbcs::MODULE_NAME,
                regs: encodings_mbcs::REGS,
            },
            ModuleRegs {
                name: encodings_oem::MODULE_NAME,
                regs: encodings_oem::REGS,
            },
        ];

        pub(crate) fn load_builtin_module(name: &str) -> Option<Value> {
            match name {
                $(
                    $py_name => Some($mod_ident::module()),
                )*
                "encodings.mbcs" => Some(encodings_mbcs::module()),
                "encodings.oem" => Some(encodings_oem::module()),
                _ => load_cjk_module(name).or_else(|| load_extra_module(name)),
            }
        }

        pub(crate) fn is_builtin_module(name: &str) -> bool {
            matches!(name, $($py_name)|* | "encodings.mbcs" | "encodings.oem")
                || is_cjk_module(name)
                || is_extra_module(name)
        }

        pub(crate) fn post_load_init(
            name: &str,
            interp: &mut Interpreter,
            module: &Rc<RefCell<PyModule>>,
        ) -> Result<bool> {
            match name {
                $(
                    $py_name => {
                        populate_codec_submodule(interp, module, $py_name, $canonical)?;
                        Ok(true)
                    }
                )*
                "encodings.mbcs" => {
                    #[cfg(windows)]
                    {
                        populate_windows_codec_submodule(
                            interp,
                            module,
                            "mbcs",
                            "mbcs_encode",
                            "mbcs_decode",
                        )?;
                        Ok(true)
                    }
                    #[cfg(not(windows))]
                    {
                        let _ = (interp, module);
                        Err(PyError::named(
                            "ImportError",
                            "cannot import name 'mbcs_encode' from 'codecs'",
                        ))
                    }
                }
                "encodings.oem" => {
                    #[cfg(windows)]
                    {
                        populate_windows_codec_submodule(
                            interp,
                            module,
                            "oem",
                            "oem_encode",
                            "oem_decode",
                        )?;
                        Ok(true)
                    }
                    #[cfg(not(windows))]
                    {
                        let _ = (interp, module);
                        Err(PyError::named(
                            "ImportError",
                            "cannot import name 'oem_encode' from 'codecs'",
                        ))
                    }
                }
                _ => post_load_cjk_or_extra(name, interp, module),
            }
        }
    };
}

define_encoding_codec_submodules! {
    encodings_utf_8 => ("encodings.utf_8", "utf-8"),
    encodings_utf_8_sig => ("encodings.utf_8_sig", "utf-8-sig"),
    encodings_ascii => ("encodings.ascii", "ascii"),
    encodings_latin_1 => ("encodings.latin_1", "iso8859-1"),
    encodings_utf_16 => ("encodings.utf_16", "utf-16"),
    encodings_utf_16_le => ("encodings.utf_16_le", "utf-16-le"),
    encodings_utf_16_be => ("encodings.utf_16_be", "utf-16-be"),
    encodings_utf_32 => ("encodings.utf_32", "utf-32"),
    encodings_utf_32_le => ("encodings.utf_32_le", "utf-32-le"),
    encodings_utf_32_be => ("encodings.utf_32_be", "utf-32-be"),
    encodings_cp1252 => ("encodings.cp1252", "cp1252"),
    encodings_cp037 => ("encodings.cp037", "cp037"),
    encodings_cp1006 => ("encodings.cp1006", "cp1006"),
    encodings_cp1026 => ("encodings.cp1026", "cp1026"),
    encodings_cp1125 => ("encodings.cp1125", "cp1125"),
    encodings_cp1140 => ("encodings.cp1140", "cp1140"),
    encodings_cp1250 => ("encodings.cp1250", "cp1250"),
    encodings_cp1251 => ("encodings.cp1251", "cp1251"),
    encodings_cp1253 => ("encodings.cp1253", "cp1253"),
    encodings_cp1254 => ("encodings.cp1254", "cp1254"),
    encodings_cp1255 => ("encodings.cp1255", "cp1255"),
    encodings_cp1256 => ("encodings.cp1256", "cp1256"),
    encodings_cp1257 => ("encodings.cp1257", "cp1257"),
    encodings_cp1258 => ("encodings.cp1258", "cp1258"),
    encodings_cp273 => ("encodings.cp273", "cp273"),
    encodings_cp424 => ("encodings.cp424", "cp424"),
    encodings_cp437 => ("encodings.cp437", "cp437"),
    encodings_cp500 => ("encodings.cp500", "cp500"),
    encodings_cp720 => ("encodings.cp720", "cp720"),
    encodings_cp737 => ("encodings.cp737", "cp737"),
    encodings_cp775 => ("encodings.cp775", "cp775"),
    encodings_cp850 => ("encodings.cp850", "cp850"),
    encodings_cp852 => ("encodings.cp852", "cp852"),
    encodings_cp855 => ("encodings.cp855", "cp855"),
    encodings_cp856 => ("encodings.cp856", "cp856"),
    encodings_cp857 => ("encodings.cp857", "cp857"),
    encodings_cp858 => ("encodings.cp858", "cp858"),
    encodings_cp860 => ("encodings.cp860", "cp860"),
    encodings_cp861 => ("encodings.cp861", "cp861"),
    encodings_cp862 => ("encodings.cp862", "cp862"),
    encodings_cp863 => ("encodings.cp863", "cp863"),
    encodings_cp864 => ("encodings.cp864", "cp864"),
    encodings_cp865 => ("encodings.cp865", "cp865"),
    encodings_cp866 => ("encodings.cp866", "cp866"),
    encodings_cp869 => ("encodings.cp869", "cp869"),
    encodings_cp874 => ("encodings.cp874", "cp874"),
    encodings_cp875 => ("encodings.cp875", "cp875"),
    encodings_hp_roman8 => ("encodings.hp_roman8", "hp-roman8"),
    encodings_iso8859_10 => ("encodings.iso8859_10", "iso8859-10"),
    encodings_iso8859_11 => ("encodings.iso8859_11", "iso8859-11"),
    encodings_iso8859_13 => ("encodings.iso8859_13", "iso8859-13"),
    encodings_iso8859_14 => ("encodings.iso8859_14", "iso8859-14"),
    encodings_iso8859_15 => ("encodings.iso8859_15", "iso8859-15"),
    encodings_iso8859_16 => ("encodings.iso8859_16", "iso8859-16"),
    encodings_iso8859_2 => ("encodings.iso8859_2", "iso8859-2"),
    encodings_iso8859_3 => ("encodings.iso8859_3", "iso8859-3"),
    encodings_iso8859_4 => ("encodings.iso8859_4", "iso8859-4"),
    encodings_iso8859_5 => ("encodings.iso8859_5", "iso8859-5"),
    encodings_iso8859_6 => ("encodings.iso8859_6", "iso8859-6"),
    encodings_iso8859_7 => ("encodings.iso8859_7", "iso8859-7"),
    encodings_iso8859_8 => ("encodings.iso8859_8", "iso8859-8"),
    encodings_iso8859_9 => ("encodings.iso8859_9", "iso8859-9"),
    encodings_koi8_r => ("encodings.koi8_r", "koi8-r"),
    encodings_koi8_t => ("encodings.koi8_t", "koi8-t"),
    encodings_koi8_u => ("encodings.koi8_u", "koi8-u"),
    encodings_kz1048 => ("encodings.kz1048", "kz1048"),
    encodings_mac_arabic => ("encodings.mac_arabic", "mac-arabic"),
    encodings_mac_croatian => ("encodings.mac_croatian", "mac-croatian"),
    encodings_mac_cyrillic => ("encodings.mac_cyrillic", "mac-cyrillic"),
    encodings_mac_farsi => ("encodings.mac_farsi", "mac-farsi"),
    encodings_mac_greek => ("encodings.mac_greek", "mac-greek"),
    encodings_mac_iceland => ("encodings.mac_iceland", "mac-iceland"),
    encodings_mac_latin2 => ("encodings.mac_latin2", "mac-latin2"),
    encodings_mac_roman => ("encodings.mac_roman", "mac-roman"),
    encodings_mac_romanian => ("encodings.mac_romanian", "mac-romanian"),
    encodings_mac_turkish => ("encodings.mac_turkish", "mac-turkish"),
    encodings_palmos => ("encodings.palmos", "palmos"),
    encodings_ptcp154 => ("encodings.ptcp154", "ptcp154"),
    encodings_tis_620 => ("encodings.tis_620", "tis-620"),
    encodings_raw_unicode_escape => ("encodings.raw_unicode_escape", "raw-unicode-escape"),
    encodings_unicode_escape => ("encodings.unicode_escape", "unicode-escape"),
    encodings_utf_7 => ("encodings.utf_7", "utf-7"),
    encodings_hex_codec => ("encodings.hex_codec", "hex"),
    encodings_base64_codec => ("encodings.base64_codec", "base64"),
    encodings_rot_13 => ("encodings.rot_13", "rot-13") with rot13 => rot13_filter,
    encodings_zlib_codec => ("encodings.zlib_codec", "zlib"),
    encodings_bz2_codec => ("encodings.bz2_codec", "bz2"),
    encodings_quopri_codec => ("encodings.quopri_codec", "quopri"),
    encodings_uu_codec => ("encodings.uu_codec", "uu"),
}

// ── `encodings.<cjk codec>` (issues #3789, #3912) ────────────────────────────

/// The `pyrust_builtins::cjk` index of the codec of module `encodings.<name>`.
fn cjk_index(module_name: &str) -> Result<usize> {
    let name = module_name.trim_start_matches("encodings.");
    pyrust_builtins::cjk::find_normalized(name)
        .ok_or_else(|| PyError::runtime(format!("{module_name}: unknown CJK codec")))
}

/// `getregentry()` of a CJK codec module: a new `CodecInfo` over the
/// module's classes.
fn cjk_getregentry(interp: &mut Interpreter, module_name: &str) -> Result<Value> {
    let idx = cjk_index(module_name)?;
    crate::builtin_modules::codecs::cjk::new_codec_info(interp, idx)
}

/// Bind the globals of a generated CJK codec module (`Lib/encodings/<name>.py`):
///
/// ```python
/// import _codecs_xx, codecs
/// import _multibytecodec as mbc
/// codec = _codecs_xx.getcodec('<name>')
/// class Codec(codecs.Codec): ...
/// class IncrementalEncoder(mbc.MultibyteIncrementalEncoder, codecs.IncrementalEncoder): ...
/// class IncrementalDecoder(mbc.MultibyteIncrementalDecoder, codecs.IncrementalDecoder): ...
/// class StreamReader(Codec, mbc.MultibyteStreamReader, codecs.StreamReader): ...
/// class StreamWriter(Codec, mbc.MultibyteStreamWriter, codecs.StreamWriter): ...
/// ```
///
/// The classes are shared with `codecs.lookup(<name>)`.
fn populate_cjk_submodule(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
    module_name: &str,
) -> Result<()> {
    let idx = cjk_index(module_name)?;
    let parts = crate::builtin_modules::codecs::cjk::cjk_parts(interp, idx)?;
    let cjk_module_name = format!("_codecs_{}", pyrust_builtins::cjk::module(idx).suffix());
    let cjk_module = interp.load_module(&cjk_module_name)?;
    let codecs_mod = interp.load_module("codecs")?;
    let mbc = interp.load_module("_multibytecodec")?;
    let mut m = module.borrow_mut();
    m.insert_attr(cjk_module_name, cjk_module);
    m.insert_attr("codecs".to_string(), codecs_mod);
    m.insert_attr("mbc".to_string(), mbc);
    m.insert_attr("codec".to_string(), parts.codec);
    m.insert_attr("Codec".to_string(), parts.codec_class);
    m.insert_attr("IncrementalEncoder".to_string(), parts.inc_enc);
    m.insert_attr("IncrementalDecoder".to_string(), parts.inc_dec);
    m.insert_attr("StreamReader".to_string(), parts.reader);
    m.insert_attr("StreamWriter".to_string(), parts.writer);
    Ok(())
}

macro_rules! define_cjk_encoding_submodules {
    ($($mod_ident:ident => $py_name:literal),* $(,)?) => {
        $(
            pub mod $mod_ident {
                use super::*;

                pyrust_module_identity!($py_name);

                pyrust_module! {
                    fn getregentry() -> Result<Value> {
                        cjk_getregentry(_interp, MODULE_NAME)
                    }
                }
            }
        )*

        /// Registry rows for the CJK codec submodules.
        pub(crate) static CJK_MODULE_REGS: &[ModuleRegs] = &[
            $(
                ModuleRegs {
                    name: $mod_ident::MODULE_NAME,
                    regs: $mod_ident::REGS,
                },
            )*
        ];

        fn load_cjk_module(name: &str) -> Option<Value> {
            match name {
                $(
                    $py_name => Some($mod_ident::module()),
                )*
                _ => None,
            }
        }

        fn is_cjk_module(name: &str) -> bool {
            matches!(name, $($py_name)|*)
        }
    };
}

define_cjk_encoding_submodules! {
    encodings_shift_jis => "encodings.shift_jis",
    encodings_cp932 => "encodings.cp932",
    encodings_euc_jp => "encodings.euc_jp",
    encodings_gbk => "encodings.gbk",
    encodings_gb2312 => "encodings.gb2312",
    encodings_gb18030 => "encodings.gb18030",
    encodings_big5 => "encodings.big5",
    encodings_cp950 => "encodings.cp950",
    encodings_euc_kr => "encodings.euc_kr",
    encodings_cp949 => "encodings.cp949",
    encodings_iso2022_jp => "encodings.iso2022_jp",
    encodings_iso2022_jp_1 => "encodings.iso2022_jp_1",
    encodings_iso2022_jp_2 => "encodings.iso2022_jp_2",
    encodings_iso2022_jp_2004 => "encodings.iso2022_jp_2004",
    encodings_iso2022_jp_3 => "encodings.iso2022_jp_3",
    encodings_iso2022_jp_ext => "encodings.iso2022_jp_ext",
    encodings_iso2022_kr => "encodings.iso2022_kr",
    encodings_shift_jis_2004 => "encodings.shift_jis_2004",
    encodings_shift_jisx0213 => "encodings.shift_jisx0213",
    encodings_euc_jis_2004 => "encodings.euc_jis_2004",
    encodings_euc_jisx0213 => "encodings.euc_jisx0213",
    encodings_big5hkscs => "encodings.big5hkscs",
    encodings_johab => "encodings.johab",
    encodings_hz => "encodings.hz",
}

// ── `encodings.charmap`, `encodings.iso8859_1`, `encodings.undefined` ───────

/// A Python-level signature for [`bind`].
const fn py_sig(qualname: &'static str, params: &'static [&'static str], defaults: usize) -> Sig {
    Sig {
        qualname,
        params,
        defaults,
        kwonly: &[],
        var_kw: false,
    }
}

fn call_keywords(
    interp: &mut Interpreter,
    callee: Value,
    keywords: Vec<(&str, Value)>,
) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = keywords
        .into_iter()
        .map(|(name, value)| ExpandedCallArg {
            name: Some(name.to_string()),
            value,
        })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn set_instance_attr(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    value: Value,
) -> Result<()> {
    call_positional(
        interp,
        Value::builtin_function("setattr"),
        &[target.clone(), Value::string(name), value],
    )?;
    Ok(())
}

/// `result[0]` of a `(output, length)` codec result.
fn first_item(interp: &mut Interpreter, result: &Value) -> Result<Value> {
    if let Some(items) = result.as_tuple()
        && let Some(first) = items.first()
    {
        return Ok(first.clone());
    }
    let getitem = interp.get_attr(result, "__getitem__")?;
    call_positional(interp, getitem, &[Value::int(0)])
}

/// `codecs.<name>`.
fn codecs_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let codecs_mod = interp.load_module("codecs")?;
    interp.get_attr(&codecs_mod, name)
}

/// A global of the (already imported) module `module_name`.
fn module_global(interp: &mut Interpreter, module_name: &str, name: &str) -> Result<Value> {
    let module = interp.load_module(module_name)?;
    interp.get_attr(&module, name)
}

/// Link the classes of a generated codec module to their `codecs` bases:
/// `Codec(codecs.Codec)`, `IncrementalEncoder(codecs.IncrementalEncoder)`,
/// `IncrementalDecoder(codecs.IncrementalDecoder)`,
/// `StreamWriter(Codec, codecs.StreamWriter)` and
/// `StreamReader(Codec, codecs.StreamReader)`; `codec_attrs` become class
/// attributes of `Codec`.
fn link_codec_module_classes(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
    codec_attrs: Vec<(&str, Value)>,
) -> Result<()> {
    let codecs_mod = interp.load_module("codecs")?;
    let class_of = |value: &Value, name: &str| match value.kind() {
        ValueKind::PyClass(class) => Ok(Rc::clone(class)),
        _ => Err(PyError::runtime(format!("{name} is not a class"))),
    };
    let local = |name: &str| {
        let value = module
            .borrow()
            .get_attr_value(name)
            .ok_or_else(|| PyError::runtime(format!("missing class {name}")))?;
        class_of(&value, name)
    };
    let codec = local("Codec")?;
    let mut base = |name: &str| -> Result<Rc<RefCell<crate::value::PyClass>>> {
        let value = interp.get_attr(&codecs_mod, name)?;
        class_of(&value, name)
    };
    link_class_bases(&codec, vec![base("Codec")?]);
    link_class_bases(
        &local("IncrementalEncoder")?,
        vec![base("IncrementalEncoder")?],
    );
    link_class_bases(
        &local("IncrementalDecoder")?,
        vec![base("IncrementalDecoder")?],
    );
    link_class_bases(
        &local("StreamWriter")?,
        vec![Rc::clone(&codec), base("StreamWriter")?],
    );
    link_class_bases(
        &local("StreamReader")?,
        vec![Rc::clone(&codec), base("StreamReader")?],
    );
    {
        let mut class = codec.borrow_mut();
        for (name, value) in codec_attrs {
            class.attrs.insert(name.to_string(), value);
        }
        class.bump_mutation_version();
    }
    module
        .borrow_mut()
        .insert_attr("codecs".to_string(), codecs_mod);
    Ok(())
}

/// `codecs.CodecInfo(name=..., encode=..., ...)` over the classes of module
/// `module_name`; `instance_methods` picks `Codec().encode` over `Codec.encode`.
fn module_codec_info(
    interp: &mut Interpreter,
    module_name: &str,
    codec_name: &str,
    instance_methods: bool,
) -> Result<Value> {
    let codec_cls = module_global(interp, module_name, "Codec")?;
    let (encode, decode) = if instance_methods {
        let a = call_positional(interp, codec_cls.clone(), &[])?;
        let encode = interp.get_attr(&a, "encode")?;
        let b = call_positional(interp, codec_cls, &[])?;
        (encode, interp.get_attr(&b, "decode")?)
    } else {
        (
            interp.get_attr(&codec_cls, "encode")?,
            interp.get_attr(&codec_cls, "decode")?,
        )
    };
    let inc_enc = module_global(interp, module_name, "IncrementalEncoder")?;
    let inc_dec = module_global(interp, module_name, "IncrementalDecoder")?;
    let writer = module_global(interp, module_name, "StreamWriter")?;
    let reader = module_global(interp, module_name, "StreamReader")?;
    let codec_info = codecs_attr(interp, "CodecInfo")?;
    call_keywords(
        interp,
        codec_info,
        vec![
            ("name", Value::string(codec_name)),
            ("encode", encode),
            ("decode", decode),
            ("incrementalencoder", inc_enc),
            ("incrementaldecoder", inc_dec),
            ("streamwriter", writer),
            ("streamreader", reader),
        ],
    )
}

// `encodings.charmap` ---------------------------------------------------------

/// `IncrementalEncoder.__init__` / `IncrementalDecoder.__init__`:
/// `codecs.<base>.__init__(self, errors); self.mapping = mapping`.
fn charmap_inc_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
    base: &str,
) -> Result<Value> {
    let mut b = bind(&py_sig(qualname, &["self", "errors", "mapping"], 2), args)?;
    let this = b.take(0).unwrap_or_else(Value::none);
    let errors = b.take(1).unwrap_or_else(|| Value::string("strict"));
    let mapping = b.take(2).unwrap_or_else(Value::none);
    let base = codecs_attr(interp, base)?;
    let init = interp.get_attr(&base, "__init__")?;
    call_positional(interp, init, &[this.clone(), errors])?;
    set_instance_attr(interp, &this, "mapping", mapping)?;
    Ok(Value::none())
}

/// `StreamWriter.__init__` / `StreamReader.__init__`:
/// `codecs.<base>.__init__(self, stream, errors); self.mapping = mapping`.
fn charmap_stream_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
    base: &str,
) -> Result<Value> {
    let mut b = bind(
        &py_sig(qualname, &["self", "stream", "errors", "mapping"], 2),
        args,
    )?;
    let this = b.take(0).unwrap_or_else(Value::none);
    let stream = b.take(1).unwrap_or_else(Value::none);
    let errors = b.take(2).unwrap_or_else(|| Value::string("strict"));
    let mapping = b.take(3).unwrap_or_else(Value::none);
    let base = codecs_attr(interp, base)?;
    let init = interp.get_attr(&base, "__init__")?;
    call_positional(interp, init, &[this.clone(), stream, errors])?;
    set_instance_attr(interp, &this, "mapping", mapping)?;
    Ok(Value::none())
}

/// `IncrementalEncoder.encode` / `IncrementalDecoder.decode`:
/// `codecs.charmap_<code>(input, self.errors, self.mapping)[0]`.
fn charmap_inc_code(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
    func: &str,
) -> Result<Value> {
    let mut b = bind(&py_sig(qualname, &["self", "input", "final"], 1), args)?;
    let this = b.take(0).unwrap_or_else(Value::none);
    let input = b.take(1).unwrap_or_else(Value::none);
    let func = codecs_attr(interp, func)?;
    let errors = interp.get_attr(&this, "errors")?;
    let mapping = interp.get_attr(&this, "mapping")?;
    let result = call_positional(interp, func, &[input, errors, mapping])?;
    first_item(interp, &result)
}

/// `StreamWriter.encode` / `StreamReader.decode`:
/// `Codec.<code>(input, errors, self.mapping)`.
fn charmap_stream_code(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
    meth: &str,
) -> Result<Value> {
    let mut b = bind(&py_sig(qualname, &["self", "input", "errors"], 1), args)?;
    let this = b.take(0).unwrap_or_else(Value::none);
    let input = b.take(1).unwrap_or_else(Value::none);
    let errors = b.take(2).unwrap_or_else(|| Value::string("strict"));
    let codec = module_global(interp, "encodings.charmap", "Codec")?;
    let func = interp.get_attr(&codec, meth)?;
    let mapping = interp.get_attr(&this, "mapping")?;
    call_positional(interp, func, &[input, errors, mapping])
}

pub mod encodings_charmap {
    use super::*;

    pyrust_module_identity!("encodings.charmap");

    pyrust_module! {
        class Codec {
            constants {
                "__doc__" => Value::none(),
            }
        }

        class IncrementalEncoder {
            constants {
                "__doc__" => Value::none(),
            }

            fn __init__(args) -> Result<Value> {
                charmap_inc_init(_interp, args, "IncrementalEncoder.__init__", "IncrementalEncoder")
            }

            fn encode(args) -> Result<Value> {
                charmap_inc_code(_interp, args, "IncrementalEncoder.encode", "charmap_encode")
            }
        }

        class IncrementalDecoder {
            constants {
                "__doc__" => Value::none(),
            }

            fn __init__(args) -> Result<Value> {
                charmap_inc_init(_interp, args, "IncrementalDecoder.__init__", "IncrementalDecoder")
            }

            fn decode(args) -> Result<Value> {
                charmap_inc_code(_interp, args, "IncrementalDecoder.decode", "charmap_decode")
            }
        }

        class StreamWriter {
            constants {
                "__doc__" => Value::none(),
            }

            fn __init__(args) -> Result<Value> {
                charmap_stream_init(_interp, args, "StreamWriter.__init__", "StreamWriter")
            }

            fn encode(args) -> Result<Value> {
                charmap_stream_code(_interp, args, "StreamWriter.encode", "encode")
            }
        }

        class StreamReader {
            constants {
                "__doc__" => Value::none(),
            }

            fn __init__(args) -> Result<Value> {
                charmap_stream_init(_interp, args, "StreamReader.__init__", "StreamReader")
            }

            fn decode(args) -> Result<Value> {
                charmap_stream_code(_interp, args, "StreamReader.decode", "decode")
            }
        }

        fn getregentry() -> Result<Value> {
            module_codec_info(_interp, MODULE_NAME, "charmap", false)
        }
    }
}

/// `Codec.encode = codecs.charmap_encode` / `Codec.decode =
/// codecs.charmap_decode` (C functions do not bind as methods).
fn populate_charmap(interp: &mut Interpreter, module: &Rc<RefCell<PyModule>>) -> Result<()> {
    let encode = codecs_attr(interp, "charmap_encode")?;
    let decode = codecs_attr(interp, "charmap_decode")?;
    link_codec_module_classes(interp, module, vec![("encode", encode), ("decode", decode)])
}

// `encodings.iso8859_1` -------------------------------------------------------

const ISO8859_1: &str = "encodings.iso8859_1";

/// `codecs.charmap_<code>(input, errors, <table>)` with a table global of
/// `encodings.iso8859_1`.
fn iso8859_1_code(
    interp: &mut Interpreter,
    func: &str,
    input: Value,
    errors: Value,
    table: &str,
) -> Result<Value> {
    let func = codecs_attr(interp, func)?;
    let table = module_global(interp, ISO8859_1, table)?;
    call_positional(interp, func, &[input, errors, table])
}

/// `Codec.encode(self, input, errors='strict')` / `Codec.decode`.
fn iso8859_1_codec_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
    func: &str,
    table: &str,
) -> Result<Value> {
    let mut b = bind(&py_sig(qualname, &["self", "input", "errors"], 1), args)?;
    let input = b.take(1).unwrap_or_else(Value::none);
    let errors = b.take(2).unwrap_or_else(|| Value::string("strict"));
    iso8859_1_code(interp, func, input, errors, table)
}

/// `IncrementalEncoder.encode(self, input, final=False)` / `.decode`.
fn iso8859_1_inc_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
    func: &str,
    table: &str,
) -> Result<Value> {
    let mut b = bind(&py_sig(qualname, &["self", "input", "final"], 1), args)?;
    let this = b.take(0).unwrap_or_else(Value::none);
    let input = b.take(1).unwrap_or_else(Value::none);
    let errors = interp.get_attr(&this, "errors")?;
    let result = iso8859_1_code(interp, func, input, errors, table)?;
    first_item(interp, &result)
}

pub mod encodings_iso8859_1 {
    use super::*;

    pyrust_module_identity!("encodings.iso8859_1");

    pyrust_module! {
        class Codec {
            constants {
                "__doc__" => Value::none(),
            }

            fn encode(args) -> Result<Value> {
                iso8859_1_codec_method(_interp, args, "Codec.encode", "charmap_encode", "encoding_table")
            }

            fn decode(args) -> Result<Value> {
                iso8859_1_codec_method(_interp, args, "Codec.decode", "charmap_decode", "decoding_table")
            }
        }

        class IncrementalEncoder {
            constants {
                "__doc__" => Value::none(),
            }

            fn encode(args) -> Result<Value> {
                iso8859_1_inc_method(
                    _interp,
                    args,
                    "IncrementalEncoder.encode",
                    "charmap_encode",
                    "encoding_table",
                )
            }
        }

        class IncrementalDecoder {
            constants {
                "__doc__" => Value::none(),
            }

            fn decode(args) -> Result<Value> {
                iso8859_1_inc_method(
                    _interp,
                    args,
                    "IncrementalDecoder.decode",
                    "charmap_decode",
                    "decoding_table",
                )
            }
        }

        class StreamWriter {
            constants {
                "__doc__" => Value::none(),
            }
        }

        class StreamReader {
            constants {
                "__doc__" => Value::none(),
            }
        }

        fn getregentry() -> Result<Value> {
            module_codec_info(_interp, MODULE_NAME, "iso8859-1", true)
        }
    }
}

/// `decoding_table = '\x00' ... '\xff'` and
/// `encoding_table = codecs.charmap_build(decoding_table)`.
fn populate_iso8859_1(interp: &mut Interpreter, module: &Rc<RefCell<PyModule>>) -> Result<()> {
    link_codec_module_classes(interp, module, Vec::new())?;
    let decoding_table: String = (0u8..=255).map(char::from).collect();
    let decoding_table = Value::string(decoding_table);
    let charmap_build = codecs_attr(interp, "charmap_build")?;
    let encoding_table =
        call_positional(interp, charmap_build, std::slice::from_ref(&decoding_table))?;
    let mut m = module.borrow_mut();
    m.insert_attr("decoding_table".to_string(), decoding_table);
    m.insert_attr("encoding_table".to_string(), encoding_table);
    Ok(())
}

// `encodings.undefined` -------------------------------------------------------

/// Every method of `encodings.undefined`: bind the arguments, then
/// `raise UnicodeError("undefined encoding")`.
fn undefined_method(
    args: &[ExpandedCallArg],
    qualname: &'static str,
    params: &'static [&'static str],
) -> Result<Value> {
    bind(&py_sig(qualname, params, 1), args)?;
    Err(PyError::named("UnicodeError", "undefined encoding"))
}

pub mod encodings_undefined {
    use super::*;

    pyrust_module_identity!("encodings.undefined");

    pyrust_module! {
        class Codec {
            constants {
                "__doc__" => Value::none(),
            }

            fn encode(args) -> Result<Value> {
                let _ = _interp;
                undefined_method(args, "Codec.encode", &["self", "input", "errors"])
            }

            fn decode(args) -> Result<Value> {
                let _ = _interp;
                undefined_method(args, "Codec.decode", &["self", "input", "errors"])
            }
        }

        class IncrementalEncoder {
            constants {
                "__doc__" => Value::none(),
            }

            fn encode(args) -> Result<Value> {
                let _ = _interp;
                undefined_method(args, "IncrementalEncoder.encode", &["self", "input", "final"])
            }
        }

        class IncrementalDecoder {
            constants {
                "__doc__" => Value::none(),
            }

            fn decode(args) -> Result<Value> {
                let _ = _interp;
                undefined_method(args, "IncrementalDecoder.decode", &["self", "input", "final"])
            }
        }

        class StreamWriter {
            constants {
                "__doc__" => Value::none(),
            }
        }

        class StreamReader {
            constants {
                "__doc__" => Value::none(),
            }
        }

        fn getregentry() -> Result<Value> {
            module_codec_info(_interp, MODULE_NAME, "undefined", true)
        }
    }
}

/// Registry rows for `encodings.charmap`, `encodings.iso8859_1` and
/// `encodings.undefined`.
pub(crate) static EXTRA_MODULE_REGS: &[ModuleRegs] = &[
    ModuleRegs {
        name: encodings_charmap::MODULE_NAME,
        regs: encodings_charmap::REGS,
    },
    ModuleRegs {
        name: encodings_iso8859_1::MODULE_NAME,
        regs: encodings_iso8859_1::REGS,
    },
    ModuleRegs {
        name: encodings_undefined::MODULE_NAME,
        regs: encodings_undefined::REGS,
    },
];

fn load_extra_module(name: &str) -> Option<Value> {
    match name {
        "encodings.charmap" => Some(encodings_charmap::module()),
        "encodings.iso8859_1" => Some(encodings_iso8859_1::module()),
        "encodings.undefined" => Some(encodings_undefined::module()),
        _ => None,
    }
}

fn is_extra_module(name: &str) -> bool {
    matches!(
        name,
        "encodings.charmap" | "encodings.iso8859_1" | "encodings.undefined"
    )
}

fn post_load_cjk_or_extra(
    name: &str,
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<bool> {
    if is_cjk_module(name) {
        populate_cjk_submodule(interp, module, name)?;
        return Ok(true);
    }
    match name {
        "encodings.charmap" => populate_charmap(interp, module)?,
        "encodings.iso8859_1" => populate_iso8859_1(interp, module)?,
        "encodings.undefined" => link_codec_module_classes(interp, module, Vec::new())?,
        _ => return Ok(false),
    }
    Ok(true)
}
