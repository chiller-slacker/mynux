//! Generic static checks (wave-3, erased generics).
//!
//! Generics in Mynux are **erased** at runtime: type parameters are static
//! metadata only, they do not produce runtime types or instructions, and all
//! four backends (`check`/`run`/`vm`/`native`) behave identically at runtime.
//! This pass performs the decidable front-end checks:
//!
//! * **类型实参个数不符** — a call `f<A, B>(...)` to a local generic
//!   declaration that declares a different number of type parameters.
//! * **未知类型参数** — a generic declaration's signature references a type
//!   name that is neither one of its own type parameters, a built-in type, nor
//!   a known class / interface / alias.
//! * **类型参数推断冲突** — two parameters bound to the same type parameter
//!   receive arguments whose statically known literal types disagree.
//!
//! Checks are conservative: dotted / module-qualified type names and types of
//! variables, member accesses and command results are left to the runtime,
//! matching the existing front-end policy.

use std::collections::HashMap;

use mynux_ast::*;

use crate::static_check::StaticDiagnostic;

/// Built-in scalar / container type names recognised without a declaration.
const BUILTIN_TYPES: &[&str] = &[
    "Int", "Float", "Bool", "Text", "Null", "Any", "Object", "Number", "String", "List", "Map",
    "Void",
];

pub fn check_generics(program: &Program) -> Vec<StaticDiagnostic> {
    // 存引用而非克隆：对左深（200k 节点）AST 做派生 Clone 会沿左脊深度递归导致栈溢出。
    let mut fns: HashMap<String, &FunctionDef> = HashMap::new();
    let mut classes: HashMap<String, Vec<String>> = HashMap::new();
    let mut known_types: Vec<String> = BUILTIN_TYPES.iter().map(|s| s.to_string()).collect();
    let mut diags = Vec::new();

    for stmt in &program.items {
        collect_stmt(stmt, &mut fns, &mut classes, &mut known_types);
    }
    for stmt in &program.items {
        check_stmt_calls(stmt, &fns, &classes, &mut diags);
    }
    for stmt in &program.items {
        check_signatures(stmt, &classes, &known_types, &mut diags);
    }
    diags
}

// ---------------------------------------------------------------------------
// declaration collection
// ---------------------------------------------------------------------------

fn collect_stmt<'a>(
    stmt: &'a Stmt,
    fns: &mut HashMap<String, &'a FunctionDef>,
    classes: &mut HashMap<String, Vec<String>>,
    known: &mut Vec<String>,
) {
    match stmt {
        Stmt::Function(f) => {
            fns.insert(f.name.clone(), f);
            collect_block(&f.body, fns, classes, known);
        }
        Stmt::Class(c) => {
            let params: Vec<String> = c.type_params.iter().map(|p| p.name.clone()).collect();
            classes.insert(c.name.clone(), params);
            known.push(c.name.clone());
            if let Some(ctor) = &c.constructor {
                collect_block(&ctor.body, fns, classes, known);
            }
            for m in &c.methods {
                collect_block(&m.body, fns, classes, known);
            }
        }
        Stmt::Interface(i) => {
            known.push(i.name.clone());
            for m in &i.methods {
                collect_block(&m.body, fns, classes, known);
            }
        }
        Stmt::TypeAlias(a) => known.push(a.name.clone()),
        Stmt::If {
            then_block,
            else_block,
            ..
        } => {
            collect_block(then_block, fns, classes, known);
            if let Some(eb) = else_block {
                collect_block(eb, fns, classes, known);
            }
        }
        Stmt::For { body, .. } | Stmt::While { body, .. } => {
            collect_block(body, fns, classes, known)
        }
        Stmt::Match { cases, default, .. } => {
            for c in cases {
                collect_block(&c.body, fns, classes, known);
            }
            if let Some(d) = default {
                collect_block(d, fns, classes, known);
            }
        }
        Stmt::Try {
            body, catch_block, ..
        } => {
            collect_block(body, fns, classes, known);
            collect_block(catch_block, fns, classes, known);
        }
        _ => {}
    }
}

