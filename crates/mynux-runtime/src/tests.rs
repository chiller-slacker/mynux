//! Unit tests for runtime diagnostics: locations, user-function call stack,
//! catch-visible message/code preservation, and rethrow behavior.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use mynux_ast::{Block, ClassDef, FunctionDef, Span};
use mynux_parser::parse_program;

use crate::diagnostics::render_error;
use crate::value::{
    new_env, value_eq, Binding, BindingKind, ClassValue, FunctionValue, ModuleValue, ObjectInstance,
};
use crate::{ErrorCategory, Runtime, Value};

/// Run a source body with captured stdout. Returns the propagated error (if
/// any) and captured standard output.
fn run_captured(src: &str) -> Result<(Option<crate::error::RuntimeError>, String), String> {
    let mut rt = Runtime::new(PathBuf::from("test.mynux"));
    rt.register_source("test.mynux", src);
    rt.current_file = Some("test.mynux".to_string());
    let program = parse_program(src).map_err(|e| format!("parse: {e:?}"))?;
    rt.io_stack.push(crate::IoCtx {
        out: Vec::new(),
        err: Vec::new(),
    });
    let res = rt.run_program_in_env(&program, new_env(None));
    let ctx = rt.io_stack.pop().unwrap_or(crate::IoCtx {
        out: Vec::new(),
        err: Vec::new(),
    });
    let stdout = String::from_utf8_lossy(&ctx.out).to_string();
    Ok(match res {
        Ok(_) => (None, stdout),
        Err(e) => (Some(e), stdout),
    })
}

fn run_src(src: &str) -> Result<crate::RunOutcome, crate::error::RuntimeError> {
    let mut rt = Runtime::new(PathBuf::from("test.mynux"));
    rt.register_source("test.mynux", src);
    rt.current_file = Some("test.mynux".to_string());
    let program = parse_program(src).expect("source should parse");
    let env = new_env(None);
    match rt.run_program_in_env(&program, env) {
        Ok(code) => Ok(crate::RunOutcome {
            exit_code: code,
            stdout: String::new(),
            stderr: String::new(),
        }),
        Err(e) => Err(e),
    }
}

#[test]
fn nested_function_error_records_call_stack() {
    let src = [
        "function inner {",
        "    let v 1 + \"abc\"",
        "}",
        "function outer {",
        "    inner",
        "}",
        "outer",
    ]
    .join("\n");
    let mut rt = Runtime::new(PathBuf::from("test.mynux"));
    rt.register_source("test.mynux", &src);
    rt.current_file = Some("test.mynux".to_string());
    let program = parse_program(&src).expect("source should parse");
    let err = rt.run_program_in_env(&program, new_env(None)).unwrap_err();

    // Old catch-visible semantics stay intact.
    assert!(err.message.starts_with("TypeError: "));
    assert_eq!(err.code, 1);
    assert_eq!(err.cli_code, 2);

    let diag = err
        .diagnostic()
        .expect("diagnostic metadata must be present");
    assert_eq!(diag.category, ErrorCategory::TypeError);
    assert_eq!(
        diag.stack
            .iter()
            .map(|f| f.function.as_str())
            .collect::<Vec<_>>(),
        vec!["inner", "outer"]
    );
    assert!(diag
        .stack
        .iter()
        .all(|f| f.file.as_deref() == Some("test.mynux")));
    // The innermost frame points at the function declaration, the error
    // location at the offending statement/expression.
    assert_eq!(diag.stack[0].span.line, 1);
    let loc = diag.span.expect("error span must be recorded");
    assert_eq!(loc.line, 2);

    let text = render_error(&err, rt.sources());
    assert!(text.contains("test.mynux:2:"));
    assert!(text.contains("let v 1 + \"abc\""));
    assert!(text.contains("^"));
    assert!(text.contains("at function inner"));
    assert!(text.contains("at function outer"));
}

#[test]
fn top_level_type_error_keeps_code_and_category() {
    let src = "let x 1 + true";
    let err = run_src(src).unwrap_err();
    assert!(err.message.starts_with("TypeError: "));
    assert_eq!(err.code, 1);
    assert_eq!(err.cli_code, 2);
    assert_eq!(err.diagnostic().unwrap().category, ErrorCategory::TypeError);
    assert!(err.diagnostic().unwrap().span.is_some());
}

