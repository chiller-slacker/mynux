//! Hand-written x86_64 bridge stub runtime baked into the standalone image.
//!
//! The nine stubs match the bridge ordinals in `compile.rs`. Each stub is a
//! small self-contained routine that talks to the OS directly (raw syscalls on
//! Linux; kernel32 imports on Windows). There is no Rust runtime, no heap
//! formatter, and no interpreter in this code.
//!
//! Calling convention follows the host target:
//! * Linux SysV: first integer argument in `rdi`, result in `rax`.
//! * Windows Win64: first integer argument in `rcx`, result in `rax`.

use super::image::StubEnv;

/// Number of stub slots in the GOT/ordinal table.
pub const STUB_COUNT: usize = 9;

/// Fixed size reserved for each stub before the real code is laid out.
/// The text section window is 0x1000 in both the ELF and PE writers, so every
/// stub plus the chunk code must stay inside it. `image.rs` asserts
/// code.len() <= slot; an oversized stub must be moved to the helper blob rather
/// than enlarged here (an oversized stub would desync the vaddr<->blob layout).
pub fn stub_layout() -> Vec<u64> {
    vec![0x100; STUB_COUNT]
}

/// Size reserved for the entry prelude.
pub fn prelude_size() -> u64 {
    0x180
}

/// Size reserved for the shared helper subroutines.
pub fn helper_size() -> u64 {
    0x200
}

// ---------------------------------------------------------------------------
// Register encodings
// ---------------------------------------------------------------------------

const RAX: u8 = 0;
const RCX: u8 = 1;
const RDX: u8 = 2;
const RBX: u8 = 3;
const RSP: u8 = 4;
const RBP: u8 = 5;
const RSI: u8 = 6;
const RDI: u8 = 7;
const R8: u8 = 8;
const R9: u8 = 9;
const R10: u8 = 10;
const R11: u8 = 11;
const R12: u8 = 12;
const R13: u8 = 13;
const R14: u8 = 14;
const R15: u8 = 15;

/// First-integer-argument register for the chunk -> bridge stub call. Matches
/// the artifact's target calling convention: Win64 passes it in `rcx`, SysV
/// in `rdi`. The chunk lowering is built with the same target CC, so this is
/// selected by the artifact `AotTarget`, not the compiling host.
fn arg(env: &StubEnv) -> u8 {
    if env.is_windows {
        RCX
    } else {
        RDI
    }
}

// ---------------------------------------------------------------------------
// Minimal x86_64 assembler builder with label + rel32 / IAT disp patching.
// ---------------------------------------------------------------------------

struct Asm {
    b: Vec<u8>,
    labels: Vec<(u32, usize)>,
    jumps: Vec<(usize, u32, u8)>,
    rel32: Vec<(usize, u64)>,
    iat: Vec<(usize, u64)>,
}

impl Asm {
    fn new() -> Self {
        Asm {
            b: Vec::new(),
            labels: Vec::new(),
            jumps: Vec::new(),
            rel32: Vec::new(),
            iat: Vec::new(),
        }
    }

    fn raw(&mut self, x: u8) {
        self.b.push(x);
    }
    /// REX.W=1 with R (reg) and B (rm) extension bits for registers R8–R11.
    fn rex(&mut self, reg: u8, rm: u8) {
        let r = (reg >> 3) & 1;
        let b = (rm >> 3) & 1;
        self.raw(0x48 | (r << 2) | b);
    }
    fn db(&mut self, d: &[u8]) {
        self.b.extend_from_slice(d);
    }
    fn u32(&mut self, v: u32) {
        self.b.extend_from_slice(&v.to_le_bytes());
    }
    fn imm64(&mut self, v: u64) {
        self.b.extend_from_slice(&v.to_le_bytes());
    }

    fn label(&mut self, id: u32) {
        self.labels.push((id, self.b.len()));
    }

