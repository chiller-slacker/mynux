use std::path::PathBuf;

use mynux_runtime::Runtime;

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
    let mut runtime = Runtime::new(PathBuf::from("gc-pressure.mynux"));
    runtime.set_gc_threshold(8);
    let outcome = runtime
        .run_source_captured(source, "gc-pressure.mynux")
        .unwrap();
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(outcome.stdout, "elem: a\nelem: b\nelem: c\ndone\n");
    let stats = runtime.gc_stats().expect("GC statistics must be available");
    assert!(stats.allocated_total >= 2000, "{stats:?}");
    assert!(stats.collections > 0, "{stats:?}");
    assert!(stats.collected > 0, "{stats:?}");
    assert!(stats.live_after < 100, "{stats:?}");
}