#[test]
fn command_not_found_exits_127_catchable_and_uncaught() {
    let err = run_src("nosuchcmd_xyz_abc").unwrap_err();
    // POSIX command-not-found: the catchable error.code and the uncaught
    // process exit code are both 127, not folded to 1.
    assert_eq!(err.code, 127);
    assert_eq!(err.cli_code, 127);
    assert!(err.message.contains("nosuchcmd_xyz_abc"));
}

#[test]
fn catch_exposes_only_message_code_stack_not_in_message() {
    let src = [
        "try {",
        "    throw \"caught boom\"",
        "} catch e {",
        "    echo $e.message $e.code",
        "}",
    ]
    .join("\n");
    let mut rt = Runtime::new(PathBuf::from("test.mynux"));
    rt.register_source("test.mynux", &src);
    let program = parse_program(&src).unwrap();
    rt.io_stack.push(crate::IoCtx {
        out: Vec::new(),
        err: Vec::new(),
    });
    let res = rt.run_program_in_env(&program, new_env(None));
    let ctx = rt.io_stack.pop().unwrap_or(crate::IoCtx {
        out: Vec::new(),
        err: Vec::new(),
    });
    assert!(res.is_ok(), "catch block must not propagate the error");
    let stdout = String::from_utf8_lossy(&ctx.out).to_string();
    // The echoed message must be exactly the thrown text, with no stack text.
    assert!(stdout.contains("caught boom 1"));
    assert!(!stdout.contains("at function"));
}

#[test]
fn rethrow_keeps_original_message_and_code() {
    let src = [
        "function boom {",
        "    throw \"boom\"",
        "}",
        "try {",
        "    boom",
        "} catch e {",
        "    throw e",
        "}",
    ]
    .join("\n");
    let err = run_src(&src).unwrap_err();
    assert_eq!(err.message, "boom");
    assert_eq!(err.code, 1);
    // The rethrow path must not stuff the call stack into the message.
    assert!(!err.message.contains("at function"));
    assert!(!err.message.contains('\n'));
}

#[test]
fn stack_has_no_duplicate_or_cyclic_frames() {
    let src = [
        "function c {",
        "    let v 1 + \"x\"",
        "}",
        "function b {",
        "    c",
        "}",
        "function a {",
        "    b",
        "}",
        "a",
    ]
    .join("\n");
    let err = run_src(&src).unwrap_err();
    let frames = &err.diagnostic().unwrap().stack;
    assert_eq!(
        frames
            .iter()
            .map(|f| f.function.as_str())
            .collect::<Vec<_>>(),
        vec!["c", "b", "a"]
    );
    // No adjacent duplicates (a recursive repeat would surface here).
    for pair in frames.windows(2) {
        assert_ne!(pair[0].function, pair[1].function);
    }
    // Plain owned data: rendering must not panic and must list every frame.
    let text = render_error(&err, &crate::SourceRegistry::new());
    assert!(text.contains("at function c"));
    assert!(text.contains("at function b"));
    assert!(text.contains("at function a"));
}

#[test]
fn class_method_frame_is_marked_method() {
    let src = [
        "class Counter {",
        "    method boom {",
        "        let v 1 + \"x\"",
        "    }",
        "}",
        "function main {",
        "    let c Counter",
        "    c.boom",
        "}",
    ]
    .join("\n");
    let mut rt = Runtime::new(PathBuf::from("test.mynux"));
    rt.register_source("test.mynux", &src);
    rt.current_file = Some("test.mynux".to_string());
    let program = parse_program(&src).expect("source should parse");
    let err = rt.run_program_in_env(&program, new_env(None)).unwrap_err();

    let frames = &err.diagnostic().unwrap().stack;
    assert_eq!(
        frames
            .iter()
            .map(|f| f.function.as_str())
            .collect::<Vec<_>>(),
        vec!["boom", "main"]
    );
    assert!(frames[0].is_method);
    // The method frame is flagged; the enclosing function is not.
    assert!(!frames[1].is_method);
    let text = render_error(&err, rt.sources());
    assert!(text.contains("at method boom"));
    assert!(text.contains("at function main"));
}