    fn mov_abs(&mut self, reg: u8, v: u64) {
        self.rex(0, reg);
        self.raw(0xB8 + (reg & 7));
        self.imm64(v);
    }
    fn mov_rr(&mut self, dst: u8, src: u8) {
        // 0x89 /r: MOV r/m64(=dst), r64(=src).
        self.rex(src, dst);
        self.raw(0x89);
        self.modrm(3, src, dst);
    }
    fn load_rr(&mut self, dst: u8, src: u8) {
        // 0x8B /r: MOV r64(=dst), r/m64(=src); mod=00 dereferences [src].
        self.rex(dst, src);
        self.raw(0x8B);
        self.modrm(0, dst, src);
    }
    fn store_rr(&mut self, dst: u8, src: u8) {
        // 0x89 /r: MOV r/m64(=dst), r64(=src); mod=00 stores [dst]=src.
        self.rex(src, dst);
        self.raw(0x89);
        self.modrm(0, src, dst);
    }
    fn mov_rm_imm(&mut self, dst: u8, v: i64) {
        self.rex(0, dst);
        self.raw(0xC7);
        self.modrm(3, 0, dst);
        self.u32(v as u32);
    }
    fn add_imm(&mut self, reg: u8, v: i64) {
        self.rex(0, reg);
        self.raw(0x81);
        self.modrm(3, 0, reg);
        self.u32(v as u32);
    }
    fn sub_imm(&mut self, reg: u8, v: i64) {
        self.rex(0, reg);
        self.raw(0x81);
        self.modrm(3, 5, reg);
        self.u32(v as u32);
    }
    /// Store the low byte of `src` to `[dst]`.
    fn store_byte(&mut self, dst: u8, src: u8) {
        self.rex(src, dst);
        self.raw(0x88);
        self.modrm(0, src, dst);
    }
    /// Store qword `src` to `[dst + disp8]`.
    fn store_disp8(&mut self, dst: u8, src: u8, disp: i8) {
        self.rex(src, dst);
        self.raw(0x89);
        self.modrm(1, src, dst);
        self.raw(disp as u8);
    }
    /// Load a byte from `[src]` into `dst` (`movzx r64, byte ptr [src]`, zero-
    /// extending into all 64 bits so callers testing `dst` never see stale
    /// high bits from a prior pointer value).
    fn load_byte(&mut self, dst: u8, src: u8) {
        self.rex(dst, src);
        self.raw(0x0F);
        self.raw(0xB6);
        self.modrm(0, dst, src);
    }
    fn add_rr(&mut self, dst: u8, src: u8) {
        self.rex(src, dst);
        self.raw(0x01);
        self.modrm(3, src, dst);
    }
    fn inc(&mut self, reg: u8) {
        self.rex(0, reg);
        self.raw(0xFF);
        self.modrm(3, 0, reg);
    }
    fn dec(&mut self, reg: u8) {
        self.rex(0, reg);
        self.raw(0xFF);
        self.modrm(3, 1, reg);
    }
    fn cmp_imm32(&mut self, reg: u8, imm: i64) {
        self.rex(0, reg);
        self.raw(0x81);
        self.modrm(3, 7, reg);
        self.u32(imm as u32);
    }
    fn test_rr(&mut self, a: u8, b: u8) {
        self.rex(b, a);
        self.raw(0x85);
        self.modrm(3, b, a);
    }
    fn neg(&mut self, reg: u8) {
        self.rex(0, reg);
        self.raw(0xF7);
        self.modrm(3, 3, reg);
    }
    fn push(&mut self, reg: u8) {
        self.rex(0, reg);
        self.raw(0x50 + (reg & 7));
    }
    fn pop(&mut self, reg: u8) {
        self.rex(0, reg);
        self.raw(0x58 + (reg & 7));
    }
    fn ret(&mut self) {
        self.raw(0xC3);
    }
    fn syscall(&mut self) {
        self.db(&[0x0F, 0x05]);
    }

