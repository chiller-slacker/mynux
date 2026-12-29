use mynux_parser::parse_program;
use mynux_vm::run_program_detailed;

#[test]
fn scratch_parse_200k() {
    let terms: Vec<String> = (1..=200_000).map(|i| i.to_string()).collect();
    let src = format!("function main {{\n    echo ({})\n}}\n", terms.join(" + "));
    let program = parse_program(&src).unwrap();
    eprintln!("parse ok, items={}", program.items.len());
    let outcome = run_program_detailed(&program).unwrap();
    eprintln!("output={:?}", outcome.output);
    let expected: i64 = (1..=200_000).sum();
    assert_eq!(outcome.output.trim(), expected.to_string());
}