#[test]
fn capture_subcontext_does_not_leak_frames() {
    let src = [
        "function inner {",
        "    let v 1 + \"x\"",
        "}",
        "let out capture inner",
    ]
    .join("\n");
    let mut rt = Runtime::new(PathBuf::from("test.mynux"));
    rt.register_source("test.mynux", &src);
    let program = parse_program(&src).unwrap();
    let err = rt.run_program_in_env(&program, new_env(None)).unwrap_err();

    // The error that escaped the capture still carries the inner frame.
    let frames = &err.diagnostic().unwrap().stack;
    assert_eq!(
        frames
            .iter()
            .map(|f| f.function.as_str())
            .collect::<Vec<_>>(),
        vec!["inner"]
    );
    // The runtime's own stack was restored at the capture boundary.
    assert!(rt.diag_stack.is_empty());
}

// ----------------------------------------------------------------------
// 0.3 backend: enums, inheritance, interfaces/aliases, iteration
// ----------------------------------------------------------------------

#[test]
fn enum_variants_display_compare_and_match() {
    let src = [
        "enum Color { Red Green Blue }",
        "function f c:Color { return c }",
        "function main {",
        "    let c Color.Red",
        "    echo \"enum:\" $c (c == Color.Red) (c == Color.Green)",
        "    let g Color.Green",
        "    echo \"other:\" $g",
        "    match c {",
        "        case Color.Red { echo \"match:red\" }",
        "        default { echo \"match:other\" }",
        "    }",
        "    f c",
        "}",
    ]
    .join("\n");
    let (err, stdout) = run_captured(&src).expect("source should parse");
    assert!(
        err.is_none(),
        "unexpected error: {:?}",
        err.as_ref().map(|e| &e.message)
    );
    assert!(stdout.contains("enum: Color.Red true false"));
    assert!(stdout.contains("other: Color.Green"));
    assert!(stdout.contains("match:red"));
}

#[test]
fn enum_unknown_variant_is_runtime_error() {
    let src = [
        "enum Color { Red Green }",
        "function main {",
        "    let c Color.Blue",
        "}",
    ]
    .join("\n");
    let (err, _) = run_captured(&src).expect("source should parse");
    let err = err.expect("unknown variant must raise");
    assert!(err.message.contains("枚举 'Color' 没有变体 'Blue'"));
    assert!(err.message.contains("Red"));
}

#[test]
fn enum_variant_in_command_arg_resolves_and_plain_dot_stays_text() {
    let src = [
        "enum Color { Red Green Blue }",
        "function main {",
        "    echo Color.Red",
        "    echo foo.bar",
        "    try {",
        "        echo Color.Missing",
        "        echo no-throw",
        "    } catch e {",
        "        echo unknown-variant",
        "    }",
        "}",
    ]
    .join("\n");
    let (err, stdout) = run_captured(&src).expect("source should parse");
    assert!(
        err.is_none(),
        "unexpected error: {:?}",
        err.as_ref().map(|e| &e.message)
    );
    assert!(stdout.contains("Color.Red"), "stdout: {}", stdout);
    assert!(stdout.contains("foo.bar"), "stdout: {}", stdout);
    assert!(stdout.contains("unknown-variant"), "stdout: {}", stdout);
}

#[test]
fn enum_unknown_variant_in_command_arg_is_runtime_error() {
    let src = [
        "enum Color { Red }",
        "function main {",
        "    echo Color.Missing",
        "}",
    ]
    .join("\n");
    let (err, _) = run_captured(&src).expect("source should parse");
    let err = err.expect("unknown variant in an echo argument must raise");
    assert!(err.message.contains("枚举 'Color' 没有变体 'Missing'"));
}

#[test]
fn std_text_free_functions_reject_non_text() {
    let src = ["function main {", "    echo (text.trim 5)", "}"].join("\n");
    let (err, _) = run_captured(&src).expect("source should parse");
    let err = err.expect("text.trim 必须拒绝 Int");
    assert!(err.message.contains("Text"), "message: {}", err.message);
    assert_eq!(err.cli_code, 2, "TypeError 必须以 exit 2 上报");
}

