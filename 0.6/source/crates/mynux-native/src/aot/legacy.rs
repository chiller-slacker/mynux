//! Legacy v0.1 AOT pre-link manifest types and `aot_compile` entry, kept for
//! public API compatibility. The real standalone artifact builder lives in
//! [`super::compile_aot_exe`].
//!
//! The v0.1 entry runs the same subset validation + machine-code lowering as
//! the JIT path, writes the sidecar manifest, then rejects the build with an
//! [`NativeError::unsupported`] (build-time rejection, no interpreter fallback)
//! until the standalone link stage is consumed by the real builder.

use std::path::Path;

use crate::compile::compile_once;
use crate::error::NativeError;

/// Human-readable AOT manifest for one lowered chunk.
#[derive(Clone, Debug)]
pub struct AotChunkManifest {
    pub name: String,
    pub chunk_index: usize,
    pub code_bytes: usize,
    pub relocs: Vec<(u32, String, String)>,
}

/// Result of a v0.1 AOT pre-link pass.
#[derive(Clone, Debug)]
pub struct AotManifest {
    pub chunks: Vec<AotChunkManifest>,
    pub main_chunk: usize,
}

impl AotManifest {
    /// Render the manifest as plain text (no serialization dependency).
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "Mynux AOT manifest (v0.1)\nmain chunk: {}\n",
            self.main_chunk
        ));
        for c in &self.chunks {
            out.push_str(&format!(
                "chunk {} `{}`: {} bytes, {} relocs\n",
                c.chunk_index,
                c.name,
                c.code_bytes,
                c.relocs.len()
            ));
            for (off, kind, target) in &c.relocs {
                out.push_str(&format!("  reloc off={off} kind={kind} target={target}\n"));
            }
        }
        out
    }
}

/// Run the AOT pre-link pass for `src`, writing a sidecar manifest next to
/// `out_exe`. The standalone link stage is now produced by
/// [`super::compile_aot_exe`]; this legacy entry preserves the v0.1 public
/// signature and returns an [`NativeError::unsupported`] build-time rejection.
pub fn aot_compile(src: &str, out_exe: &str) -> Result<AotManifest, NativeError> {
    // Same subset validation + machine-code lowering as the JIT path; an
    // out-of-subset program fails here before any artifact is written.
    let program = compile_once(src)?;

    let chunks: Vec<AotChunkManifest> = program
        .evidence()
        .iter()
        .map(|ev| AotChunkManifest {
            name: ev.name.clone(),
            chunk_index: ev.chunk_index,
            code_bytes: ev.code_bytes,
            relocs: ev.reloc_records.clone(),
        })
        .collect();

    let manifest = AotManifest {
        main_chunk: chunks.first().map(|c| c.chunk_index).unwrap_or(0),
        chunks,
    };

    let sidecar = format!("{}.manifest.txt", out_exe);
    if let Some(parent) = Path::new(out_exe).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    std::fs::write(&sidecar, manifest.render()).map_err(|e| {
        NativeError::compile_detailed("AOT 清单写入失败", format!("write {sidecar}: {e}"))
    })?;

    Err(NativeError::unsupported(format!(
        "AOT v0.1 独立可执行链接尚未就绪：已通过 native 子集校验并写出机器码/重定位清单（{sidecar}）；独立 PE/ELF 制品请走 compile_aot_exe。详见 docs/next/AOT-v0.1-契约与限制.md"
    )))
}
