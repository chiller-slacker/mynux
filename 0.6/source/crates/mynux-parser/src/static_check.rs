//! Front-end static contract checks for `check` mode (ISS-P0-03, wave-3; 0.6 wave-1).
//!
//! This pass only reports what the parser can determine without executing the
//! program:
//! * a declared return type with no terminating statement on any path
//!   (`return` / `exit` / `throw`), and a literal return value whose statically
//!   known type contradicts the declared return type;
//! * `await` appearing outside an `async function` body (the entry point `main`
//!   is the effective async entry, exactly as `run` executes it);
//! * undefined variables referenced from a command argument (`$name`);
//! * `main` declared with parameters;
//! * duplicate declarations in the same scope;
//! * generic call-site arity, unknown type parameters and same-param inference
//!   conflicts (see [`crate::generics`]).
//!
//! Type checks that require runtime values (variables, command results,
//! member accesses) stay with the runtime / VM / native backends.
//!
//! Every diagnostic carries a stable `E1xxx` code (see [`explain`]) so the CLI
//! can print a lookup key and `mynux explain <code>` can document the fix.

use std::collections::HashSet;

use mynux_ast::*;

use crate::generics;

/// Diagnostic severity.  `Error` fails `check` (rc=2); `Warning` is reported
/// but keeps rc=0, used for checks that `run` tolerates at runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug)]
pub struct StaticDiagnostic {
    pub span: Span,
    pub message: String,
    pub kind: &'static str,
    pub severity: Severity,
}

impl StaticDiagnostic {
    pub fn error(span: Span, message: String, kind: &'static str) -> Self {
        Self {
            span,
            message,
            kind,
            severity: Severity::Error,
        }
    }

    pub fn warning(span: Span, message: String, kind: &'static str) -> Self {
        Self {
            span,
            message,
            kind,
            severity: Severity::Warning,
        }
    }
}

impl StaticDiagnostic {
    /// Stable diagnostic code (`E1201`, ...) for `mynux explain`.
    pub fn code(&self) -> &'static str {
        code_for_kind(self.kind)
    }
}

/// Map a diagnostic kind to its stable lookup code.
pub fn code_for_kind(kind: &str) -> &'static str {
    match kind {
        "缺少返回值" => "E1201",
        "返回类型不符" => "E1202",
        "await 上下文错误" => "E1203",
        "未定义变量" => "E1204",
        "找不到模块" => "E1205",
        "入口参数" => "E1206",
        "重复声明" => "E1207",
        "常量重赋值" => "E1208",
        "类型实参个数不符" => "E1209",
        "未知类型参数" => "E1210",
        "类型参数推断冲突" => "E1211",
        "借用逃逸" => "E1212",
        "闭包捕获重赋值" => "E1213",
        _ => "E1999",
    }
}

/// `(标题, 一行修复建议)` for `mynux explain <code>`.
pub fn explain(code: &str) -> Option<(&'static str, &'static str)> {
    Some(match code {
        "E1201" => (
            "函数声明了返回类型，但函数体没有任何 return / exit / throw 终止语句",
            "补一条 return 语句，或删掉 returns:类型 标注；本检查只要求存在终止路径，不做完整可达性证明",
        ),
        "E1202" => (
            "return 的字面量类型与声明的返回类型不一致",
            "把返回值改成与 returns: 声明一致的类型，或修改返回类型标注",
        ),
        "E1203" => (
            "await 出现在非 async 函数体内",
            "把所在函数声明为 async function，或把 await 移到 async 函数（入口 main 天然允许 await）",
        ),
        "E1204" => (
            "命令参数或字符串插值里的 $name 引用了未声明的变量（运行时展开成空串；check 仅给警告）",
            "先用 let/const 声明该变量，或检查拼写；引用环境变量时使用全大写名字",
        ),
        "E1205" => (
            "import 的模块在项目源码树 / 主文件目录 / vendor 中都不存在",
            "检查模块路径拼写，或在对应目录创建 <模块>.mynux / <模块>/mod.mynux",
        ),
        "E1206" => (
            "入口函数 main 的参数只能是一个 List（脚本参数）",
            "删除 main 参数，或改为单个 args:List 来读取脚本命令行参数",
        ),
        "E1207" => (
            "同一作用域内重复声明了同名变量 / 函数 / 类",
            "改掉其中一个名字；需要遮蔽时改用内层作用域的新变量名",
        ),
        "E1208" => (
            "对 const 绑定执行 set（const 不可重新赋值，运行期会报错）",
            "把 const 改成 let，或删除该 set 语句",
        ),
        "E1209" => (
            "泛型调用的类型实参个数与声明不一致",
            "按声明的类型参数个数补齐或删掉多余的 <...> 实参",
        ),
        "E1210" => (
            "泛型签名里引用了既不是类型参数、也不是已知类型的名字",
            "改成已声明的类型参数名，或先声明对应的 class / interface / type",
        ),
        "E1211" => (
            "同一个类型参数在不同位置上被推断出互相冲突的字面量类型",
            "改为显式类型实参 <Int> 等，或让实参字面量类型保持一致",
        ),
        "E1212" => (
            "返回值引用了函数体内的局部变量，该引用可能逃逸出函数",
            "改成通过参数传入或返回新构造的值；确属标量按值返回时忽略此提示",
        ),
        "E1213" => (
            "闭包捕获的局部变量在闭包定义之后被重新赋值",
            "把重新赋值移到闭包定义之前，或在闭包内读取新的绑定",
        ),
        _ => return None,
    })
}

