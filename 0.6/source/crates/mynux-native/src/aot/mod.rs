//! AOT standalone artifact builder (Wave-4 WP-AOT).
//!
//! Reuses the exact same lowering as the JIT backend (`compile_once`); this
//! module turns the already-compiled machine-code chunks and resolved
//! relocations into a self-contained PE32+ (Windows) or static ELF64
//! ET_EXEC (Linux) executable. There is no embedded interpreter and no
//! external `mynux`/`python`/`sh` invocation: every bridge the compiled
//! chunks call resolves to a stub baked into the artifact itself.

pub mod elf;
pub mod image;
pub mod pe;
pub mod stubs;

mod legacy;
pub use legacy::{aot_compile, AotChunkManifest, AotManifest};

use std::path::PathBuf;

use crate::error::NativeError;

/// Options for a standalone AOT build.
#[derive(Clone, Debug)]
pub struct AotOptions {
    /// Step budget baked into the artifact (mirrors the VM ceiling).
    pub max_steps: usize,
    /// Emit a textual lowering summary to stderr when building.
    pub explain: bool,
}

impl Default for AotOptions {
    fn default() -> Self {
        Self {
            max_steps: crate::bridge::MAX_NATIVE_STEPS,
            explain: false,
        }
    }
}

/// A produced standalone executable artifact.
#[derive(Clone, Debug)]
pub struct AotArtifact {
    /// Absolute path to the written executable.
    pub exe_path: PathBuf,
    /// Machine-code backend label.
    pub backend: String,
    /// Executable byte length.
    pub byte_len: u64,
    /// SHA-256 (hex) of the written bytes.
    pub sha256: String,
    /// Target kind produced.
    pub target: AotTarget,
}

/// Which executable format to emit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AotTarget {
    WindowsPe,
    LinuxElf,
}

impl AotTarget {
    /// Pick the native target for the current build host.
    pub fn host() -> Self {
        if cfg!(target_os = "windows") {
            AotTarget::WindowsPe
        } else {
            AotTarget::LinuxElf
        }
    }
}

/// Compile `source` into a standalone executable at `out_exe`.
///
/// Out-of-subset programs are rejected at build time with
/// [`NativeError::unsupported`]; no partial executable is left behind.
pub fn compile_aot_exe(
    source: &str,
    out_exe: &std::path::Path,
    opts: &AotOptions,
) -> Result<AotArtifact, NativeError> {
    // Reset of the append-only literal/message tables happens inside the
    // locked AOT compile entry (bridge.rs is owned by this card).
    let target = AotTarget::host();
    let program = crate::compile::compile_aot_program(source, target)?;

    let literals = program.literals().to_vec();
    let messages = program.messages().to_vec();
    let main_index = program.main_chunk_index();
    let cli_type_error = program.cli_type_error().map(|s| s.to_owned());

    let image = image::build_image(
        program.evidence().to_vec(),
        literals,
        messages,
        main_index,
        cli_type_error,
        opts,
        target,
    )?;

    let bytes = image::serialize(&image, target)?;

    if let Some(parent) = out_exe.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                NativeError::compile_detailed("AOT 输出目录创建失败", format!("{e}"))
            })?;
        }
    }

    // Write to a temporary sibling first, then move onto the final path so a
    // failure never leaves a corrupt executable at the requested location.
    let tmp = out_exe.with_extension("aot-partial");
    std::fs::write(&tmp, &bytes).map_err(|e| {
        NativeError::compile_detailed("AOT 产物写入失败", format!("write {tmp:?}: {e}"))
    })?;
    std::fs::rename(&tmp, out_exe).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        NativeError::compile_detailed("AOT 产物落盘失败", format!("rename: {e}"))
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(out_exe)
            .map_err(|e| NativeError::compile_detailed("AOT 产物权限读取失败", format!("{e}")))?
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(out_exe, permissions)
            .map_err(|e| NativeError::compile_detailed("AOT 产物权限设置失败", format!("{e}")))?;
    }

    let sha256 = {
        let mut hasher = sha256::Sha256::default();
        hasher.update(&bytes);
        hasher.finish_hex()
    };

    if opts.explain {
        eprintln!(
            "[aot] target={:?} chunks={} bytes={} literals={} messages={} main={}",
            target,
            image.chunks.len(),
            bytes.len(),
            image.literals.len(),
            image.messages.len(),
            main_index
        );
    }

    Ok(AotArtifact {
        exe_path: out_exe.to_path_buf(),
        backend: format!("cranelift-{}", crate::CRANELIFT_VERSION),
        byte_len: bytes.len() as u64,
        sha256,
        target,
    })
}