    fn jmp_label(&mut self, id: u32) {
        self.raw(0xE9);
        self.u32(0);
        self.jumps.push((self.b.len() - 4, id, 0));
    }
    fn je_label(&mut self, id: u32) {
        self.db(&[0x0F, 0x84]);
        self.u32(0);
        self.jumps.push((self.b.len() - 4, id, 1));
    }
    fn jne_label(&mut self, id: u32) {
        self.db(&[0x0F, 0x85]);
        self.u32(0);
        self.jumps.push((self.b.len() - 4, id, 1));
    }
    fn jg_label(&mut self, id: u32) {
        self.db(&[0x0F, 0x8F]);
        self.u32(0);
        self.jumps.push((self.b.len() - 4, id, 1));
    }
    fn jl_label(&mut self, id: u32) {
        self.db(&[0x0F, 0x8C]);
        self.u32(0);
        self.jumps.push((self.b.len() - 4, id, 1));
    }
    fn jge_label(&mut self, id: u32) {
        self.db(&[0x0F, 0x8D]);
        self.u32(0);
        self.jumps.push((self.b.len() - 4, id, 1));
    }
    fn div_reg(&mut self, reg: u8) {
        self.rex(0, reg);
        self.raw(0xF7);
        self.modrm(3, 6, reg);
    }

    /// Direct `call rel32` to an absolute vaddr; patched at finish.
    fn call_target(&mut self, target: u64) {
        self.raw(0xE8);
        self.u32(0);
        self.rel32.push((self.b.len() - 4, target));
    }
    /// `call [rip+disp32]` to an IAT slot; patched at finish.
    fn call_iat(&mut self, iat_slot: u64) {
        self.db(&[0xFF, 0x15]);
        self.u32(0);
        self.iat.push((self.b.len() - 4, iat_slot));
    }

    fn modrm(&mut self, mode: u8, reg: u8, rm: u8) {
        self.raw(((mode & 3) << 6) | ((reg & 7) << 3) | (rm & 7));
        // rm=4 (RSP) requires a SIB byte except in mod=3 (register direct).
        // SIB: scale=0, index=none(4), base=none(4) => 0x24.
        if rm == 4 && mode != 3 {
            self.raw(0x24);
        }
    }