pub fn check_program(program: &Program) -> Vec<StaticDiagnostic> {
    check_program_with_imports(program, None)
}

/// Same as [`check_program`], but additionally verifies that every `import`
/// names a module the caller can actually resolve.  `module_exists` is supplied
/// by the caller (CLI knows the file system layout, the LSP server may pass
/// `None` and skip the check).
pub fn check_program_with_imports(
    program: &Program,
    module_exists: Option<&dyn Fn(&str) -> bool>,
) -> Vec<StaticDiagnostic> {
    let mut diags = Vec::new();
    for stmt in &program.items {
        walk_top(stmt, &mut diags);
    }
    diags.extend(check_declarations(program));
    diags.extend(check_undefined_vars(program));
    diags.extend(check_const_reassign(program));
    if let Some(exists) = module_exists {
        diags.extend(check_imports(program, exists));
    }
    diags.extend(generics::check_generics(program));
    dedupe(&mut diags);
    diags
}

fn check_imports(program: &Program, exists: &dyn Fn(&str) -> bool) -> Vec<StaticDiagnostic> {
    let mut diags = Vec::new();
    for stmt in &program.items {
        if let Stmt::Import { name, span } = stmt {
            if !exists(name) {
                diags.push(StaticDiagnostic::error(
                    *span,
                    format!(
                        "找不到模块 '{}'：项目源码树、主文件目录与 vendor 中都不存在",
                        name
                    ),
                    "找不到模块",
                ));
            }
        }
    }
    diags
}

/// `set <const-name>` anywhere the binding is visible: the runtime rejects it,
/// so `check` must too (previously only `--strict-borrow` reported it).
fn check_const_reassign(program: &Program) -> Vec<StaticDiagnostic> {
    let mut diags = Vec::new();
    let mut consts: Vec<String> = Vec::new();
    for stmt in &program.items {
        if let Stmt::Const { name, .. } = stmt {
            consts.push(name.clone());
        }
    }
    for stmt in &program.items {
        const_set_stmt(stmt, &consts, &mut diags);
    }
    diags
}

fn const_set_stmt(stmt: &Stmt, consts: &[String], diags: &mut Vec<StaticDiagnostic>) {
    match stmt {
        Stmt::Set {
            target: AssignTarget::Var(name, span),
            ..
        } => {
            if consts.iter().any(|c| c == name) {
                diags.push(StaticDiagnostic::error(
                    *span,
                    format!(
                        "对常量 '{}' 重新赋值（const 绑定不可变，运行期会报错）",
                        name
                    ),
                    "常量重赋值",
                ));
            }
        }
        Stmt::Function(f) => const_set_block(&f.body, consts, diags),
        Stmt::Class(c) => {
            if let Some(ctor) = &c.constructor {
                const_set_block(&ctor.body, consts, diags);
            }
            for m in &c.methods {
                const_set_block(&m.body, consts, diags);
            }
        }
        Stmt::If {
            then_block,
            else_block,
            ..
        } => {
            const_set_block(then_block, consts, diags);
            if let Some(eb) = else_block {
                const_set_block(eb, consts, diags);
            }
        }
        Stmt::For { body, .. } | Stmt::While { body, .. } => const_set_block(body, consts, diags),
        Stmt::Match { cases, default, .. } => {
            for c in cases {
                const_set_block(&c.body, consts, diags);
            }
            if let Some(d) = default {
                const_set_block(d, consts, diags);
            }
        }
        Stmt::Try {
            body, catch_block, ..
        } => {
            const_set_block(body, consts, diags);
            const_set_block(catch_block, consts, diags);
        }
        _ => {}
    }
}

fn const_set_block(block: &Block, consts: &[String], diags: &mut Vec<StaticDiagnostic>) {
    for stmt in &block.stmts {
        const_set_stmt(stmt, consts, diags);
    }
}

