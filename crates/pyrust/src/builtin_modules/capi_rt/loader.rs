//! Extension-module loading front end: a bounds-checked PE/ELF/Mach-O import
//! inspector that runs before any OS loader call, and (feature `capi`) the
//! bootstrap and entry-point lookup of the dynamically loaded `pyrust_capi` shim.
//!
//! The shim is never linked into this binary (two copies of its `#[no_mangle]`
//! symbols would split the process); the ABI definitions are shared with it by
//! `include!`-ing `crates/pyrust-capi-shim/src/abi.rs` (see `capi_rt/abi.rs`).
#![cfg_attr(not(feature = "capi"), allow(dead_code))]

use std::path::Path;

/// What an extension binary says about the Python runtime it binds to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ExtensionAbiInfo {
    /// PE importing `python3.dll`.
    Abi3,
    /// ELF/PE with no versioned Python runtime dependency; `RTLD_NOW` /
    /// `LoadLibrary` decide whether every symbol resolves.
    Abi3OrUnbound,
    /// Mach-O (fat or thin); not parsed further.
    MachO,
    /// Imports `python3XY.dll` / `libpython3.X.so`: loading it would pull a
    /// real CPython runtime into the process.
    IncompatiblePythonRuntime(String),
}

fn bytes_at<const N: usize>(b: &[u8], off: usize) -> Option<[u8; N]> {
    b.get(off..off.checked_add(N)?)?.try_into().ok()
}
fn u16_at(b: &[u8], off: usize) -> Option<usize> {
    Some(u16::from_le_bytes(bytes_at(b, off)?).into())
}
fn u32_at(b: &[u8], off: usize) -> Option<usize> {
    usize::try_from(u32::from_le_bytes(bytes_at(b, off)?)).ok()
}
fn u64_at(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes_at(b, off)?))
}

/// NUL-terminated ASCII-lowercased string at `off` (at most 255 bytes).
fn cstr_at(b: &[u8], off: usize) -> Option<String> {
    let tail = b.get(off..)?;
    let len = tail.iter().take(256).position(|&c| c == 0)?;
    Some(String::from_utf8_lossy(&tail[..len]).to_ascii_lowercase())
}

/// `python<digits>.dll` / `python<digits>_d.dll`: `Some(true)` for exactly
/// `python3.dll`, `Some(false)` for any other version.
fn python_dll(name: &str) -> Option<bool> {
    let ver = name.strip_prefix("python")?.strip_suffix(".dll")?;
    let digits = ver.strip_suffix("_d").unwrap_or(ver);
    (!digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit())).then_some(ver == "3")
}

fn inspect_pe(b: &[u8]) -> Option<ExtensionAbiInfo> {
    let pe = u32_at(b, 0x3C)?;
    if b.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    let (n_sections, opt_size) = (u16_at(b, pe + 6)?, u16_at(b, pe + 20)?);
    let opt = pe + 24;
    let dirs = match u16_at(b, opt)? {
        0x10B => opt + 96,
        0x20B => opt + 112,
        _ => return None,
    };
    let n_dirs = u32_at(b, dirs - 4)?;
    let rva_to_off = |rva: usize| -> Option<usize> {
        (0..n_sections).find_map(|i| {
            let s = opt + opt_size + i * 40;
            let size = u32_at(b, s + 8)?.max(u32_at(b, s + 16)?);
            let va = u32_at(b, s + 12)?;
            (va..va.checked_add(size)?)
                .contains(&rva)
                .then(|| u32_at(b, s + 20)?.checked_add(rva - va))?
        })
    };
    let mut info = ExtensionAbiInfo::Abi3OrUnbound;
    // (data directory, descriptor size, offset of the DLL-name RVA): the import
    // table and the delay-load import table, which load `python312.dll` just as
    // surely but only at first call.
    for (dir, stride, name_at) in [(1, 20, 12), (13, 32, 4)] {
        let rva = if n_dirs > dir {
            u32_at(b, dirs + dir * 8)?
        } else {
            0
        };
        if rva == 0 {
            continue;
        }
        let mut desc = rva_to_off(rva)?;
        // Each table ends with an all-zero descriptor; a missing one reads past the file.
        while u32_at(b, desc + name_at)? != 0 || u32_at(b, desc)? != 0 {
            let name = cstr_at(b, rva_to_off(u32_at(b, desc + name_at)?)?)?;
            match python_dll(&name) {
                Some(false) => return Some(ExtensionAbiInfo::IncompatiblePythonRuntime(name)),
                Some(true) => info = ExtensionAbiInfo::Abi3,
                None => {}
            }
            desc += stride;
        }
    }
    Some(info)
}

