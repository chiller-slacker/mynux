//! Conservative intraprocedural borrow / ownership diagnostics (wave-3 strict
//! mode).
//!
//! Mynux values are shared references and the AST has no explicit reference or
//! borrow syntax.  This module reports only the decidable patterns the AST
//! expresses:
//!
//! * **常量重赋值** — a `set` writing to a name bound by `const`.
//! * **借用逃逸** — a `return` expression that directly references a
//!   body-local variable which is not a parameter, loop binding or declared
//!   function / class / interface name.
//! * **闭包捕获后重赋值** — a nested function captures an enclosing local,
//!   and that local is later reassigned in the enclosing scope after the
//!   closure definition.
//!
//! The check is read-only, deterministic and has zero runtime overhead.  It is
//! off by default; the CLI `--strict-borrow` flag (D3 wiring) calls
//! [`borrow_check`].  Aliasing / move tracking beyond these decidable rules is
//! deferred until an explicit borrow annotation surface exists in the language.

use mynux_ast::*;

#[derive(Clone, Debug)]
pub struct BorrowDiagnostic {
    pub span: Span,
    pub message: String,
    pub kind: &'static str,
}

/// Names that are never treated as user-owned locals.
const IGNORED_VARS: &[&str] = &[
    "self", "super", "status", "last_job", "true", "false", "null",
];

#[derive(Default)]
struct KnownNames {
    fns: Vec<String>,
    classes: Vec<String>,
    interfaces: Vec<String>,
    consts: Vec<String>,
    /// Locals bound to a scalar value: copied on return, never escape.
    scalar_locals: Vec<String>,
}

pub fn borrow_check(program: &Program) -> Vec<BorrowDiagnostic> {
    let mut known = KnownNames::default();
    for stmt in &program.items {
        collect_top(stmt, &mut known);
    }
    let mut diags = Vec::new();
    for stmt in &program.items {
        walk_top(stmt, &known, &mut diags);
    }
    diags
}

// ---------------------------------------------------------------------------
// declaration collection
// ---------------------------------------------------------------------------

fn collect_top(stmt: &Stmt, known: &mut KnownNames) {
    match stmt {
        Stmt::Function(f) => {
            known.fns.push(f.name.clone());
            collect_block_decls(&f.body, known);
        }
        Stmt::Class(c) => {
            known.classes.push(c.name.clone());
            if let Some(ctor) = &c.constructor {
                collect_block_decls(&ctor.body, known);
            }
            for m in &c.methods {
                collect_block_decls(&m.body, known);
            }
        }
        Stmt::Interface(i) => {
            known.interfaces.push(i.name.clone());
        }
        Stmt::Const { name, .. } => known.consts.push(name.clone()),
        Stmt::If {
            then_block,
            else_block,
            ..
        } => {
            collect_block_decls(then_block, known);
            if let Some(eb) = else_block {
                collect_block_decls(eb, known);
            }
        }
        Stmt::For { body, .. } | Stmt::While { body, .. } => collect_block_decls(body, known),
        Stmt::Match { cases, default, .. } => {
            for c in cases {
                collect_block_decls(&c.body, known);
            }
            if let Some(d) = default {
                collect_block_decls(d, known);
            }
        }
        Stmt::Try {
            body, catch_block, ..
        } => {
            collect_block_decls(body, known);
            collect_block_decls(catch_block, known);
        }
        _ => {}
    }
}

fn collect_block_decls(block: &Block, known: &mut KnownNames) {
    for stmt in &block.stmts {
        collect_top(stmt, known);
    }
}

// ---------------------------------------------------------------------------
// top-level walk
// ---------------------------------------------------------------------------

fn walk_top(stmt: &Stmt, known: &KnownNames, diags: &mut Vec<BorrowDiagnostic>) {
    match stmt {
        Stmt::Function(f) => analyze_function(f, known, &[], diags),
        Stmt::Class(c) => {
            if let Some(ctor) = &c.constructor {
                analyze_block(&ctor.body, known, &[], diags);
            }
            for m in &c.methods {
                analyze_function(m, known, &[], diags);
            }
        }
        Stmt::Set { target, .. } => check_const_target(target, &known.consts, diags),
        Stmt::If {
            then_block,
            else_block,
            ..
        } => {
            analyze_block(then_block, known, &[], diags);
            if let Some(eb) = else_block {
                analyze_block(eb, known, &[], diags);
            }
        }
        Stmt::For { body, .. } | Stmt::While { body, .. } => analyze_block(body, known, &[], diags),
        Stmt::Match { cases, default, .. } => {
            for c in cases {
                analyze_block(&c.body, known, &[], diags);
            }
            if let Some(d) = default {
                analyze_block(d, known, &[], diags);
            }
        }
        Stmt::Try {
            body, catch_block, ..
        } => {
            analyze_block(body, known, &[], diags);
            analyze_block(catch_block, known, &[], diags);
        }
        _ => {}
    }
}

