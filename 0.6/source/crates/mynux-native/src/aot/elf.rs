//! ELF64 ET_EXEC standalone executable writer (Linux, static, no libc).

use super::image::Image;
use crate::error::NativeError;

const PT_LOAD: u32 = 1;
const PF_R: u32 = 4;
const PF_W: u32 = 2;
const PF_X: u32 = 1;

const PAGE: u64 = 0x1000;

fn align_up(value: u64, alignment: u64) -> u64 {
    (value + alignment - 1) & !(alignment - 1)
}

/// Build a static ELF64 executable. Segments: text (R-X), rodata (R), data (RW).
pub fn write_elf(image: &Image) -> Result<Vec<u8>, NativeError> {
    // ---- ELF header ----
    let mut ehdr = Vec::new();
    ehdr.extend_from_slice(&[0x7f, b'E', b'L', b'F']); // e_ident[0..4]
    ehdr.push(2); // class: ELFCLASS64
    ehdr.push(1); // data: little-endian
    ehdr.push(1); // version
    ehdr.push(0); // osabi
    ehdr.push(0); // abi version
    ehdr.extend_from_slice(&[0u8; 7]); // ident pad
    ehdr.extend_from_slice(&2u16.to_le_bytes()); // e_type: ET_EXEC
    ehdr.extend_from_slice(&62u16.to_le_bytes()); // e_machine: EM_X86_64 (62)
    ehdr.extend_from_slice(&1u32.to_le_bytes()); // e_version
    ehdr.extend_from_slice(&image.prelude_vaddr.to_le_bytes()); // e_entry
    let phoff = 64u64;
    ehdr.extend_from_slice(&phoff.to_le_bytes()); // e_phoff
    ehdr.extend_from_slice(&0u64.to_le_bytes()); // e_shoff
    ehdr.extend_from_slice(&0u32.to_le_bytes()); // e_flags
    ehdr.extend_from_slice(&64u16.to_le_bytes()); // e_ehsize
    ehdr.extend_from_slice(&56u16.to_le_bytes()); // e_phentsize
    ehdr.extend_from_slice(&3u16.to_le_bytes()); // e_phnum
    ehdr.extend_from_slice(&0u16.to_le_bytes()); // e_shentsize
    ehdr.extend_from_slice(&0u16.to_le_bytes()); // e_shnum
    ehdr.extend_from_slice(&0u16.to_le_bytes()); // e_shstrndx
    assert_eq!(ehdr.len(), 64);

    // ---- Program headers (3 PT_LOAD) ----
    let segments = [
        (image.text_vaddr, image.text.as_slice(), PF_R | PF_X),
        (image.rodata_vaddr, image.rodata.as_slice(), PF_R),
        (image.data_vaddr, image.data.as_slice(), PF_R | PF_W),
    ];

    let mut phdrs = Vec::new();
    let mut file_cursor: u64 = PAGE;
    let mut segs: Vec<(u64, &[u8])> = Vec::new();
    for (vaddr, blob, flags) in segments {
        let offset = file_cursor;
        let filesz = blob.len() as u64;
        phdrs.extend_from_slice(&PT_LOAD.to_le_bytes()); // p_type
        phdrs.extend_from_slice(&flags.to_le_bytes()); // p_flags
        phdrs.extend_from_slice(&offset.to_le_bytes()); // p_offset
        phdrs.extend_from_slice(&vaddr.to_le_bytes()); // p_vaddr
        phdrs.extend_from_slice(&vaddr.to_le_bytes()); // p_paddr
        phdrs.extend_from_slice(&filesz.to_le_bytes()); // p_filesz
        phdrs.extend_from_slice(&filesz.to_le_bytes()); // p_memsz
        phdrs.extend_from_slice(&PAGE.to_le_bytes()); // p_align
        segs.push((offset, blob));
        // Each PT_LOAD occupies its actual file payload, not a single page.
        // Advancing by PAGE here let a large .text overwrite the following
        // .rodata bytes in the file while virtual addresses remained disjoint.
        file_cursor = align_up(offset + filesz, PAGE);
    }

    let mut out = Vec::new();
    out.extend_from_slice(&ehdr);
    out.extend_from_slice(&phdrs);
    out.resize(PAGE as usize, 0);
    for (offset, blob) in segs {
        out.resize(offset as usize, 0);
        out.extend_from_slice(blob);
    }

    Ok(out)
}