    fn finish(mut self, base: u64) -> Vec<u8> {
        for (site, label, _) in &self.jumps {
            let target = self
                .labels
                .iter()
                .find(|(id, _)| *id == *label)
                .map(|(_, off)| *off)
                .expect("label");
            let rel = (target as i64 - (*site as i64 + 4)) as i32;
            self.b[*site..*site + 4].copy_from_slice(&rel.to_le_bytes());
        }
        for (site, target) in &self.rel32 {
            // site points at the disp32 field (1 byte after the opcode); the
            // instruction is 5 bytes, so next-RIP is base + site + 4.
            let rel = (*target as i64 - (base as i64 + *site as i64 + 4)) as i32;
            self.b[*site..*site + 4].copy_from_slice(&rel.to_le_bytes());
        }
        for (site, slot) in &self.iat {
            // site points at the disp32 field (2 bytes after the opcode); the
            // instruction is 6 bytes, so next-RIP is base + site + 4.
            let rel = (*slot as i64 - (base as i64 + *site as i64 + 4)) as i32;
            self.b[*site..*site + 4].copy_from_slice(&rel.to_le_bytes());
        }
        self.b
    }
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Helper entry offsets within the helper blob.
mod hoff {
    // Linux: write_fd 0x00 (13 bytes), exit_group 0x0d (13 bytes),
    // piece_begin right after at 0x1a.
    pub const WRITE: u64 = 0x00;
    pub const EXIT_LINUX: u64 = 0x0d;
    pub const PIECE_BEGIN: u64 = 0x1a;
    // Windows: write_stdout 0x00, write_stderr 0x4f, exit 0x9e,
    // piece_begin 0xb3. The latter is derived from the emitted helper lengths:
    // GetStdHandle/WriteFile stdout (0x4f), stderr (0x4f), ExitProcess (0x15).
    pub const WRITE_OUT: u64 = 0x00;
    pub const WRITE_ERR: u64 = 0x4f;
    pub const EXIT_WIN: u64 = 0x9e;
    pub const PIECE_BEGIN_WIN: u64 = 0xb3;
}

/// Build the shared helper subroutines at `helper_addr`. Target follows the
/// artifact's `AotTarget` (`env.is_windows`), not the compiling host.
pub fn build_helpers(env: &StubEnv, helper_addr: u64) -> Vec<u8> {
    let _ = helper_addr;
    let mut a = Asm::new();

    if !env.is_windows {
        // write_fd: rdi=fd, rsi=ptr, rdx=len; syscall 1 (write).
        a.mov_abs(RAX, 1);
        a.syscall();
        a.ret();

        // exit(rc): rdi=rc; syscall 231 (exit_group).
        a.mov_abs(RAX, 231);
        a.syscall();
        a.ret();

        // piece_begin: emit one leading space when the line already holds a piece.
        // Clobbers R9/R10/R11/RDI/RSI/RDX; preserves RBX/RBP/R12.
        a.mov_abs(R9, env.line_flag_addr);
        a.load_rr(R9, R9);
        a.cmp_imm32(R9, 0);
        a.je_label(10);
        a.sub_imm(RSP, 16);
        a.mov_rm_imm(R10, 0x20);
        a.store_byte(RSP, R10);
        a.mov_rr(R10, RSP);
        a.mov_rm_imm(R11, 1);
        a.mov_rm_imm(RDI, 1);
        a.mov_rr(RSI, R10);
        a.mov_rr(RDX, R11);
        a.call_target(helper_addr + hoff::WRITE);
        a.add_imm(RSP, 16);
        a.label(10);
        a.ret();
    } else {
        // write_stdout: RDX=buf, R8=len. Entry RSP%16==8; two pushes keep it 8,
        // so reserve 0x28 up front (0x20 shadow + 8 arg5) to reach RSP%16==0
        // before BOTH API calls. RBX/R12 preserve volatile RDX/R8; RBP untouched.
        a.push(RBX);
        a.push(R12);
        a.sub_imm(RSP, 0x28);
        a.mov_rr(RBX, RDX);
        a.mov_rr(R12, R8);
        a.mov_rm_imm(RCX, -11);
        a.call_iat(env.iat[0]);
        a.mov_rr(RCX, RAX);
        a.mov_rr(RDX, RBX);
        a.mov_rr(R8, R12);
        a.mov_abs(R9, env.written_count_addr);
        a.mov_rm_imm(R10, 0);
        a.store_disp8(RSP, R10, 0x20);
        a.call_iat(env.iat[1]);
        a.add_imm(RSP, 0x28);
        a.pop(R12);
        a.pop(RBX);
        a.ret();

        // write_stderr: RDX=buf, R8=len.
        a.push(RBX);
        a.push(R12);
        a.sub_imm(RSP, 0x28);
        a.mov_rr(RBX, RDX);
        a.mov_rr(R12, R8);
        a.mov_rm_imm(RCX, -12);
        a.call_iat(env.iat[0]);
        a.mov_rr(RCX, RAX);
        a.mov_rr(RDX, RBX);
        a.mov_rr(R8, R12);
        a.mov_abs(R9, env.written_count_addr);
        a.mov_rm_imm(R10, 0);
        a.store_disp8(RSP, R10, 0x20);
        a.call_iat(env.iat[1]);
        a.add_imm(RSP, 0x28);
        a.pop(R12);
        a.pop(RBX);
        a.ret();

        // exit(rc=rcx): ExitProcess. Entry RSP%16==8; reserve 0x28 to reach 0.
        a.sub_imm(RSP, 0x28);
        a.call_iat(env.iat[2]);
        a.add_imm(RSP, 0x28);
        a.ret();

        // piece_begin: only the explicit per-line sentinel `1` means a prior
        // piece exists. The entry initializes this state to -1.
        a.mov_abs(R9, env.line_flag_addr);
        a.load_rr(R9, R9);
        a.cmp_imm32(R9, 1);
        a.jne_label(10);
        a.sub_imm(RSP, 16);
        a.mov_rm_imm(R10, 0x20);
        a.store_byte(RSP, R10);
        a.mov_rr(R10, RSP);
        a.mov_rr(RDX, R10);
        a.mov_rm_imm(R8, 1);
        a.sub_imm(RSP, 8);
        a.call_target(helper_addr + hoff::WRITE_OUT);
        a.add_imm(RSP, 8);
        a.add_imm(RSP, 16);
        a.label(10);
        a.ret();
    }

    a.finish(helper_addr)
}

// ---------------------------------------------------------------------------
// Bridge stubs
// ---------------------------------------------------------------------------

pub fn build_stubs(env: &StubEnv, stub_addr: &[u64; 9], helper_addr: u64) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::with_capacity(STUB_COUNT);
    out.push(echo_lit(env, stub_addr[0], helper_addr));
    out.push(echo_int(env, stub_addr[1], helper_addr));
    out.push(echo_bool(env, stub_addr[2], helper_addr));
    out.push(echo_line(env, stub_addr[3], helper_addr));
    out.push(panic(env, stub_addr[4], helper_addr));
    out.push(type_error(env, stub_addr[5], helper_addr));
    out.push(depth_enter(env, stub_addr[6], helper_addr));
    out.push(depth_exit(env, stub_addr[7], helper_addr));
    out.push(step_tick(env, stub_addr[8], helper_addr));
    out
}

