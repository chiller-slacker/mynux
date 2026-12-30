//! Unit tests for runtime diagnostics: locations, user-function call stack,
//! catch-visible message/code preservation, and rethrow behavior.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use mynux_ast::{Block, ClassDef, FunctionDef, Span};
use mynux_parser::parse_program;

use crate::diagnostics::{render_error, StackFrame};
use crate::value::{
    new_env, value_eq, Binding, BindingKind, ClassValue, FunctionValue, ModuleValue, ObjectInstance,
};
use crate::{ErrorCategory, Poll, Runtime, RuntimeError, RuntimeObserver, Value};

/// Run a source body with captured stdout. Returns the propagated error (if
/// any) and captured standard output.
fn run_captured(src: &str) -> Result<(Option<crate::error::RuntimeError>, String), String> {
    let mut rt = Runtime::new(PathBuf::from("test.mynux"));
    rt.register_source("test.mynux", src);
    rt.current_file = Some(Rc::from("test.mynux"));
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
    rt.current_file = Some(Rc::from("test.mynux"));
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
    rt.current_file = Some(Rc::from("test.mynux"));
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
            .map(|f| f.function.as_ref())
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
            .map(|f| f.function.as_ref())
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
    rt.current_file = Some(Rc::from("test.mynux"));
    let program = parse_program(&src).expect("source should parse");
    let err = rt.run_program_in_env(&program, new_env(None)).unwrap_err();

    let frames = &err.diagnostic().unwrap().stack;
    assert_eq!(
        frames
            .iter()
            .map(|f| f.function.as_ref())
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
            .map(|f| f.function.as_ref())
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
fn w4_r2_enum_payload_construct_destructure_and_deep_compare() {
    let src = [
        "enum Result { Ok(v) Err(msg) }",
        "function main {",
        "    let a Result.Ok(42)",
        "    let b Result.Err(\"boom\")",
        "    echo $a",
        "    echo $b",
        "    match a {",
        "        case Result.Ok(n) { echo \"got:\" $n }",
        "        case Result.Err(m) { echo \"err:\" $m }",
        "    }",
        "    match b {",
        "        case Result.Ok(n) { echo \"got:\" $n }",
        "        case Result.Err(m) { echo \"err:\" $m }",
        "    }",
        "    echo \"eq:\" (a == Result.Ok(42)) (a == Result.Err(\"x\"))",
        "}",
    ]
    .join("\n");
    let (err, stdout) = run_captured(&src).expect("source should parse");
    assert!(
        err.is_none(),
        "unexpected error: {:?}",
        err.as_ref().map(|e| &e.message)
    );
    assert!(stdout.contains("Result.Ok(42)"));
    assert!(stdout.contains("Result.Err(\"boom\")"));
    assert!(stdout.contains("got: 42"));
    assert!(stdout.contains("err: boom"));
    assert!(stdout.contains("eq: true false"));
}

#[test]
fn w4_r2_enum_payload_multi_field_container_round_trip() {
    let src = [
        "import std.collections",
        "enum Shape { Rect(w, h, color) Circle(r) }",
        "function main {",
        "    let a Shape.Rect(3, 4, \"red\")",
        "    let b Shape.Circle(9)",
        "    let items collections.list $a $b",
        "    for it in items {",
        "        match it {",
        "            case Shape.Rect(w, h, color) { echo \"rect:\" $w $h $color }",
        "            case Shape.Circle(r) { echo \"circle:\" $r }",
        "        }",
        "    }",
        "    echo \"eq:\" (Shape.Rect(3, 4, \"red\") == a) (Shape.Rect(3, 5, \"red\") == a)",
        "}",
    ]
    .join("\n");
    let (err, stdout) = run_captured(&src).expect("source should parse");
    assert!(
        err.is_none(),
        "unexpected error: {:?}",
        err.as_ref().map(|e| &e.message)
    );
    assert!(stdout.contains("rect: 3 4 red"));
    assert!(stdout.contains("circle: 9"));
    assert!(stdout.contains("eq: true false"));
}

#[test]
fn w4_r2_enum_payload_arity_mismatch_is_controlled_error() {
    let src = [
        "enum Shape { Rect(w, h) Circle(r) }",
        "function main {",
        "    let c Shape.Rect(1)",
        "}",
    ]
    .join("\n");
    let (err, _) = run_captured(&src).expect("source should parse");
    let err = err.expect("arity mismatch must raise");
    assert!(
        err.message.contains("需要 2 个关联值"),
        "message: {}",
        err.message
    );
}

#[test]
fn w4_r2_enum_payload_unknown_variant_lists_available() {
    let src = [
        "enum Shape { Rect(w, h) Circle(r) }",
        "function main {",
        "    let c Shape.Purple(1)",
        "}",
    ]
    .join("\n");
    let (err, _) = run_captured(&src).expect("source should parse");
    let err = err.expect("unknown variant must raise");
    assert!(
        err.message.contains("没有变体 'Purple'"),
        "message: {}",
        err.message
    );
    assert!(err.message.contains("Rect"));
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
        params: vec![Vec::new()],
    }));
    let e = Value::Enum(Rc::new(crate::EnumValue {
        enum_name: "Color".into(),
        variant: "Red".into(),
        payload: Vec::new(),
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
            type_params: vec![],
        },
        closure: env.clone(),
        parent: None,
        def_file: None,
        method_frame_names: vec![],
        constructor_frame_name: None,
    });
    let func = Rc::new(FunctionValue {
        def_file: None,
        frame_name: Rc::from("f"),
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
            type_params: vec![],
            is_async: false,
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
fn w4_r2_enum_payload_cycle_is_traced_and_released() {
    let mut rt = gc_runtime();
    let list = Value::list(vec![Value::Int(1)]);
    let list_rc = match &list {
        Value::List(l) => l.clone(),
        _ => unreachable!(),
    };
    let e = Value::Enum(Rc::new(crate::EnumValue {
        enum_name: "MsgKind".into(),
        variant: "Add".into(),
        payload: vec![list.clone()],
    }));
    let enum_rc = match &e {
        Value::Enum(x) => x.clone(),
        _ => unreachable!(),
    };
    list_rc.borrow_mut().push(e.clone());
    crate::gc::register_value(&e);
    crate::gc::register_value(&list);

    let weak_enum = Rc::downgrade(&enum_rc);
    let weak_list = Rc::downgrade(&list_rc);
    drop(e);
    drop(list);
    drop(enum_rc);
    drop(list_rc);

    let _ = rt.gc_collect();
    assert!(
        weak_enum.upgrade().is_none(),
        "enum payload must be released"
    );
    assert!(
        weak_list.upgrade().is_none(),
        "payload list must be released"
    );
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

#[test]
fn step_budget_runaway_loop_exits_bounded() {
    // ISS-P0-04: a runaway loop must hit the run-side step budget and raise a
    // bounded runtime error (cli_code 1) instead of hanging the process.
    let src = "function main {\n    while true {\n        let x 1\n    }\n    return 0\n}";
    let mut rt = Runtime::new(PathBuf::from("t.mynux"));
    rt.set_max_steps(5_000);
    rt.register_source("t.mynux", src);
    rt.current_file = Some(Rc::from("t.mynux"));
    let program = parse_program(src).expect("parse");
    let env = new_env(None);
    let res = rt.run_program_in_env(&program, env);
    let err = res.expect_err("runaway loop must hit the step budget");
    assert_eq!(err.cli_code, 1);
    assert!(
        err.message.contains("执行步数超过上限"),
        "message: {}",
        err.message
    );
    assert!(rt.steps > 5_000, "steps recorded: {}", rt.steps);
}

#[test]
fn bounded_loop_within_budget_is_ok() {
    // ISS-P0-04: an ordinary loop that exits before the budget is unaffected.
    let src = "function main {\n    let i 0\n    while true {\n        let x 1\n        set i i + 1\n        if i > 100 {\n            break\n        }\n    }\n    return 0\n}";
    let mut rt = Runtime::new(PathBuf::from("t.mynux"));
    rt.register_source("t.mynux", src);
    rt.current_file = Some(Rc::from("t.mynux"));
    let program = parse_program(src).expect("parse");
    let env = new_env(None);
    let res = rt.run_program_in_env(&program, env);
    assert!(
        res.is_ok(),
        "bounded loop must succeed: {:?}",
        res.as_ref().err()
    );
}

#[test]
fn diagnostic_stack_is_capped_for_deep_recursion() {
    // ISS-P0-01/03: a runaway recursion records up to the call-depth guard;
    // the rendered diagnostic must collapse the middle frames instead of
    // dumping hundreds of repeated internal frames.  A synthetic 512-frame
    // stack is used so the test runs on the default test-process stack instead
    // of recursing for real.
    let rt = Runtime::new(PathBuf::from("t.mynux"));
    let mut err = RuntimeError::new("递归/调用深度超过 512");
    let frames: Vec<StackFrame> = (0..512)
        .map(|_| StackFrame {
            function: Rc::from("deep"),
            file: Some(Rc::from("t.mynux")),
            span: Span::default(),
            is_method: false,
        })
        .collect();
    err.set_stack(frames);
    let text = render_error(&err, &rt.sources());
    assert!(
        text.contains("其余"),
        "deep stack must be collapsed:\n{}",
        text
    );
    let at_lines = text.lines().filter(|l| l.starts_with("  at ")).count();
    assert!(at_lines <= 8, "rendered frames: {}\n{}", at_lines, text);
    assert!(
        text.len() < 4000,
        "diagnostic must stay concise: {} bytes",
        text.len()
    );
}

#[test]
fn left_deep_chain_walk_is_iterative() {
    // ISS-P0-02: a left-deep additive chain is evaluated by the iterative
    // expression stack machine; no Rust call-stack recursion over the chain.
    let n = 2000usize;
    let terms = (1..=n)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(" + ");
    let src = format!("function main {{\n    echo ({})\n    return 0\n}}", terms);
    let (err, out) = run_captured(&src).expect("source should run");
    assert!(err.is_none(), "chain must evaluate: {:?}", err);
    let expected = n * (n + 1) / 2;
    assert!(out.trim() == expected.to_string(), "got: {}", out.trim());
}

#[test]
fn high_left_deep_chain_defines_and_runs_without_stack_overflow() {
    // ISS-P0-02 permanent regression: a 100k left-associative additive chain
    // lives in a user function body.  Function/class definition must not
    // deep-clone the AST spine on the native stack (see `ast_clone`); the
    // expression evaluator is already an explicit work-stack machine.  The
    // whole parse -> define -> evaluate -> drop path must stay iterative.
    let n = 100_000usize;
    let terms = (1..=n)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(" + ");
    let src = format!("function main {{\n    echo ({})\n    return 0\n}}", terms);
    let (err, out) = run_captured(&src).expect("source should parse and run");
    assert!(err.is_none(), "high chain must evaluate: {:?}", err);
    let expected = n * (n + 1) / 2;
    assert_eq!(out.trim(), expected.to_string(), "got: {}", out.trim());
}

#[test]
fn async_ready_future_resolves_immediately() {
    let mut rt = Runtime::new(PathBuf::from("t.mynux"));
    let id = rt.async_spawn(Some(Value::Int(42)));
    match rt.async_await(id, None).expect("await") {
        Poll::Ready(v) => assert_eq!(v.repr(), "42"),
        other => panic!("expected Ready, got {:?}", other),
    }
    assert!(rt
        .async_tasks
        .root_values()
        .iter()
        .any(|v| v.repr() == "42"));
}

#[test]
fn async_pending_task_completes_and_wakes_waiter() {
    let mut rt = Runtime::new(PathBuf::from("t.mynux"));
    let target = rt.async_spawn(None);
    let waiter = rt.async_spawn(None);
    match rt.async_await(target, Some(waiter)).expect("await pending") {
        Poll::Pending(_) => {}
        other => panic!("expected Pending, got {:?}", other),
    }
    rt.async_complete(target, Value::text("done"))
        .expect("complete");
    match rt.async_await(target, None).expect("await resolved") {
        Poll::Ready(v) => assert_eq!(v.repr(), "\"done\""),
        other => panic!("expected Ready, got {:?}", other),
    }
}

#[test]
fn async_failure_propagates_to_awaiter() {
    let mut rt = Runtime::new(PathBuf::from("t.mynux"));
    let target = rt.async_spawn(None);
    rt.async_fail(target, RuntimeError::type_error("boom"))
        .expect("fail");
    match rt.async_await(target, None).expect("await failed") {
        Poll::Failed(e) => assert!(e.message.contains("boom")),
        other => panic!("expected Failed, got {:?}", other),
    }
}

#[test]
fn async_cancel_wakes_waiter_as_cancelled() {
    let mut rt = Runtime::new(PathBuf::from("t.mynux"));
    let target = rt.async_spawn(None);
    let waiter = rt.async_spawn(None);
    let _ = rt.async_await(target, Some(waiter));
    rt.async_cancel(target).expect("cancel");
    match rt.async_await(target, None).expect("await cancelled") {
        Poll::Cancelled(_) => {}
        other => panic!("expected Cancelled, got {:?}", other),
    }
}

#[test]
fn async_double_complete_is_rejected() {
    let mut rt = Runtime::new(PathBuf::from("t.mynux"));
    let id = rt.async_spawn(None);
    rt.async_complete(id, Value::Int(1))
        .expect("first complete");
    assert!(rt.async_complete(id, Value::Int(2)).is_err());
}

#[test]
fn async_drop_future_releases_payload() {
    let mut rt = Runtime::new(PathBuf::from("t.mynux"));
    let id = rt.async_spawn(Some(Value::text("temp")));
    assert!(rt
        .async_tasks
        .root_values()
        .iter()
        .any(|v| v.repr() == "\"temp\""));
    rt.async_tasks.drop_future(id);
    assert!(rt.async_tasks.root_values().is_empty());
}

#[test]
fn async_payloads_are_gc_roots() {
    let mut rt = Runtime::new(PathBuf::from("t.mynux"));
    rt.async_spawn(Some(Value::text("rooted")));
    let roots = rt.gc_roots();
    let ids = rt.async_tasks.root_values();
    assert!(!ids.is_empty());
    for v in &ids {
        let Some(id) = crate::gc::value_id(v) else {
            continue;
        };
        assert!(roots.contains(&id), "async payload must be a GC root");
    }
}

#[test]
fn async_two_futures_await_to_values() {
    let src = r#"
async function mk v:Text returns:Text {
    return "got:" + v
}

function main {
    let a (mk "one")
    let b (mk "two")
    let x (await a)
    let y (await b)
    echo $x
    echo $y
    return 0
}
"#;
    let (err, out) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "unexpected error: {:?}", err);
    assert!(out.contains("got:one"), "stdout: {}", out);
    assert!(out.contains("got:two"), "stdout: {}", out);
}

#[test]
fn async_error_propagates_to_await() {
    let src = r#"
async function boom returns:Text {
    let x 1 + "oops"
    return x
}

function main {
    let f (boom)
    let z (await f)
    echo $z
    return 0
}
"#;
    let (err, _) = run_captured(src).expect("source should parse");
    let err = err.expect("await must propagate the async task error");
    assert!(
        err.message.contains("TypeError"),
        "message: {}",
        err.message
    );
}

#[test]
fn super_method_calls_parent_implementation() {
    let src = r#"
class Base {
    method greet name:Text returns:Text {
        return "base:" + name
    }
}

class Sub extends Base {
    method greet name:Text returns:Text {
        let up (super.greet $name)
        return "sub:" + up
    }
}

function main {
    let s Sub
    echo (s.greet "x")
    return 0
}
"#;
    let (err, out) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "unexpected error: {:?}", err);
    assert!(out.contains("sub:base:x"), "stdout: {}", out);
}

#[test]
fn inherited_method_resolves_on_subclass() {
    let src = r#"
class Base {
    method twice n:Int returns:Int {
        return n * 2
    }
}

class Sub extends Base {
}

function main {
    let s Sub
    echo (s.twice 21)
    return 0
}
"#;
    let (err, out) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "unexpected error: {:?}", err);
    assert!(out.contains("42"), "stdout: {}", out);
}

