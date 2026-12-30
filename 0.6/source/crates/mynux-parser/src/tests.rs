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
    let Expr::Binary(_, BinOp::Add, ref right, _) = expr else {
        panic!("multiplication must be below top-level addition");
    };
    assert!(matches!(**right, Expr::Binary(_, BinOp::Mul, _, _)));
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
fn standalone_bare_assignment_follows_posix_glued_vs_spaced_contract() {
    // ISS-P0-05 仲裁：孤立 glued `NAME=value` 保持 shell 变量赋值语义（env-only
    // 阶段，运行期 EnvAssign）；spaced `NAME = value` 是命令 `NAME` + argv
    // `=` `value`，二者在解析层都合法，不被解释成语言赋值、不静默绑 Text。
    let stmt = one_stmt("X=hello\n");
    let Stmt::Command { line, .. } = stmt else {
        panic!("expected command, got {stmt:?}")
    };
    let stage = &line.items[0].pipeline.stages[0];
    assert_eq!(stage.name, "");
    assert_eq!(stage.env_prefix.len(), 1);
    assert_eq!(stage.env_prefix[0].name, "X");

    let stmt = one_stmt("X = hello\n");
    let Stmt::Command { line, .. } = stmt else {
        panic!("expected command, got {stmt:?}")
    };
    let stage = &line.items[0].pipeline.stages[0];
    assert_eq!(stage.name, "X");
    let argv: Vec<String> = stage
        .args
        .iter()
        .map(|a| match a {
            Arg::Word(w) => w.literal.clone().unwrap_or_default(),
            _ => String::new(),
        })
        .collect();
    assert_eq!(argv, vec!["=", "hello"]);

    // An env prefix attached to a real command keeps the zero-rewrite form.
    let stmt = one_stmt("FOO=hello echo hi\n");
    let Stmt::Command { line, .. } = stmt else {
        panic!("expected command, got {stmt:?}")
    };
    let stage = &line.items[0].pipeline.stages[0];
    assert_eq!(stage.name, "echo");
    assert_eq!(stage.env_prefix.len(), 1);
    assert_eq!(stage.env_prefix[0].name, "FOO");
}

#[test]
fn keywords_cannot_be_bound_names_but_self_receiver_stays_valid() {
    for src in ["let if 1\n", "const true 1\n", "set if 1\n"] {
        let err = parse_program(src).unwrap_err();
        assert!(
            err.iter().any(|e| e.message.contains("关键字")),
            "{:?}",
            err
        );
    }
    // `self.name` member receiver is still legal after `set`.
    let stmt = one_stmt("set self.name 1\n");
    assert!(matches!(stmt, Stmt::Set { .. }));
}

#[test]
fn declaration_name_keyword_is_fatal_not_command_fallback() {
    // ISS-P0-06: a keyword in a declaration name position is a fatal grammar
    // error; it must not roll back to a raw Linux command line.
    for src in [
        "function if { return 1 }\n",
        "class if { field a Text }\n",
        "interface if { method m }\n",
        "enum if { A }\n",
        "type if Int\n",
    ] {
        let err = parse_program(src).unwrap_err();
        assert!(
            err.iter().any(|e| e.fatal && e.message.contains("关键字")),
            "{:?}",
            err
        );
    }
}

#[test]
fn glued_glob_and_path_words_stay_plain_argv() {
    // Glued glob/path/pattern words keep the zero-rewrite argv form; only a
    // space-separated bare arithmetic operator is rejected.
    let stmt = one_stmt("printf '%s\\n' *.rs /usr %s\n");
    let Stmt::Command { line, .. } = stmt else {
        panic!("expected command, got {stmt:?}")
    };
    let argv: Vec<String> = line.items[0].pipeline.stages[0]
        .args
        .iter()
        .map(|a| match a {
            Arg::Word(w) => w.literal.clone().unwrap_or_default(),
            _ => String::new(),
        })
        .collect();
    assert_eq!(argv, vec!["%s\\n", "*.rs", "/usr", "%s"]);
}

