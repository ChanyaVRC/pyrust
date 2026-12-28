// Mirrors CPython's PC/python3dll.c: every exported name forwards to the
// same name in `pyrust_capi.dll`. Keep this list equal to `capi_table!` plus
// the data symbols in `pyrust-capi-shim` (and the imports in `src/lib.rs`).
const FUNCTIONS: &[&str] = &["Py_GetVersion"];
const DATA: &[&str] = &["_Py_NoneStruct"];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    for name in FUNCTIONS {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name}=pyrust_capi.{name}");
    }
    for name in DATA {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name}=pyrust_capi.{name},DATA");
    }
}