fn inspect_elf(b: &[u8]) -> Option<ExtensionAbiInfo> {
    if b.get(4)? != &2 || b.get(5)? != &1 {
        return None; // not ELF64 little-endian
    }
    let phoff = usize::try_from(u64_at(b, 32)?)
        .ok()
        .filter(|&o| o <= b.len())?;
    let (phentsize, phnum) = (u16_at(b, 54)?, u16_at(b, 56)?);
    let (mut loads, mut dynamic) = (Vec::new(), None);
    for i in 0..phnum {
        let ph = phoff.checked_add(i.checked_mul(phentsize)?)?;
        let seg = (u64_at(b, ph + 8)?, u64_at(b, ph + 16)?, u64_at(b, ph + 32)?);
        match u32_at(b, ph)? {
            1 => loads.push(seg),
            2 => dynamic = Some(seg),
            _ => {}
        }
    }
    let (dyn_off, _, dyn_len) = dynamic?;
    let (mut needed, mut strtab) = (Vec::new(), None);
    for i in 0..usize::try_from(dyn_len / 16).ok()? {
        let e = usize::try_from(dyn_off).ok()?.checked_add(i * 16)?;
        match u64_at(b, e)? {
            0 => break,
            1 => needed.push(u64_at(b, e + 8)?),
            5 => strtab = Some(u64_at(b, e + 8)?),
            _ => {}
        }
    }
    let strtab = strtab.or(needed.is_empty().then_some(0))?;
    let strtab_off = loads
        .iter()
        .find(|&&(_, va, len)| (va..va.saturating_add(len)).contains(&strtab))
        .and_then(|&(off, va, _)| off.checked_add(strtab - va));
    let mut info = ExtensionAbiInfo::Abi3OrUnbound;
    for n in needed {
        let name = cstr_at(b, usize::try_from(strtab_off?.checked_add(n)?).ok()?)?;
        if name.starts_with("libpython3.so") {
            info = ExtensionAbiInfo::Abi3;
        } else if name
            .strip_prefix("libpython")
            .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))
        {
            return Some(ExtensionAbiInfo::IncompatiblePythonRuntime(name));
        }
    }
    Some(info)
}

/// The `cpython-3XY` / `cp3XY` tag in a file name such as
/// `m.cpython-312-x86_64-linux-gnu.so` or `m.cp312-win_amd64.pyd`: such a build
/// targets the full CPython ABI, whatever its dependency list says.
fn version_tag(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    name.split('.').skip(1).find_map(|part| {
        let rest = part
            .strip_prefix("cpython-3")
            .or_else(|| part.strip_prefix("cp3"))?;
        rest.starts_with(|c: char| c.is_ascii_digit())
            .then(|| part.to_string())
    })
}

/// Classify an extension binary from its bytes; never panics on bad input.
pub(crate) fn inspect_extension_bytes(b: &[u8]) -> Result<ExtensionAbiInfo, String> {
    let (kind, parsed) = match b.get(..4) {
        Some([b'M', b'Z', ..]) => ("PE", inspect_pe(b)),
        Some(b"\x7fELF") => ("ELF64", inspect_elf(b)),
        Some(
            [0xCF, 0xFA, 0xED, 0xFE]
            | [0xFE, 0xED, 0xFA, 0xCF]
            | [0xCA, 0xFE, 0xBA, 0xBE]
            | [0xBE, 0xBA, 0xFE, 0xCA],
        ) => {
            // shortcut: `LC_LOAD_DYLIB` is not parsed, so a Mach-O linked against
            // a versioned `libpython3.X.dylib` is not rejected here; upgrade
            // when a macOS wheel with such a dependency turns up.
            ("Mach-O", Some(ExtensionAbiInfo::MachO))
        }
        _ => return Err("not a PE, ELF or Mach-O file".to_string()),
    };
    parsed.ok_or_else(|| format!("malformed or truncated {kind} file"))
}

