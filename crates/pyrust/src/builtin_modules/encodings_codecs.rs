//! Declarative macro generating all standard `encodings.<codec>` submodules
//! 100% natively in Rust (issue #3250).
//!
//! Each generated submodule delegates to PyRust's `codecs` registry and exposes:
//! `getregentry()`, `encode`, `decode`, `Codec`, `IncrementalEncoder`,
//! `IncrementalDecoder`, `StreamReader`, and `StreamWriter`.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::link_class_bases;
use crate::builtin_registry::ModuleRegs;
#[cfg(not(windows))]
use crate::error::PyError;
use crate::error::Result;
use crate::interpreter::builtin_args::{PyStr, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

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

fn populate_codec_submodule(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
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

    let mut m = module.borrow_mut();
    m.insert_attr("encode".to_string(), encode_fn);
    m.insert_attr("decode".to_string(), decode_fn);
    m.insert_attr("IncrementalEncoder".to_string(), inc_enc);
    m.insert_attr("IncrementalDecoder".to_string(), inc_dec);
    m.insert_attr("StreamReader".to_string(), stream_reader);
    m.insert_attr("StreamWriter".to_string(), stream_writer);
    if let Some(table) = crate::builtin_modules::codecs::decoding_table_string(canonical_name) {
        m.insert_attr("decoding_table".to_string(), Value::string(table));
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
                _ => None,
            }
        }

        pub(crate) fn is_builtin_module(name: &str) -> bool {
            matches!(name, $($py_name)|* | "encodings.mbcs" | "encodings.oem")
        }

        pub(crate) fn post_load_init(
            name: &str,
            interp: &mut Interpreter,
            module: &Rc<RefCell<PyModule>>,
        ) -> Result<bool> {
            match name {
                $(
                    $py_name => {
                        populate_codec_submodule(interp, module, $canonical)?;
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
                _ => Ok(false),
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
    encodings_big5 => ("encodings.big5", "big5"),
    encodings_cp932 => ("encodings.cp932", "cp932"),
    encodings_cp949 => ("encodings.cp949", "cp949"),
    encodings_cp950 => ("encodings.cp950", "cp950"),
    encodings_euc_jp => ("encodings.euc_jp", "euc_jp"),
    encodings_euc_kr => ("encodings.euc_kr", "euc_kr"),
    encodings_gb18030 => ("encodings.gb18030", "gb18030"),
    encodings_gb2312 => ("encodings.gb2312", "gb2312"),
    encodings_gbk => ("encodings.gbk", "gbk"),
    encodings_shift_jis => ("encodings.shift_jis", "shift_jis"),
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