#[cfg(test)]
mod probe_tests {
    /// Emit the two reference ELF artifacts (hello stdout; runtime TypeError) to
    /// `.work/next-phase1/wave4-wpaot/elf-artifacts/` for the EO cloud-host
    /// run. Gated on `DUMP_ELF_ARTIFACTS=1` so the default test run is inert.
    /// Reference cases for the B-02 real-artifact review:
    /// `(name, source, expected_stdout, expected_exit_code, step_budget_override)`.
    /// The stdout/rc are checked on the clean Linux host; the ELF itself is
    /// emitted here. `step_budget_override` pins the baked step budget (only the
    /// dead-loop probe needs a small budget so it trips fast in review); `None`
    /// uses the native 10-million-step ceiling.
    #[allow(clippy::type_complexity)]
    const CASES: [(&str, &str, &str, i32, Option<usize>); 10] = [
        (
            "hello",
            r#"function main {
    let a 40
    let b 2
    echo "sum" $a + $b
    return 0
}"#,
            "sum 40 + 2",
            0,
            None,
        ),
        (
            "two_int",
            r#"function main {
    echo 40 2
    return 0
}"#,
            "40 2",
            0,
            None,
        ),
        (
            "lit_only",
            r#"function main {
    echo "sum"
    return 0
}"#,
            "sum",
            0,
            None,
        ),
        (
            "type_error",
            r#"function f n:Int returns:Int {
    return n
}
function main {
    let y (f "x")
    return 0
}"#,
            "",
            2,
            None,
        ),
        (
            "divzero",
            r#"function main {
    let a 10
    let b 0
    let r a / b
    echo $r
    return 0
}"#,
            "",
            1,
            None,
        ),
        (
            "min0",
            r#"function main {
    return 0
}"#,
            "",
            0,
            None,
        ),
        (
            // T3: an uncalled helper whose body mismatches its declared return type
            // must NOT trip the guard; main runs, rc 0, empty stdout (VM parity).
            "uncalled_mismatch",
            r#"function f returns:Int { return "x" }
function main { return 0 }"#,
            "",
            0,
            None,
        ),
        (
            // T4: bare-call infinite recursion hits the 512-depth guard, rc 1,
            // stderr carries the depth-limit message.
            "depth_guard",
            r#"function loop returns:Int {
    return (loop)
}
function main {
    loop
    return 0
}"#,
            "",
            1,
            None,
        ),
        (
            // T4: a `main` returning Bool is a baked CLI TypeError, rc 2, stderr
            // carries "main 必须返回 Int 或 Null，实际返回 Bool".
            "cli_bool",
            "function main returns:Bool {\n    return 3 < 4\n}",
            "",
            2,
            None,
        ),
        (
            // T4: an infinite `while` must be stopped by the baked step budget,
            // rc 1, stderr carries the step-ceiling message (not an eternal spin).
            // A small budget keeps the review artifact fast to trip.
            "infinite_loop",
            r#"function main {
    while true {
        let x 1
    }
    return 0
}"#,
            "",
            1,
            Some(500),
        ),
    ];

    #[test]
    fn dump_elf_artifacts() {
        if std::env::var("DUMP_ELF_ARTIFACTS").is_err() {
            return;
        }
        let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir");
        let out_dir = std::path::PathBuf::from(manifest)
            .join("../../.work/next-phase1/wave4-wpaot/elf-artifacts");
        std::fs::create_dir_all(&out_dir).expect("out dir");
        for (name, src, _expected, _rc, steps) in CASES {
            let p = crate::compile::compile_aot_program(src, crate::aot::AotTarget::LinuxElf)
                .expect("compile");
            let opts = crate::aot::AotOptions {
                max_steps: steps.unwrap_or(crate::bridge::MAX_NATIVE_STEPS),
                explain: false,
            };
            let img = crate::aot::image::build_image(
                p.evidence().to_vec(),
                p.literals().to_vec(),
                p.messages().to_vec(),
                p.main_chunk_index(),
                p.cli_type_error().map(|s| s.to_owned()),
                &opts,
                crate::aot::AotTarget::LinuxElf,
            )
            .expect("image");
            let elf =
                crate::aot::image::serialize(&img, crate::aot::AotTarget::LinuxElf).expect("elf");
            let path = out_dir.join(format!("{}.elf", name));
            std::fs::write(&path, &elf).expect("write elf");
            eprintln!("wrote {} ({} bytes)", path.display(), elf.len());
        }
    }

    /// Every reference case must compile through the AOT lowering for the Linux
    /// target (no `Unsupported` on a reachable construct), so the emitted ELF is
    /// a real codegen product rather than a dumped stub.
    #[test]
    fn reference_cases_compile_to_linux_aot() {
        for (_name, src, _expected, _rc, _steps) in CASES {
            let p = crate::compile::compile_aot_program(src, crate::aot::AotTarget::LinuxElf)
                .expect("reference case lowers to a Linux AOT program");
            for ev in p.evidence() {
                assert!(ev.code_bytes > 0, "chunk `{}` produced no code", ev.name);
            }
        }
    }

    /// Determinism / host-independence: for the same source pinned to an explicit
    /// `AotTarget::LinuxElf`, two independent compile→image→serialize passes must
    /// produce byte-identical artifacts. The ISA triple and calling convention are
    /// selected by the target (not the build host), so the emitted ELF bytes must
    /// not change across rebuilds or build hosts.
    #[test]
    fn linux_elf_emission_is_byte_reproducible() {
        for (name, src, _expected, _rc, steps) in CASES {
            let first = linux_elf_bytes(src, steps);
            let again = linux_elf_bytes(src, steps);
            if first != again {
                let diffs: Vec<(usize, u8, u8)> = first
                    .iter()
                    .zip(again.iter())
                    .enumerate()
                    .filter(|(_, (x, y))| x != y)
                    .map(|(i, (x, y))| (i, *x, *y))
                    .collect();
                eprintln!(
                    "DIFF case={name} len1={} len2={} ndiff={}",
                    first.len(),
                    again.len(),
                    diffs.len()
                );
                for (i, x, y) in diffs.iter().take(20) {
                    eprintln!("  off=0x{:04x} a={:02x} b={:02x}", i, x, y);
                }
                let m = std::env::var("CARGO_MANIFEST_DIR").expect("manifest");
                std::fs::create_dir_all(format!("{m}/.work/next-phase1/wave4-wpaot")).ok();
                std::fs::write(
                    format!("{m}/.work/next-phase1/wave4-wpaot/rep1-{name}.bin"),
                    &first,
                )
                .unwrap();
                std::fs::write(
                    format!("{m}/.work/next-phase1/wave4-wpaot/rep2-{name}.bin"),
                    &again,
                )
                .unwrap();
            }
            assert_eq!(
                first, again,
                "case `{name}` ELF differs between identical rebuilds"
            );
        }
    }

    /// Build the serialized ELF bytes for `src` under an explicit Linux target.
    fn linux_elf_bytes(src: &str, steps: Option<usize>) -> Vec<u8> {
        let p = crate::compile::compile_aot_program(src, crate::aot::AotTarget::LinuxElf)
            .expect("compile");
        let opts = crate::aot::AotOptions {
            max_steps: steps.unwrap_or(crate::bridge::MAX_NATIVE_STEPS),
            explain: false,
        };
        let img = crate::aot::image::build_image(
            p.evidence().to_vec(),
            p.literals().to_vec(),
            p.messages().to_vec(),
            p.main_chunk_index(),
            p.cli_type_error().map(|s| s.to_owned()),
            &opts,
            crate::aot::AotTarget::LinuxElf,
        )
        .expect("image");
        crate::aot::image::serialize(&img, crate::aot::AotTarget::LinuxElf).expect("elf")
    }

    #[test]
    fn dump_reloc_kinds() {
        let src = r#"
function fact n:Int returns:Int {
    if n <= 1 { return 1 }
    return n * (fact (n - 1))
}
function main {
    echo "fact:" (fact 6)
    return 0
}
"#;
        let p = crate::compile::compile_aot_program(src, crate::aot::AotTarget::LinuxElf)
            .expect("compile");
        // Exercise the ELF serializer on the same lowering to catch writer
        // panics even though the host produces PE images.
        let literals = p.literals().to_vec();
        let messages = p.messages().to_vec();
        let img = crate::aot::image::build_image(
            p.evidence().to_vec(),
            literals,
            messages,
            p.main_chunk_index(),
            p.cli_type_error().map(|s| s.to_owned()),
            &crate::aot::AotOptions::default(),
            crate::aot::AotTarget::LinuxElf,
        )
        .expect("image builds");
        let elf = crate::aot::image::serialize(&img, crate::aot::AotTarget::LinuxElf)
            .expect("ELF serializes");
        assert_eq!(&elf[0..4], &[0x7f, b'E', b'L', b'F']);
        // ELF header sanity: class 64, little-endian, EXEC, EM_X86_64(62), entry prelude.
        assert_eq!(elf[4], 2, "EI_CLASS=ELFCLASS64");
        assert_eq!(elf[5], 1, "EI_DATA=little-endian");
        let e_type = u16::from_le_bytes([elf[16], elf[17]]);
        let e_machine = u16::from_le_bytes([elf[18], elf[19]]);
        let e_entry = u64::from_le_bytes(elf[24..32].try_into().expect("entry"));
        assert_eq!(e_type, 2, "e_type=ET_EXEC");
        assert_eq!(e_machine, 62, "e_machine=EM_X86_64");
        assert_eq!(e_entry, img.prelude_vaddr, "entry points at prelude");
        // Linux path must reach the kernel through direct syscall thunks; it must
        // not carry the Windows IAT indirect call (ff 15), whose ELF slots are 0.
        let has_syscall = elf.windows(2).any(|w| w == [0x0f, 0x05]);
        let has_iat_call = elf.windows(2).any(|w| w == [0xff, 0x15]);
        assert!(
            has_syscall,
            "ELF text must contain a syscall instruction (0f 05)"
        );
        assert!(
            !has_iat_call,
            "ELF must not contain a Windows IAT indirect call (ff 15)"
        );
        eprintln!(
            "elf bytes={} magic ok machine={} entry={:#x} syscall={} iat_call={}",
            elf.len(),
            e_machine,
            e_entry,
            has_syscall,
            has_iat_call
        );
        for ev in p.evidence() {
            eprintln!(
                "chunk {} `{}` bytes={} relocs={}",
                ev.chunk_index,
                ev.name,
                ev.bytes.len(),
                ev.relocs_full.len()
            );
            for r in &ev.relocs_full {
                eprintln!(
                    "  off={} kind={} addend={} target={:?}",
                    r.offset, r.kind, r.addend, r.target
                );
            }
        }
    }
}