#[test]
fn super_without_parent_is_clear_error() {
    let src = r#"
class Base {
    method use_super returns:Text {
        return (super.missing)
    }
}

function main {
    let b Base
    echo (b.use_super)
    return 0
}
"#;
    let (err, _) = run_captured(src).expect("source should parse");
    let err = err.expect("super on a class without parent must raise");
    assert!(err.message.contains("父类"), "message: {}", err.message);
}

#[test]
fn multiline_unquoted_var_preserves_continuation_indent() {
    let src = r#"
function main {
    let x "line1\n    indented"
    echo $x
}
"#;
    let (err, stdout) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(stdout, "line1\n    indented\n");
}

#[test]
fn multiline_var_kept_as_single_arg_two_lines() {
    let src = r#"
function main {
    let x "first\nsecond line"
    echo $x
}
"#;
    let (err, stdout) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(stdout, "first\nsecond line\n");
}

// --- WP-R1: 多行 Text 作为单个 argv 的回归测试（w4_r1_ 前缀） ---

#[test]
fn w4_r1_multiline_parenthesized_expression_arg_kept_whole() {
    // 已求值的括号表达式 Text 不得被二次拆词；内部换行与缩进逐字节保留。
    let src = r#"
function main {
    echo ("line1\n    indented line2")
    return 0
}
"#;
    let (err, stdout) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(stdout, "line1\n    indented line2\n");
}

