//! Windows `python3.dll` forwarder: the exports are PE forwarders to
//! `pyrust_capi.dll`, declared in `build.rs`. Empty on other targets.
//!
//! link.exe only turns `/EXPORT:name=module.name` into a forwarder when
//! `name` resolves to an import, so the shim's symbols are imported by name
//! here (`raw-dylib` needs no `.lib`). Keep in sync with `build.rs`.
#![cfg(all(windows, target_env = "msvc"))]

#[link(name = "pyrust_capi", kind = "raw-dylib")]
unsafe extern "C" {
    pub fn Py_GetVersion();
    pub static _Py_NoneStruct: u8;
}