// Tiny local SHA-256 so the artifact summary has no extra dependency.
mod sha256 {
    #[derive(Default)]
    pub struct Sha256 {
        state: [u32; 8],
        len: u64,
        buf: Vec<u8>,
    }

    impl Sha256 {
        pub fn update(&mut self, data: &[u8]) {
            self.buf.extend_from_slice(data);
            self.len += data.len() as u64;
        }
        pub fn finish_hex(&mut self) -> String {
            // Standard block padding.
            let bitlen = self.len * 8;
            self.buf.push(0x80);
            while self.buf.len() % 64 != 56 {
                self.buf.push(0);
            }
            self.buf.extend_from_slice(&bitlen.to_be_bytes());

            let k: [u32; 64] = [
                0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
                0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
                0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
                0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
                0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
                0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
                0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
                0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
                0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
                0xc67178f2,
            ];
            self.state = [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ];

            for chunk in self.buf.chunks(64) {
                let mut w = [0u32; 64];
                for i in 0..16 {
                    w[i] = u32::from_be_bytes([
                        chunk[i * 4],
                        chunk[i * 4 + 1],
                        chunk[i * 4 + 2],
                        chunk[i * 4 + 3],
                    ]);
                }
                for i in 16..64 {
                    let s0 =
                        w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                    let s1 =
                        w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                    w[i] = w[i - 16]
                        .wrapping_add(s0)
                        .wrapping_add(w[i - 7])
                        .wrapping_add(s1);
                }
                let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h) = (
                    self.state[0],
                    self.state[1],
                    self.state[2],
                    self.state[3],
                    self.state[4],
                    self.state[5],
                    self.state[6],
                    self.state[7],
                );
                for i in 0..64 {
                    let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                    let ch = (e & f) ^ (!e & g);
                    let t1 = h
                        .wrapping_add(s1)
                        .wrapping_add(ch)
                        .wrapping_add(k[i])
                        .wrapping_add(w[i]);
                    let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                    let maj = (a & b) ^ (a & c) ^ (b & c);
                    let t2 = s0.wrapping_add(maj);
                    h = g;
                    g = f;
                    f = e;
                    e = d.wrapping_add(t1);
                    d = c;
                    c = b;
                    b = a;
                    a = t1.wrapping_add(t2);
                }
                self.state[0] = self.state[0].wrapping_add(a);
                self.state[1] = self.state[1].wrapping_add(b);
                self.state[2] = self.state[2].wrapping_add(c);
                self.state[3] = self.state[3].wrapping_add(d);
                self.state[4] = self.state[4].wrapping_add(e);
                self.state[5] = self.state[5].wrapping_add(f);
                self.state[6] = self.state[6].wrapping_add(g);
                self.state[7] = self.state[7].wrapping_add(h);
            }

            let mut out = String::with_capacity(64);
            for v in self.state {
                out.push_str(&format!("{v:08x}"));
            }
            out
        }
    }
}
