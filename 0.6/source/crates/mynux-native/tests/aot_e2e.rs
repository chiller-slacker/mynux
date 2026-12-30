//! AOT standalone artifact integration tests (Wave-4 WP-AOT).
//!
//! These lock the build pipeline: a subset-valid program must serialize into a
//! real standalone image (PE32+ on Windows, ELF64 on Linux), and an
//! out-of-subset program must be rejected at build time without leaving a
//! corrupt executable behind.
//!
//! The process-level execution test below checks the current host artifact's
//! stdout, stderr, and exit code. Cross-platform guard behavior and the full AOT
//! reference matrix still require separate validation.

use mynux_native::{compile_aot_exe, AotOptions, ErrorKind};

fn scratch(name: &str) -> std::path::PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("mynux_wpaot_{name}_{}", std::process::id()));
    p
}

#[test]
fn produces_valid_standalone_image() {
    let src = r#"function main {
    let a 40
    let b 2
    echo "sum" $a + $b
    return 0
}
"#;
    let out = scratch("image").with_extension(if cfg!(target_os = "windows") {
        "exe"
    } else {
        "elf"
    });
    let opts = AotOptions::default();
    let artifact = compile_aot_exe(src, &out, &opts).expect("subset-valid program builds");
    assert!(out.exists(), "artifact must be written");
    assert!(artifact.byte_len > 0x200, "artifact has headers + sections");

    let bytes = std::fs::read(&out).expect("artifact readable");
    if cfg!(target_os = "windows") {
        assert_eq!(&bytes[0..2], b"MZ", "PE image magic");
        let pe_off =
            u32::from_le_bytes([bytes[0x3C], bytes[0x3D], bytes[0x3E], bytes[0x3F]]) as usize;
        assert_eq!(&bytes[pe_off..pe_off + 4], b"PE\0\0", "PE signature");
        let machine = u16::from_le_bytes([bytes[pe_off + 4], bytes[pe_off + 5]]);
        assert_eq!(machine, 0x8664, "x86_64");
        let magic = u16::from_le_bytes([bytes[pe_off + 24], bytes[pe_off + 25]]);
        assert_eq!(magic, 0x20B, "PE32+");
    } else {
        assert_eq!(&bytes[0..4], &[0x7f, b'E', b'L', b'F'], "ELF magic");
        assert_eq!(bytes[4], 2, "ELFCLASS64");
        assert_eq!(bytes[5], 1, "little-endian");
    }

    let _ = std::fs::remove_file(&out);
}

#[test]
fn produced_artifact_runs_with_expected_output_and_exit_code() {
    let src = r#"function main {
    let a 40
    let b 2
    echo "sum" $a + $b
    echo "next"
    return 0
}
"#;
    let out = scratch("execute").with_extension(if cfg!(target_os = "windows") {
        "exe"
    } else {
        "elf"
    });
    compile_aot_exe(src, &out, &AotOptions::default()).expect("build standalone artifact");

    let result = std::process::Command::new(&out)
        .output()
        .expect("run standalone artifact");
    assert_eq!(
        result.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.stdout, b"sum 40 + 2\nnext\n");
    assert!(
        result.stderr.is_empty(),
        "stderr={}",
        String::from_utf8_lossy(&result.stderr)
    );
    let _ = std::fs::remove_file(&out);
}

/// D2 regression (ADV round2): a program whose return type mismatches must not
/// panic inside the image builder (GOT backfill slice panic, rc=101). The
/// build must return cleanly and leave no `.aot-partial` residue behind. The
/// controlled runtime TypeError contract is covered by the reference artifact matrix.
#[test]
fn type_mismatch_program_does_not_panic_in_image_build() {
    let src = r#"
function f returns:Int { return "x" }
function main { return 0 }
"#;
    let out = scratch("d2").with_extension("exe");
    let opts = AotOptions::default();
    // `compile_once` itself must not trap; the type guard is lowered to a
    // TYPE_ERROR bridge stub, so a valid image container is produced for now.
    let _ = compile_aot_exe(src, &out, &opts);
    let partial = out.with_extension("aot-partial");
    assert!(!partial.exists(), "no partial write residue left behind");
    let _ = std::fs::remove_file(&out);
    let _ = std::fs::remove_file(&partial);
}

#[test]
fn rejects_out_of_subset_without_leaving_artifact() {
    let src = r#"
function main {
    let xs (collections.list 1 2 3)
    return 0
}
"#;
    let out = scratch("reject").with_extension("exe");
    let opts = AotOptions::default();
    let err = compile_aot_exe(src, &out, &opts).expect_err("container is out of subset");
    assert_eq!(err.kind, ErrorKind::Unsupported, "error: {err}");
    assert!(!out.exists(), "no corrupt artifact left behind");
    let _ = std::fs::remove_file(&out);
}