fn collect_block<'a>(
    block: &'a Block,
    fns: &mut HashMap<String, &'a FunctionDef>,
    classes: &mut HashMap<String, Vec<String>>,
    known: &mut Vec<String>,
) {
    for stmt in &block.stmts {
        collect_stmt(stmt, fns, classes, known);
    }
}

// ---------------------------------------------------------------------------
// call-site arity / inference-conflict checks
// ---------------------------------------------------------------------------

fn check_stmt_calls(
    stmt: &Stmt,
    fns: &HashMap<String, &FunctionDef>,
    classes: &HashMap<String, Vec<String>>,
    diags: &mut Vec<StaticDiagnostic>,
) {
    match stmt {
        Stmt::Command { line, .. } => {
            for item in &line.items {
                check_pipeline_calls(&item.pipeline, fns, classes, diags);
            }
        }
        Stmt::Expr { expr, .. } | Stmt::Const { value: expr, .. } => {
            check_expr_calls(expr, fns, classes, diags);
        }
        Stmt::Let { value, .. } => match value {
            ValueSource::Expr(expr) => check_expr_calls(expr, fns, classes, diags),
            ValueSource::Command(pipe) => check_pipeline_calls(pipe, fns, classes, diags),
        },
        Stmt::Set { value, .. } => check_expr_calls(value, fns, classes, diags),
        Stmt::Return { value, .. } => {
            if let Some(e) = value {
                check_expr_calls(e, fns, classes, diags);
            }
        }
        Stmt::If {
            cond,
            then_block,
            else_block,
            ..
        } => {
            check_expr_calls(cond, fns, classes, diags);
            check_block_calls(then_block, fns, classes, diags);
            if let Some(eb) = else_block {
                check_block_calls(eb, fns, classes, diags);
            }
        }
        Stmt::For { iter, body, .. } => {
            check_expr_calls(iter, fns, classes, diags);
            check_block_calls(body, fns, classes, diags);
        }
        Stmt::While { cond, body, .. } => {
            check_expr_calls(cond, fns, classes, diags);
            check_block_calls(body, fns, classes, diags);
        }
        Stmt::Match {
            subject,
            cases,
            default,
            ..
        } => {
            check_expr_calls(subject, fns, classes, diags);
            for c in cases {
                check_block_calls(&c.body, fns, classes, diags);
            }
            if let Some(d) = default {
                check_block_calls(d, fns, classes, diags);
            }
        }
        Stmt::Try {
            body, catch_block, ..
        } => {
            check_block_calls(body, fns, classes, diags);
            check_block_calls(catch_block, fns, classes, diags);
        }
        Stmt::Throw { value, .. } => check_expr_calls(value, fns, classes, diags),
        Stmt::Function(f) => check_block_calls(&f.body, fns, classes, diags),
        Stmt::Class(c) => {
            if let Some(ctor) = &c.constructor {
                check_block_calls(&ctor.body, fns, classes, diags);
            }
            for m in &c.methods {
                check_block_calls(&m.body, fns, classes, diags);
            }
        }
        _ => {}
    }
}

fn check_block_calls(
    block: &Block,
    fns: &HashMap<String, &FunctionDef>,
    classes: &HashMap<String, Vec<String>>,
    diags: &mut Vec<StaticDiagnostic>,
) {
    for stmt in &block.stmts {
        check_stmt_calls(stmt, fns, classes, diags);
    }
}