/// Load the 8-byte counter/value at absolute address `addr` into `dst`.
fn load_addr(a: &mut Asm, dst: u8, addr: u64) {
    a.mov_abs(dst, addr);
    a.load_rr(dst, dst);
}

/// Write a NUL-terminated string at `ptr` (len in `len`) to `fd` via helper.
fn call_write(a: &mut Asm, helper_addr: u64, is_windows: bool, fd: u64, ptr: u8, len: u8) {
    if is_windows {
        a.mov_rr(RDX, ptr);
        a.mov_rr(R8, len);
        a.sub_imm(RSP, 8); // align: call must leave RSP%16==0
        a.call_target(helper_addr + hoff::WRITE_OUT);
        a.add_imm(RSP, 8);
    } else {
        a.mov_rm_imm(RDI, fd as i64);
        a.mov_rr(RSI, ptr);
        a.mov_rr(RDX, len);
        a.call_target(helper_addr + hoff::WRITE);
    }
}
fn call_exit(a: &mut Asm, helper_addr: u64, is_windows: bool, rc: u8) {
    if is_windows {
        a.mov_rr(RCX, rc);
        a.sub_imm(RSP, 8);
        a.call_target(helper_addr + hoff::EXIT_WIN);
        a.add_imm(RSP, 8);
    } else {
        a.mov_rr(RDI, rc);
        a.call_target(helper_addr + hoff::EXIT_LINUX);
    }
}
fn call_write_err(a: &mut Asm, helper_addr: u64, is_windows: bool, ptr: u8, len: u8) {
    if is_windows {
        a.mov_rr(RDX, ptr);
        a.mov_rr(R8, len);
        a.sub_imm(RSP, 8);
        a.call_target(helper_addr + hoff::WRITE_ERR);
        a.add_imm(RSP, 8);
    } else {
        a.mov_rm_imm(RDI, 2);
        a.mov_rr(RSI, ptr);
        a.mov_rr(RDX, len);
        a.call_target(helper_addr + hoff::WRITE);
    }
}

/// Call the shared `piece_begin` helper: emit one leading space when the echo
/// line already holds a piece. The helper preserves RBX/RBP/R12; the stub's own
/// non-volatile value lives across this call.
fn call_piece_begin(a: &mut Asm, env: &StubEnv, helper_addr: u64) {
    let off = if env.is_windows {
        hoff::PIECE_BEGIN_WIN
    } else {
        hoff::PIECE_BEGIN
    };
    a.call_target(helper_addr + off);
}

/// Record that the echo line now holds at least one piece (after emitting it).
fn mark_piece(a: &mut Asm, env: &StubEnv) {
    a.mov_abs(R9, env.line_flag_addr);
    a.mov_rm_imm(R10, 1);
    a.store_rr(R9, R10);
}