#[test]
fn enum_def_binding_is_immutable() {
    let src = [
        "enum Color { Red Green }",
        "function main {",
        "    set Color.Red Color.Green",
        "}",
    ]
    .join("\n");
    let (err, _) = run_captured(&src).expect("source should parse");
    let err = err.expect("setting an enum member must raise");
    assert!(err.message.contains("EnumDef"), "message: {}", err.message);
}

#[test]
fn subclass_instance_matches_ancestor_annotation() {
    let src = [
        "class Animal {",
        "    field name Text",
        "    constructor name:Text { set self.name name }",
        "}",
        "class Dog extends Animal {",
        "}",
        "function describe a:Animal { return a.name }",
        "function main {",
        "    let d Dog \"rex\"",
        "    let a:Animal d",
        "    echo \"base:\" (describe $d)",
        "}",
    ]
    .join("\n");
    let (err, stdout) = run_captured(&src).expect("source should parse");
    assert!(
        err.is_none(),
        "unexpected error: {:?}",
        err.as_ref().map(|e| &e.message)
    );
    assert!(stdout.contains("base: rex"));
}

#[test]
fn superclass_instance_does_not_match_subclass_annotation() {
    let src = [
        "class Animal { constructor { } }",
        "class Dog extends Animal { }",
        "function main {",
        "    let a Animal",
        "    let d:Dog a",
        "}",
    ]
    .join("\n");
    let (err, _) = run_captured(&src).expect("source should parse");
    let err = err.expect("ancestor assigned to subclass slot must raise");
    assert!(err.message.contains("Dog"), "message: {}", err.message);
}

#[test]
fn interface_and_type_alias_are_runtime_no_ops() {
    let src = [
        "type Age Int",
        "interface Named { method name returns:Text }",
        "class Animal {",
        "    field name Text",
        "    constructor name:Text { set self.name name }",
        "}",
        "function main {",
        "    let age:Age 7",
        "    echo \"age:\" $age",
        "}",
    ]
    .join("\n");
    let (err, stdout) = run_captured(&src).expect("source should parse");
    assert!(
        err.is_none(),
        "unexpected error: {:?}",
        err.as_ref().map(|e| &e.message)
    );
    assert!(stdout.contains("age: 7"));
}

#[test]
fn for_iterates_map_keys_and_text_chars() {
    let src = [
        "import std.collections",
        "function main {",
        "    let mapping collections.map \"b\" 2 \"a\" 1",
        "    for key in mapping { echo \"key:\" $key }",
        "    for ch in \"A中🙂\" { echo \"char:\" $ch }",
        "}",
    ]
    .join("\n");
    let (err, stdout) = run_captured(&src).expect("source should parse");
    assert!(
        err.is_none(),
        "unexpected error: {:?}",
        err.as_ref().map(|e| &e.message)
    );
    assert!(stdout.contains("key: b"));
    assert!(stdout.contains("key: a"));
    assert!(stdout.contains("char: A"));
    assert!(stdout.contains("char: 中"));
    assert!(stdout.contains("char: 🙂"));
}

#[test]
fn for_on_unsupported_type_is_clear_error() {
    let src = "function main { for x in 1 { echo $x } }";
    let (err, _) = run_captured(src).expect("source should parse");
    let err = err.expect("iterating an Int must raise");
    assert!(
        err.message.contains("for 不能迭代 Int"),
        "message: {}",
        err.message
    );
}

#[test]
fn enum_and_bytes_value_helpers_are_exhaustive() {
    let ed = Value::EnumDef(Rc::new(crate::EnumDefValue {
        name: "Color".into(),
        variants: vec!["Red".into()],
    }));
    let e = Value::Enum(Rc::new(crate::EnumValue {
        enum_name: "Color".into(),
        variant: "Red".into(),
    }));
    assert_eq!(ed.type_name(), "EnumDef");
    assert_eq!(e.type_name(), "Enum");
    assert_eq!(ed.display_plain(), "<enum Color>");
    assert_eq!(e.display_plain(), "Color.Red");
    assert!(ed.is_truthy());
    assert!(e.is_truthy());

    let bytes = Value::Bytes(Rc::new(vec![65, 66, 67]));
    assert_eq!(bytes.type_name(), "Bytes");
    assert_eq!(bytes.display_plain(), "ABC");
    assert!(bytes.is_truthy());
    let empty = Value::Bytes(Rc::new(Vec::new()));
    assert!(!empty.is_truthy());
}

