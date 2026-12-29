//! Temporary diagnostic: print the VM bytecode for a source file so the native
//! subset validator can be checked against real Op sequences. Not part of the
//! shipped native API.

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: dump_bytecode <src.mynux>");
    let src = std::fs::read_to_string(&path).expect("read source");
    let program = mynux_parser::parse_program(&src).expect("parse");
    let vm = mynux_vm::compile_program(&program).expect("compile_program");
    for (i, c) in vm.chunks.iter().enumerate() {
        println!(
            "chunk {i} `{}` params={} param_types={:?} ret={:?} locals={}",
            c.name, c.param_count, c.param_types, c.return_type, c.local_count
        );
        for (pc, op) in c.code.iter().enumerate() {
            println!("  {pc:3}: {op:?}");
        }
    }
}