fn echo_lit(env: &StubEnv, base: u64, helper_addr: u64) -> Vec<u8> {
    let mut a = Asm::new();
    // `piece_begin` may call Win32 APIs, which overwrite RCX. Preserve the
    // incoming literal-table index in a nonvolatile register across that call.
    a.push(RBP);
    a.push(RBX);
    a.sub_imm(RSP, 8);
    a.mov_rr(RBX, arg(env));
    call_piece_begin(&mut a, env, helper_addr);
    lookup_table(&mut a, env.literal_table_addr, RBX, false);
    // RBP holds the resolved string start, R9 its length; R10 was consumed by
    // strlen and must not be reloaded as the write pointer.
    call_write(&mut a, helper_addr, env.is_windows, 1, RBP, R9);
    mark_piece(&mut a, env);
    a.add_imm(RSP, 8);
    a.pop(RBX);
    a.pop(RBP);
    a.mov_rm_imm(RAX, 0);
    a.ret();
    a.finish(base)
}

fn echo_int(env: &StubEnv, base: u64, helper_addr: u64) -> Vec<u8> {
    let mut a = Asm::new();
    // RBX = signed value (non-volatile across the helper call).
    a.push(RBX);
    a.mov_rr(RBX, arg(env));
    call_piece_begin(&mut a, env, helper_addr);
    a.sub_imm(RSP, 0x28);
    a.mov_rr(R10, RSP);
    a.add_imm(R10, 31);
    a.mov_rm_imm(R9, 0); // digit count

    // Sign: R8 = negative flag.
    a.test_rr(RBX, RBX);
    a.jge_label(1);
    a.neg(RBX);
    a.mov_rm_imm(R8, 1);
    a.jmp_label(2);
    a.label(1);
    a.mov_rm_imm(R8, 0);
    a.label(2);

    // Zero: emit a single `0`.
    a.test_rr(RBX, RBX);
    a.jne_label(3);
    a.mov_rm_imm(R11, 0x30);
    a.store_byte(R10, R11);
    a.dec(R10);
    a.inc(R9);
    a.jmp_label(4);

    // Digit loop: remainder = RDX, quotient = RBX.
    a.label(3);
    a.mov_rr(RAX, RBX);
    a.mov_rm_imm(RDX, 0);
    a.mov_rm_imm(RCX, 10);
    a.div_reg(RCX);
    a.mov_rr(RBX, RAX);
    a.add_imm(RDX, 0x30);
    a.store_byte(R10, RDX);
    a.dec(R10);
    a.inc(R9);
    a.test_rr(RBX, RBX);
    a.jne_label(3);
    a.label(4);

    // Prepend the minus sign when negative.
    a.test_rr(R8, R8);
    a.je_label(6);
    a.mov_rm_imm(R11, 0x2D);
    a.store_byte(R10, R11);
    a.dec(R10);
    a.inc(R9);
    a.label(6);

    a.inc(R10);
    call_write(&mut a, helper_addr, env.is_windows, 1, R10, R9);
    mark_piece(&mut a, env);
    a.add_imm(RSP, 0x28);
    a.pop(RBX);
    a.mov_rm_imm(RAX, 0);
    a.ret();
    a.finish(base)
}

fn echo_bool(env: &StubEnv, base: u64, helper_addr: u64) -> Vec<u8> {
    let mut a = Asm::new();
    // Preserve bool value in nonvolatile RBX across piece_begin (which may call
    // Win32 WriteFile and clobber volatile registers such as R8/RCX).
    a.push(RBX);
    a.sub_imm(RSP, 8);
    a.mov_rr(RBX, arg(env));
    call_piece_begin(&mut a, env, helper_addr);
    // Nonzero RBX means true; zero means false.
    a.mov_abs(R10, env.false_addr);
    a.test_rr(RBX, RBX);
    a.je_label(1);
    a.mov_abs(R10, env.true_addr);
    a.label(1);

    // strlen into R9.
    a.mov_rm_imm(R9, 0);
    a.label(2);
    a.load_byte(R11, R10);
    a.test_rr(R11, R11);
    a.je_label(3);
    a.inc(R9);
    a.inc(R10);
    a.jmp_label(2);
    a.label(3);

    // Reload the start pointer with the SAME selection rule (R10 advanced above).
    a.mov_abs(R10, env.false_addr);
    a.test_rr(RBX, RBX);
    a.je_label(4);
    a.mov_abs(R10, env.true_addr);
    a.label(4);
    call_write(&mut a, helper_addr, env.is_windows, 1, R10, R9);
    mark_piece(&mut a, env);
    a.add_imm(RSP, 8);
    a.pop(RBX);
    a.mov_rm_imm(RAX, 0);
    a.ret();
    a.finish(base)
}

