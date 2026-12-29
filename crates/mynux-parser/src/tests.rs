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
