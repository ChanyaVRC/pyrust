// Minimal synthetic PE32+ / ELF64 images with a chosen import list. Shared by
// the `capi_rt::loader` unit tests (via `include!`) and
// `tests/capi_loader_bootstrap.rs` (via `#[path]`); neither is loadable code.

fn put(buf: &mut [u8], off: usize, bytes: &[u8]) {
    buf[off..off + bytes.len()].copy_from_slice(bytes);
}

/// PE32+ whose import table names exactly `dlls`.
pub fn pe64(dlls: &[&str]) -> Vec<u8> {
    pe64_delay(dlls, &[])
}

/// PE32+ whose import table names `dlls` and whose delay-load import table
/// (data directory 13) names `delayed`.
pub fn pe64_delay(dlls: &[&str], delayed: &[&str]) -> Vec<u8> {
    pe_image(true, dlls, delayed)
}

/// PE32 (32-bit optional header) whose import table names exactly `dlls`.
pub fn pe32(dlls: &[&str]) -> Vec<u8> {
    pe_image(false, dlls, &[])
}

fn pe_image(plus: bool, dlls: &[&str], delayed: &[&str]) -> Vec<u8> {
    // (optional header magic and size, offset of the data directories in it)
    let (magic, opt_len, dirs): (u16, usize, usize) = if plus {
        (0x20B, 240, 112)
    } else {
        (0x10B, 224, 96)
    };
    const SECTION_VA: u32 = 0x1000;
    const RAW: usize = 0x200;
    let table_len = (dlls.len() + 1) * 20;
    let delay_len = (delayed.len() + 1) * 32;
    let names_len: usize = dlls.iter().chain(delayed).map(|d| d.len() + 1).sum();
    let raw_len = table_len + delay_len + names_len;
    let mut b = vec![0u8; RAW + raw_len];
    put(&mut b, 0, b"MZ");
    put(&mut b, 0x3C, &0x40u32.to_le_bytes());
    put(&mut b, 0x40, b"PE\0\0");
    put(&mut b, 0x44, &0x8664u16.to_le_bytes()); // machine
    put(&mut b, 0x46, &1u16.to_le_bytes()); // sections
    put(&mut b, 0x54, &(opt_len as u16).to_le_bytes()); // optional header size
    let opt = 0x58;
    put(&mut b, opt, &magic.to_le_bytes());
    put(&mut b, opt + dirs - 4, &16u32.to_le_bytes()); // data directory count
    put(&mut b, opt + dirs + 8, &SECTION_VA.to_le_bytes()); // import directory RVA
    put(&mut b, opt + dirs + 12, &(table_len as u32).to_le_bytes());
    if !delayed.is_empty() {
        let delay_rva = SECTION_VA + table_len as u32;
        put(&mut b, opt + dirs + 104, &delay_rva.to_le_bytes()); // delay-load directory RVA
        put(&mut b, opt + dirs + 108, &(delay_len as u32).to_le_bytes());
    }
    let sec = opt + opt_len;
    put(&mut b, sec, b".idata");
    put(&mut b, sec + 8, &(raw_len as u32).to_le_bytes());
    put(&mut b, sec + 12, &SECTION_VA.to_le_bytes());
    put(&mut b, sec + 16, &(raw_len as u32).to_le_bytes());
    put(&mut b, sec + 20, &(RAW as u32).to_le_bytes());
    let mut name_off = table_len + delay_len;
    // (table offset, descriptor size, offset of the name RVA, DLL names)
    for (table, stride, name_at, names) in [(0, 20, 12, dlls), (table_len, 32, 4, delayed)] {
        for (i, dll) in names.iter().enumerate() {
            let name_rva = SECTION_VA + name_off as u32;
            let desc = RAW + table + i * stride;
            put(&mut b, desc, &1u32.to_le_bytes()); // non-zero first field
            put(&mut b, desc + name_at, &name_rva.to_le_bytes());
            put(&mut b, RAW + name_off, dll.as_bytes());
            name_off += dll.len() + 1;
        }
    }
    b
}

/// ELF64 little-endian shared object whose `DT_NEEDED` list is `needed`.
pub fn elf64(needed: &[&str]) -> Vec<u8> {
    const VADDR_BASE: u64 = 0x1000;
    let mut strtab = vec![0u8];
    let mut offsets = Vec::new();
    for n in needed {
        offsets.push(strtab.len() as u64);
        strtab.extend_from_slice(n.as_bytes());
        strtab.push(0);
    }
    let str_off = 64 + 2 * 56;
    let dyn_off = (str_off + strtab.len()).div_ceil(8) * 8;
    let dyn_len = (needed.len() + 3) * 16;
    let mut b = vec![0u8; dyn_off + dyn_len];
    put(&mut b, 0, b"\x7fELF\x02\x01\x01");
    put(&mut b, 16, &3u16.to_le_bytes()); // ET_DYN
    put(&mut b, 32, &64u64.to_le_bytes()); // e_phoff
    put(&mut b, 54, &56u16.to_le_bytes()); // e_phentsize
    put(&mut b, 56, &2u16.to_le_bytes()); // e_phnum
    let total = b.len() as u64;
    for (i, (ty, off, len)) in [(1u32, 0, total), (2, dyn_off as u64, dyn_len as u64)]
        .into_iter()
        .enumerate()
    {
        let ph = 64 + i * 56;
        put(&mut b, ph, &ty.to_le_bytes());
        put(&mut b, ph + 8, &off.to_le_bytes());
        put(&mut b, ph + 16, &(VADDR_BASE + off).to_le_bytes());
        put(&mut b, ph + 32, &len.to_le_bytes());
    }
    put(&mut b, str_off, &strtab);
    let mut entries: Vec<(u64, u64)> = offsets.iter().map(|&o| (1, o)).collect();
    entries.push((5, VADDR_BASE + str_off as u64)); // DT_STRTAB
    entries.push((10, strtab.len() as u64)); // DT_STRSZ
    for (i, (tag, val)) in entries.into_iter().enumerate() {
        put(&mut b, dyn_off + i * 16, &tag.to_le_bytes());
        put(&mut b, dyn_off + i * 16 + 8, &val.to_le_bytes());
    }
    b
}
