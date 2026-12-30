//! Temporary diagnostic: calibrate the codegen-only safe operand threshold.
//!
//! Usage: `threshold_probe <N> [N2 ...]`
//!
//! For each N it builds one left-associative addition chain `echo (1 + ... + N)`,
//! compiles it through the regular parser -> VM bytecode -> native lowering
//! pipeline, and reports the chunk body operation count plus whether native
//! codegen accepted it. This isolates the native codegen boundary from the
//! upstream tree-walk / parser recursion limits.
//!
//! Not part of the shipped native API.

fn main() {
    let args: Vec<String> = std::env::args().collect();
    for a in &args[1..] {
        let n: i64 = a.parse().unwrap_or_else(|e| panic!("bad N `{a}`: {e}"));
        let terms = (1..=n)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(" + ");
        let src = format!("function main {{\n    echo ({terms})\n    return 0\n}}\n");

        let program = match mynux_parser::parse_program(&src) {
            Ok(p) => p,
            Err(e) => {
                println!(
                    "N={n} PARSE_ERR {}",
                    e.iter()
                        .map(|x| x.message.as_str())
                        .collect::<Vec<_>>()
                        .join("; ")
                );
                continue;
            }
        };
        let vm = match mynux_vm::compile_program(&program) {
            Ok(v) => v,
            Err(e) => {
                println!("N={n} VM_COMPILE_ERR {e}");
                continue;
            }
        };
        let body_ops: usize = vm
            .chunks
            .iter()
            .map(|c| c.code.len().saturating_sub(2))
            .sum();

        match compile_once(&src) {
            Ok(p) => {
                let code: usize = p.evidence().iter().map(|e| e.code_bytes).sum();
                let out = p.execute().expect("native run");
                println!(
                    "N={n} body_ops={body_ops} OK code_bytes={code} stdout={} err={:?}",
                    out.stdout.trim(),
                    out.error
                );
            }
            Err(e) => println!(
                "N={n} body_ops={body_ops} ERR kind={:?} msg={}",
                e.kind, e.message
            ),
        }
    }
}

fn compile_once(src: &str) -> Result<mynux_native::NativeProgram, mynux_native::NativeError> {
    mynux_native::compile_once(src)
}