fn analyze_function(
    f: &FunctionDef,
    known: &KnownNames,
    outer_params: &[String],
    diags: &mut Vec<BorrowDiagnostic>,
) {
    let params: Vec<String> = f
        .params
        .iter()
        .map(|p| p.name.clone())
        .chain(outer_params.iter().cloned())
        .collect();
    // Locals initialized from a scalar-producing expression are copied on
    // return; extend the known-name set for this function body only.
    let local_known;
    let known = {
        let scalars = scalar_locals(&f.body);
        if scalars.is_empty() {
            known
        } else {
            local_known = KnownNames {
                fns: known.fns.clone(),
                classes: known.classes.clone(),
                interfaces: known.interfaces.clone(),
                consts: known.consts.clone(),
                scalar_locals: known.scalar_locals.iter().cloned().chain(scalars).collect(),
            };
            &local_known
        }
    };
    analyze_block(&f.body, known, &params, diags);
    check_closure_reassign(f, &params, known, diags);
    // One escape diagnostic per escaping local per function: the same variable
    // returned from several branches is one finding, not N.
    let mut reported: Vec<String> = Vec::new();
    diags.retain(|d| {
        if d.kind != "借用逃逸" {
            return true;
        }
        let key = d.message.clone();
        if reported.contains(&key) {
            return false;
        }
        reported.push(key);
        true
    });
}

/// Rule 3: a nested function captures an enclosing local; if that local is
/// rebound by a later `set`/`let` in the enclosing scope after the closure
/// definition, report it.  Conservative: only plain outer locals are tracked.
fn check_closure_reassign(
    f: &FunctionDef,
    params: &[String],
    known: &KnownNames,
    diags: &mut Vec<BorrowDiagnostic>,
) {
    let mut nested: Vec<&FunctionDef> = Vec::new();
    nested_functions(&f.body, &mut nested);
    for n in &nested {
        let mut free = Vec::new();
        collect_block_vars(&n.body, &mut free);
        let mut own = Vec::new();
        collect_bindings(&n.body, &mut own);
        let captured: Vec<String> = free
            .into_iter()
            .filter(|v| {
                !params.contains(v)
                    && !own.contains(v)
                    && !known.consts.iter().any(|c| c == v)
                    && !IGNORED_VARS.contains(&v.as_str())
            })
            .collect();
        if captured.is_empty() {
            continue;
        }
        let mut seen = false;
        walk_reassign(&f.body, &mut seen, n, &captured, diags);
    }
}

fn analyze_block(
    block: &Block,
    known: &KnownNames,
    params: &[String],
    diags: &mut Vec<BorrowDiagnostic>,
) {
    for stmt in &block.stmts {
        analyze_stmt(stmt, known, params, diags);
    }
}