fn echo_line(env: &StubEnv, base: u64, helper_addr: u64) -> Vec<u8> {
    let mut a = Asm::new();
    a.sub_imm(RSP, 16);
    a.mov_rm_imm(R10, 0x0A);
    a.store_byte(RSP, R10);
    a.mov_rr(R10, RSP);
    a.mov_rm_imm(R11, 1);
    call_write(&mut a, helper_addr, env.is_windows, 1, R10, R11);
    a.add_imm(RSP, 16);
    // Clear the per-line separator state after the newline.
    a.mov_abs(R9, env.line_flag_addr);
    a.mov_rm_imm(R10, 0);
    a.store_rr(R9, R10);
    a.mov_rm_imm(RAX, 0);
    a.ret();
    a.finish(base)
}

/// Look up `table_addr[idx]` (offset table) and return the NUL string start in
/// `RBP` and length in `R9`; `R8` holds the table base, `R11` the index.
fn lookup_table(a: &mut Asm, table_addr: u64, idx: u8, one_based: bool) {
    a.mov_abs(R8, table_addr);
    a.mov_rr(R11, idx);
    if one_based {
        a.dec(R11);
    }
    a.mov_rr(R10, R11);
    a.add_rr(R10, R10);
    a.add_rr(R10, R10);
    a.add_rr(R10, R10);
    a.add_rr(R10, R8);
    a.add_imm(R10, 8);
    a.load_rr(R10, R10);
    a.add_rr(R10, R8);
    a.mov_rr(RBP, R10);
    // strlen into R9, advancing R10.
    a.mov_rm_imm(R9, 0);
    a.label(1);
    a.load_byte(R11, R10);
    a.test_rr(R11, R11);
    a.je_label(2);
    a.inc(R9);
    a.inc(R10);
    a.jmp_label(1);
    a.label(2);
}

fn panic(env: &StubEnv, base: u64, helper_addr: u64) -> Vec<u8> {
    let mut a = Asm::new();
    a.push(RBP);
    a.sub_imm(RSP, 8);
    lookup_table(&mut a, env.panic_table_addr, arg(env), true);
    call_write_err(&mut a, helper_addr, env.is_windows, RBP, R9);
    a.mov_rm_imm(RCX, 1);
    call_exit(&mut a, helper_addr, env.is_windows, RCX);
    a.add_imm(RSP, 8);
    a.pop(RBP);
    a.mov_rm_imm(RAX, 0);
    a.ret();
    a.finish(base)
}

fn type_error(env: &StubEnv, base: u64, helper_addr: u64) -> Vec<u8> {
    let mut a = Asm::new();
    a.push(RBP);
    a.sub_imm(RSP, 8);
    lookup_table(&mut a, env.message_table_addr, arg(env), false);
    call_write_err(&mut a, helper_addr, env.is_windows, RBP, R9);
    a.mov_rm_imm(RCX, 2);
    call_exit(&mut a, helper_addr, env.is_windows, RCX);
    a.add_imm(RSP, 8);
    a.pop(RBP);
    a.mov_rm_imm(RAX, 0);
    a.ret();
    a.finish(base)
}

fn depth_enter(env: &StubEnv, base: u64, _helper_addr: u64) -> Vec<u8> {
    let mut a = Asm::new();
    a.mov_abs(R8, env.depth_counter_addr);
    a.load_rr(R9, R8);
    a.inc(R9);
    a.store_rr(R8, R9);
    // VM parity: call_depth <= 512 is allowed; only call_depth > 512 overflows.
    a.cmp_imm32(R9, 513);
    a.jl_label(1);
    // Overflow: roll back, return -1.
    a.dec(R9);
    a.store_rr(R8, R9);
    a.mov_rm_imm(RAX, -1);
    a.ret();
    a.label(1);
    a.mov_rm_imm(RAX, 0);
    a.ret();
    a.finish(base)
}