/// Drop repeated diagnostics that point at the same span with the same kind.
fn dedupe(diags: &mut Vec<StaticDiagnostic>) {
    let mut seen: HashSet<(usize, usize, u32, u32, &'static str)> = HashSet::new();
    diags.retain(|d| seen.insert((d.span.start, d.span.end, d.span.line, d.span.col, d.kind)));
}

fn walk_top(stmt: &Stmt, diags: &mut Vec<StaticDiagnostic>) {
    match stmt {
        // `main` is the effective async entry point: `run` executes its body in
        // the top-level (await-capable) context, so `await` inside `main` is
        // legal and must not be rejected here.
        Stmt::Function(f) => check_function(f, f.name == "main", diags),
        Stmt::Class(c) => {
            if let Some(ctor) = &c.constructor {
                check_block(&ctor.body, None, false, diags);
            }
            for m in &c.methods {
                check_method(m, &c.type_params, diags);
            }
        }
        // An interface member is a declaration, not an implementation: it has
        // no body and therefore no return contract to satisfy.
        Stmt::Interface(_) => {}
        _ => {}
    }
}

fn check_function(f: &FunctionDef, in_async: bool, diags: &mut Vec<StaticDiagnostic>) {
    // A nested function opens its own async context: its `await` permission is
    // decided by its own `is_async` flag, not by the enclosing function's.
    let async_ctx = f.is_async || in_async;
    if let Some(decl) = &f.returns {
        // A return type that names one of the function's own type parameters is
        // erased: any value satisfies it.
        let erased = f.type_params.iter().any(|p| &p.name == decl);
        // A body with no statements at all is a deliberate no-op (a stub used as
        // a JIT fallback fixture, a placeholder to be filled in).  There is
        // nothing there that could return, so reporting "missing return" would
        // be noise; a *non-empty* body that falls through is still an error.
        let empty_body = f.body.stmts.is_empty();
        if !erased && !empty_body && !has_terminator(&f.body) {
            diags.push(StaticDiagnostic::error(
                f.span,
                format!(
                    "函数 '{}' 声明返回 {}，但函数体缺少 return 语句",
                    f.name, decl
                ),
                "缺少返回值",
            ));
        }
    }
    check_block(&f.body, f.returns.as_deref(), async_ctx, diags);
}

/// Class methods inherit the class type parameters, which are erased.
fn check_method(f: &FunctionDef, class_params: &[GenericParam], diags: &mut Vec<StaticDiagnostic>) {
    let async_ctx = f.is_async;
    if let Some(decl) = &f.returns {
        let erased = f
            .type_params
            .iter()
            .chain(class_params.iter())
            .any(|p| &p.name == decl);
        if !erased && !has_terminator(&f.body) {
            diags.push(StaticDiagnostic::error(
                f.span,
                format!(
                    "方法 '{}' 声明返回 {}，但函数体缺少 return 语句",
                    f.name, decl
                ),
                "缺少返回值",
            ));
        }
    }
    check_block(&f.body, f.returns.as_deref(), async_ctx, diags);
}

fn check_block(
    block: &Block,
    decl: Option<&str>,
    async_ctx: bool,
    diags: &mut Vec<StaticDiagnostic>,
) {
    for stmt in &block.stmts {
        check_stmt(stmt, decl, async_ctx, diags);
    }
}

fn check_stmt(stmt: &Stmt, decl: Option<&str>, async_ctx: bool, diags: &mut Vec<StaticDiagnostic>) {
    match stmt {
        Stmt::Let { value, .. } => {
            if let ValueSource::Expr(expr) = value {
                check_expr(expr, async_ctx, diags);
            } else if let ValueSource::Command(pipe) = value {
                check_pipeline(pipe, async_ctx, diags);
            }
        }
        Stmt::Const { value, .. } => check_expr(value, async_ctx, diags),
        Stmt::Set { value, .. } => check_expr(value, async_ctx, diags),
        Stmt::Return { value, .. } => {
            if let Some(expr) = value {
                check_expr(expr, async_ctx, diags);
                if let Some(decl) = decl {
                    if let Some(actual) = literal_type(expr) {
                        if !compatible(decl, actual) {
                            // Reported as a warning: a literal type mismatch is
                            // a runtime TypeError that a `try/catch` may
                            // legitimately handle, so `check` must not fail a
                            // program `run` accepts.
                            diags.push(StaticDiagnostic::warning(
                                expr.span(),
                                format!("声明 {}，实际为 {}", decl, actual),
                                "返回类型不符",
                            ));
                        }
                    }
                }
            }
        }
        Stmt::If {
            cond,
            then_block,
            else_block,
            ..
        } => {
            check_expr(cond, async_ctx, diags);
            check_block(then_block, decl, async_ctx, diags);
            if let Some(eb) = else_block {
                check_block(eb, decl, async_ctx, diags);
            }
        }
        Stmt::For { iter, body, .. } => {
            check_expr(iter, async_ctx, diags);
            check_block(body, decl, async_ctx, diags);
        }
        Stmt::While { cond, body, .. } => {
            check_expr(cond, async_ctx, diags);
            check_block(body, decl, async_ctx, diags);
        }
        Stmt::Match {
            subject,
            cases,
            default,
            ..
        } => {
            check_expr(subject, async_ctx, diags);
            for c in cases {
                check_expr(&c.pattern, async_ctx, diags);
                check_block(&c.body, decl, async_ctx, diags);
            }
            if let Some(d) = default {
                check_block(d, decl, async_ctx, diags);
            }
        }
        Stmt::Try {
            body, catch_block, ..
        } => {
            check_block(body, decl, async_ctx, diags);
            check_block(catch_block, decl, async_ctx, diags);
        }
        Stmt::Throw { value, .. } => check_expr(value, async_ctx, diags),
        Stmt::Expr { expr, .. } => check_expr(expr, async_ctx, diags),
        Stmt::Command { line, .. } => {
            for item in &line.items {
                check_pipeline(&item.pipeline, async_ctx, diags);
            }
        }
        Stmt::Function(f) => check_function(f, false, diags),
        Stmt::Class(c) => {
            if let Some(ctor) = &c.constructor {
                check_block(&ctor.body, decl, false, diags);
            }
            for m in &c.methods {
                check_method(m, &c.type_params, diags);
            }
        }
        _ => {}
    }
}

/// Check an expression for `await` misuse and descend into embedded pipelines
/// / command stages.
///
/// Uses an explicit worklist: a left-deep operator chain can hold ~200k nodes,
/// so a recursive descent would overflow the Rust stack (same rule as the
/// parser's iterative teardown and `generics::check_expr_calls`).
fn check_expr(expr: &Expr, async_ctx: bool, diags: &mut Vec<StaticDiagnostic>) {
    let mut stack: Vec<&Expr> = vec![expr];
    while let Some(e) = stack.pop() {
        match e {
            Expr::Await(inner, span) => {
                if !async_ctx {
                    diags.push(StaticDiagnostic::error(
                        *span,
                        "await 只能出现在 async 函数体内（入口 main 除外）".to_string(),
                        "await 上下文错误",
                    ));
                }
                stack.push(inner);
            }
            Expr::Member(base, _, _) => stack.push(base),
            Expr::Index(base, idx, _) => {
                stack.push(base);
                stack.push(idx);
            }
            Expr::Unary(_, inner, _) => stack.push(inner),
            Expr::Binary(left, _, right, _) => {
                stack.push(left);
                stack.push(right);
            }
            Expr::CommandSubst(line, _) => {
                for item in &line.items {
                    check_pipeline(&item.pipeline, async_ctx, diags);
                }
            }
            Expr::CommandExpr(pipe, _) | Expr::InlineCommand(pipe, _) => {
                check_pipeline(pipe, async_ctx, diags);
            }
            Expr::Interp(parts, _) => check_word_exprs(parts, async_ctx, diags),
            _ => {}
        }
    }
}

fn check_word_exprs(parts: &[WordPart], async_ctx: bool, diags: &mut Vec<StaticDiagnostic>) {
    for part in parts {
        match part {
            WordPart::CmdSubst(line) => {
                for item in &line.items {
                    check_pipeline(&item.pipeline, async_ctx, diags);
                }
            }
            WordPart::Index {
                base: _,
                index,
                extra,
            } => {
                check_expr(index, async_ctx, diags);
                for step in extra {
                    check_expr(step, async_ctx, diags);
                }
            }
            WordPart::Expand(_) | WordPart::Lit { .. } => {}
        }
    }
}

fn check_pipeline(pipe: &Pipeline, async_ctx: bool, diags: &mut Vec<StaticDiagnostic>) {
    for stage in &pipe.stages {
        for arg in &stage.args {
            match arg {
                Arg::Expr(e) => check_expr(e, async_ctx, diags),
                Arg::Word(w) => check_word_exprs(&w.parts, async_ctx, diags),
                Arg::Spread(e) => check_expr(e, async_ctx, diags),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// terminator search (conservative reachability)
// ---------------------------------------------------------------------------

/// True when the block contains any terminating statement anywhere: `return`,
/// `throw`, or an `exit` command.  Deliberately conservative — a single
/// terminator on any path satisfies the declared return contract, so `check`
/// never reports a false "missing return".
fn has_terminator(block: &Block) -> bool {
    block.stmts.iter().any(stmt_terminates)
}

fn stmt_terminates(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Return { .. } | Stmt::Throw { .. } => true,
        Stmt::Command { line, .. } => line.items.iter().any(|item| {
            item.pipeline
                .stages
                .first()
                .map(|s| s.name == "exit")
                .unwrap_or(false)
        }),
        Stmt::If {
            then_block,
            else_block,
            ..
        } => {
            has_terminator(then_block)
                || else_block
                    .as_ref()
                    .map(|b| has_terminator(b))
                    .unwrap_or(false)
        }
        Stmt::For { body, .. } | Stmt::While { body, .. } => has_terminator(body),
        Stmt::Match { cases, default, .. } => {
            cases.iter().any(|c| has_terminator(&c.body))
                || default.as_ref().map(|b| has_terminator(b)).unwrap_or(false)
        }
        Stmt::Try {
            body, catch_block, ..
        } => has_terminator(body) || has_terminator(catch_block),
        Stmt::Expr { expr, .. } => expr_terminates(expr),
        Stmt::Let { value, .. } => match value {
            ValueSource::Expr(e) => expr_terminates(e),
            ValueSource::Command(pipe) => pipe
                .stages
                .first()
                .map(|s| s.name == "exit")
                .unwrap_or(false),
        },
        Stmt::Function(f) => has_terminator(&f.body),
        Stmt::Class(c) => c.methods.iter().any(|m| has_terminator(&m.body)),
        _ => false,
    }
}

fn expr_terminates(expr: &Expr) -> bool {
    match expr {
        Expr::InlineCommand(pipe, _) => pipe
            .stages
            .first()
            .map(|s| s.name == "exit")
            .unwrap_or(false),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// entry-point / duplicate declaration checks
// ---------------------------------------------------------------------------

fn check_declarations(program: &Program) -> Vec<StaticDiagnostic> {
    let mut diags = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for stmt in &program.items {
        match stmt {
            Stmt::Function(f) => {
                // The tree and VM entry points supply script argv as one List;
                // other parameter types are not a safe main signature. Native
                // also rejects parameterized entries, but check must at least
                // reject signatures that run would bind to the wrong value type.
                let valid_main_params = f.params.is_empty()
                    || (f.params.len() == 1 && f.params[0].ty.as_deref() == Some("List"));
                if f.name == "main" && !valid_main_params {
                    diags.push(StaticDiagnostic::error(
                        f.span,
                        format!(
                            "入口函数 main 只能不带参数或声明一个 List 参数，实际声明了 {} 个参数",
                            f.params.len()
                        ),
                        "入口参数",
                    ));
                }
                note_duplicate("函数", &f.name, f.span, &mut seen, &mut diags);
            }
            Stmt::Class(c) => note_duplicate("类", &c.name, c.span, &mut seen, &mut diags),
            Stmt::Enum(e) => note_duplicate("枚举", &e.name, e.span, &mut seen, &mut diags),
            Stmt::TypeAlias(a) => note_duplicate("类型", &a.name, a.span, &mut seen, &mut diags),
            Stmt::Let { name, span, .. } => {
                note_duplicate("变量", name, *span, &mut seen, &mut diags)
            }
            Stmt::Const { name, span, .. } => {
                note_duplicate("常量", name, *span, &mut seen, &mut diags)
            }
            _ => {}
        }
    }
    diags.extend(check_block_duplicates(program));
    diags
}

fn note_duplicate(
    what: &str,
    name: &str,
    span: Span,
    seen: &mut HashSet<String>,
    diags: &mut Vec<StaticDiagnostic>,
) {
    if !seen.insert(name.to_string()) {
        diags.push(StaticDiagnostic::error(
            span,
            format!("{} '{}' 重复声明（同一作用域内已存在同名绑定）", what, name),
            "重复声明",
        ));
    }
}

/// Duplicate `let`/`const` in the same block (nested blocks get their own set).
fn check_block_duplicates(program: &Program) -> Vec<StaticDiagnostic> {
    let mut diags = Vec::new();
    for stmt in &program.items {
        block_duplicates_stmt(stmt, &mut diags);
    }
    diags
}

fn block_duplicates_stmt(stmt: &Stmt, diags: &mut Vec<StaticDiagnostic>) {
    match stmt {
        Stmt::Function(f) => block_duplicates(&f.body, diags),
        Stmt::Class(c) => {
            if let Some(ctor) = &c.constructor {
                block_duplicates(&ctor.body, diags);
            }
            for m in &c.methods {
                block_duplicates(&m.body, diags);
            }
        }
        Stmt::If {
            then_block,
            else_block,
            ..
        } => {
            block_duplicates(then_block, diags);
            if let Some(eb) = else_block {
                block_duplicates(eb, diags);
            }
        }
        Stmt::For { body, .. } | Stmt::While { body, .. } => block_duplicates(body, diags),
        Stmt::Match { cases, default, .. } => {
            for c in cases {
                block_duplicates(&c.body, diags);
            }
            if let Some(d) = default {
                block_duplicates(d, diags);
            }
        }
        Stmt::Try {
            body, catch_block, ..
        } => {
            block_duplicates(body, diags);
            block_duplicates(catch_block, diags);
        }
        _ => {}
    }
}

fn block_duplicates(block: &Block, diags: &mut Vec<StaticDiagnostic>) {
    let mut seen: HashSet<String> = HashSet::new();
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { name, span, .. } => note_local_duplicate(name, *span, &mut seen, diags),
            Stmt::Const { name, span, .. } => note_local_duplicate(name, *span, &mut seen, diags),
            _ => {}
        }
        block_duplicates_stmt(stmt, diags);
    }
}

fn note_local_duplicate(
    name: &str,
    span: Span,
    seen: &mut HashSet<String>,
    diags: &mut Vec<StaticDiagnostic>,
) {
    if !seen.insert(name.to_string()) {
        diags.push(StaticDiagnostic::error(
            span,
            format!("变量 '{}' 重复声明（同一作用域内已存在同名绑定）", name),
            "重复声明",
        ));
    }
}

// ---------------------------------------------------------------------------
// undefined command-argument variables
// ---------------------------------------------------------------------------

/// All-caps names are treated as environment variables (`$HOME`, `$PATH`) and
/// are never reported: the runtime falls back to the process environment for
/// them, so a static error would be a false positive.
fn looks_like_env_var(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

struct NameScopes {
    stack: Vec<HashSet<String>>,
    /// Function / class / enum / interface / alias / import names visible to the
    /// whole program (dotted `$Module.member` reads are resolved at runtime).
    globals: HashSet<String>,
}

impl NameScopes {
    fn new(program: &Program) -> Self {
        let mut globals = HashSet::new();
        for stmt in &program.items {
            match stmt {
                Stmt::Function(f) => {
                    globals.insert(f.name.clone());
                }
                Stmt::Class(c) => {
                    globals.insert(c.name.clone());
                }
                Stmt::Interface(i) => {
                    globals.insert(i.name.clone());
                }
                Stmt::Enum(e) => {
                    globals.insert(e.name.clone());
                }
                Stmt::TypeAlias(a) => {
                    globals.insert(a.name.clone());
                }
                Stmt::Import { name, .. } => {
                    globals.insert(name.rsplit('.').next().unwrap_or(name).to_string());
                }
                _ => {}
            }
        }
        Self {
            stack: vec![HashSet::new()],
            globals,
        }
    }

    fn push(&mut self) {
        self.stack.push(HashSet::new());
    }

    fn pop(&mut self) {
        if self.stack.len() > 1 {
            self.stack.pop();
        }
    }

    fn declare(&mut self, name: &str) {
        if let Some(scope) = self.stack.last_mut() {
            scope.insert(name.to_string());
        }
    }

    fn is_defined(&self, name: &str) -> bool {
        self.stack.iter().any(|s| s.contains(name)) || self.globals.contains(name)
    }
}

fn check_undefined_vars(program: &Program) -> Vec<StaticDiagnostic> {
    let mut scopes = NameScopes::new(program);
    let mut diags = Vec::new();
    for stmt in &program.items {
        vars_stmt(stmt, &mut scopes, &mut diags);
    }
    diags
}

fn vars_block(block: &Block, scopes: &mut NameScopes, diags: &mut Vec<StaticDiagnostic>) {
    scopes.push();
    for stmt in &block.stmts {
        vars_stmt(stmt, scopes, diags);
    }
    scopes.pop();
}

fn vars_stmt(stmt: &Stmt, scopes: &mut NameScopes, diags: &mut Vec<StaticDiagnostic>) {
    match stmt {
        Stmt::Let { name, value, .. } => {
            match value {
                ValueSource::Expr(e) => vars_expr(e, scopes, diags),
                ValueSource::Command(pipe) => vars_pipeline(pipe, scopes, diags),
            }
            scopes.declare(name);
        }
        Stmt::Const { name, value, .. } => {
            vars_expr(value, scopes, diags);
            scopes.declare(name);
        }
        Stmt::Set { target, value, .. } => {
            if let AssignTarget::Member(base, _, _) = target {
                vars_expr(base, scopes, diags);
            }
            vars_expr(value, scopes, diags);
        }
        Stmt::Return { value, .. } => {
            if let Some(e) = value {
                vars_expr(e, scopes, diags);
            }
        }
        Stmt::Throw { value, .. } => vars_expr(value, scopes, diags),
        Stmt::If {
            cond,
            then_block,
            else_block,
            ..
        } => {
            vars_expr(cond, scopes, diags);
            vars_block(then_block, scopes, diags);
            if let Some(eb) = else_block {
                vars_block(eb, scopes, diags);
            }
        }
        Stmt::For {
            var, iter, body, ..
        } => {
            vars_expr(iter, scopes, diags);
            scopes.push();
            scopes.declare(var);
            for s in &body.stmts {
                vars_stmt(s, scopes, diags);
            }
            scopes.pop();
        }
        Stmt::While { cond, body, .. } => {
            vars_expr(cond, scopes, diags);
            vars_block(body, scopes, diags);
        }
        Stmt::Match {
            subject,
            cases,
            default,
            ..
        } => {
            vars_expr(subject, scopes, diags);
            for c in cases {
                scopes.push();
                for b in &c.bindings {
                    scopes.declare(b);
                }
                // `case Result.Ok(n)` lowers to an inline-command stage whose
                // argument identifiers are the payload bindings (see the
                // runtime's `decode_enum_pattern`).
                for b in pattern_bindings(&c.pattern) {
                    scopes.declare(&b);
                }
                for s in &c.body.stmts {
                    vars_stmt(s, scopes, diags);
                }
                scopes.pop();
            }
            if let Some(d) = default {
                vars_block(d, scopes, diags);
            }
        }
        Stmt::Try {
            body,
            catch_var,
            catch_block,
            ..
        } => {
            vars_block(body, scopes, diags);
            scopes.push();
            scopes.declare(catch_var);
            for s in &catch_block.stmts {
                vars_stmt(s, scopes, diags);
            }
            scopes.pop();
        }
        Stmt::Function(f) => {
            // A nested `function add ...` binds `add` in the enclosing scope,
            // so `collections.list $add` is a legal reference to it.
            scopes.declare(&f.name);
            scopes.push();
            for p in &f.params {
                scopes.declare(&p.name);
            }
            for s in &f.body.stmts {
                vars_stmt(s, scopes, diags);
            }
            scopes.pop();
        }
        Stmt::Class(c) => {
            scopes.declare(&c.name);
            if let Some(ctor) = &c.constructor {
                scopes.push();
                scopes.declare("self");
                for p in &ctor.params {
                    scopes.declare(&p.name);
                }
                for s in &ctor.body.stmts {
                    vars_stmt(s, scopes, diags);
                }
                scopes.pop();
            }
            for m in &c.methods {
                scopes.push();
                scopes.declare("self");
                for p in &m.params {
                    scopes.declare(&p.name);
                }
                for s in &m.body.stmts {
                    vars_stmt(s, scopes, diags);
                }
                scopes.pop();
            }
        }
        Stmt::Expr { expr, .. } => vars_expr(expr, scopes, diags),
        Stmt::Command { line, .. } => vars_line(line, scopes, diags),
        _ => {}
    }
}

fn vars_expr(expr: &Expr, scopes: &mut NameScopes, diags: &mut Vec<StaticDiagnostic>) {
    // Explicit worklist for the same reason as `check_expr`: a 200k-node
    // left-deep chain must not recurse.
    let mut stack: Vec<&Expr> = vec![expr];
    while let Some(e) = stack.pop() {
        match e {
            Expr::Member(base, _, _) => stack.push(base),
            Expr::Index(base, idx, _) => {
                stack.push(base);
                stack.push(idx);
            }
            Expr::Unary(_, inner, _) => stack.push(inner),
            Expr::Binary(l, _, r, _) => {
                stack.push(l);
                stack.push(r);
            }
            Expr::Await(inner, _) => stack.push(inner),
            Expr::Interp(parts, _) => vars_word_parts(parts, scopes, diags, true),
            Expr::CommandSubst(line, _) => vars_line(line, scopes, diags),
            Expr::CommandExpr(pipe, _) | Expr::InlineCommand(pipe, _) => {
                vars_pipeline(pipe, scopes, diags)
            }
            _ => {}
        }
    }
}

fn vars_word_parts(
    parts: &[WordPart],
    scopes: &mut NameScopes,
    diags: &mut Vec<StaticDiagnostic>,
    report: bool,
) {
    for part in parts {
        match part {
            WordPart::Expand(vref) => {
                if report {
                    report_undefined(vref, scopes, diags);
                }
            }
            WordPart::CmdSubst(line) => vars_line(line, scopes, diags),
            WordPart::Index { base, index, extra } => {
                if report {
                    report_undefined(base, scopes, diags);
                }
                vars_expr(index, scopes, diags);
                for e in extra {
                    vars_expr(e, scopes, diags);
                }
            }
            WordPart::Lit { .. } => {}
        }
    }
}

fn vars_line(line: &CommandLine, scopes: &mut NameScopes, diags: &mut Vec<StaticDiagnostic>) {
    for item in &line.items {
        vars_pipeline(&item.pipeline, scopes, diags);
    }
}

fn vars_pipeline(pipe: &Pipeline, scopes: &mut NameScopes, diags: &mut Vec<StaticDiagnostic>) {
    for stage in &pipe.stages {
        // `read <name>` defines the variable it reads into, exactly like the
        // runtime builtin does; without this every subsequent `$name` would be
        // reported as undefined.
        if stage.name == "read" && stage.args.len() == 1 {
            if let Arg::Word(w) = &stage.args[0] {
                if let Some(ident) = &w.bare_ident {
                    scopes.declare(ident);
                } else if let Some(lit) = &w.literal {
                    if !lit.is_empty() {
                        scopes.declare(lit);
                    }
                }
            }
        }
        vars_args(&stage.args, scopes, diags, true);
        for r in &stage.redirects {
            let arg = match r {
                Redirect::Out(a, _)
                | Redirect::Append(a, _)
                | Redirect::In(a, _)
                | Redirect::Err(a, _)
                | Redirect::ErrAppend(a, _) => Some(a),
                Redirect::ErrToOut(_) => None,
            };
            if let Some(a) = arg {
                vars_args(std::slice::from_ref(a), scopes, diags, false);
            }
        }
        for e in &stage.env_prefix {
            // Only a standalone `x=1` binding persists into later statements
            // (`x=1` parses as a nameless stage).  A command-scoped prefix such
            // as `x=1 echo hi` never defines `$x` in the script scope, so it
            // must not suppress E1204 there.
            if stage.name.is_empty() && !e.name.is_empty() {
                scopes.declare(e.name.as_str());
            }
            vars_args(std::slice::from_ref(&e.value), scopes, diags, false);
        }
    }
}

fn vars_args(
    args: &[Arg],
    scopes: &mut NameScopes,
    diags: &mut Vec<StaticDiagnostic>,
    report: bool,
) {
    for arg in args {
        match arg {
            Arg::Expr(e) | Arg::Spread(e) => vars_expr(e, scopes, diags),
            Arg::Word(w) => vars_word_parts(&w.parts, scopes, diags, report),
        }
    }
}

fn report_undefined(vref: &VarRef, scopes: &NameScopes, diags: &mut Vec<StaticDiagnostic>) {
    if vref.is_status || vref.name == "?" {
        return;
    }
    // `$0`..`$9`, `$@`, `$#` and `$args` are provided by the runtime from the
    // script invocation, so they are defined without a `let`.
    if is_shell_provided(&vref.name) {
        return;
    }
    if scopes.is_defined(&vref.name) || looks_like_env_var(&vref.name) {
        return;
    }
    // Warning, not error: the runtime deliberately expands an undeclared
    // command-argument variable to the empty string (shell semantics, documented
    // as E1204).  Reporting it as an error made `check` exit 2 on programs that
    // `run` executes successfully, which is exactly the check/run divergence the
    // 0.6 line set out to remove.  The hint stays so the typo is still visible.
    diags.push(StaticDiagnostic::warning(
        vref.span,
        format!(
            "命令参数或字符串插值里的 ${} 引用了未声明变量（运行时展开为空串，通常是拼写错误）",
            vref.name
        ),
        "未定义变量",
    ));
}

/// Names the runtime supplies for every script: shell positional parameters and
/// the read-only argv list.
fn is_shell_provided(name: &str) -> bool {
    matches!(
        name,
        "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "@" | "#" | "args"
    )
}

/// Payload binding identifiers carried by an enum payload pattern lowered to an
/// inline-command stage (`Result.Ok(n)` -> stage `Result.Ok` with arg `n`).
fn pattern_bindings(expr: &Expr) -> Vec<String> {
    let mut out = Vec::new();
    if let Expr::InlineCommand(pipe, _) = expr {
        if pipe.stages.len() == 1 {
            for arg in &pipe.stages[0].args {
                if let Arg::Expr(Expr::Var(n, _)) = arg {
                    out.push(n.clone());
                }
            }
        }
    }
    out
}

fn literal_type(expr: &Expr) -> Option<&'static str> {
    match expr {
        Expr::Literal(l, _) => Some(match l {
            Literal::Null => "Null",
            Literal::Bool(_) => "Bool",
            Literal::Int(_) => "Int",
            Literal::Float(_) => "Float",
            Literal::Text(_) => "Text",
        }),
        Expr::Interp(_, _) => Some("Text"),
        _ => None,
    }
}

fn compatible(decl: &str, actual: &str) -> bool {
    matches!(decl, "Any" | "Object") || decl == actual
}