fn check_expr_calls(
    expr: &Expr,
    fns: &HashMap<String, &FunctionDef>,
    classes: &HashMap<String, Vec<String>>,
    diags: &mut Vec<StaticDiagnostic>,
) {
    // Explicit worklist: a left-deep operator chain can hold ~200k nodes, so a
    // recursive descent would overflow the Rust call stack (P0-02 同款迭代口径).
    let mut stack: Vec<&Expr> = vec![expr];
    while let Some(e) = stack.pop() {
        match e {
            Expr::Member(base, _, _) => stack.push(base),
            Expr::Unary(_, inner, _) => stack.push(inner),
            Expr::Binary(left, _, right, _) => {
                stack.push(left);
                stack.push(right);
            }
            Expr::CommandSubst(line, _) => {
                for item in &line.items {
                    check_pipeline_calls(&item.pipeline, fns, classes, diags);
                }
            }
            Expr::CommandExpr(pipe, _) | Expr::InlineCommand(pipe, _) => {
                check_pipeline_calls(pipe, fns, classes, diags);
            }
            Expr::Await(inner, _) => stack.push(inner),
            Expr::Index(base, index, _) => {
                stack.push(base);
                stack.push(index);
            }
            Expr::Interp(parts, _) => check_word_parts_calls(parts, fns, classes, diags),
            _ => {}
        }
    }
}

fn check_word_parts_calls(
    parts: &[WordPart],
    fns: &HashMap<String, &FunctionDef>,
    classes: &HashMap<String, Vec<String>>,
    diags: &mut Vec<StaticDiagnostic>,
) {
    for part in parts {
        match part {
            WordPart::CmdSubst(line) => {
                for item in &line.items {
                    check_pipeline_calls(&item.pipeline, fns, classes, diags);
                }
            }
            WordPart::Index {
                base: _,
                index,
                extra,
            } => {
                check_expr_calls(index, fns, classes, diags);
                for step in extra {
                    check_expr_calls(step, fns, classes, diags);
                }
            }
            WordPart::Expand(_) | WordPart::Lit { .. } => {}
        }
    }
}

fn check_pipeline_calls(
    pipe: &Pipeline,
    fns: &HashMap<String, &FunctionDef>,
    classes: &HashMap<String, Vec<String>>,
    diags: &mut Vec<StaticDiagnostic>,
) {
    for stage in &pipe.stages {
        if !stage.type_args.is_empty() {
            let arity: Option<usize> = fns
                .get(&stage.name)
                .map(|d| d.type_params.len())
                .or_else(|| classes.get(&stage.name).map(|p| p.len()));
            match arity {
                Some(params_len) => {
                    if params_len != stage.type_args.len() {
                        diags.push(StaticDiagnostic::error(
                            stage.span,
                            format!(
                                "类型实参个数不符：'{}' 声明 {} 个类型参数，调用处给出 {} 个",
                                stage.name,
                                params_len,
                                stage.type_args.len()
                            ),
                            "类型实参个数不符",
                        ));
                    }
                }
                None => {
                    // Unknown callee: leave resolution to the runtime.
                }
            }
        }
        // Inference conflict: only for calls to a local generic function whose
        // parameters share a type parameter.
        if let Some(def) = fns.get(&stage.name) {
            check_inference_conflict(stage, &def.params, diags);
        }
        for arg in &stage.args {
            match arg {
                Arg::Expr(e) => check_expr_calls(e, fns, classes, diags),
                Arg::Spread(e) => check_expr_calls(e, fns, classes, diags),
                Arg::Word(w) => check_word_parts_calls(&w.parts, fns, classes, diags),
            }
        }
    }
}

