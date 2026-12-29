//! Windows `python3.dll` forwarder: the exports are PE forwarders to
//! `pyrust_capi.dll`, declared in `build.rs`. Empty on other targets.
//!
//! link.exe only turns `/EXPORT:name=module.name` into a forwarder when
//! `name` resolves to an import, so the shim's symbols are imported by name
//! here (`raw-dylib` needs no `.lib`); `build.rs` generates the imports from
//! the same lists it exports.
#![cfg(all(windows, target_env = "msvc"))]

include!(concat!(env!("OUT_DIR"), "/imports.rs"));
