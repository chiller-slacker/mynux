//! Front-end static contract checks for `check` mode (ISS-P0-03, wave-3).
//!
//! This pass only reports what the parser can determine without executing the
//! program:
//! * a declared return type with no `return` statement, and a literal return
//!   value whose statically known type contradicts the declared return type;
//! * `await` appearing outside an `async function` body;
//! * generic call-site arity, unknown type parameters and same-param inference
//!   conflicts (see [`crate::generics`]).
//!
//! Type checks that require runtime values (variables, command results,
//! member accesses) stay with the runtime / VM / native backends.

use mynux_ast::*;

use crate::generics;

#[derive(Clone, Debug)]
pub struct StaticDiagnostic {
    pub span: Span,
    pub message: String,
    pub kind: &'static str,
}

pub fn check_program(program: &Program) -> Vec<StaticDiagnostic> {
    let mut diags = Vec::new();
    for stmt in &program.items {
        walk_top(stmt, &mut diags);
    }
    diags.extend(generics::check_generics(program));
    diags
}

fn walk_top(stmt: &Stmt, diags: &mut Vec<StaticDiagnostic>) {
    match stmt {
        Stmt::Function(f) => check_function(f, false, diags),
        Stmt::Class(c) => {
            if let Some(ctor) = &c.constructor {
                check_block(&ctor.body, None, false, diags);
            }
            for m in &c.methods {
                check_function(m, false, diags);
            }
        }
        Stmt::Interface(i) => {
            for m in &i.methods {
                check_function(m, false, diags);
            }
        }
        _ => {}
    }
}

fn check_function(f: &FunctionDef, in_async: bool, diags: &mut Vec<StaticDiagnostic>) {
    // A nested function opens its own async context: its `await` permission is
    // decided by its own `is_async` flag, not by the enclosing function's.
    let async_ctx = f.is_async || in_async;
    if let Some(decl) = &f.returns {
        if !has_return(&f.body) {
            diags.push(StaticDiagnostic {
                span: f.span,
                message: format!(
                    "函数 '{}' 声明返回 {}，但函数体缺少 return 语句",
                    f.name, decl
                ),
                kind: "缺少返回值",
            });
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

fn check_stmt(
    stmt: &Stmt,
    decl: Option<&str>,
    async_ctx: bool,
    diags: &mut Vec<StaticDiagnostic>,
) {
    match stmt {
        Stmt::Let { value, .. } => {
            if let ValueSource::Expr(expr) = value {
                check_expr(expr, async_ctx, diags);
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
                            diags.push(StaticDiagnostic {
                                span: expr.span(),
                                message: format!("声明 {}，实际为 {}", decl, actual),
                                kind: "返回类型不符",
                            });
                        }
                    }
                }
            }
        }
        Stmt::If { cond, then_block, else_block, .. } => {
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
        Stmt::Match { subject, cases, default, .. } => {
            check_expr(subject, async_ctx, diags);
            for c in cases {
                check_expr(&c.pattern, async_ctx, diags);
                check_block(&c.body, decl, async_ctx, diags);
            }
            if let Some(d) = default {
                check_block(d, decl, async_ctx, diags);
            }
        }
        Stmt::Try { body, catch_block, .. } => {
            check_block(body, decl, async_ctx, diags);
            check_block(catch_block, decl, async_ctx, diags);
        }
        Stmt::Throw { value, .. } => check_expr(value, async_ctx, diags),
        Stmt::Expr { expr, .. } => check_expr(expr, async_ctx, diags),
        Stmt::Function(f) => check_function(f, false, diags),
        Stmt::Class(c) => {
            if let Some(ctor) = &c.constructor {
                check_block(&ctor.body, decl, false, diags);
            }
            for m in &c.methods {
                check_function(m, false, diags);
            }
        }
        _ => {}
    }
}

/// Recursively check an expression for `await` misuse and descend into embedded
/// pipelines / command stages.
fn check_expr(expr: &Expr, async_ctx: bool, diags: &mut Vec<StaticDiagnostic>) {
    match expr {
        Expr::Await(inner, span) => {
            if !async_ctx {
                diags.push(StaticDiagnostic {
                    span: *span,
                    message: "await 只能出现在 async 函数体内".to_string(),
                    kind: "await 上下文错误",
                });
            }
            check_expr(inner, async_ctx, diags);
        }
        Expr::Member(base, _, _) => check_expr(base, async_ctx, diags),
        Expr::Unary(_, inner, _) => check_expr(inner, async_ctx, diags),
        Expr::Binary(left, _, right, _) => {
            check_expr(left, async_ctx, diags);
            check_expr(right, async_ctx, diags);
        }
        Expr::CommandSubst(line, _) => {
            for item in &line.items {
                check_pipeline(&item.pipeline, async_ctx, diags);
            }
        }
        Expr::CommandExpr(pipe, _) | Expr::InlineCommand(pipe, _) => {
            check_pipeline(pipe, async_ctx, diags);
        }
        _ => {}
    }
}

fn check_pipeline(pipe: &Pipeline, async_ctx: bool, diags: &mut Vec<StaticDiagnostic>) {
    for stage in &pipe.stages {
        for arg in &stage.args {
            match arg {
                Arg::Expr(e) => check_expr(e, async_ctx, diags),
                Arg::Word(w) => {
                    for part in &w.parts {
                        if let WordPart::CmdSubst(line) = part {
                            for item in &line.items {
                                check_pipeline(&item.pipeline, async_ctx, diags);
                            }
                        }
                    }
                }
                Arg::Spread(e) => check_expr(e, async_ctx, diags),
            }
        }
    }
}

fn has_return(block: &Block) -> bool {
    block.stmts.iter().any(stmt_has_return)
}

fn stmt_has_return(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Return { .. } => true,
        Stmt::If { then_block, else_block, .. } => {
            has_return(then_block) && else_block.as_ref().map(has_return).unwrap_or(false)
        }
        Stmt::For { body, .. } | Stmt::While { body, .. } => has_return(body),
        Stmt::Match { cases, default, .. } => {
            cases.iter().any(|c| has_return(&c.body))
                && default.as_ref().map(has_return).unwrap_or(false)
        }
        Stmt::Try { body, catch_block, .. } => has_return(body) && has_return(catch_block),
        Stmt::Function(f) => has_return(&f.body),
        Stmt::Class(c) => c.methods.iter().any(|m| has_return(&m.body)),
        _ => false,
    }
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
        _ => None,
    }
}

fn compatible(decl: &str, actual: &str) -> bool {
    matches!(decl, "Any" | "Object") || decl == actual
}