fn analyze_stmt(
    stmt: &Stmt,
    known: &KnownNames,
    params: &[String],
    diags: &mut Vec<BorrowDiagnostic>,
) {
    match stmt {
        Stmt::Set { target, .. } => check_const_target(target, &known.consts, diags),
        Stmt::Return { value, span } => {
            if let Some(expr) = value {
                check_escape(expr, params, known, *span, diags);
            }
        }
        Stmt::Function(f) => analyze_function(f, known, params, diags),
        Stmt::Class(c) => {
            if let Some(ctor) = &c.constructor {
                analyze_block(&ctor.body, known, params, diags);
            }
            for m in &c.methods {
                analyze_function(m, known, params, diags);
            }
        }
        Stmt::If {
            then_block,
            else_block,
            ..
        } => {
            analyze_block(then_block, known, params, diags);
            if let Some(eb) = else_block {
                analyze_block(eb, known, params, diags);
            }
        }
        Stmt::For { var, body, .. } => {
            // A loop binding is an active binding of the enclosing scope: per
            // contract it is neither a parameter nor an escaping local, so it
            // must be excluded from the escape diagnostic.
            let mut bindings = params.to_vec();
            bindings.push(var.clone());
            analyze_block(body, known, &bindings, diags);
        }
        Stmt::While { body, .. } => analyze_block(body, known, params, diags),
        Stmt::Match { cases, default, .. } => {
            for c in cases {
                analyze_block(&c.body, known, params, diags);
            }
            if let Some(d) = default {
                analyze_block(d, known, params, diags);
            }
        }
        Stmt::Try {
            body, catch_block, ..
        } => {
            analyze_block(body, known, params, diags);
            analyze_block(catch_block, known, params, diags);
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// rule 1: reassignment to a const
// ---------------------------------------------------------------------------

fn check_const_target(target: &AssignTarget, consts: &[String], diags: &mut Vec<BorrowDiagnostic>) {
    let name = match target {
        AssignTarget::Var(n, _) => n.as_str(),
        AssignTarget::Member(_, n, _) => n.as_str(),
    };
    if consts.iter().any(|c| c == name) {
        let span = match target {
            AssignTarget::Var(_, s) | AssignTarget::Member(_, _, s) => *s,
        };
        diags.push(BorrowDiagnostic {
            span,
            message: format!("对常量 '{}' 重新赋值（const 绑定不可变）", name),
            kind: "常量重赋值",
        });
    }
}

// ---------------------------------------------------------------------------
// rule 2: local escape through return
// ---------------------------------------------------------------------------

fn check_escape(
    expr: &Expr,
    params: &[String],
    known: &KnownNames,
    _span: Span,
    diags: &mut Vec<BorrowDiagnostic>,
) {
    // A value-producing expression never lets a reference escape: scalars and
    // freshly constructed containers are copied by value in this language.
    // Only a *bare* local identifier (or a member chain rooted at one) can hand
    // out a live reference to body-local storage.
    if !is_plain_local_read(expr) {
        return;
    }
    let mut vars = Vec::new();
    collect_vars(expr, &mut vars);
    for name in vars {
        if IGNORED_VARS.contains(&name.as_str()) {
            continue;
        }
        if params.iter().any(|p| *p == name) {
            continue;
        }
        if known.fns.iter().any(|n| *n == name)
            || known.classes.iter().any(|n| *n == name)
            || known.interfaces.iter().any(|n| *n == name)
            || known.consts.iter().any(|n| *n == name)
            || known.scalar_locals.iter().any(|n| *n == name)
        {
            continue;
        }
        diags.push(BorrowDiagnostic {
            span: expr.span(),
            message: format!("返回值引用了局部变量 '{}'，该引用可能逃逸出函数", name),
            kind: "借用逃逸",
        });
    }
}

/// Locals bound by `let name <scalar-producing expression>`: literals and
/// arithmetic/comparison/string-conversion results are copied by value.
fn scalar_locals(block: &Block) -> Vec<String> {
    let mut out = Vec::new();
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { name, value, .. } => {
                if let ValueSource::Expr(e) = value {
                    if is_scalar_expression(e) {
                        out.push(name.clone());
                    }
                }
            }
            Stmt::If {
                then_block,
                else_block,
                ..
            } => {
                out.extend(scalar_locals(then_block));
                if let Some(eb) = else_block {
                    out.extend(scalar_locals(eb));
                }
            }
            Stmt::For { body, .. } | Stmt::While { body, .. } => out.extend(scalar_locals(body)),
            Stmt::Match { cases, default, .. } => {
                for c in cases {
                    out.extend(scalar_locals(&c.body));
                }
                if let Some(d) = default {
                    out.extend(scalar_locals(d));
                }
            }
            Stmt::Try {
                body, catch_block, ..
            } => {
                out.extend(scalar_locals(body));
                out.extend(scalar_locals(catch_block));
            }
            _ => {}
        }
    }
    out
}

/// True when the expression yields a fresh scalar value (literal, arithmetic,
/// comparison) rather than a possibly-shared reference.
fn is_scalar_expression(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Literal(_, _) | Expr::Binary(_, _, _, _) | Expr::Unary(_, _, _) | Expr::Interp(_, _)
    )
}

