use std::fmt::Write as _;

// Mirrors CPython's PC/python3dll.c: every exported name forwards to the same
// name in `pyrust_capi.dll`. The names come from the shim's own `abi.rs`, so
// this list cannot drift from what `pyrust-capi-shim` exports; the `raw-dylib`
// imports in `src/lib.rs` are generated from it.
mod abi {
    #![allow(dead_code)]
    type Obj = *mut u8;
    type TypePtr = *mut u8;
    type Str = *const u8;
    type Def = *mut u8;

    include!("../pyrust-capi-shim/src/abi.rs");

    macro_rules! table_names {
        ($(fn $name:ident => $slot:ident($($arg:ident: $ty:ty),*) -> $ret:ty, uninit: $fallback:expr;)*) => {
            pub const TABLE: &[&str] = &[$(stringify!($name)),*];
        };
    }
    capi_table_entries!(table_names);
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../pyrust-capi-shim/src/abi.rs");
    // `pyrust_proxy_dealloc` is the shim's own hook, not a CPython symbol.
    let functions: Vec<&str> = abi::TABLE
        .iter()
        .chain(abi::INLINE_FUNCTIONS)
        .copied()
        .filter(|name| !name.starts_with("pyrust_"))
        .collect();
    let data: Vec<&str> = abi::DATA.iter().chain(abi::EXC_VARS).copied().collect();

    let mut imports = String::from(
        "#[link(name = \"pyrust_capi\", kind = \"raw-dylib\")]\nunsafe extern \"C\" {\n",
    );
    for name in &functions {
        writeln!(imports, "    pub fn {name}();").unwrap();
    }
    for name in &data {
        writeln!(imports, "    pub static {name}: u8;").unwrap();
    }
    imports.push_str("}\n");
    let out_dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out_dir.join("imports.rs"), imports).unwrap();
    // One name per line, for the CI step comparing the shim's real exports.
    std::fs::write(
        out_dir.join("exports.txt"),
        functions
            .iter()
            .chain(&data)
            .fold(String::new(), |mut s, n| {
                writeln!(s, "{n}").unwrap();
                s
            }),
    )
    .unwrap();

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    for name in &functions {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name}=pyrust_capi.{name}");
    }
    for name in &data {
        println!("cargo:rustc-cdylib-link-arg=/EXPORT:{name}=pyrust_capi.{name},DATA");
    }
}