#[test]
fn let_bare_unknown_identifier_is_rejected_while_dotted_and_callable_stay() {
    // `let x hi` — a single bare unknown identifier is a grammar error.
    let err = parse_program("let x hi\n").unwrap_err();
    assert!(
        err.iter().any(|e| e.message.contains("既不是已声明变量")),
        "{:?}",
        err
    );
    // Dotted member parses as a member expression; a builtin-bearing command
    // pipeline keeps the fallback. Both must parse instead of rejecting.
    let _ = one_stmt("let xs collections.list\n");
    let _ = one_stmt("let x echo hi\n");
    // `let x` with no right-hand side stays the existing rc=2 contract.
    assert!(parse_program("let x\n").is_err());
}

#[test]
fn bare_star_operator_is_rejected_but_glued_glob_kept() {
    let err = parse_program("echo (1+2) * 3\n").unwrap_err();
    assert!(
        err.iter().any(|e| e.message.contains("裸运算符")),
        "{:?}",
        err
    );
    // Glued glob `*.rs` keeps the shell argv form.
    let stmt = one_stmt("echo tests/.tmp/*.rs\n");
    let Stmt::Command { line, .. } = stmt else {
        panic!("expected command");
    };
    let arg = &line.items[0].pipeline.stages[0].args[0];
    assert!(matches!(arg, Arg::Word(_)));
}