// ----------------------------------------------------------------------
// GC cycle collection
// ----------------------------------------------------------------------

fn gc_runtime() -> Runtime {
    Runtime::new(PathBuf::from("test.mynux"))
}

fn let_binding(value: Value) -> Binding {
    Binding {
        value,
        mutable: true,
        public: false,
        kind: BindingKind::Let,
        ty: None,
    }
}

#[test]
fn gc_list_self_cycle_is_released() {
    let mut rt = gc_runtime();
    let list = Value::list(vec![]);
    let list_rc = match &list {
        Value::List(l) => l.clone(),
        _ => unreachable!(),
    };
    let weak = Rc::downgrade(&list_rc);
    list_rc.borrow_mut().push(list.clone());
    drop(list);
    drop(list_rc);

    let stats = rt.gc_collect();
    assert!(stats.collected >= 1, "stats: {:?}", stats);
    assert!(weak.upgrade().is_none(), "self-cycle list must be released");
}

#[test]
fn gc_map_self_cycle_is_released() {
    let mut rt = gc_runtime();
    let map = Value::map(vec![]);
    let map_rc = match &map {
        Value::Map(m) => m.clone(),
        _ => unreachable!(),
    };
    let weak = Rc::downgrade(&map_rc);
    map_rc.borrow_mut().push(("self".into(), map.clone()));
    drop(map);
    drop(map_rc);

    let stats = rt.gc_collect();
    assert!(stats.collected >= 1, "stats: {:?}", stats);
    assert!(weak.upgrade().is_none(), "self-cycle map must be released");
}

#[test]
fn gc_object_closure_cycle_is_released() {
    let mut rt = gc_runtime();
    let span = Span::default();
    let env = new_env(None);

    let class = Rc::new(ClassValue {
        def: ClassDef {
            name: "C".into(),
            extends: None,
            implements: vec![],
            fields: vec![],
            methods: vec![],
            constructor: None,
            is_pub: false,
            span,
        },
        closure: env.clone(),
        parent: None,
    });
    let func = Rc::new(FunctionValue {
        def: FunctionDef {
            name: "f".into(),
            params: vec![],
            returns: None,
            body: Block {
                stmts: vec![],
                span,
            },
            is_pub: false,
            span,
        },
        closure: env.clone(),
    });

    let obj = Rc::new(RefCell::new(ObjectInstance {
        class: class.clone(),
        fields: HashMap::new(),
    }));
    obj.borrow_mut()
        .fields
        .insert("f".into(), Value::Function(func.clone()));
    env.borrow_mut()
        .vars
        .insert("obj".into(), let_binding(Value::Object(obj.clone())));

    let weak_obj = Rc::downgrade(&obj);
    let weak_func = Rc::downgrade(&func);
    let weak_env = Rc::downgrade(&env);

    drop(class);
    drop(func);
    drop(obj);
    drop(env);

    let _ = rt.gc_collect();
    assert!(weak_obj.upgrade().is_none(), "object must be released");
    assert!(weak_func.upgrade().is_none(), "closure must be released");
    assert!(
        weak_env.upgrade().is_none(),
        "capturing env must be released"
    );
}

#[test]
fn gc_module_env_cycle_is_released() {
    let mut rt = gc_runtime();
    let env = new_env(None);
    let module = Rc::new(ModuleValue {
        name: "m".into(),
        exports: RefCell::new(HashMap::new()),
        env: RefCell::new(Some(env.clone())),
    });
    env.borrow_mut()
        .vars
        .insert("self".into(), let_binding(Value::Module(module.clone())));

    let weak_module = Rc::downgrade(&module);
    let weak_env = Rc::downgrade(&env);

    drop(module);
    drop(env);

    let _ = rt.gc_collect();
    assert!(weak_module.upgrade().is_none(), "module must be released");
    assert!(weak_env.upgrade().is_none(), "module env must be released");
}

