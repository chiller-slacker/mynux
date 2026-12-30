//! Standalone in-memory image: chunk machine code, baked read-only tables,
//! writable counters, GOT/IAT slots and the relocation patch pass.

use std::collections::HashMap;

use crate::aot::{AotOptions, AotTarget};
use crate::compile::{AotReloc, AotRelocTarget, FuncEvidence};
use crate::error::NativeError;
/// One lowered chunk placed into the standalone image.
#[derive(Clone, Debug)]
pub struct ChunkImage {
    pub chunk_index: u32,
    pub bytes: Vec<u8>,
    pub relocs: Vec<AotReloc>,
    pub vaddr: u64,
}

/// The assembled standalone image, target-agnostic.
#[derive(Clone, Debug)]
pub struct Image {
    pub chunks: Vec<ChunkImage>,
    pub literals: Vec<String>,
    pub messages: Vec<String>,
    pub panic_messages: Vec<String>,
    pub cli_type_error: Option<String>,
    pub main_index: usize,
    pub max_steps: usize,

    pub prelude: Vec<u8>,
    pub stub_addr: [u64; 9],
    pub prelude_vaddr: u64,

    pub text: Vec<u8>,
    pub rodata: Vec<u8>,
    pub data: Vec<u8>,

    pub text_vaddr: u64,
    pub rodata_vaddr: u64,
    pub data_vaddr: u64,

    pub depth_counter_addr: u64,
    pub step_budget_addr: u64,
    pub line_flag_addr: u64,
    pub literal_table_addr: u64,
    pub message_table_addr: u64,
    pub panic_table_addr: u64,
    pub cli_msg_addr: Option<u64>,

    /// Windows IAT slots (GetStdHandle, WriteFile, ExitProcess); zero on Linux.
    pub iat: [u64; 3],

    /// GOT slots: absolute target vaddrs resolved at build time.
    pub got: Vec<u64>,
}

/// Stub ordinals (mirror `compile.rs::bridge_ordinal`).
pub const STUB_ECHO_LIT: u8 = 0;
pub const STUB_ECHO_INT: u8 = 1;
pub const STUB_ECHO_BOOL: u8 = 2;
pub const STUB_ECHO_LINE: u8 = 3;
pub const STUB_PANIC: u8 = 4;
pub const STUB_TYPE_ERROR: u8 = 5;
pub const STUB_DEPTH_ENTER: u8 = 6;
pub const STUB_DEPTH_EXIT: u8 = 7;
pub const STUB_STEP_TICK: u8 = 8;

const ALIGN: u64 = 16;

/// 段锚点对齐粒度：与 PE `SectionAlignment` / ELF `p_align` 一致（0x1000）。
/// `.text`/`.rodata`/`.data` 三个锚点都按它向上对齐，段之间不重叠。
const SECTION_STRIDE: u64 = 0x1000;

/// PE 写入器追加到 `.rdata` 尾部的导入结构（3 个导入名 + 原始 thunk 数组 +
/// 2 个导入描述符 + `kernel32.dll\0`，再加对齐余量）所需的固定空间。
///
/// 这些结构在 `pe.rs` 里拼装，`build_image` 看不到它们的具体长度；预留一块
/// 确定空间让 `.data` 锚点先把它们算进去，段区间才不会重叠。
const PE_IMPORT_RESERVE: u64 = 0x400;

fn align_up(v: u64, a: u64) -> u64 {
    (v + a - 1) & !(a - 1)
}

/// Environment baked into the stub runtime.
#[derive(Clone, Debug)]
pub struct StubEnv {
    pub depth_counter_addr: u64,
    pub step_budget_addr: u64,
    pub line_flag_addr: u64,
    pub literal_table_addr: u64,
    pub message_table_addr: u64,
    pub panic_table_addr: u64,
    pub cli_msg_addr: Option<u64>,
    pub written_count_addr: u64,
    pub true_addr: u64,
    pub false_addr: u64,
    pub iat: [u64; 3],
    pub max_steps: usize,
    /// True when the artifact targets Windows PE (kernel32 imports); false for
    /// a static Linux ELF (direct syscalls). Selected by `AotTarget`, not the
    /// compiling host, so cross-target serialization emits the right helper.
    pub is_windows: bool,
}