#[test]
fn w4_r1_multiline_utf8_empty_line_and_quotes_preserved() {
    // 中文/UTF-8 多行、中间空行、文本内双引号均不得被吞改或拆成多个 argv。
    let src = r#"
function main {
    let u "中文第一行\n  中文第二行"
    echo $u
    let e "first\n\nlast"
    echo $e
    let q "he said \"hi\" ok"
    echo $q
    return 0
}
"#;
    let (err, stdout) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(
        stdout,
        "中文第一行\n  中文第二行\nfirst\n\nlast\nhe said \"hi\" ok\n"
    );
}

#[test]
fn w4_r1_multiline_and_plain_args_concatenate_with_single_space() {
    // 两个参数（一个多行、一个单行）各自完整，echo 仅在参数之间插入单个空格。
    let src = r#"
function main {
    let a "line1\n    indented line2"
    let q "he said \"hi\" ok"
    echo $a $q
    return 0
}
"#;
    let (err, stdout) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(stdout, "line1\n    indented line2 he said \"hi\" ok\n");
}

#[test]
fn w4_r1_regex_parse_error_keeps_multiline_caret() {
    // g50 契约：regex 引擎的多行错误文本（4 空格缩进 caret）经 catch 后原样透传。
    let src = r#"
import std.regex

function main {
    try {
        echo (regex.is_match "[a-z" "abc")
    } catch e {
        echo "BAD:" $e.message
    }
    return 0
}
"#;
    let (err, stdout) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert!(
        stdout.contains("regex parse error:\n    [a-z\n    ^\nerror: unclosed character class"),
        "stdout: {}",
        stdout
    );
}