#[test]
fn gc_roots_are_not_collected() {
    let mut rt = gc_runtime();
    let list = Value::list(vec![Value::Int(1)]);
    rt.push_managed(list.clone());
    let module = Value::module("m", HashMap::new());
    match &module {
        Value::Module(m) => {
            rt.modules.insert("m".into(), m.clone());
        }
        _ => unreachable!(),
    }
    let env = new_env(None);
    env.borrow_mut()
        .vars
        .insert("keep".into(), let_binding(Value::Int(7)));
    rt.active_envs.push(env.clone());

    let list_weak = match &list {
        Value::List(l) => Rc::downgrade(l),
        _ => unreachable!(),
    };
    let module_weak = match &module {
        Value::Module(m) => Rc::downgrade(m),
        _ => unreachable!(),
    };
    let env_weak = Rc::downgrade(&env);

    let stats = rt.gc_collect();
    assert_eq!(
        stats.collected, 0,
        "reachable roots must not be cleared: {:?}",
        stats
    );
    assert!(
        list_weak.upgrade().is_some(),
        "managed (for element) root survives"
    );
    assert!(module_weak.upgrade().is_some(), "cached module survives");
    assert!(env_weak.upgrade().is_some(), "active caller env survives");
    rt.active_envs.pop();
}

#[test]
fn gc_collects_5000_self_cycles_and_live_is_bounded() {
    let mut rt = gc_runtime();
    let mut weaks: Vec<Weak<RefCell<Vec<Value>>>> = Vec::new();
    for _ in 0..5000 {
        let list = Value::list(vec![]);
        let rc = match &list {
            Value::List(l) => l.clone(),
            _ => unreachable!(),
        };
        rc.borrow_mut().push(list.clone());
        weaks.push(Rc::downgrade(&rc));
        drop(rc);
        drop(list);
    }

    let stats = rt.gc_collect();
    assert!(
        stats.collections >= 1,
        "at least one collection ran: {:?}",
        stats
    );
    assert_eq!(
        stats.live_after, 0,
        "all cycles must be released: {:?}",
        stats
    );
    assert!(
        weaks.iter().all(|w| w.upgrade().is_none()),
        "every cycle weak entry must be dead"
    );
}

#[test]
fn gc_safe_point_preserves_block_scoped_list() {
    let mut rt = gc_runtime();
    rt.set_gc_threshold(1);
    let src = r#"
import std.collections
function main {
    if true {
        let values collections.list 1
        values.push 2
        echo (values.join ",")
    }
}
"#;
    let outcome = rt.run_source_captured(src, "<gc-block-root>").unwrap();
    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    assert_eq!(outcome.stdout, "1,2\n");
}

#[test]
fn gc_safe_point_preserves_for_snapshot_elements() {
    let mut rt = gc_runtime();
    rt.set_gc_threshold(1);
    let src = r#"
import std.collections
function main {
    let outer collections.list (collections.list 1 2) (collections.list 3 4)
    for item in outer {
        echo (item.join ",")
    }
}
"#;
    let outcome = rt.run_source_captured(src, "<gc-for-root>").unwrap();
    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    assert_eq!(outcome.stdout, "1,2\n3,4\n");
}

#[test]
fn cyclic_list_map_repr_and_equality_terminate() {
    let list = Value::list(Vec::new());
    let list_rc = match &list {
        Value::List(l) => l.clone(),
        _ => unreachable!(),
    };
    list_rc.borrow_mut().push(list.clone());
    assert_eq!(list.repr(), "[[...]]");
    assert!(value_eq(&list, &list).unwrap());

    let other = Value::list(Vec::new());
    let other_rc = match &other {
        Value::List(l) => l.clone(),
        _ => unreachable!(),
    };
    other_rc.borrow_mut().push(other.clone());
    assert!(value_eq(&list, &other).unwrap());

    let map = Value::map(Vec::new());
    let map_rc = match &map {
        Value::Map(m) => m.clone(),
        _ => unreachable!(),
    };
    map_rc.borrow_mut().push(("self".into(), map.clone()));
    assert_eq!(map.repr(), "{\"self\": {...}}");
}

#[test]
fn standalone_shell_assignment_expands_in_later_command() {
    let (err, out) = run_captured("X=hello; echo $X").expect("runs");
    assert!(err.is_none());
    assert_eq!(out.trim(), "hello");
}

