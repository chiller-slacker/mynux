use mynux_parser::parse_program;
use mynux_vm::{run_program_detailed, set_gc_threshold};

#[test]
fn source_long_loop_collects_cycles_and_preserves_live_values() {
    let source = r#"
function main {
    let live collections.list "a" "b" "c"
    let i 0
    while i < 1000 {
        let cyc collections.list 0
        collections.push $cyc $cyc
        let holder collections.map "n" $i "ref" $cyc
        set i i + 1
    }
    for x in live {
        echo "elem:" $x
    }
    echo "done"
}
"#;
    let program = parse_program(source).unwrap();
    set_gc_threshold(8);
    let outcome = run_program_detailed(&program).unwrap();
    assert_eq!(outcome.output, "elem: a\nelem: b\nelem: c\ndone\n");
    let stats = outcome.gc_stats.expect("GC statistics must be available");
    assert!(stats.allocated_total >= 2000, "{stats:?}");
    assert!(stats.collections > 0, "{stats:?}");
    assert!(stats.collected > 0, "{stats:?}");
    assert!(stats.live_after < 100, "{stats:?}");
}