#[test]
fn w4_r1_single_line_spaced_text_shell_splits() {
    // 护栏：单行未加引号的带空格 Text 仍按 shell 语义拆词（多行值才保持单 argv）。
    let src = r#"
function main {
    let s "one two three"
    echo $s
    return 0
}
"#;
    let (err, stdout) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(stdout, "one two three\n");
}

// --- WP-D1-r1: 空体循环步数预算护栏（ISS-W4-01） ---

#[test]
fn w4_d1_empty_while_true_hits_step_budget() {
    // ISS-W4-01: an empty body `while true {}` previously had zero statement
    // ticks and could hang past the step budget. Each true iteration must now
    // tick one budget step so it exits bounded with cli_code 1.
    let src = "function main {\n    while true {}\n    return 0\n}";
    let mut rt = Runtime::new(PathBuf::from("t.mynux"));
    rt.set_max_steps(10);
    rt.register_source("t.mynux", src);
    rt.current_file = Some(Rc::from("t.mynux"));
    let program = parse_program(src).expect("parse");
    let res = rt.run_program_in_env(&program, new_env(None));
    let err = res.expect_err("empty `while true {}` must hit the step budget");
    assert_eq!(err.cli_code, 1);
    assert!(
        err.message.contains("执行步数超过上限"),
        "message: {}",
        err.message
    );
    assert!(rt.steps > 10, "steps recorded: {}", rt.steps);
}