#[test]
fn static_check_flags_missing_return_and_literal_type_mismatch() {
    let missing = "function f returns:Int {\n    let x 1\n}\n";
    let prog = parse_program(missing).expect("parses");
    let diags = static_check_program(&prog);
    assert!(diags.iter().any(|d| d.kind == "缺少返回值"), "{:?}", diags);

    let mismatch = "function f returns:Text {\n    return 1\n}\n";
    let prog = parse_program(mismatch).expect("parses");
    let diags = static_check_program(&prog);
    assert!(
        diags.iter().any(|d| d.kind == "返回类型不符"),
        "{:?}",
        diags
    );

    // A matching literal and a plain variable are not statically rejected.
    let ok = "function f returns:Int {\n    return 1\n}\n";
    let prog = parse_program(ok).expect("parses");
    assert!(static_check_program(&prog).is_empty());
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

fn first_command_word(src: &str) -> Word {
    let stmt = one_stmt(src);
    let Stmt::Command { line, .. } = stmt else {
        panic!("expected command, got {stmt:?}")
    };
    let Arg::Word(word) = &line.items[0].pipeline.stages[0].args[0] else {
        panic!("expected word arg")
    };
    word.clone()
}

#[test]
fn double_quoted_braced_interpolation_expands_and_keeps_suffix() {
    let word = first_command_word("echo \"${name}\"\n");
    assert!(matches!(
        word.parts.as_slice(),
        [WordPart::Expand(VarRef { name, fields, .. })]
            if name == "name" && fields.is_empty()
    ));

    let word = first_command_word("echo \"pre${name}.txt-suffix\"\n");
    assert!(
        matches!(
            word.parts.as_slice(),
            [
                WordPart::Lit { text: pre, quoted: true },
                WordPart::Expand(VarRef { name, fields, .. }),
                WordPart::Lit { text: suffix, quoted: true },
            ] if pre == "pre" && name == "name" && fields.is_empty() && suffix == ".txt-suffix"
        ),
        "unexpected interpolation parts: {:?}",
        word.parts
    );
}

#[test]
fn double_quoted_index_interpolation_preserves_single_index_access() {
    for src in ["echo \"$xs[0]\"\n", "echo \"${xs}[0]\"\n"] {
        let word = first_command_word(src);
        assert!(
            matches!(
                word.parts.as_slice(),
                [WordPart::Index {
                    base: VarRef { name, fields, .. },
                    index,
                    extra,
                }] if name == "xs" && fields.is_empty() && extra.is_empty()
                    && matches!(index.as_ref(), Expr::Literal(Literal::Int(0), _))
            ),
            "unexpected interpolation parts for {src:?}: {:?}",
            word.parts
        );
    }
}

#[test]
fn chained_word_index_keeps_every_bracket() {
    // `$m[0][1]` used to stop after the first bracket and stringify the rest as
    // literal text (`[1, 2][1]`), a silent wrong value.
    for src in ["echo $m[0][1]\n", "echo \"$m[0][1]\"\n"] {
        let word = first_command_word(src);
        assert!(
            matches!(
                word.parts.as_slice(),
                [WordPart::Index {
                    base: VarRef { name, fields, .. },
                    index,
                    extra,
                }] if name == "m"
                    && fields.is_empty()
                    && matches!(index.as_ref(), Expr::Literal(Literal::Int(0), _))
                    && extra.len() == 1
                    && matches!(&extra[0], Expr::Literal(Literal::Int(1), _))
            ),
            "unexpected chained index parts for {src:?}: {:?}",
            word.parts
        );
    }
}

#[test]
fn expression_string_interpolates_like_a_command_argument() {
    // `let s "a${x}b"` stayed literal while `echo "a${x}b"` expanded.
    let program = parse_program("let s \"a${x}b\"\n").expect("parse");
    let Stmt::Let { value, .. } = &program.items[0] else {
        panic!("expected let statement");
    };
    let ValueSource::Expr(value) = value else {
        panic!("expected an expression value source");
    };
    let parts = match value {
        Expr::Interp(parts, _) => parts.clone(),
        other => panic!("expected Expr::Interp, got {other:?}"),
    };
    assert!(
        matches!(
            parts.as_slice(),
            [
                WordPart::Lit { text: a, .. },
                WordPart::Expand(v),
                WordPart::Lit { text: b, .. }
            ] if a == "a" && v.name == "x" && b == "b"
        ),
        "unexpected interpolation parts: {parts:?}"
    );
}

#[test]
fn expression_string_keeps_literal_dollar_and_robots_anchor() {
    // A `$` that does not start a name or positional must stay literal,
    // otherwise `"Disallow: /*.pdf$"` would turn its end anchor into a read.
    for src in ["let s \"cost $\"\n", "let s \"Disallow: /*.pdf$\"\n"] {
        let program = parse_program(src).expect("parse");
        let Stmt::Let { value, .. } = &program.items[0] else {
            panic!("expected let statement");
        };
        let ValueSource::Expr(value) = value else {
            panic!("expected an expression value source");
        };
        assert!(
            matches!(value, Expr::Literal(Literal::Text(_), _)),
            "expected a plain literal for {src:?}, got {value:?}"
        );
    }
}

#[test]
fn interpolation_closing_brace_ignores_quoted_braces() {
    let src = "function main {\n    let s \"v=${m['}']}\"\n    echo $s\n}\n";
    parse_program(src).expect("brace inside an index string must not close interpolation");
}

#[test]
fn expression_string_uses_shell_positional_syntax() {
    // Command arguments already treat `$5` as positional argument 5; the
    // expression string must use the same interpolation grammar.
    let program = parse_program("let s \"cost $5\"\n").expect("parse");
    let Stmt::Let { value, .. } = &program.items[0] else {
        panic!("expected let statement");
    };
    let ValueSource::Expr(value) = value else {
        panic!("expected an expression value source");
    };
    let parts = match value {
        Expr::Interp(parts, _) => parts,
        other => panic!("expected Expr::Interp, got {other:?}"),
    };
    assert!(
        matches!(
            parts.as_slice(),
            [
                WordPart::Lit { text: a, .. },
                WordPart::Expand(v)
            ] if a == "cost " && v.name == "5"
        ),
        "unexpected positional interpolation parts: {parts:?}"
    );
}

#[test]
fn double_quoted_dollar_variable_txt_suffix_is_literal() {
    let word = first_command_word("echo \"$name.txt\"\n");
    assert!(
        matches!(
            word.parts.as_slice(),
            [
                WordPart::Expand(VarRef { name, fields, .. }),
                WordPart::Lit { text, quoted: true },
            ] if name == "name" && fields.is_empty() && text == ".txt"
        ),
        "unexpected interpolation parts: {:?}",
        word.parts
    );
}

#[test]
fn parenthesized_dollar_variable_in_expression_reports_syntax_error() {
    let errors = parse_program("let result (1 + $x)\n").unwrap_err();
    assert!(
        errors.iter().any(|error| {
            error.message.contains("表达式里引用变量直接写") && error.message.contains("不要写 $x")
        }),
        "expected stable expression diagnostic, got {errors:?}"
    );
}

#[test]
fn adjacent_parenthesized_calls_are_rejected_with_separator_hint() {
    let errors = parse_program("function f x { return x }\nf(1) f(2)\n").unwrap_err();
    assert!(
        errors.iter().any(|error| {
            error.message.contains("括号调用后紧跟另一次括号调用")
                && error.message.contains("用 ';' 或换行分隔")
        }),
        "expected call-boundary diagnostic, got {errors:?}"
    );
}

#[test]
fn main_accepts_only_zero_args_or_one_list_arg_in_static_check() {
    for ty in ["Int", "Text", "Bool"] {
        let src = format!("function main a:{ty} {{ echo $a }}\n");
        let program = parse_program(&src).expect("main signature parses");
        let diagnostics = static_check_program(&program);
        assert!(
            diagnostics.iter().any(|diagnostic| {
                diagnostic.kind == "入口参数" && diagnostic.code() == "E1206"
            }),
            "main a:{ty} should be rejected, got {diagnostics:?}"
        );
    }

    let program = parse_program("function main args:List { echo args }\n")
        .expect("List main signature parses");
    assert!(
        !static_check_program(&program)
            .iter()
            .any(|diagnostic| diagnostic.kind == "入口参数"),
        "main args:List must stay valid"
    );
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

/// Run on a 1 MiB stack, matching the process main-thread default, so the
/// test exercises the iterative AST destructor rather than a large test
/// thread's slack (ISS-P0-02 long left-associative chain teardown).
fn run_on_main_size_stack<F, R>(f: F) -> R
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    std::thread::Builder::new()
        .stack_size(1 * 1024 * 1024)
        .spawn(f)
        .expect("spawn 1 MiB test thread")
        .join()
        .expect("join 1 MiB test thread")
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
fn long_additive_chain_drops_on_main_size_stack_without_overflow() {
    // ISS-P0-02: a 20k-term left-associative chain builds a deep left spine.
    // Parsing is a loop, and AST destruction must be iterative, so the whole
    // parse + drop cycle completes on a 1 MiB main-size stack without a stack
    // overflow.  This mirrors the `check` path's teardown on the default
    // thread stack.
    run_on_main_size_stack(|| {
        let n = 200_000;
        let src = format!(
            "let x {}",
            (1..=n)
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(" + ")
        );
        let program = parse_program(&src).expect("long additive chain parses");
        drop(program);
    });
}

#[test]
fn long_member_chain_drops_on_main_size_stack_without_overflow() {
    // Member access also forms a left spine; cover the Member arm of the
    // iterative destructor on the same main-size stack.
    run_on_main_size_stack(|| {
        let n = 200_000;
        let src = format!(
            "let x {}",
            (0..n).map(|_| "self.field").collect::<Vec<_>>().join(".")
        );
        let program = parse_program(&src).expect("long member chain parses");
        drop(program);
    });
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
fn parse_reports_unsupported_super_friendly() {
    let errors = parse_program("if super { echo \"x\" }\n").unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("super.方法(...)") && !e.message.contains("尚不支持 super")),
        "expected super diagnostic, got {:?}",
        errors
    );
}

#[test]
fn generic_function_class_and_call_parse_to_ast() {
    let src = "function id<T> x:T returns:T { return x }\nclass Box<T> { field value T }\nlet r id<Int>(1)\n";
    let prog = parse_program(src).expect("parses");
    let Stmt::Function(f) = &prog.items[0] else {
        panic!("function")
    };
    assert_eq!(f.type_params.len(), 1);
    assert_eq!(f.type_params[0].name, "T");
    assert_eq!(f.params[0].ty.as_deref(), Some("T"));

    let Stmt::Class(c) = &prog.items[1] else {
        panic!("class")
    };
    assert_eq!(c.type_params.len(), 1);
    assert_eq!(c.type_params[0].name, "T");

    let Stmt::Let { value, .. } = &prog.items[2] else {
        panic!("let")
    };
    let pipe = match value {
        ValueSource::Expr(Expr::InlineCommand(p, _)) => p,
        ValueSource::Command(p) => p,
        other => panic!("unexpected let value {other:?}"),
    };
    assert_eq!(pipe.stages[0].name, "id");
    assert_eq!(pipe.stages[0].type_args.len(), 1);
    assert_eq!(pipe.stages[0].type_args[0].name, "Int");
}

#[test]
fn generic_call_site_lt_is_distinguished_from_comparison() {
    // `f < T` remains a binary comparison, not a generic call list.
    let stmt = one_stmt("let x f < T\n");
    let Stmt::Let {
        value: ValueSource::Expr(expr),
        ..
    } = stmt
    else {
        panic!("expr let")
    };
    assert!(
        matches!(expr, Expr::Binary(_, BinOp::Lt, _, _)),
        "got {expr:?}"
    );
}

#[test]
fn async_function_flag_and_await_expression_parse() {
    let src = "async function f {\n    let x await g()\n    return x\n}\n";
    let prog = parse_program(src).expect("parses");
    let Stmt::Function(f) = &prog.items[0] else {
        panic!("function")
    };
    assert!(f.is_async, "async flag must be recorded");
    let Stmt::Let {
        value: ValueSource::Expr(expr),
        ..
    } = &f.body.stmts[0]
    else {
        panic!("let")
    };
    assert!(
        matches!(expr, Expr::Await(_, _)),
        "expected await expr, got {expr:?}"
    );
}

#[test]
fn await_outside_async_is_rejected_by_static_check() {
    let src = "function f {\n    return await g()\n}\n";
    let prog = parse_program(src).expect("parses");
    let diags = static_check_program(&prog);
    assert!(
        diags.iter().any(|d| d.kind == "await 上下文错误"),
        "{:?}",
        diags
    );
}

#[test]
fn async_nested_non_async_fn_does_not_inherit_async_context() {
    let src = "async function outer {\n    function inner { return await g() }\n}\n";
    let prog = parse_program(src).expect("parses");
    let diags = static_check_program(&prog);
    assert!(
        diags.iter().any(|d| d.kind == "await 上下文错误"),
        "{:?}",
        diags
    );
}

#[test]
fn generic_arity_mismatch_is_reported_by_static_check() {
    let src = "function id<T> x:T returns:T { return x }\nlet r id<Int, Float>(1)\n";
    let prog = parse_program(src).expect("parses");
    let diags = static_check_program(&prog);
    assert!(
        diags.iter().any(|d| d.kind == "类型实参个数不符"),
        "{:?}",
        diags
    );
}

#[test]
fn generic_unknown_type_parameter_is_reported() {
    let src = "function id<T> x:U returns:T { return x }\n";
    let prog = parse_program(src).expect("parses");
    let diags = static_check_program(&prog);
    assert!(
        diags.iter().any(|d| d.kind == "未知类型参数"),
        "{:?}",
        diags
    );
}

#[test]
fn generic_inference_conflict_is_reported() {
    let src = "function pair<T> a:T b:T { return a }\nfunction caller { return pair(1, \"x\") }\n";
    let prog = parse_program(src).expect("parses");
    let diags = static_check_program(&prog);
    assert!(
        diags.iter().any(|d| d.kind == "类型参数推断冲突"),
        "{:?}",
        diags
    );
}

#[test]
fn return_type_check_treats_interpolated_string_as_text() {
    let src = "function f returns:Int { let x 1\n return \"v=$x\" }\n";
    let prog = parse_program(src).expect("parses");
    let diags = static_check_program(&prog);
    assert!(
        diags
            .iter()
            .any(|d| d.kind == "返回类型不符" && d.message.contains("Text")),
        "插值字符串返回 Int 应触发 E1202 警告: {:?}",
        diags
    );
}

#[test]
fn generic_inference_treats_interpolated_string_as_text() {
    let src = "function pair<T> a:T b:T { return a }\nfunction caller { let x 1\n return pair(\"v=$x\", 1) }\n";
    let prog = parse_program(src).expect("parses");
    let diags = static_check_program(&prog);
    assert!(
        diags.iter().any(|d| d.kind == "类型参数推断冲突"),
        "插值字符串必须参与 Text/Int 冲突推断: {:?}",
        diags
    );
}

#[test]
fn async_and_await_are_not_declaration_names() {
    let err = parse_program("function async() {}\n").unwrap_err();
    assert!(err.iter().any(|e| e.message.contains("函数")), "{:?}", err);
}

#[test]
fn let_value_command_call_keeps_adjacent_parenthesized_arguments() {
    // Regression: a module-qualified shell call in the `let` value position
    // with several adjacent parenthesized argument groups must parse as a
    // command pipeline (0.4.0-era runtime test `gc_safe_point_preserves...`):
    //   let outer collections.list (collections.list 1 2) (collections.list 3 4)
    let stmt =
        one_stmt("let outer collections.list (collections.list 1 2) (collections.list 3 4)\n");
    let Stmt::Let {
        value: ValueSource::Command(pipe),
        ..
    } = stmt
    else {
        panic!("expected command pipeline let, got {stmt:?}");
    };
    let outer = &pipe.stages[0];
    assert_eq!(outer.name, "collections.list");
    assert_eq!(outer.args.len(), 2);

    let inner_words = |arg: &Arg| -> Vec<String> {
        let Arg::Expr(Expr::InlineCommand(inner, _)) = arg else {
            panic!("expected inline command argument, got {arg:?}");
        };
        inner.stages[0]
            .args
            .iter()
            .map(|a| match a {
                Arg::Word(w) => w.literal.clone().unwrap_or_default(),
                other => panic!("expected word arg, got {other:?}"),
            })
            .collect()
    };
    assert_eq!(inner_words(&outer.args[0]), vec!["1", "2"]);
    assert_eq!(inner_words(&outer.args[1]), vec!["3", "4"]);
}

#[test]
fn let_value_command_call_rejects_bare_unknown_and_keyword_name() {
    // The bare-unknown single-identifier and keyword-name contracts stay rc=2.
    let err = parse_program("let x hi\n").unwrap_err();
    assert!(
        err.iter().any(|e| e.message.contains("既不是已声明变量")),
        "{:?}",
        err
    );
    let err = parse_program("let if 1\n").unwrap_err();
    assert!(
        err.iter().any(|e| e.message.contains("关键字 'if'")),
        "{:?}",
        err
    );
}

// --- WP-FE M1: `extends` dotted module path ---
#[test]
fn class_extends_dotted_name_parses_to_ast() {
    for (src, expected) in [
        (
            "class Dog extends Animal {\n  field name Int\n}\n",
            Some("Animal"),
        ),
        (
            "class Dog extends utils.Base {\n  field name Int\n}\n",
            Some("utils.Base"),
        ),
        (
            "class Dog extends app.utils.Base {\n  field name Int\n}\n",
            Some("app.utils.Base"),
        ),
    ] {
        let prog = parse_program(src).expect("parse ok");
        let Stmt::Class(d) = &prog.items[0] else {
            panic!("class")
        };
        assert_eq!(d.extends.as_deref(), expected, "src={}", src);
        assert_eq!(d.fields.len(), 1, "field swallowed: {}", src);
        // A module-qualified / external parent must not raise a static diagnostic.
        assert!(
            static_check_program(&prog).is_empty(),
            "static diagnostics for {}: {:?}",
            src,
            static_check_program(&prog)
        );
    }
}

#[test]
fn class_extends_external_parent_is_not_rejected_front_end() {
    // A parent defined in another module (or not yet visible to this source) is
    // kept as an external qualified name; the front end must not flatten it,
    // reject it, or report an "undefined base class" diagnostic. Runtime module
    // resolution validates that the imported class exists.
    let src = "class D extends MissingBase {\n  field a Int\n}\n";
    let prog = parse_program(src).expect("external parent should not be rejected");
    let Stmt::Class(d) = &prog.items[0] else {
        panic!("class")
    };
    assert_eq!(d.extends.as_deref(), Some("MissingBase"));
    assert_eq!(d.fields.len(), 1);
    assert!(static_check_program(&prog).is_empty());
}

// --- WP-FE M2: generic class declarations and call-site ambiguity ---
#[test]
fn class_generic_pair_two_params_and_ctor_param_types_parse() {
    let src = "class Pair<K, V> {\n  field a K\n  field b V\n  constructor a:K b:V {\n    set self.a a\n    set self.b b\n  }\n}\n";
    let prog = parse_program(src).expect("pair class parses");
    let Stmt::Class(c) = &prog.items[0] else {
        panic!("class")
    };
    assert_eq!(c.type_params.len(), 2);
    assert_eq!(c.type_params[0].name, "K");
    assert_eq!(c.type_params[1].name, "V");
    assert_eq!(c.fields.len(), 2);
    assert_eq!(
        c.constructor.as_ref().unwrap().params[1].ty.as_deref(),
        Some("V")
    );
}

#[test]
fn generic_param_declaration_edges_rejected() {
    // Repeated type parameter, empty `<>` list, and a keyword parameter name
    // are parse errors.
    assert!(parse_program("class Box<T, T> { field x T }\n").is_err());
    assert!(parse_program("function f<> x:Int { return x }\n").is_err());
    assert!(parse_program("class Box<if> { field x Int }\n").is_err());
}

#[test]
fn comparison_expressions_not_misread_as_generic_call() {
    // `a < b and c > d` must stay a comparison expression.
    let stmt = one_stmt("let x a < b and c > d\n");
    let Stmt::Let {
        value: ValueSource::Expr(e),
        ..
    } = stmt
    else {
        panic!("expr let")
    };
    assert!(matches!(e, Expr::Binary(_, BinOp::And, _, _)), "got {e:?}");

    // No-space `id<5` rolls back to a comparison.
    let stmt = one_stmt("let x id<5\n");
    let Stmt::Let {
        value: ValueSource::Expr(e),
        ..
    } = stmt
    else {
        panic!("expr let")
    };
    assert!(matches!(e, Expr::Binary(_, BinOp::Lt, _, _)), "got {e:?}");

    // `f(a)<g(b)`: call result followed by `<` must not hang or misparse.
    let _ = one_stmt("let x f(a) < g(b)\n");
}

#[test]
fn class_generic_signature_unknown_type_param_reported() {
    // Field/method referencing the own type parameter T: clean.
    let ok = "class Box<T> {\n  field value T\n  method get returns:T { return self.value }\n}\n";
    let prog = parse_program(ok).expect("parses");
    assert!(
        static_check_program(&prog).is_empty(),
        "{:?}",
        static_check_program(&prog)
    );

    // Field referencing an undeclared type U: reported as 未知类型参数.
    let bad = "class Box<T> {\n  field value U\n}\n";
    let prog = parse_program(bad).expect("parses");
    let diags = static_check_program(&prog);
    assert!(
        diags.iter().any(|d| d.kind == "未知类型参数"),
        "{:?}",
        diags
    );
}

#[test]
fn deep_nested_and_comparison_inputs_do_not_hang() {
    // Within the 512-layer budget: 300 nested parens with a comparison parse OK.
    run_on_test_stack(|| {
        let src = format!("echo {}1 < 2{}\n", "(".repeat(300), ")".repeat(300));
        assert!(parse_program(&src).is_ok());
    });
    // Beyond the budget: the depth guard rejects quickly instead of backtracking.
    run_on_test_stack(|| {
        let src = format!("echo {}1 < 2{}\n", "(".repeat(2000), ")".repeat(2000));
        let _ = parse_program(&src);
    });
}

#[test]
fn windows_path_and_braced_index_command_words_parse() {
    assert!(parse_program("function main {\n  sub\\mytool.exe ARG\n}\n").is_ok());
    assert!(parse_program("function main {\n  \"sub\\\\mytool.exe\" ARG\n}\n").is_ok());
    assert!(
        parse_program("function main {\n  let xs (collections.list 10)\n  echo ${xs[0]}\n}\n")
            .is_ok()
    );
}

#[test]
fn glued_parenthesized_call_accepts_comma_arguments() {
    assert!(parse_program("function main {\n  f(1, 2)\n}\n").is_ok());
}

#[test]
fn parenthesized_expression_allows_comment_newline() {
    assert!(parse_program("function main {\n  echo (1 + 2 # comment\n  )\n}\n").is_ok());
}

#[test]
fn side_effect_builtin_cannot_be_an_implicit_expression() {
    let errors = parse_program("let x 1\necho (echo $x)\n").unwrap_err();
    assert!(
        errors.iter().any(|error| {
            error.message.contains("不能隐式执行有副作用的命令 'echo'")
                && error.message.contains("$(")
        }),
        "expected side-effect command diagnostic, got {errors:?}"
    );
}
