use super::*;

fn one_stmt(src: &str) -> Stmt {
    let mut program = parse_program(src).unwrap_or_else(|e| panic!("parse failed: {:?}", e));
    assert_eq!(program.items.len(), 1);
    program.items.remove(0)
}

#[test]
fn grammar_preserves_command_pipeline_and_env_prefix() {
    let stmt = one_stmt("FOO=bar ls -la | grep \".rs\" > out\n");
    let Stmt::Command { line, .. } = stmt else {
        panic!("expected command");
    };
    assert_eq!(line.items.len(), 1);
    let stages = &line.items[0].pipeline.stages;
    assert_eq!(stages.len(), 2);
    assert_eq!(stages[0].name, "ls");
    assert_eq!(stages[0].env_prefix.len(), 1);
    assert_eq!(stages[0].env_prefix[0].name, "FOO");
    assert_eq!(stages[1].name, "grep");
    assert_eq!(stages[1].redirects.len(), 1);
    let Arg::Word(word) = &stages[0].args[0] else {
        panic!("expected word argument");
    };
    assert_eq!(word.literal.as_deref(), Some("-la"));
}

#[test]
fn grammar_builds_expression_precedence_in_ast() {
    let stmt = one_stmt("let x 2 + 3 * 4\n");
    let Stmt::Let {
        value: ValueSource::Expr(expr),
        ..
    } = stmt
    else {
        panic!("expected expression let");
    };
    let Expr::Binary(_, BinOp::Add, right, _) = expr else {
        panic!("multiplication must be below top-level addition");
    };
    assert!(matches!(*right, Expr::Binary(_, BinOp::Mul, _, _)));
}

#[test]
fn grammar_accepts_all_02_outer_structures() {
    let src = r#"
let items collections.list 1 2 3
let x 1
function add a:Int b:Int returns:Int { return a + b }
class User {
    field name Text
    constructor name:Text { set self.name name }
    method greet returns:Text { return self.name }
}
for item in items { continue }
while false { break }
match x { case 1 { echo "one" } default { echo "other" } }
try { throw "x" } catch e { echo $e.message }
"#;
    let program = parse_program(src).unwrap_or_else(|e| panic!("parse failed: {:?}", e));
    assert_eq!(program.items.len(), 8);
    assert!(matches!(program.items[2], Stmt::Function(_)));
    assert!(matches!(program.items[3], Stmt::Class(_)));
    assert!(matches!(program.items[4], Stmt::For { .. }));
    assert!(matches!(program.items[5], Stmt::While { .. }));
    assert!(matches!(program.items[6], Stmt::Match { .. }));
    assert!(matches!(program.items[7], Stmt::Try { .. }));
}

#[test]
fn grammar_keeps_command_substitution_in_command_layer() {
    let stmt = one_stmt("echo \"today:$(date +%F)\"\n");
    let Stmt::Command { line, .. } = stmt else {
        panic!("expected command");
    };
    let stage = &line.items[0].pipeline.stages[0];
    let Arg::Word(word) = &stage.args[0] else {
        panic!("expected word");
    };
    assert!(word
        .parts
        .iter()
        .any(|p| matches!(p, WordPart::CmdSubst(_))));
}

#[test]
fn grammar_rejects_non_command_first_assignment_and_malformed_declaration_falls_back() {
    assert!(parse_program("let x = 1\n").is_err());
    // A malformed/incomplete declaration must roll back to a raw command line
    // instead of hard-failing, so the leading keyword cannot shadow an
    // identically named external command or shell builtin.
    for kw in ["type", "interface", "enum", "class", "function"] {
        let src = format!("{kw} foo\n");
        assert!(
            matches!(one_stmt(&src), Stmt::Command { .. }),
            "{} 应回退为命令",
            kw
        );
    }
}

#[test]
fn standalone_literals_and_numbers_dispatch_to_command() {
    // Statement-start standalone true/false/null and bare/negative numbers are
    // command invocations, not discarded expression statements.  Inside an
    // expression (`if true`, `let x false`) the expression parser still
    // produces Bool/Null literals.
    for src in ["true", "false", "null", "7z", "-5"] {
        assert!(
            matches!(one_stmt(&format!("{src}\n")), Stmt::Command { .. }),
            "{} 应进入命令分派",
            src
        );
    }
}