/// True when the expression reads a local binding *as is*: `x`, `x.y`, `x.y.z`.
/// Arithmetic, comparison, literals, calls, indexing and command results all
/// produce new values and can never alias body-local storage.
fn is_plain_local_read(expr: &Expr) -> bool {
    match expr {
        Expr::Var(_, _) => true,
        Expr::Member(base, _, _) => is_plain_local_read(base),
        _ => false,
    }
}

fn collect_vars(expr: &Expr, out: &mut Vec<String>) {
    match expr {
        Expr::Var(n, _) => out.push(n.clone()),
        Expr::Member(base, _, _) => collect_vars(base, out),
        Expr::Unary(_, inner, _) => collect_vars(inner, out),
        Expr::Binary(left, _, right, _) => {
            collect_vars(left, out);
            collect_vars(right, out);
        }
        Expr::CommandSubst(line, _) => {
            for item in &line.items {
                for stage in &item.pipeline.stages {
                    for arg in &stage.args {
                        collect_vars_arg(arg, out);
                    }
                }
            }
        }
        Expr::CommandExpr(pipe, _) | Expr::InlineCommand(pipe, _) => {
            for stage in &pipe.stages {
                for arg in &stage.args {
                    collect_vars_arg(arg, out);
                }
            }
        }
        Expr::Await(inner, _) => collect_vars(inner, out),
        Expr::Index(base, index, _) => {
            collect_vars(base, out);
            collect_vars(index, out);
        }
        Expr::Interp(parts, _) => collect_vars_word_parts(parts, out),
        _ => {}
    }
}

fn collect_vars_word_parts(parts: &[WordPart], out: &mut Vec<String>) {
    for part in parts {
        match part {
            WordPart::Expand(vref) => out.push(vref.name.clone()),
            WordPart::Index { base, index, extra } => {
                out.push(base.name.clone());
                collect_vars(index, out);
                for step in extra {
                    collect_vars(step, out);
                }
            }
            WordPart::CmdSubst(line) => {
                for item in &line.items {
                    for stage in &item.pipeline.stages {
                        for arg in &stage.args {
                            collect_vars_arg(arg, out);
                        }
                    }
                }
            }
            WordPart::Lit { .. } => {}
        }
    }
}

fn collect_vars_arg(arg: &Arg, out: &mut Vec<String>) {
    match arg {
        Arg::Expr(e) => collect_vars(e, out),
        Arg::Spread(e) => collect_vars(e, out),
        Arg::Word(w) => collect_vars_word_parts(&w.parts, out),
    }
}

// ---------------------------------------------------------------------------
// rule 3 helpers: nested closures, bindings and ordered rebinding scan
// ---------------------------------------------------------------------------

fn nested_functions<'a>(block: &'a Block, out: &mut Vec<&'a FunctionDef>) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Function(f) => {
                out.push(f);
                nested_functions(&f.body, out);
            }
            Stmt::Class(c) => {
                for m in &c.methods {
                    out.push(m);
                }
                if let Some(ctor) = &c.constructor {
                    nested_functions(&ctor.body, out);
                }
            }
            Stmt::If {
                then_block,
                else_block,
                ..
            } => {
                nested_functions(then_block, out);
                if let Some(eb) = else_block {
                    nested_functions(eb, out);
                }
            }
            Stmt::For { body, .. } | Stmt::While { body, .. } => nested_functions(body, out),
            Stmt::Match { cases, default, .. } => {
                for c in cases {
                    nested_functions(&c.body, out);
                }
                if let Some(d) = default {
                    nested_functions(d, out);
                }
            }
            Stmt::Try {
                body, catch_block, ..
            } => {
                nested_functions(body, out);
                nested_functions(catch_block, out);
            }
            _ => {}
        }
    }
}

fn collect_bindings(block: &Block, out: &mut Vec<String>) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { name, .. } => out.push(name.clone()),
            Stmt::Set { target, .. } => {
                if let AssignTarget::Var(n, _) = target {
                    out.push(n.clone());
                }
            }
            Stmt::For { var, .. } => out.push(var.clone()),
            Stmt::While { body, .. } => collect_bindings(body, out),
            Stmt::Function(f) => collect_bindings(&f.body, out),
            Stmt::Class(c) => {
                if let Some(ctor) = &c.constructor {
                    collect_bindings(&ctor.body, out);
                }
                for m in &c.methods {
                    collect_bindings(&m.body, out);
                }
            }
            Stmt::If {
                then_block,
                else_block,
                ..
            } => {
                collect_bindings(then_block, out);
                if let Some(eb) = else_block {
                    collect_bindings(eb, out);
                }
            }
            Stmt::Match { cases, default, .. } => {
                for c in cases {
                    collect_bindings(&c.body, out);
                }
                if let Some(d) = default {
                    collect_bindings(d, out);
                }
            }
            Stmt::Try {
                body, catch_block, ..
            } => {
                collect_bindings(body, out);
                collect_bindings(catch_block, out);
            }
            _ => {}
        }
    }
}

