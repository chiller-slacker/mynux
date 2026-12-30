//! PE32+ standalone executable writer (Windows).
//!
//! Produces a console PE32+ executable whose only imports are
//! `kernel32!GetStdHandle`, `kernel32!WriteFile`, `kernel32!ExitProcess`.

use super::image::Image;
use crate::error::NativeError;

const IMAGE_BASE: u64 = 0x400000;
const SECTION_ALIGN: u64 = 0x1000;
const FILE_ALIGN: u64 = 0x200;

#[allow(dead_code)]
fn rva(vaddr: u64) -> u32 {
    (vaddr - IMAGE_BASE) as u32
}

pub fn write_pe(image: &Image) -> Result<Vec<u8>, NativeError> {
    // Section content.
    let text = image.text.as_slice();
    let rodata = image.rodata.as_slice();
    let data = image.data.as_slice();

    // Raw file layout: headers, .text, .rdata, .data. `data_raw` is computed
    // after the full `.rdata` blob (including import names/thunks/descriptors)
    // is assembled so a grown `.rdata` can never overlap the `.data` file bytes.
    let headers_size = 0x400u64;
    let text_raw = headers_size;
    // RVA 由 `build_image` 推导的 vaddr 换算而来：`.text` 不再是固定 4 KB，
    // 后续段跟着真实大小走。
    let text_rva = rva(image.text_vaddr);
    let rodata_raw = align(text_raw + text.len() as u64, FILE_ALIGN);
    let rodata_rva = rva(image.rodata_vaddr);
    let data_rva = rva(image.data_vaddr);

    // ---- Build rdata import structures in a side blob ----
    // Original thunk array (names), one per import, terminated by a null slot.
    let import_names = ["GetStdHandle", "WriteFile", "ExitProcess"];
    let mut names_blob = Vec::new();
    let mut name_rvas: Vec<u32> = Vec::with_capacity(import_names.len());
    for name in import_names {
        // Hint (2 bytes) lands at a multiple-of-4 offset; name follows it.
        while names_blob.len() % 4 != 0 {
            names_blob.push(0);
        }
        let off = names_blob.len() as u32;
        names_blob.extend_from_slice(&0u16.to_le_bytes()); // hint
        names_blob.extend_from_slice(name.as_bytes());
        names_blob.push(0);
        name_rvas.push(rva(image.rodata_vaddr) + rodata.len() as u32 + off);
    }

    // Original thunk array (8-byte pointers to IMAGE_IMPORT_BY_NAME), null terminated.
    let mut orig_thunk = Vec::new();
    for n in &name_rvas {
        orig_thunk.extend_from_slice(&(*n as u64).to_le_bytes());
    }
    orig_thunk.extend_from_slice(&0u64.to_le_bytes());

    // RVA layout inside the .rdata blob (mapped at `rva(image.rodata_vaddr)`):
    // names_blob -> orig_thunk (8-aligned) -> descriptor[0] -> descriptor[1] (null) -> dll_name.
    let rodata_base = rva(image.rodata_vaddr);
    let names_off = rodata.len() as u32;
    let thunk_off = align_up_u32(names_off + names_blob.len() as u32, 8);
    let desc_off = align_up_u32(thunk_off + orig_thunk.len() as u32, 8);
    let dll_name = b"kernel32.dll\0";
    const DESC_SIZE: u32 = 20;

    let orig_thunk_rva = rodata_base + thunk_off;
    let iat_rva: u32 = (image.iat[0] - IMAGE_BASE) as u32;

    // Import descriptor: OFT, TimeDateStamp, ForwarderChain, Name (patched after
    // the dll name offset is known from the real rdata length), FirstThunk.
    let mut descriptor = Vec::new();
    descriptor.extend_from_slice(&orig_thunk_rva.to_le_bytes());
    descriptor.extend_from_slice(&0u32.to_le_bytes());
    descriptor.extend_from_slice(&0u32.to_le_bytes());
    descriptor.extend_from_slice(&0u32.to_le_bytes()); // Name placeholder
    descriptor.extend_from_slice(&iat_rva.to_le_bytes());

    let import_dir_rva = rodata_base + desc_off;
    let import_dir_size = DESC_SIZE * 2; // descriptor[0] + null descriptor[1]

    // ---- Assemble rdata blob (existing rodata + imports) ----
    let mut rdata = Vec::new();
    rdata.extend_from_slice(rodata);
    rdata.extend_from_slice(&names_blob);
    while rdata.len() < thunk_off as usize {
        rdata.push(0);
    }
    rdata.extend_from_slice(&orig_thunk);
    while rdata.len() < desc_off as usize {
        rdata.push(0);
    }
    rdata.extend_from_slice(&descriptor);
    rdata.extend_from_slice(&vec![0u8; DESC_SIZE as usize]); // null terminator descriptor

    // Pin the dll-name RVA to its actual position (after descriptor + null slot),
    // then back-patch the descriptor Name field.
    let dll_off = rdata.len() as u32;
    let dll_name_rva = rodata_base + dll_off;
    rdata.extend_from_slice(dll_name);
    rdata[desc_off as usize + 12..desc_off as usize + 16]
        .copy_from_slice(&dll_name_rva.to_le_bytes());

    // 段不重叠检查：`.rdata` 的真实内容（含这里追加的导入结构）必须整体落在
    // `.data` 锚点之前。`build_image` 已按 `PE_IMPORT_RESERVE` 预留空间，这里
    // 只是兜底——超出就返回可读错误（rc=2），绝不写出段重叠的坏 exe。
    let rdata_end_rva = rodata_base + rdata.len() as u32;
    if rdata_end_rva > data_rva {
        return Err(NativeError::compile(format!(
            "程序过大，无法 AOT 编译（.rdata 结束于 {:#x}，越过 .data 起点 {:#x}），请拆分或改用 mynux run",
            rdata_end_rva, data_rva
        )));
    }

    let data_raw = align(rodata_raw + rdata.len() as u64, FILE_ALIGN);

    // Self-check: the Name RVA must point at the literal "kernel32.dll\0".
    let stored = &rdata[dll_off as usize..dll_off as usize + dll_name.len()];
    if stored != dll_name {
        return Err(NativeError::compile(format!(
            "AOT 内部错误：PE 导入 DLL 名 RVA {:#x} 未指向 kernel32.dll",
            dll_name_rva
        )));
    }

    // Mirror the OFT thunk array into the IAT slots on disk (the loader
    // overwrites each FirstThunk slot with the resolved function address at
    // bind time); an initially zero FT is what some loader builds treat as an
    // empty import table.
    let iat_off = (iat_rva - rodata_base) as usize;
    for (i, n) in name_rvas.iter().enumerate() {
        rdata[iat_off + i * 8..iat_off + i * 8 + 8].copy_from_slice(&(*n as u64).to_le_bytes());
    }

    // ---- Headers ----
    let mut out = Vec::new();
    // DOS header
    out.extend_from_slice(&[b'M', b'Z']);
    out.extend_from_slice(&vec![0u8; 0x3C - 2]);
    out.extend_from_slice(&0x80u32.to_le_bytes()); // e_lfanew
    out.resize(0x80, 0);

    // PE signature
    out.extend_from_slice(&[b'P', b'E', 0, 0]);

    // COFF header
    out.extend_from_slice(&0x8664u16.to_le_bytes()); // machine x64
    out.extend_from_slice(&3u16.to_le_bytes()); // NumberOfSections
    out.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
    out.extend_from_slice(&0u32.to_le_bytes()); // PointerToSymbolTable
    out.extend_from_slice(&0u32.to_le_bytes()); // NumberOfSymbols
    out.extend_from_slice(&240u16.to_le_bytes()); // SizeOfOptionalHeader
    out.extend_from_slice(&0x22u16.to_le_bytes()); // Characteristics: EXEC | LARGE_ADDR

    // Optional header (PE32+)
    let opt_off = out.len();
    out.extend_from_slice(&0x20Bu16.to_le_bytes()); // Magic PE32+
    out.push(6); // MajorLinkerVersion
    out.push(0); // MinorLinkerVersion
    out.extend_from_slice(&(text.len() as u32).to_le_bytes()); // SizeOfCode
    out.extend_from_slice(&(rodata.len() as u32).to_le_bytes()); // SizeOfInitializedData
    out.extend_from_slice(&0u32.to_le_bytes()); // SizeOfUninitializedData
    out.extend_from_slice(&rva(image.prelude_vaddr).to_le_bytes()); // AddressOfEntryPoint
    out.extend_from_slice(&rva(image.text_vaddr).to_le_bytes()); // BaseOfCode
                                                                 // PE32+ has no BaseOfData field after BaseOfCode.
    out.extend_from_slice(&IMAGE_BASE.to_le_bytes()); // ImageBase
    out.extend_from_slice(&(SECTION_ALIGN as u32).to_le_bytes()); // SectionAlignment
    out.extend_from_slice(&(FILE_ALIGN as u32).to_le_bytes()); // FileAlignment
    out.extend_from_slice(&6u16.to_le_bytes()); // MajorOSVersion
    out.extend_from_slice(&0u16.to_le_bytes()); // MinorOSVersion
    out.extend_from_slice(&0u16.to_le_bytes()); // MajorImageVersion
    out.extend_from_slice(&0u16.to_le_bytes()); // MinorImageVersion
    out.extend_from_slice(&6u16.to_le_bytes()); // MajorSubsystemVersion
    out.extend_from_slice(&0u16.to_le_bytes()); // MinorSubsystemVersion
    out.extend_from_slice(&0u32.to_le_bytes()); // Win32VersionValue
    let size_of_image = (data_rva as u64 + align(data.len() as u64, SECTION_ALIGN)) as u32;
    out.extend_from_slice(&size_of_image.to_le_bytes()); // SizeOfImage
    out.extend_from_slice(&(headers_size as u32).to_le_bytes()); // SizeOfHeaders
    out.extend_from_slice(&0u32.to_le_bytes()); // CheckSum
    out.extend_from_slice(&3u16.to_le_bytes()); // Subsystem: CONSOLE
    out.extend_from_slice(&0u16.to_le_bytes()); // DllCharacteristics
    out.extend_from_slice(&0x100000u64.to_le_bytes()); // SizeOfStackReserve
    out.extend_from_slice(&0x100000u64.to_le_bytes()); // SizeOfStackCommit
    out.extend_from_slice(&0x100000u64.to_le_bytes()); // SizeOfHeapReserve
    out.extend_from_slice(&0x100000u64.to_le_bytes()); // SizeOfHeapCommit
    out.extend_from_slice(&0u32.to_le_bytes()); // LoaderFlags
    out.extend_from_slice(&16u32.to_le_bytes()); // NumberOfDataDirectories

    // Data directories: 16 entries, import (index 1) and IAT (index 12) filled.
    let mut dirs = vec![(0u32, 0u32); 16];
    dirs[1] = (import_dir_rva, import_dir_size);
    dirs[12] = (iat_rva as u32, (import_names.len() * 8) as u32);
    for (addr, size) in dirs {
        out.extend_from_slice(&addr.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
    }
    let _ = opt_off;

    // Section table
    let sections: [(&str, u32, u32, u32, u32); 3] = [
        (
            ".text",
            text.len() as u32,
            text_rva as u32,
            text_raw as u32,
            0xE000_0020,
        ),
        (
            ".rdata",
            rdata.len() as u32,
            rodata_rva as u32,
            rodata_raw as u32,
            0xC000_0040,
        ),
        (
            ".data",
            data.len() as u32,
            data_rva as u32,
            data_raw as u32,
            0xC000_0040,
        ),
    ];
    for (name, vsize, vaddr, raw, chars) in sections {
        let name_bytes = name.as_bytes();
        let mut n = [0u8; 8];
        n[..name_bytes.len()].copy_from_slice(name_bytes);
        out.extend_from_slice(&n);
        out.extend_from_slice(&vsize.to_le_bytes()); // VirtualSize
        out.extend_from_slice(&vaddr.to_le_bytes()); // VirtualAddress
        out.extend_from_slice(&(align(vsize as u64, FILE_ALIGN) as u32).to_le_bytes()); // SizeOfRawData
        out.extend_from_slice(&raw.to_le_bytes()); // PointerToRawData
        out.extend_from_slice(&0u32.to_le_bytes()); // PointerToRelocations
        out.extend_from_slice(&0u32.to_le_bytes()); // PointerToLinenumbers
        out.extend_from_slice(&0u16.to_le_bytes()); // NumberOfRelocations
        out.extend_from_slice(&0u16.to_le_bytes()); // NumberOfLinenumbers
        out.extend_from_slice(&chars.to_le_bytes()); // Characteristics
    }

    // Section blobs. Each section is padded to its declared SizeOfRawData so
    // PointerToRawData + SizeOfRawData never reads past the EOF.
    let text_rawsize = align(text.len() as u64, FILE_ALIGN) as usize;
    let rdata_rawsize = align(rdata.len() as u64, FILE_ALIGN) as usize;
    let data_rawsize = align(data.len() as u64, FILE_ALIGN) as usize;
    out.resize(headers_size as usize, 0);
    out.extend_from_slice(text);
    out.resize(text_raw as usize + text_rawsize, 0);
    out.extend_from_slice(&rdata);
    out.resize(rodata_raw as usize + rdata_rawsize, 0);
    debug_assert_eq!(out.len(), data_raw as usize);
    out.extend_from_slice(data);
    out.resize(data_raw as usize + data_rawsize, 0);

    Ok(out)
}

fn align(v: u64, a: u64) -> u64 {
    (v + a - 1) & !(a - 1)
}

fn align_up_u32(v: u32, a: u32) -> u32 {
    (v + a - 1) & !(a - 1)
}