#[test]
fn grammar_rejects_break_outside_loop_and_unclosed_block() {
    assert!(parse_program("break\n").is_err());
    assert!(parse_program("if true { echo \"x\"\n").is_err());
}

#[test]
fn parser_recovers_to_report_multiple_lines() {
    let errors = parse_program("let x = 1\nlet y = 2\n").unwrap_err();
    assert!(
        errors.len() >= 2,
        "expected independent errors, got {:?}",
        errors
    );
    assert_ne!(errors[0].span.line, errors[1].span.line);
}

#[test]
fn structured_03_declarations_are_normalized_once_for_both_backends() {
    let src = r#"
type Age Int
interface Named { method name returns:Text }
interface Speaker extends Named { method speak words:Text returns:Text }
class Animal {
    field name Text
    constructor name:Text { set self.name name }
    method name returns:Text { return self.name }
}
class Dog extends Animal implements Speaker {
    method speak words:Text returns:Text { return words }
}
enum Color { Red Green }
function main {
    let age:Age 7
    let color Color.Red
}
"#;
    let program = parse_program(src).unwrap_or_else(|e| panic!("parse failed: {:?}", e));
    let Stmt::Class(dog) = &program.items[4] else {
        panic!("expected Dog")
    };
    assert_eq!(dog.extends.as_deref(), Some("Animal"));
    assert_eq!(dog.fields.len(), 1);
    assert_eq!(dog.methods.len(), 2);
    assert!(dog.constructor.is_some());
    let Stmt::Function(main) = &program.items[6] else {
        panic!("expected main")
    };
    let Stmt::Let { ty, .. } = &main.body.stmts[0] else {
        panic!("expected let")
    };
    assert_eq!(ty.as_deref(), Some("Int"));
}

#[test]
fn structured_03_rejects_bad_contracts_and_cycles() {
    let missing = "interface I { method run returns:Int }\nclass C implements I {}\n";
    assert!(parse_program(missing).is_err());
    let alias_cycle = "type A B\ntype B A\n";
    assert!(parse_program(alias_cycle).is_err());
    let class_cycle = "class A extends B {}\nclass B extends A {}\n";
    assert!(parse_program(class_cycle).is_err());
    assert!(parse_program("enum E { A A }\n").is_err());
}

#[test]
fn structured_03_keywords_remain_unmodified_linux_arguments() {
    let stmt = one_stmt("printf '%s\\n' interface enum type extends implements Foo.Bar\n");
    let Stmt::Command { line, .. } = stmt else {
        panic!("expected command")
    };
    let args = &line.items[0].pipeline.stages[0].args;
    let actual: Vec<String> = args
        .iter()
        .map(|a| match a {
            Arg::Word(w) => w.literal.clone().unwrap_or_default(),
            _ => String::new(),
        })
        .collect();
    assert_eq!(
        actual,
        vec![
            "%s\\n",
            "interface",
            "enum",
            "type",
            "extends",
            "implements",
            "Foo.Bar"
        ]
    );
}

#[test]
fn type_alias_falls_back_when_name_shadows_command() {
    // `type echo extra` must stay a raw command: `echo` shadows a builtin.
    let stmt = one_stmt("type echo extra\n");
    let Stmt::Command { line, .. } = stmt else {
        panic!("expected command, got {stmt:?}")
    };
    assert_eq!(line.items[0].pipeline.stages[0].name, "type");

    // A clean alias to a primitive type remains a declaration.
    let stmt = one_stmt("type Age Int\n");
    let Stmt::TypeAlias(d) = stmt else {
        panic!("expected type alias, got {stmt:?}")
    };
    assert_eq!(d.name, "Age");
    assert_eq!(d.target, "Int");
}

#[test]
fn standalone_assignment_is_empty_name_stage() {
    let stmt = one_stmt("X=hello\n");
    let Stmt::Command { line, .. } = stmt else {
        panic!("expected command, got {stmt:?}")
    };
    let stage = &line.items[0].pipeline.stages[0];
    assert_eq!(stage.name, "");
    assert_eq!(stage.env_prefix.len(), 1);
    assert_eq!(stage.env_prefix[0].name, "X");
}