pub fn build_image(
    evidence: Vec<FuncEvidence>,
    literals: Vec<String>,
    messages: Vec<String>,
    main_index: usize,
    cli_type_error: Option<String>,
    opts: &AotOptions,
    target: AotTarget,
) -> Result<Image, NativeError> {
    // ---- Section vaddr anchors ----
    //
    // `.text` 从页对齐的 0x401000 起，大小由真实代码量决定；`.rodata`/`.data`
    // 紧随其后按同样的 section 粒度对齐。旧实现把它们钉死成 0x401000 /
    // 0x402000 / 0x403000，等于给 `.text` 一个固定 0x1000 窗口，超过就 assert
    // panic（rc=101）。现在改为先放代码、再据此推导后续段锚点。
    let text_vaddr: u64 = 0x401000;

    // ---- Panic message table (codes 1..4). ----
    let panic_messages = vec![
        "division by zero".to_owned(),
        "modulo by zero".to_owned(),
        "递归/调用深度超过 512".to_owned(),
        format!("执行步数超过上限 {}（可能存在死循环）", opts.max_steps),
    ];

    // ---- Read-only tables. ----
    let mut rodata: Vec<u8> = Vec::new();
    // `literal_table_addr` 等依赖 `rodata_vaddr`，后者在代码排布完成后才确定；
    // 先用占位 0 记录，最后统一回填（见本节末尾的 `let rodata_vaddr = ...`）。
    let literal_table_off = rodata.len();
    rodata.extend_from_slice(&build_offset_table(&literals));
    let message_table_off = rodata.len();
    rodata.extend_from_slice(&build_offset_table(&messages));
    let panic_table_off = rodata.len();
    rodata.extend_from_slice(&build_offset_table(&panic_messages));

    let cli_msg_off = cli_type_error.as_ref().map(|msg| {
        let off = rodata.len();
        rodata.extend_from_slice(msg.as_bytes());
        rodata.push(0);
        off
    });

    // Bool display constants: "true\0" "false\0" (echo_bool lookup).
    let true_off = rodata.len();
    rodata.extend_from_slice(b"true\0");
    let false_off = rodata.len();
    rodata.extend_from_slice(b"false\0");

    // ---- Chunk code placement. ----
    let prelude_vaddr = text_vaddr;
    let prelude_size = crate::aot::stubs::prelude_size();
    let helper_size = crate::aot::stubs::helper_size();
    let stub_layout = crate::aot::stubs::stub_layout();

    let mut chunk_vaddr: HashMap<u32, u64> = HashMap::new();
    let mut cursor = align_up(text_vaddr + prelude_size, ALIGN);
    let helper_addr = cursor;
    cursor = align_up(cursor + helper_size, ALIGN);
    let mut stub_addr = [0u64; 9];
    for (i, size) in stub_layout.iter().enumerate() {
        cursor = align_up(cursor, ALIGN);
        stub_addr[i] = cursor;
        cursor += *size;
    }
    for ev in &evidence {
        cursor = align_up(cursor, ALIGN);
        let vaddr = cursor;
        chunk_vaddr.insert(ev.chunk_index as u32, vaddr);
        cursor += ev.bytes.len() as u64;
    }

    // ---- 段布局：先放完 .text 与 .rodata 的真实内容，再逐段推导下一个段的 VA ----
    //
    // 顺序很重要。`.data` 的 VA 必须由 **.rodata 的最终长度** 推导（不是固定
    // 0x1000 步进），否则 .rdata 超过 4 KB 时 .data 会落进 .rdata 区间，PE
    // 加载器直接拒绝（WinError 193），而构建却报告成功——静默产出坏文件。
    //
    // 因此这里先做完所有会增长 .rodata 的追加（字面量表 / GOT / IAT / PE 导入
    // 保留区），再一次性求 .rodata 与 .data 的锚点。
    let text_end = cursor;
    let text_len = text_end - text_vaddr;

    // GOT 内容只依赖 text 布局（stub/chunk 地址），可在推导 .rodata VA 之前定稿。
    let mut got: Vec<(u64, u64)> = Vec::new(); // (slot offset in rodata, target vaddr)
    let mut got_map: HashMap<u64, usize> = HashMap::new();
    let resolve = |t: &AotRelocTarget| -> Result<u64, NativeError> {
        match t {
            AotRelocTarget::Bridge(ord) => Ok(stub_addr[*ord as usize]),
            AotRelocTarget::Chunk(idx) => chunk_vaddr
                .get(idx)
                .copied()
                .ok_or_else(|| NativeError::compile(format!("unknown chunk {idx} in reloc"))),
        }
    };

    // Align the GOT base to 8 bytes so every u64 slot is naturally aligned.
    while rodata.len() % 8 != 0 {
        rodata.push(0);
    }
    let got_start = rodata.len();
    for ev in &evidence {
        for r in &ev.relocs_full {
            if r.kind.as_str() != "X86GOTPCRel4" {
                continue;
            }
            let target = resolve(&r.target)?;
            if got_map.contains_key(&target) {
                continue;
            }
            let idx = got.len();
            got.push((got_start as u64 + idx as u64 * 8, target));
            got_map.insert(target, idx);
        }
    }
    for _ in &got {
        rodata.extend_from_slice(&0u64.to_le_bytes());
    }
    for (slot_off, entry) in &got {
        let off = *slot_off as usize;
        rodata[off..off + 8].copy_from_slice(&entry.to_le_bytes());
    }

    // Windows IAT slots (three u64 names/addresses resolved by the PE loader).
    while rodata.len() % 8 != 0 {
        rodata.push(0);
    }
    let iat_start = rodata.len();
    for _ in 0..3 {
        rodata.extend_from_slice(&0u64.to_le_bytes());
    }
    // PE 写入器会把 kernel32 的导入名/原始 thunk/描述符/描述符终止符/DLL 名
    // 追加到 .rdata 尾部。给它们留出确定的空间，使 .data 锚点已经覆盖这部分
    // 增长，而不是在 PE 写入阶段凭空越界。
    if matches!(target, AotTarget::WindowsPe) {
        rodata.resize(rodata.len() + PE_IMPORT_RESERVE as usize, 0);
    }

    // 现在 .rodata 的内容长度才最终确定。
    let rodata_vaddr = align_up(text_end, SECTION_STRIDE);
    let data_vaddr = align_up(rodata_vaddr + rodata.len() as u64, SECTION_STRIDE);

    // ---- Writable data: depth counter, step budget, line flag. ----
    let mut data: Vec<u8> = Vec::new();
    let depth_counter_addr = data_vaddr + data.len() as u64;
    data.extend_from_slice(&0u64.to_le_bytes());
    let step_budget_addr = data_vaddr + data.len() as u64;
    data.extend_from_slice(&(opts.max_steps as u64).to_le_bytes());
    let line_flag_addr = data_vaddr + data.len() as u64;
    data.extend_from_slice(&0u64.to_le_bytes());
    let written_count_addr = data_vaddr + data.len() as u64;
    data.extend_from_slice(&0u64.to_le_bytes());

    // 回填所有依赖 `rodata_vaddr` 的表/常量地址。
    let literal_table_addr = rodata_vaddr + literal_table_off as u64;
    let message_table_addr = rodata_vaddr + message_table_off as u64;
    let panic_table_addr = rodata_vaddr + panic_table_off as u64;
    let cli_msg_addr = cli_msg_off.map(|off| rodata_vaddr + off as u64);
    let true_addr = rodata_vaddr + true_off as u64;
    let false_addr = rodata_vaddr + false_off as u64;
    let iat = [
        rodata_vaddr + iat_start as u64,
        rodata_vaddr + iat_start as u64 + 8,
        rodata_vaddr + iat_start as u64 + 16,
    ];

    // ---- 用最终段地址解析 chunk 重定位 ----
    let mut chunks: Vec<ChunkImage> = Vec::with_capacity(evidence.len());
    for ev in &evidence {
        let vaddr = chunk_vaddr[&(ev.chunk_index as u32)];
        let mut bytes = ev.bytes.clone();
        for r in &ev.relocs_full {
            let target = resolve(&r.target)?;
            match r.kind.as_str() {
                "X86GOTPCRel4" => {
                    let idx = *got_map.get(&target).ok_or_else(|| {
                        NativeError::compile("AOT 内部错误：GOT 槽未在第一遍登记")
                    })?;
                    let slot_vaddr = rodata_vaddr + got[idx].0;
                    let field = vaddr + r.offset as u64;
                    let pcrel = (slot_vaddr as i64 - field as i64 + r.addend) as i32;
                    patch_i32(&mut bytes, r.offset, pcrel);
                }
                "X86CallPCRel4" | "X86CallPLTRel4" | "X86PCRel4" => {
                    let field = vaddr + r.offset as u64;
                    let pcrel = (target as i64 - field as i64 + r.addend) as i32;
                    patch_i32(&mut bytes, r.offset, pcrel);
                }
                "Abs4" => patch_u32(&mut bytes, r.offset, target as u32),
                "Abs8" => patch_u64(&mut bytes, r.offset, target),
                other => {
                    return Err(NativeError::compile_detailed(
                        "AOT 不支持的重定位类型",
                        format!("{other:?} target={:?}", r.target),
                    ));
                }
            }
        }
        chunks.push(ChunkImage {
            chunk_index: ev.chunk_index as u32,
            bytes,
            relocs: ev.relocs_full.clone(),
            vaddr,
        });
    }

    let env = StubEnv {
        depth_counter_addr,
        step_budget_addr,
        line_flag_addr,
        literal_table_addr,
        message_table_addr,
        panic_table_addr,
        cli_msg_addr,
        written_count_addr,
        true_addr,
        false_addr,
        iat,
        max_steps: opts.max_steps,
        is_windows: matches!(target, AotTarget::WindowsPe),
    };

    let prelude = crate::aot::stubs::build_prelude(
        prelude_vaddr,
        chunk_vaddr[&(main_index as u32)],
        cli_msg_addr,
        &env,
        helper_addr,
    );
    let helper_code = crate::aot::stubs::build_helpers(&env, helper_addr);
    let stub_code = crate::aot::stubs::build_stubs(&env, &stub_addr, helper_addr);

    // ---- Assemble text blob at fixed reserved slots. ----
    // Blob offsets must mirror the reserved vaddr slots (prelude_size /
    // helper_size / per-stub stride) so a stub code shorter than its slot is
    // zero-padded and the next stub/chunk lands at its reserved vaddr.
    let mut text: Vec<u8> = Vec::new();
    text.extend_from_slice(&prelude);
    text.resize(prelude_size as usize, 0);
    text.resize(align_up(text.len() as u64, ALIGN) as usize, 0);
    let helper_start = align_up(text.len() as u64, ALIGN);
    text.extend_from_slice(&helper_code);
    assert!(
        helper_code.len() as u64 <= helper_size,
        "helper code 0x{:x} exceeds reserved slot 0x{:x}; vaddr/blob would desync",
        helper_code.len(),
        helper_size
    );
    text.resize((helper_start + helper_size) as usize, 0);
    for (i, code) in stub_code.iter().enumerate() {
        text.resize(align_up(text.len() as u64, ALIGN) as usize, 0);
        text.extend_from_slice(code);
        let slot = stub_layout[i] as usize;
        assert!(
            code.len() <= slot,
            "stub {i} code 0x{:x} exceeds reserved slot 0x{:x}; vaddr/blob would desync",
            code.len(),
            slot
        );
        if code.len() < slot {
            text.resize(text.len() + slot - code.len(), 0);
        }
    }
    for c in &chunks {
        text.resize(align_up(text.len() as u64, ALIGN) as usize, 0);
        text.extend_from_slice(&c.bytes);
    }
    // ---- 段区间自检：任何两段重叠都是坏制品，宁可 rc=2 也不写出去 ----
    //
    // 这是对上面「逐段累加推导」的不变量兜底：如果以后有人改动某段的增长点
    // 却漏了重算下一个锚点，这里会立刻失败并报出精确区间，而不是像以前那样
    // 产出 WinError 193 的垃圾 exe 还打印 sha256。
    let text_end_actual = text_vaddr + text.len() as u64;
    let rodata_end = rodata_vaddr + rodata.len() as u64;
    let data_end = data_vaddr + data.len() as u64;
    let sections = [
        (".text", text_vaddr, text_end_actual),
        (".rdata", rodata_vaddr, rodata_end),
        (".data", data_vaddr, data_end),
    ];
    for (i, (name_a, start_a, end_a)) in sections.iter().enumerate() {
        for (name_b, start_b, end_b) in sections.iter().skip(i + 1) {
            if start_a < end_b && start_b < end_a {
                return Err(NativeError::compile(format!(
                    "程序过大，无法 AOT 编译（段重叠：{} [{:#x}, {:#x}) 与 {} [{:#x}, {:#x})），请拆分或改用 mynux run",
                    name_a, start_a, end_a, name_b, start_b, end_b
                )));
            }
        }
    }

    Ok(Image {
        chunks,
        literals,
        messages,
        panic_messages,
        cli_type_error,
        main_index,
        max_steps: opts.max_steps,
        prelude,
        stub_addr,
        prelude_vaddr,
        text,
        rodata,
        data,
        text_vaddr,
        rodata_vaddr,
        data_vaddr,
        depth_counter_addr,
        step_budget_addr,
        line_flag_addr,
        literal_table_addr,
        message_table_addr,
        panic_table_addr,
        cli_msg_addr,
        iat,
        got: got.iter().map(|(_, target)| *target).collect(),
    })
}