pub(crate) fn inspect_extension_file(path: &Path) -> Result<ExtensionAbiInfo, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    inspect_extension_bytes(&bytes)
}

/// Text of the `ImportError` raised for an extension module that cannot be
/// loaded (`name_repr` is the module name's `repr`).
#[cfg(not(feature = "capi"))]
pub(crate) fn refusal(name_repr: &str, _path: Option<&str>) -> String {
    format!("extension module loading is not supported for {name_repr}")
}

/// The `PyInit_<short>` entry point of the extension at `path`, loading the
/// `pyrust_capi` shim first. Errors are `ImportError` message texts.
#[cfg(feature = "capi")]
pub(crate) fn load_init(
    full_name: &str,
    path: &str,
    short: &str,
) -> Result<unsafe extern "C" fn() -> *mut std::ffi::c_void, String> {
    let prefix = format!("cannot load extension module '{full_name}' from {path}");
    // A version-tagged build (`.cpython-312-*.so`, `.cp312-*.pyd`) is not abi3
    // even when it links no libpython (manylinux, macOS), and would read
    // PyObject internals directly.
    if let Some(tag) = version_tag(Path::new(path)) {
        return Err(format!(
            "{prefix}: the file name is tagged '{tag}', a build for one CPython version that PyRust cannot provide; rebuild it for the stable ABI (abi3)"
        ));
    }
    match inspect_extension_file(Path::new(path)) {
        Err(e) => return Err(format!("{prefix}: {e}")),
        Ok(ExtensionAbiInfo::IncompatiblePythonRuntime(rt)) => {
            return Err(format!(
                "{prefix}: it links {rt}, a CPython runtime PyRust cannot provide; rebuild it for the stable ABI (abi3)"
            ));
        }
        Ok(_) => {}
    }
    shim::get().map_err(|e| format!("{prefix}: {e}"))?;
    let handle = shim::open(Path::new(path), false).map_err(|e| format!("{prefix}: {e}"))?;
    let symbol = std::ffi::CString::new(format!("PyInit_{short}")).map_err(|e| e.to_string())?;
    let init = shim::sym(handle, &symbol).map_err(|_| {
        format!("dynamic module does not define module export function (PyInit_{short})")
    })?;
    // SAFETY: `PyInit_*` is `PyObject *(void)`.
    Ok(unsafe {
        std::mem::transmute::<usize, unsafe extern "C" fn() -> *mut std::ffi::c_void>(init)
    })
}

#[cfg(feature = "capi")]
mod shim {
    use std::ffi::{CStr, c_void};
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    use crate::builtin_modules::capi_rt::abi::{
        HostVTable, SHIM_ABI_VERSION, ShimData, VTABLE_LEN,
    };
    use crate::builtin_modules::capi_rt::api::HOST_VTABLE;
    use crate::builtin_modules::capi_rt::bridge;

    #[cfg(windows)]
    const SHIM_LIB: &str = "pyrust_capi.dll";
    #[cfg(target_os = "macos")]
    const SHIM_LIB: &str = "libpyrust_capi.dylib";
    #[cfg(all(unix, not(target_os = "macos")))]
    const SHIM_LIB: &str = "libpyrust_capi.so";