#[test]
fn notfound_is_rescued_by_or_but_bare_still_errors() {
    let (err, out) = run_captured("nosuchcmd_abc || echo caught").expect("runs");
    assert!(err.is_none());
    assert_eq!(out.trim(), "caught");

    // A bare unresolved command still propagates and keeps exit 127.
    let err = run_src("nosuchcmd_abc").expect_err("bare notfound propagates");
    assert_eq!(err.code, 127);
    assert_eq!(err.cli_code, 127);
}

// ----------------------------------------------------------------------
// New standard library: text conversions, collections, math, time, random
// ----------------------------------------------------------------------

#[test]
fn std_text_conversions_produce_text() {
    let mut rt = gc_runtime();
    let src = r#"
import std.text
function main {
    let t true
    let f false
    echo (text.from_int 42)
    echo (text.from_int (-17))
    echo (text.from_float 2.5)
    echo (text.from_bool $t)
    echo (text.from_bool $f)
}
"#;
    let outcome = rt.run_source_captured(src, "<std-conv>").unwrap();
    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    assert_eq!(outcome.stdout, "42\n-17\n2.5\ntrue\nfalse\n");
}

#[test]
fn std_text_from_int_rejects_non_int() {
    let src = "import std.text\nfunction main { echo (text.from_int 2.5) }";
    let (err, _) = run_captured(src).expect("parses");
    let err = err.expect("from_int 必须拒绝 Float");
    assert!(err.message.contains("Int"), "message: {}", err.message);
    assert_eq!(err.cli_code, 2);
}

#[test]
fn std_collections_sort_reverse_slice_return_new_lists() {
    let mut rt = gc_runtime();
    let src = r#"
import std.collections
function main {
    let nums collections.list 3 1 4 1 5
    let srt collections.sort $nums
    echo "sorted:" $srt
    echo "original:" $nums
    let rev collections.reverse $nums
    echo "reverse:" $rev
    let sl collections.slice $nums 1 3
    echo "slice:" $sl
}
"#;
    let outcome = rt.run_source_captured(src, "<std-coll>").unwrap();
    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    assert_eq!(
        outcome.stdout,
        "sorted: [1, 1, 3, 4, 5]\noriginal: [3, 1, 4, 1, 5]\nreverse: [5, 1, 4, 1, 3]\nslice: [1, 4]\n"
    );
}

#[test]
fn std_collections_sort_text_and_reject_mixed() {
    let mut rt = gc_runtime();
    let src = r#"
import std.collections
function main {
    let words collections.list "banana" "apple" "cherry"
    echo (collections.sort $words)
}
"#;
    let outcome = rt.run_source_captured(src, "<std-sort-text>").unwrap();
    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    assert_eq!(outcome.stdout, "[\"apple\", \"banana\", \"cherry\"]\n");

    // Mixed Int/Text is a readable TypeError, not an implicit coercion.
    let mixed = "import std.collections\nfunction main { echo (collections.sort (collections.list 1 \"a\")) }";
    let (err, _) = run_captured(mixed).expect("parses");
    let err = err.expect("mixed list must error");
    assert!(
        err.message.contains("类型不一致"),
        "message: {}",
        err.message
    );
    assert_eq!(err.cli_code, 2);

    // Bool elements are not sortable (bind to variables so they stay Bool).
    let bools = "import std.collections\nfunction main {\n    let b1 true\n    let b2 false\n    echo (collections.list $b1 $b2)\n}";
    let mut rt2 = gc_runtime();
    let probe = rt2.run_source_captured(bools, "<std-bool-probe>").unwrap();
    assert_eq!(probe.exit_code, 0, "stderr: {}", probe.stderr);
    assert_eq!(probe.stdout, "[true, false]\n");

    let bool_sort = "import std.collections\nfunction main {\n    let b1 true\n    let b2 false\n    echo (collections.sort (collections.list $b1 $b2))\n}";
    let (err, _) = run_captured(bool_sort).expect("parses");
    let err = err.expect("bool list must error");
    assert!(
        err.message.contains("Int 或 Text"),
        "message: {}",
        err.message
    );
}