#[test]
fn w4_d1_while_true_break_control_flow_unchanged() {
    // A `break` inside the loop still exits normally; the added iteration tick
    // must not break ordinary control flow.
    let src = "function main {\n    while true { break }\n    echo \"ok\"\n    return 0\n}";
    let (err, stdout) = run_captured(src).expect("parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(stdout, "ok\n");
}

#[test]
fn w4_d1_while_false_zero_iteration_burns_no_budget() {
    // `while false {}` performs zero iterations and must not consume an
    // iteration-level budget step.
    let src = "function main {\n    while false {}\n    echo \"ok\"\n    return 0\n}";
    let (err, stdout) = run_captured(src).expect("parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(stdout, "ok\n");
}

#[test]
fn w4_d1_empty_for_body_over_text_hits_step_budget() {
    // ISS-W4-01: an empty body over a large iterable also loops without any
    // statement tick; each For iteration now ticks one budget step.
    let src = "function main {\n    for ch in \"aaaaaaaaaa\" {}\n    return 0\n}";
    let mut rt = Runtime::new(PathBuf::from("t.mynux"));
    rt.set_max_steps(5);
    rt.register_source("t.mynux", src);
    rt.current_file = Some(Rc::from("t.mynux"));
    let program = parse_program(src).expect("parse");
    let res = rt.run_program_in_env(&program, new_env(None));
    let err = res.expect_err("empty `for` body must hit the step budget");
    assert_eq!(err.cli_code, 1);
    assert!(
        err.message.contains("执行步数超过上限"),
        "message: {}",
        err.message
    );
    assert!(rt.steps > 5, "steps recorded: {}", rt.steps);
}

// --- WP-R3: 跨文件继承 / 跨模块 super / 继承隔离与环检测 ---

#[test]
fn w4_r3_ancestor_chain_walks_declaring_ancestors_in_order() {
    // 链遍历从子类起向上，记录每个类的声明类；跨文件场景方法 owner 即链上类。
    let env = new_env(None);
    let span = Span::default();
    let mk = |name: &str, parent: Option<Rc<ClassValue>>| {
        Rc::new(ClassValue {
            def: ClassDef {
                name: name.into(),
                extends: None,
                implements: vec![],
                fields: vec![],
                methods: vec![],
                constructor: None,
                is_pub: false,
                span,
                type_params: vec![],
            },
            closure: env.clone(),
            parent,
            def_file: None,
            method_frame_names: vec![],
            constructor_frame_name: None,
        })
    };
    let grand = mk("Grand", None);
    let mid = mk("Mid", Some(grand.clone()));
    let chain = crate::eval::ancestor_chain(&mid).expect("chain must walk");
    let names: Vec<&str> = chain.iter().map(|c| c.def.name.as_str()).collect();
    assert_eq!(names, vec!["Mid", "Grand"], "chain: {:?}", names);
}

#[test]
fn w4_r3_inheritance_depth_cap_is_controlled_error() {
    // 链深度超过 128 上限必须受控退出，不允许无限走链或栈溢出。
    let env = new_env(None);
    let span = Span::default();
    let mk = |name: &str, parent: Option<Rc<ClassValue>>| {
        Rc::new(ClassValue {
            def: ClassDef {
                name: name.into(),
                extends: None,
                implements: vec![],
                fields: vec![],
                methods: vec![],
                constructor: None,
                is_pub: false,
                span,
                type_params: vec![],
            },
            closure: env.clone(),
            parent,
            def_file: None,
            method_frame_names: vec![],
            constructor_frame_name: None,
        })
    };
    // 自顶向下线性构造 129 层链。
    let mut prev = mk("C0", None);
    for i in 1..129 {
        let next = mk(&format!("C{i}"), Some(prev));
        prev = next;
    }
    match crate::eval::ancestor_chain(&prev) {
        Ok(_) => panic!("depth cap must fire for a 129-level chain"),
        Err(err) => assert!(err.message.contains("深度"), "message: {}", err.message),
    }
}

#[test]
fn w4_r3_three_level_super_chain_and_shared_field() {
    // 三级链上每一级 super 各自命中上一级；self.tag 为同一实例共享字段。
    let src = r#"
class Grand {
    field tag Text

    constructor tag:Text {
        set self.tag tag
    }

    method greet returns:Text {
        return "grand:" + self.tag
    }
}

class Mid extends Grand {
    method greet returns:Text {
        let up (super.greet)
        return "mid:" + up
    }
}

class Child extends Mid {
    method greet returns:Text {
        let up (super.greet)
        return "child:" + up
    }
}

function main {
    let c Child "w"
    echo (c.greet)
    return 0
}
"#;
    let (err, stdout) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(stdout, "child:mid:grand:w\n", "stdout: {}", stdout);
}

// --- WP-R4: 面向语言的取消 API、错误边界与并发组合 ---

#[test]
fn w4_r4_cancel_pending_method_returns_true_then_false() {
    // `f.cancel()` 首次取消 Pending 任务返回 true；重复取消返回 false（幂等）。
    let src = r#"
async function worker {
    return "body-ran"
}

function main {
    let f (worker)
    let first (f.cancel)
    echo "first:" $first
    let second (f.cancel)
    echo "second:" $second
    return 0
}
"#;
    let (err, stdout) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(stdout, "first: true\nsecond: false\n", "stdout: {}", stdout);
}

#[test]
fn w4_r4_cancel_pending_detaches_body_side_effect_absent() {
    // 被取消且尚未调度的任务体不得执行：共享列表上的副作用必须缺失。
    let src = r#"
import std.collections

async function worker xs {
    xs.push "side"
    return "done"
}

function main {
    let xs collections.list
    let f (worker $xs)
    let ignored (f.cancel)
    echo "len:" (collections.len $xs)
    return 0
}
"#;
    let (err, stdout) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(stdout, "len: 0\n", "stdout: {}", stdout);
}

#[test]
fn w4_r4_cancel_completed_idempotent_result_kept() {
    // 已完成任务再 cancel 返回 false；已存结果仍可重复 await 取出。
    let src = r#"
async function mk v:Text returns:Text {
    return "got:" + v
}

function main {
    let f (mk "hi")
    let x (await f)
    echo "await:" $x
    let c1 (f.cancel)
    echo "c1:" $c1
    let c2 (f.cancel)
    echo "c2:" $c2
    let y (await f)
    echo "re:" $y
    return 0
}
"#;
    let (err, stdout) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(
        stdout, "await: got:hi\nc1: false\nc2: false\nre: got:hi\n",
        "stdout: {}",
        stdout
    );
}

#[test]
fn w4_r4_await_cancelled_is_catchable_error() {
    // await 已取消任务抛出可被 try/catch 捕获的运行时错误，程序继续推进。
    let src = r#"
async function worker {
    return "no"
}

function main {
    let f (worker)
    let ignored (f.cancel)
    try {
        let z (await f)
        echo "unreachable:" $z
    } catch e {
        echo "caught:" $e.message
    }
    echo "after"
    return 0
}
"#;
    let (err, stdout) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(
        stdout, "caught: Future 对应的异步任务已取消\nafter\n",
        "stdout: {}",
        stdout
    );
}

#[test]
fn w4_r4_function_style_async_cancel_builtin() {
    // 函数式 `async_cancel f` 与成员方法走同一幂等原语。
    let src = r#"
async function worker {
    return "no"
}

function main {
    let f (worker)
    let ok (async_cancel $f)
    echo "ok:" $ok
    let again (async_cancel $f)
    echo "again:" $again
    return 0
}
"#;
    let (err, stdout) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(stdout, "ok: true\nagain: false\n", "stdout: {}", stdout);
}

#[test]
fn w4_r4_mixed_isolation_success_failure_cancel() {
    // 混合场景：一个取消、一个内部异常、一个正常完成；互不影响，各自边界正确。
    let src = r#"
async function alpha v:Text returns:Text {
    return "alpha:" + v
}

async function boom {
    let x 1 + "oops"
    return x
}

async function gamma v:Text returns:Text {
    return "gamma:" + v
}

function main {
    let a (alpha "one")
    let b (boom)
    let c (gamma "two")
    let cancelled (a.cancel)
    echo "cancel-a:" $cancelled
    let g (await c)
    echo $g
    try {
        let z (await b)
        echo "unreachable:" $z
    } catch e {
        echo "boom:" $e.message
    }
    try {
        let z2 (await a)
        echo "unreachable-a:" $z2
    } catch e {
        echo "cancel:" $e.message
    }
    return 0
}
"#;
    let (err, stdout) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(
        stdout,
        "cancel-a: true\ngamma:two\nboom: TypeError: + 只支持 Int+Int、Float+Float、Text+Text，实际为 Int+Text\ncancel: Future 对应的异步任务已取消\n",
        "stdout: {}",
        stdout
    );
}

#[test]
fn w4_r4_double_await_cancelled_is_consistent() {
    // 重复 await 已取消任务行为一致：每次都抛取消错误，不返回取消负载。
    let src = r#"
async function worker {
    return "no"
}

function main {
    let f (worker)
    let ignored (f.cancel)
    let caught 0
    try {
        let z (await f)
    } catch e {
        set caught 1
    }
    try {
        let z (await f)
    } catch e {
        set caught 2
    }
    echo "caught:" $caught
    return 0
}
"#;
    let (err, stdout) = run_captured(src).expect("source should parse");
    assert!(err.is_none(), "no error: {:?}", err);
    assert_eq!(stdout, "caught: 2\n", "stdout: {}", stdout);
}

#[test]
fn w4_r4_batch_futures_gc_pressure() {
    // 批量 2000 个带捕获列表的任务：负载与捕获值均为 GC 根；回收后存活结果
    // 不被误收，await 取值正确；释放句柄后任务表清空。
    let mut rt = Runtime::new(PathBuf::from("t.mynux"));
    rt.set_gc_threshold(64);
    let n = 2000usize;
    let mut ids = Vec::with_capacity(n);
    for i in 0..n {
        let captured = vec![Value::text(format!("cap{i}")), Value::Int(i as i64)];
        let payload = Value::list(vec![
            Value::Int(i as i64),
            Value::text(format!("payload{i}")),
        ]);
        let id = rt.async_tasks.spawn_with(Some(payload), captured);
        ids.push(id);
    }
    let roots = rt.gc_roots();
    for v in rt.async_tasks.root_values() {
        if let Some(id) = crate::gc::value_id(&v) {
            assert!(roots.contains(&id), "async payload must be a GC root");
        }
    }
    crate::gc::run_collect(&roots);
    for (k, &id) in ids.iter().enumerate() {
        match rt.async_await(id, None).expect("await batch task") {
            Poll::Ready(v) => {
                assert!(
                    v.repr().contains(&format!("payload{k}")),
                    "value: {}",
                    v.repr()
                );
            }
            other => panic!("expected Ready, got {:?}", other),
        }
    }
    for &id in &ids {
        rt.async_tasks.drop_future(id);
    }
    crate::gc::run_collect(&rt.gc_roots());
    assert!(rt.async_tasks.is_empty());
}

// ---------------------------------------------------------------------------
// Observer hook (方案 B)：语句 / 函数入出栈回调；未挂载时零副作用。
// ---------------------------------------------------------------------------

#[derive(Default, Debug, Clone)]
struct TraceRec {
    calls: Vec<String>,
    returns: Vec<String>,
    lines: Vec<u32>,
    /// `(stop reason, frame count)` recorded by `on_stop`.
    stops: Vec<(String, usize)>,
}

struct TraceObserver {
    rec: Rc<RefCell<TraceRec>>,
}

impl RuntimeObserver for TraceObserver {
    fn on_call(&mut self, name: &str, _line: u32, _col: u32) {
        self.rec.borrow_mut().calls.push(name.to_string());
    }

    fn on_return(&mut self, name: &str) {
        self.rec.borrow_mut().returns.push(name.to_string());
    }

    fn on_line(&mut self, _source: &str, line: u32) {
        self.rec.borrow_mut().lines.push(line);
    }

    fn on_stop(&mut self, reason: crate::ObsStopReason, frames: &[crate::ObsFrame]) {
        let name = match reason {
            crate::ObsStopReason::Breakpoint => "breakpoint",
            crate::ObsStopReason::Step => "step",
            crate::ObsStopReason::Entry => "entry",
            crate::ObsStopReason::Exited => "exited",
            crate::ObsStopReason::Pause => "pause",
        };
        self.rec
            .borrow_mut()
            .stops
            .push((name.to_string(), frames.len()));
    }
}

#[test]
fn observer_receives_call_return_and_line_events() {
    let src = r#"function add a:Int b:Int {
    return a + b
}

function main {
    let x 3
    let y add x 4
    echo "z:" $y
}
"#;
    let mut rt = Runtime::new(PathBuf::from("test.mynux"));
    let shared = Rc::new(RefCell::new(TraceRec::default()));
    rt.set_observer(Box::new(TraceObserver {
        rec: shared.clone(),
    }));

    let outcome = rt
        .run_source_captured(src, "test.mynux")
        .expect("执行 fixture");
    assert!(outcome.stdout.contains("z:"), "stdout: {}", outcome.stdout);

    let rec = shared.borrow();
    assert_eq!(rec.calls, vec!["main", "add"], "on_call 序列");
    assert_eq!(rec.returns, vec!["add", "main"], "on_return 序列");
    assert!(!rec.lines.is_empty(), "应有语句行事件");
    // 程序结束触发一次 Exited 停止事件；此时调用栈已展开，帧计数为 0。
    assert_eq!(rec.stops, vec![("exited".to_string(), 0)], "结束 stop 事件");
}

#[test]
fn detached_observer_path_changes_nothing() {
    // 不挂载观察者：程序正常跑完，退出码 0，stdout 正常（no-op 路径零回归）。
    let src = r#"function main {
    let x 3
    echo "x:" $x
}
"#;
    let mut rt = Runtime::new(PathBuf::from("test.mynux"));
    let outcome = rt
        .run_source_captured(src, "test.mynux")
        .expect("执行 fixture");
    assert_eq!(outcome.exit_code, 0);
    assert!(outcome.stdout.contains("x:"), "stdout: {}", outcome.stdout);
    assert!(rt.take_observer().is_none());
}