fn depth_exit(env: &StubEnv, base: u64, _helper_addr: u64) -> Vec<u8> {
    let mut a = Asm::new();
    a.mov_abs(R8, env.depth_counter_addr);
    a.load_rr(R9, R8);
    a.dec(R9);
    a.store_rr(R8, R9);
    a.mov_rm_imm(RAX, 0);
    a.ret();
    a.finish(base)
}

fn step_tick(env: &StubEnv, base: u64, _helper_addr: u64) -> Vec<u8> {
    let mut a = Asm::new();
    a.mov_abs(R8, env.step_budget_addr);
    a.load_rr(R9, R8);
    a.test_rr(R9, R9);
    a.jne_label(1);
    a.mov_rm_imm(RAX, -1); // exhausted, leave zero
    a.ret();
    a.label(1);
    a.dec(R9);
    a.store_rr(R8, R9);
    a.test_rr(R9, R9);
    a.jne_label(2);
    a.mov_rm_imm(RAX, -1);
    a.ret();
    a.label(2);
    a.mov_rm_imm(RAX, 0);
    a.ret();
    a.finish(base)
}

/// Entry prelude: call `main`, then exit with the main return code.
/// If a baked-in CLI TypeError message is present, report it to stderr and exit 2.
pub fn build_prelude(
    prelude_vaddr: u64,
    main_chunk_vaddr: u64,
    cli_msg_addr: Option<u64>,
    env: &StubEnv,
    helper_addr: u64,
) -> Vec<u8> {
    let mut a = Asm::new();

    if let Some(msg) = cli_msg_addr {
        // Normalize entry RSP to the Win64/SysV caller convention (RSP%16==8 at
        // stub entry before its `sub rsp,8` aligns the nested call to 16). The
        // PE loader entry stack alignment is not guaranteed to be 8 on all
        // Windows builds, so align explicitly with `and rsp, -16`.
        if env.is_windows {
            a.db(&[0x48, 0x83, 0xE4, 0xF0]); // and rsp, -16
            a.sub_imm(RSP, 8); // RSP%16==8, matching the stub caller contract
        }
        a.mov_abs(R10, msg);
        a.mov_rm_imm(R11, 0);
        // strlen (byte-wise: a qword load would see a NUL byte but a nonzero
        // sibling byte and overrun past the message into the following rodata).
        a.label(1);
        a.load_byte(R9, R10);
        a.test_rr(R9, R9);
        a.je_label(2);
        a.inc(R11);
        a.inc(R10);
        a.jmp_label(1);
        a.label(2);
        a.mov_abs(R10, msg);
        call_write_err(&mut a, helper_addr, env.is_windows, R10, R11);
        a.mov_rm_imm(RCX, 2);
        call_exit(&mut a, helper_addr, env.is_windows, RCX);
    } else {
        // Normalize RSP to 16-byte alignment before calling `main`: `and rsp,-16`
        // then reserve 0x20 shadow space leaves RSP%16==0 at the call site, so
        // `main` enters with RSP%16==8 per Win64 regardless of loader alignment.
        if env.is_windows {
            a.db(&[0x48, 0x83, 0xE4, 0xF0]); // and rsp, -16
            a.sub_imm(RSP, 0x20);
        } else {
            a.db(&[0x48, 0x83, 0xE4, 0xF0]); // and rsp, -16 (SysV caller alignment)
        }
        // Initialize per-process output state explicitly before entering main.
        a.mov_abs(R10, env.line_flag_addr);
        // Windows uses -1 as its empty-line sentinel (only exact 1 inserts a
        // separator); Linux uses 0 (any nonzero value inserts a separator).
        a.mov_rm_imm(R11, if env.is_windows { -1 } else { 0 });
        a.store_rr(R10, R11);
        // Call main; main return in RAX.
        a.call_target(main_chunk_vaddr);
        // Exit with RAX.
        if env.is_windows {
            a.mov_rr(RCX, RAX);
            a.call_iat(env.iat[2]);
        } else {
            a.mov_rr(RDI, RAX);
            a.call_target(helper_addr + hoff::EXIT_LINUX);
        }
    }

    a.finish(prelude_vaddr)
}