fn collect_block_vars(block: &Block, out: &mut Vec<String>) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { value, .. } => {
                if let ValueSource::Expr(e) = value {
                    collect_vars(e, out);
                }
            }
            Stmt::Const { value, .. } | Stmt::Set { value, .. } => collect_vars(value, out),
            Stmt::Return { value, .. } => {
                if let Some(e) = value {
                    collect_vars(e, out);
                }
            }
            Stmt::If {
                cond,
                then_block,
                else_block,
                ..
            } => {
                collect_vars(cond, out);
                collect_block_vars(then_block, out);
                if let Some(eb) = else_block {
                    collect_block_vars(eb, out);
                }
            }
            Stmt::For { iter, body, .. } => {
                collect_vars(iter, out);
                collect_block_vars(body, out);
            }
            Stmt::While { cond, body, .. } => {
                collect_vars(cond, out);
                collect_block_vars(body, out);
            }
            Stmt::Match {
                subject,
                cases,
                default,
                ..
            } => {
                collect_vars(subject, out);
                for c in cases {
                    collect_block_vars(&c.body, out);
                }
                if let Some(d) = default {
                    collect_block_vars(d, out);
                }
            }
            Stmt::Try {
                body, catch_block, ..
            } => {
                collect_block_vars(body, out);
                collect_block_vars(catch_block, out);
            }
            Stmt::Throw { value, .. } => collect_vars(value, out),
            Stmt::Expr { expr, .. } => collect_vars(expr, out),
            Stmt::Function(f) => collect_block_vars(&f.body, out),
            Stmt::Class(c) => {
                if let Some(ctor) = &c.constructor {
                    collect_block_vars(&ctor.body, out);
                }
                for m in &c.methods {
                    collect_block_vars(&m.body, out);
                }
            }
            _ => {}
        }
    }
}

fn walk_reassign(
    block: &Block,
    seen: &mut bool,
    nested: &FunctionDef,
    captured: &[String],
    diags: &mut Vec<BorrowDiagnostic>,
) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Function(f) => {
                if std::ptr::eq(f, nested) {
                    *seen = true;
                }
            }
            Stmt::Set { target, span, .. } => {
                if *seen {
                    if let AssignTarget::Var(n, _) = target {
                        if captured.iter().any(|c| c == n) {
                            diags.push(BorrowDiagnostic {
                                span: *span,
                                message: format!(
                                    "闭包捕获的局部变量 '{}' 在闭包定义后被重新赋值",
                                    n
                                ),
                                kind: "闭包捕获重赋值",
                            });
                        }
                    }
                }
            }
            Stmt::Let { name, span, .. } => {
                if *seen && captured.iter().any(|c| c == name) {
                    diags.push(BorrowDiagnostic {
                        span: *span,
                        message: format!("闭包捕获的局部变量 '{}' 在闭包定义后被重新赋值", name),
                        kind: "闭包捕获重赋值",
                    });
                }
            }
            Stmt::If {
                then_block,
                else_block,
                ..
            } => {
                walk_reassign(then_block, seen, nested, captured, diags);
                if let Some(eb) = else_block {
                    walk_reassign(eb, seen, nested, captured, diags);
                }
            }
            Stmt::For { body, .. } | Stmt::While { body, .. } => {
                walk_reassign(body, seen, nested, captured, diags);
            }
            Stmt::Match { cases, default, .. } => {
                for c in cases {
                    walk_reassign(&c.body, seen, nested, captured, diags);
                }
                if let Some(d) = default {
                    walk_reassign(d, seen, nested, captured, diags);
                }
            }
            Stmt::Try {
                body, catch_block, ..
            } => {
                walk_reassign(body, seen, nested, captured, diags);
                walk_reassign(catch_block, seen, nested, captured, diags);
            }
            _ => {}
        }
    }
}