fn run_with_timeout(
    exe: &std::path::Path,
    limit: std::time::Duration,
) -> (
    std::process::ExitStatus,
    Vec<u8>,
    Vec<u8>,
    std::time::Duration,
) {
    use std::io::Read;
    use std::process::Stdio;

    let start = std::time::Instant::now();
    let mut child = std::process::Command::new(exe)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("spawn {}: {e}", exe.display()));

    let mut stdout_pipe = child.stdout.take().expect("stdout pipe");
    let mut stderr_pipe = child.stderr.take().expect("stderr pipe");
    let stdout_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf);
        buf
    });
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut buf);
        buf
    });

    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            let out = stdout_handle.join().expect("stdout reader");
            let err = stderr_handle.join().expect("stderr reader");
            return (status, out, err, start.elapsed());
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            let _status = child.wait().expect("wait after kill");
            let _ = stdout_handle.join();
            let _ = stderr_handle.join();
            panic!(
                "artifact {} exceeded timeout {:?} (killed)",
                exe.display(),
                limit
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn case_dir(name: &str) -> std::path::PathBuf {
    let dir = scratch(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// Full 10-case AOT reference process-execution matrix on the host target.
/// Verifies exact exit code, exact stdout bytes, exact stderr bytes, no
/// `.aot-partial` residue, and bounded wall-clock runtime for every artifact.
#[test]
fn reference_process_matrix_host_artifacts() {
    // Exact stderr contracts (no trailing newline: stubs write raw bytes).
    let type_error_stderr = "TypeError: 参数类型不匹配：需要 Int，实际为 Text";
    let divzero_stderr = "division by zero";
    let depth_stderr = "递归/调用深度超过 512";
    let cli_bool_stderr = "TypeError: main 必须返回 Int 或 Null，实际返回 Bool";
    let budget_stderr = format!("执行步数超过上限 500（可能存在死循环）");

    let cases: Vec<(
        &str,
        &str,
        &[u8],
        i32,
        &[u8],
        Option<usize>,
        std::time::Duration,
    )> = vec![
        (
            "hello",
            r#"function main {
    let a 40
    let b 2
    echo "sum" $a + $b
    return 0
}"#,
            b"sum 40 + 2\n",
            0,
            b"",
            None,
            std::time::Duration::from_secs(5),
        ),
        (
            "two_int",
            r#"function main {
    echo 40 2
    return 0
}"#,
            b"40 2\n",
            0,
            b"",
            None,
            std::time::Duration::from_secs(5),
        ),
        (
            "lit_only",
            r#"function main {
    echo "sum"
    return 0
}"#,
            b"sum\n",
            0,
            b"",
            None,
            std::time::Duration::from_secs(5),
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
            b"",
            2,
            type_error_stderr.as_bytes(),
            None,
            std::time::Duration::from_secs(5),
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
            b"",
            1,
            divzero_stderr.as_bytes(),
            None,
            std::time::Duration::from_secs(5),
        ),
        (
            "min0",
            r#"function main {
    return 0
}"#,
            b"",
            0,
            b"",
            None,
            std::time::Duration::from_secs(5),
        ),
        (
            "uncalled_mismatch",
            r#"function f returns:Int { return "x" }
function main { return 0 }"#,
            b"",
            0,
            b"",
            None,
            std::time::Duration::from_secs(5),
        ),
        (
            "depth_guard",
            r#"function loop returns:Int {
    return (loop)
}
function main {
    loop
    return 0
}"#,
            b"",
            1,
            depth_stderr.as_bytes(),
            None,
            std::time::Duration::from_secs(5),
        ),
        (
            "cli_bool",
            "function main returns:Bool {\n    return 3 < 4\n}",
            b"",
            2,
            cli_bool_stderr.as_bytes(),
            None,
            std::time::Duration::from_secs(5),
        ),
        (
            "infinite_loop",
            r#"function main {
    while true {
        let x 1
    }
    return 0
}"#,
            b"",
            1,
            budget_stderr.as_bytes(),
            Some(500),
            std::time::Duration::from_secs(2),
        ),
    ];
    assert_eq!(cases.len(), 10, "reference matrix must have 10 cases");

    let mut failures = Vec::new();
    for (name, src, want_out, want_rc, want_err, budget, limit) in cases {
        let dir = case_dir(&format!("matrix_{name}"));
        let out = dir.join(format!(
            "{name}{}",
            if cfg!(target_os = "windows") {
                ".exe"
            } else {
                ".elf"
            }
        ));
        let partial = out.with_extension("aot-partial");
        let opts = AotOptions {
            max_steps: budget.unwrap_or(mynux_native::MAX_NATIVE_STEPS),
            explain: false,
        };
        if let Err(e) = compile_aot_exe(src, &out, &opts) {
            failures.push(format!("{name}: build failed: {e}"));
            continue;
        }
        if partial.exists() {
            failures.push(format!("{name}: .aot-partial residue after build"));
        }

        let (status, got_out, got_err, elapsed) = run_with_timeout(&out, limit);
        eprintln!(
            "[matrix] {name}: rc={:?} out={:?} err={:?} elapsed={:?}",
            status.code(),
            String::from_utf8_lossy(&got_out),
            String::from_utf8_lossy(&got_err),
            elapsed
        );
        if status.code() != Some(want_rc) {
            failures.push(format!(
                "{name}: rc={:?} want {want_rc}, stderr={:?}",
                status.code(),
                String::from_utf8_lossy(&got_err)
            ));
        }
        if got_out != want_out {
            failures.push(format!(
                "{name}: stdout={:?} want {:?}",
                String::from_utf8_lossy(&got_out),
                String::from_utf8_lossy(want_out)
            ));
        }
        if got_err != want_err {
            failures.push(format!(
                "{name}: stderr={:?} want {:?}",
                String::from_utf8_lossy(&got_err),
                String::from_utf8_lossy(want_err)
            ));
        }
        if elapsed >= limit {
            failures.push(format!("{name}: elapsed {elapsed:?} exceeded {limit:?}"));
        }
        if partial.exists() {
            failures.push(format!("{name}: unexpected .aot-partial"));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
    assert!(
        failures.is_empty(),
        "reference matrix failures:\n{}",
        failures.join("\n")
    );
}

/// Out-of-subset rejection must not leave a final artifact or `.aot-partial`.
#[test]
fn build_rejection_leaves_no_partial_artifacts() {
    let dir = case_dir("partial_reject");
    let out = dir.join(if cfg!(target_os = "windows") {
        "reject.exe"
    } else {
        "reject.elf"
    });
    let partial = out.with_extension("aot-partial");
    let src = "import std.collections\nfunction main {\n    let fs collections.list \"a\" \"b\"\n    return 0\n}\n";
    let err = compile_aot_exe(src, &out, &AotOptions::default())
        .expect_err("out-of-subset container must be rejected");
    assert_eq!(err.kind, ErrorKind::Unsupported, "unexpected error: {err}");
    assert!(!out.exists(), "rejected build left an executable");
    assert!(!partial.exists(), "rejected build left .aot-partial");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Depth guard boundary parity with the VM (`call_depth <= 512` allowed,
/// `> 512` rejected cleanly with rc=1 and the depth message, never SIGSEGV).
#[test]
fn depth_guard_boundary_512_allowed_513_rejected() {
    let run_depth = |n: usize| -> (Option<i32>, Vec<u8>, Vec<u8>) {
        let src = format!(
            "function down n:Int returns:Int {{\n    if n <= 1 {{ return 1 }}\n    return down (n - 1)\n}}\nfunction main {{\n    echo (down {n})\n    return 0\n}}\n"
        );
        let dir = case_dir(&format!("depth_boundary_{n}"));
        let out = dir.join(if cfg!(target_os = "windows") {
            "d.exe"
        } else {
            "d.elf"
        });
        compile_aot_exe(&src, &out, &AotOptions::default()).expect("build depth case");
        let (status, stdout, stderr, _) = run_with_timeout(&out, std::time::Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&dir);
        (status.code(), stdout, stderr)
    };

    let (rc512, out512, err512) = run_depth(512);
    assert_eq!(
        rc512,
        Some(0),
        "depth 512 must succeed, stderr={:?}",
        String::from_utf8_lossy(&err512)
    );
    assert_eq!(out512, b"1\n");
    assert!(err512.is_empty());

    // Over-limit (513 nested call edges) must fail cleanly (unbounded recursion is covered by reference_process_matrix_host_artifacts)
    // cleanly with rc=1 and the baked depth message.
    let (rc513, _out513, err513) = run_depth(513);
    assert_eq!(
        rc513,
        Some(1),
        "depth 513 must fail rc=1, stderr={:?}",
        String::from_utf8_lossy(&err513)
    );
    assert_eq!(err513, "递归/调用深度超过 512".as_bytes());
}

#[test]
fn bool_values_and_bool_function_returns_match_truthiness() {
    let src = r#"function even n:Int returns:Bool {
    return n % 2 == 0
}
function main {
    echo "lit" true false
    let t (even 42)
    let f (even 41)
    echo "call" (even 42) (even 41)
    echo "var" $t $f
    return 0
}
"#;
    let out = scratch("bool_proc").with_extension(if cfg!(target_os = "windows") {
        "exe"
    } else {
        "elf"
    });
    compile_aot_exe(src, &out, &AotOptions::default()).expect("bool subset program builds");
    let result = std::process::Command::new(&out)
        .output()
        .expect("run bool artifact");
    assert_eq!(
        result.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        result.stdout, b"lit true false\ncall true false\nvar true false\n",
        "exact bool stdout mismatch"
    );
    assert!(result.stderr.is_empty());
    let _ = std::fs::remove_file(&out);
}