    /// `global`: export the library's symbols to libraries loaded later (the
    /// shim, which extensions resolve against); extensions stay private.
    #[cfg(unix)]
    pub(super) fn open(path: &Path, global: bool) -> Result<usize, String> {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
        let flags = libc::RTLD_NOW
            | if global {
                libc::RTLD_GLOBAL
            } else {
                libc::RTLD_LOCAL
            };
        // SAFETY: `c` is a valid NUL-terminated path.
        let h = unsafe { libc::dlopen(c.as_ptr(), flags) };
        if h.is_null() {
            // SAFETY: `dlerror` returns NULL or a valid C string.
            let err = unsafe { libc::dlerror() };
            let msg = if err.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(err) }
                    .to_string_lossy()
                    .into_owned()
            };
            return Err(format!("cannot load {}: {msg}", path.display()));
        }
        Ok(h as usize)
    }

    #[cfg(windows)]
    pub(super) fn open(path: &Path, _global: bool) -> Result<usize, String> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LoadLibraryExW,
        };
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // No modal "Bad Image" dialog for a corrupt extension: it must be an ImportError.
        let _no_dialog =
            crate::builtin_modules::ctypes_rt::dynlib::SuppressErrorDialogGuard::enter();
        // SAFETY: `wide` is NUL-terminated and `path` is absolute (required by
        // LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR); the process search path is untouched.
        let h = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DEFAULT_DIRS | LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
            )
        };
        if h.is_null() {
            return Err(format!(
                "cannot load {}: {}",
                path.display(),
                std::io::Error::last_os_error()
            ));
        }
        Ok(h as usize)
    }

    pub(super) fn sym(handle: usize, name: &CStr) -> Result<usize, String> {
        #[cfg(unix)]
        // SAFETY: `handle` came from `open`; `name` is NUL-terminated.
        let p = unsafe { libc::dlsym(handle as *mut c_void, name.as_ptr()) } as usize;
        #[cfg(windows)]
        // SAFETY: as above, with an HMODULE.
        let p = unsafe {
            windows_sys::Win32::System::LibraryLoader::GetProcAddress(
                handle as *mut c_void,
                name.as_ptr().cast(),
            )
        }
        .map_or(0, |f| f as usize);
        if p == 0 {
            Err(format!("symbol {name:?} not found"))
        } else {
            Ok(p)
        }
    }

    fn load() -> Result<(), String> {
        let dir = match std::env::var_os("PYRUST_CAPI_SHIM_DIR") {
            Some(d) => PathBuf::from(d),
            None => std::env::current_exe()
                .map_err(|e| e.to_string())?
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default(),
        };
        let dir = std::path::absolute(dir).map_err(|e| e.to_string())?;
        let handle = open(&dir.join(SHIM_LIB), true)?;
        // Loaded after the shim so Windows binds `python3.dll`'s forwarders to
        // the already-loaded `pyrust_capi.dll`, never a CPython on PATH.
        #[cfg(windows)]
        open(&dir.join("python3.dll"), true)?;
        // SAFETY: `pyrust_capi_init` is `const ShimData *(const HostVTable *)`.
        let init: unsafe extern "C" fn(*const HostVTable) -> *const ShimData =
            unsafe { std::mem::transmute(sym(handle, c"pyrust_capi_init")?) };
        // SAFETY: `HOST_VTABLE` is 'static; the result is null or points at shim statics.
        let data = unsafe { init(&HOST_VTABLE).as_ref() }
            .ok_or("pyrust_capi_init rejected the host vtable")?;
        if data.abi_version != SHIM_ABI_VERSION || data.vtable_len as usize != VTABLE_LEN {
            return Err(format!(
                "pyrust_capi ABI mismatch (shim {} with {} slots, host {SHIM_ABI_VERSION} with {VTABLE_LEN})",
                data.abi_version, data.vtable_len
            ));
        }
        bridge::install(data);
        Ok(())
    }

    /// Loads and initializes the shim once; a failure is sticky.
    pub(super) fn get() -> Result<(), String> {
        static SHIM: OnceLock<Result<(), String>> = OnceLock::new();
        SHIM.get_or_init(load).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::ExtensionAbiInfo::*;
    use super::*;

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/capi_support/synth.rs"
    ));

    fn inspect(b: &[u8]) -> Result<ExtensionAbiInfo, String> {
        inspect_extension_bytes(b)
    }

    #[test]
    fn pe_python3_dll_is_abi3() {
        assert_eq!(inspect(&pe64(&["KERNEL32.dll", "python3.dll"])), Ok(Abi3));
        assert_eq!(inspect(&pe64(&["KERNEL32.dll"])), Ok(Abi3OrUnbound));
        assert_eq!(inspect(&pe64(&[])), Ok(Abi3OrUnbound));
    }

    #[test]
    fn pe_versioned_python_dll_is_rejected_case_insensitively() {
        for dll in [
            "python312.dll",
            "PYTHON311.DLL",
            "python310.dll",
            "python312_d.dll",
        ] {
            assert_eq!(
                inspect(&pe64(&["python3.dll", dll])),
                Ok(IncompatiblePythonRuntime(dll.to_ascii_lowercase())),
                "{dll}"
            );
        }
    }

    #[test]
    fn pe_delay_load_python_dll_is_classified() {
        assert_eq!(
            inspect(&pe64_delay(&["KERNEL32.dll"], &["python312.dll"])),
            Ok(IncompatiblePythonRuntime("python312.dll".to_string()))
        );
        assert_eq!(
            inspect(&pe64_delay(&["KERNEL32.dll"], &["python3.dll"])),
            Ok(Abi3)
        );
        assert_eq!(
            inspect(&pe64_delay(&["python3.dll"], &["USER32.dll"])),
            Ok(Abi3)
        );
        let full = pe64_delay(&["KERNEL32.dll"], &["python312.dll"]);
        for len in 0..full.len() {
            assert!(inspect(&full[..len]).is_err(), "{len}");
        }
    }

    #[test]
    fn version_tagged_file_names_are_found() {
        for name in [
            "m.cpython-312-x86_64-linux-gnu.so",
            "m.cpython-39-darwin.so",
            "dir/m.CP312-win_amd64.pyd",
            "m.cp39-win32.pyd",
        ] {
            assert!(version_tag(Path::new(name)).is_some(), "{name}");
        }
        for name in [
            "m.abi3.so",
            "m.pyd",
            "m.so",
            "cp312.pyd",
            "cpython-312/m.so",
            "m.cpx.so",
        ] {
            assert_eq!(version_tag(Path::new(name)), None, "{name}");
        }
    }

    #[cfg(feature = "capi")]
    #[test]
    fn version_tagged_extension_is_refused_before_it_is_read() {
        let err = load_init("m", "missing/m.cpython-312-x86_64-linux-gnu.so", "m").unwrap_err();
        assert!(err.contains("rebuild it for the stable ABI"), "{err}");
        assert!(err.contains("cpython-312-x86_64-linux-gnu"), "{err}");
    }

    #[test]
    fn pe_truncation_never_panics() {
        let full = pe64(&["python3.dll"]);
        for len in 0..full.len() {
            assert!(inspect(&full[..len]).is_err(), "{len}");
        }
        assert!(inspect(&full[..0x100]).unwrap_err().contains("PE"));
    }

    #[test]
    fn elf_needed_classification() {
        assert_eq!(inspect(&elf64(&[])), Ok(Abi3OrUnbound));
        assert_eq!(
            inspect(&elf64(&["libc.so.6", "libm.so.6"])),
            Ok(Abi3OrUnbound)
        );
        assert_eq!(inspect(&elf64(&["libpython3.so"])), Ok(Abi3));
        for so in [
            "libpython3.12.so.1.0",
            "libpython3.11.so",
            "libpython3.12m.so.1.0",
        ] {
            assert_eq!(
                inspect(&elf64(&["libc.so.6", so])),
                Ok(IncompatiblePythonRuntime(so.to_string()))
            );
        }
    }

    #[test]
    fn elf_truncation_never_panics() {
        let full = elf64(&["libpython3.12.so.1.0"]);
        for len in 0..full.len() {
            // Cutting inside the final `DT_NULL` entry can still parse: the table ended.
            assert!(
                len + 16 > full.len() || inspect(&full[..len]).is_err(),
                "{len}"
            );
        }
        let mut be = elf64(&[]);
        be[5] = 2; // big-endian
        assert!(inspect(&be).is_err());
    }

    #[test]
    fn mach_o_magics_are_recognized() {
        for magic in [
            [0xCF, 0xFA, 0xED, 0xFE],
            [0xFE, 0xED, 0xFA, 0xCF],
            [0xCA, 0xFE, 0xBA, 0xBE],
            [0xBE, 0xBA, 0xFE, 0xCA],
        ] {
            assert_eq!(inspect(&magic), Ok(MachO));
        }
    }

    #[test]
    fn unknown_formats_are_errors() {
        assert!(inspect(b"").is_err());
        assert!(inspect(b"#!/bin/sh\n").unwrap_err().contains("not a PE"));
        assert!(inspect_extension_file(Path::new("definitely/missing.pyd")).is_err());
    }
}