/// Serialize the image to the requested standalone format.
pub fn serialize(image: &Image, target: crate::aot::AotTarget) -> Result<Vec<u8>, NativeError> {
    match target {
        crate::aot::AotTarget::WindowsPe => crate::aot::pe::write_pe(image),
        crate::aot::AotTarget::LinuxElf => crate::aot::elf::write_elf(image),
    }
}

/// Table: u64 count, u64 offset array (relative to table start), NUL strings.
fn build_offset_table(items: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(items.len() as u64).to_le_bytes());
    let blob_off = 8 + items.len() * 8;
    let mut blobs: Vec<u8> = Vec::new();
    for s in items {
        let off = blob_off + blobs.len();
        out.extend_from_slice(&(off as u64).to_le_bytes());
        blobs.extend_from_slice(s.as_bytes());
        blobs.push(0);
    }
    out.extend_from_slice(&blobs);
    out
}

fn patch_i32(b: &mut [u8], off: u32, v: i32) {
    b[off as usize..off as usize + 4].copy_from_slice(&v.to_le_bytes());
}
fn patch_u32(b: &mut [u8], off: u32, v: u32) {
    b[off as usize..off as usize + 4].copy_from_slice(&v.to_le_bytes());
}
fn patch_u64(b: &mut [u8], off: u32, v: u64) {
    b[off as usize..off as usize + 8].copy_from_slice(&v.to_le_bytes());
}