#[test]
fn std_collections_slice_validates_range() {
    let src = r#"
import std.collections
function main {
    let nums collections.list 10 20 30
    echo (collections.slice $nums 0 3)
}
"#;
    let mut rt = gc_runtime();
    let outcome = rt.run_source_captured(src, "<std-slice-ok>").unwrap();
    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    assert_eq!(outcome.stdout, "[10, 20, 30]\n");

    let bad = "import std.collections\nfunction main { echo (collections.slice (collections.list 1 2) 1 5) }";
    let (err, _) = run_captured(bad).expect("parses");
    let err = err.expect("out of range slice must error");
    assert!(err.message.contains("越界"), "message: {}", err.message);
}

#[test]
fn std_math_functions_and_type_rules() {
    let mut rt = gc_runtime();
    let src = r#"
import std.math
function main {
    echo (math.abs (-12))
    echo (math.abs 12)
    echo (math.abs (-3.5))
    echo (math.max 3 9)
    echo (math.min 3 9)
    echo (math.max 1.5 2.5)
    echo (math.sqrt 16)
    echo (math.sqrt 0.25)
    echo (math.floor 3.7)
    echo (math.floor (-3.2))
    echo (math.floor 7)
}
"#;
    let outcome = rt.run_source_captured(src, "<std-math>").unwrap();
    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    assert_eq!(
        outcome.stdout,
        "12\n12\n3.5\n9\n3\n2.5\n4.0\n0.5\n3\n-4\n7\n"
    );

    // Int/Float mixing is rejected explicitly.
    let mixed = "import std.math\nfunction main { echo (math.max 3 2.5) }";
    let (err, _) = run_captured(mixed).expect("parses");
    let err = err.expect("mixed max must error");
    assert!(err.message.contains("隐式混合"), "message: {}", err.message);

    // Negative sqrt fails with a runtime error.
    let negsqrt = "import std.math\nfunction main { echo (math.sqrt -4) }";
    let (err, _) = run_captured(negsqrt).expect("parses");
    let err = err.expect("negative sqrt must error");
    assert!(err.message.contains("负数"), "message: {}", err.message);
}

#[test]
fn std_time_now_is_monotonic_and_sleep_accepts_int() {
    let mut rt = gc_runtime();
    let src = r#"
import std.time
function main {
    let t1 time.now_ms
    time.sleep_ms 0
    let t2 time.now_ms
    echo (t2 >= t1)
}
"#;
    let outcome = rt.run_source_captured(src, "<std-time>").unwrap();
    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    assert_eq!(outcome.stdout, "true\n");

    let bad = "import std.time\nfunction main { time.sleep_ms (-5) }";
    let (err, _) = run_captured(bad).expect("parses");
    let err = err.expect("negative sleep must error");
    assert!(err.message.contains("负数"), "message: {}", err.message);
}

#[test]
fn std_time_sleep_elapses_at_least_requested_ms() {
    let mut rt = gc_runtime();
    let src = r#"
import std.time
function main {
    time.sleep_ms 20
}
"#;
    let started = std::time::Instant::now();
    let outcome = rt.run_source_captured(src, "<std-sleep-elapsed>").unwrap();
    let elapsed_ms = started.elapsed().as_millis();
    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    assert!(
        elapsed_ms >= 20,
        "sleep_ms 20 仅耗时 {} ms，未达到下限",
        elapsed_ms
    );
}

#[test]
fn std_random_is_reproducible_and_inclusive() {
    let mut rt = gc_runtime();
    let src = r#"
import std.random
function main {
    random.seed 12345
    let a1 random.rand_int 1 100
    let a2 random.rand_int 1 100
    random.seed 12345
    let b1 random.rand_int 1 100
    let b2 random.rand_int 1 100
    echo (a1 == b1 and a2 == b2)
    random.seed 7
    let r random.rand_int 5 8
    echo (r >= 5 and r <= 8)
}
"#;
    let outcome = rt.run_source_captured(src, "<std-random>").unwrap();
    assert_eq!(outcome.exit_code, 0, "stderr: {}", outcome.stderr);
    assert_eq!(outcome.stdout, "true\ntrue\n");

    let bad = "import std.random\nfunction main { echo (random.rand_int 9 2) }";
    let (err, _) = run_captured(bad).expect("parses");
    let err = err.expect("min > max must error");
    assert!(err.message.contains("大于上界"), "message: {}", err.message);
}