#[test]
fn brace_var_expand_glues_to_adjacent_literal() {
    let stmt = one_stmt("printf '<%s>\n' a${UNSET_VAR_X}b\n");
    let Stmt::Command { line, .. } = stmt else {
        panic!("expected command, got {stmt:?}")
    };
    let args = &line.items[0].pipeline.stages[0].args;
    let Arg::Word(word) = &args[1] else {
        panic!("expected word arg")
    };
    // One argv joining the leading literal, the (empty) expansion and the trailing literal.
    assert_eq!(word.parts.len(), 3);
}

// The debug build keeps large per-frame debug metadata; the shared test
// thread's default stack cannot reach the 512-layer budget.  These tests run
// their parser body on a sized stack purely to exercise the recursion guard.
// The production acceptance (300 layers rc0, 600 layers rc2 on the default
// thread stack) is covered by the release CLI golden suite, not by this test
// thread's stack size.
fn run_on_test_stack<F, R>(f: F) -> R
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(f)
        .expect("spawn sized test thread")
        .join()
        .expect("join sized test thread")
}

#[test]
fn parse_depth_allows_300_nested_parentheses() {
    run_on_test_stack(|| {
        let src = format!("echo {}1{}\n", "(".repeat(300), ")".repeat(300));
        assert!(parse_program(&src).is_ok(), "300 层括号应在解析深度预算内");
    });
}

#[test]
fn parse_depth_rejects_600_nested_parentheses() {
    let errors = run_on_test_stack(|| {
        let src = format!("echo {}1{}\n", "(".repeat(600), ")".repeat(600));
        parse_program(&src).unwrap_err()
    });
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("嵌套过深（超过 512 层）")),
        "expected depth-limit diagnostic, got {:?}",
        errors
    );
}

#[test]
fn parse_depth_rejects_deeply_nested_blocks() {
    let errors = run_on_test_stack(|| {
        let mut src = String::from("function main {\n");
        for _ in 0..600 {
            src.push_str("if true {\n");
        }
        for _ in 0..600 {
            src.push_str("}\n");
        }
        src.push_str("}\n");
        parse_program(&src).unwrap_err()
    });
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("嵌套过深（超过 512 层）")),
        "expected depth-limit diagnostic, got {:?}",
        errors
    );
}

#[test]
fn parse_depth_rejects_deep_else_if_chain() {
    let errors = run_on_test_stack(|| {
        let mut src = String::from("if true { echo 1 }\n");
        for _ in 0..599 {
            src.push_str("else if true { echo 1 }\n");
        }
        parse_program(&src).unwrap_err()
    });
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("嵌套过深（超过 512 层）")),
        "expected depth-limit diagnostic, got {:?}",
        errors
    );
}

#[test]
fn long_binary_operator_chain_is_left_associative_loop() {
    // A long additive chain must parse as a loop, not per-term recursion.
    let src = format!(
        "let x {}",
        (0..600).map(|_| "1").collect::<Vec<_>>().join(" + ")
    );
    assert!(
        parse_program(&src).is_ok(),
        "long binary chain should parse"
    );
}

#[test]
fn parse_accepts_leading_utf8_bom() {
    // A leading BOM is editor metadata and must not break parsing; both the
    // program entry and the command-line fragment entry share this rule.
    let program = parse_program("\u{FEFF}let x 1\n").expect("BOM 开头的程序应解析成功");
    assert_eq!(program.items.len(), 1);
    assert!(parse_command_line_fragment("\u{FEFF}echo hi").is_ok());
}

#[test]
fn parse_rejects_nul_byte_in_program_and_fragment() {
    let errors = parse_program("let x 1\0\n").unwrap_err();
    assert!(
        errors.iter().any(|e| e.message == "源码包含 NUL 字节"),
        "expected NUL diagnostic, got {:?}",
        errors
    );
    let frag = parse_command_line_fragment("echo \0 hi");
    assert!(frag.is_err(), "命令替换片段中的 NUL 也应被拒绝");
}

#[test]
fn parse_reports_unsupported_super_async_generics_friendly() {
    let errors = parse_program("if super { echo \"x\" }\n").unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("当前版本尚不支持 super")),
        "expected super diagnostic, got {:?}",
        errors
    );

    let errors = parse_program("async function f {}\n").unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("当前版本尚不支持 async")),
        "expected async diagnostic, got {:?}",
        errors
    );

    let errors = parse_program("function f<T> {}\n").unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("当前版本尚不支持泛型")),
        "expected generic diagnostic, got {:?}",
        errors
    );
}