/// For a generic function, group its parameters by the type parameter they
/// annotate.  When two positions share the same parameter and their argument
/// literal types disagree, report an inference conflict.
fn check_inference_conflict(
    stage: &CommandStage,
    fn_params: &[Param],
    diags: &mut Vec<StaticDiagnostic>,
) {
    // type param name -> (first literal type, span)
    let mut seen: HashMap<String, (&'static str, Span)> = HashMap::new();
    for (idx, param) in fn_params.iter().enumerate() {
        let Some(ty) = &param.ty else { continue };
        // Only plain type-parameter annotations participate; concrete builtin
        // types are checked by the existing return-contract pass.
        let Some(arg) = stage.args.get(idx) else {
            continue;
        };
        let Arg::Expr(e) = arg else { continue };
        let Some(actual) = literal_type(e) else {
            continue;
        };
        match seen.entry(ty.clone()) {
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert((actual, e.span()));
            }
            std::collections::hash_map::Entry::Occupied(o) => {
                let (prev, prev_span) = *o.get();
                if prev != actual {
                    diags.push(StaticDiagnostic::error(
                        e.span(),
                        format!(
                            "类型参数推断冲突：参数 '{}' 标注类型 {}，实参类型 {} 与先前 {} 不一致",
                            param.name, ty, actual, prev
                        ),
                        "类型参数推断冲突",
                    ));
                    let _ = prev_span;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// unknown type parameter in generic signatures
// ---------------------------------------------------------------------------

fn check_signatures(
    stmt: &Stmt,
    classes: &HashMap<String, Vec<String>>,
    known: &[String],
    diags: &mut Vec<StaticDiagnostic>,
) {
    match stmt {
        Stmt::Function(f) => {
            if !f.type_params.is_empty() {
                let own: Vec<&str> = f.type_params.iter().map(|p| p.name.as_str()).collect();
                for p in &f.params {
                    if let Some(ty) = &p.ty {
                        check_type_name(ty, &own, known, p.span, diags);
                    }
                }
                if let Some(ty) = &f.returns {
                    check_type_name(ty, &own, known, f.span, diags);
                }
            }
        }
        Stmt::Class(c) => {
            if !c.type_params.is_empty() {
                let own: Vec<&str> = c.type_params.iter().map(|p| p.name.as_str()).collect();
                for field in &c.fields {
                    check_type_name(&field.ty, &own, known, field.span, diags);
                }
                if let Some(ctor) = &c.constructor {
                    for p in &ctor.params {
                        if let Some(ty) = &p.ty {
                            check_type_name(ty, &own, known, p.span, diags);
                        }
                    }
                }
                for m in &c.methods {
                    let method_own: Vec<&str> = m
                        .type_params
                        .iter()
                        .map(|p| p.name.as_str())
                        .chain(own.iter().copied())
                        .collect();
                    for p in &m.params {
                        if let Some(ty) = &p.ty {
                            check_type_name(ty, &method_own, known, p.span, diags);
                        }
                    }
                    if let Some(ty) = &m.returns {
                        check_type_name(ty, &method_own, known, m.span, diags);
                    }
                }
            }
            let _ = classes;
        }
        Stmt::If {
            then_block,
            else_block,
            ..
        } => {
            check_signatures_block(then_block, classes, known, diags);
            if let Some(eb) = else_block {
                check_signatures_block(eb, classes, known, diags);
            }
        }
        Stmt::For { body, .. } | Stmt::While { body, .. } => {
            check_signatures_block(body, classes, known, diags)
        }
        Stmt::Match { cases, default, .. } => {
            for c in cases {
                check_signatures_block(&c.body, classes, known, diags);
            }
            if let Some(d) = default {
                check_signatures_block(d, classes, known, diags);
            }
        }
        Stmt::Try {
            body, catch_block, ..
        } => {
            check_signatures_block(body, classes, known, diags);
            check_signatures_block(catch_block, classes, known, diags);
        }
        _ => {}
    }
}

fn check_signatures_block(
    block: &Block,
    classes: &HashMap<String, Vec<String>>,
    known: &[String],
    diags: &mut Vec<StaticDiagnostic>,
) {
    for stmt in &block.stmts {
        check_signatures(stmt, classes, known, diags);
    }
}

fn check_type_name(
    ty: &str,
    own: &[&str],
    known: &[String],
    span: Span,
    diags: &mut Vec<StaticDiagnostic>,
) {
    // Dotted / module-qualified names are resolved at runtime.
    if ty.contains('.') {
        return;
    }
    if own.contains(&ty) || known.iter().any(|k| k == ty) {
        return;
    }
    diags.push(StaticDiagnostic::error(
        span,
        format!(
            "未知类型参数 '{}'：既不是本声明的类型参数，也不是已知类型",
            ty
        ),
        "未知类型参数",
    ));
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
        // Interpolated strings always evaluate to Text, regardless of the
        // referenced variable types, so inference conflicts still apply.
        Expr::Interp(_, _) => Some("Text"),
        _ => None,
    }
}
