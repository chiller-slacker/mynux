//! Iterative (heap-work-stack) deep clone of AST subtrees bound into runtime
//! function / class values.
//!
//! The derived `Clone` on [`Expr`] recurses through its `Box<Expr>` children.
//! A 100k+ left-associative binary / member / unary spine would run that
//! derived clone down the native interpreter stack and overflow the default
//! thread stack during function / class definition (ISS-P0-02).  The spine
//! itself is cloned through an explicit `Vec` work stack.  Command /
//! pipeline / argument / word subtrees carry an [`Expr`] child (e.g.
//! `Arg::Expr(deep spine)`), so those children are routed through
//! [`clone_expr`]; the surrounding command metadata is shallow.
//!
//! This module only *reads* the shared AST and produces an owned copy; it does
//! not define new AST variants or modify the parser.

use mynux_ast::*;

/// Clone a [`FunctionDef`] without running the derived recursive `Clone`.
pub fn clone_function_def(src: &FunctionDef) -> FunctionDef {
    FunctionDef {
        name: src.name.clone(),
        params: src.params.clone(),
        returns: src.returns.clone(),
        body: clone_block(&src.body),
        is_pub: src.is_pub,
        span: src.span,
        type_params: src.type_params.clone(),
        is_async: src.is_async,
    }
}

/// Clone a [`ClassDef`] without running the derived recursive `Clone`.
pub fn clone_class_def(src: &ClassDef) -> ClassDef {
    ClassDef {
        name: src.name.clone(),
        extends: src.extends.clone(),
        implements: src.implements.clone(),
        fields: src.fields.clone(),
        methods: src.methods.iter().map(clone_function_def).collect(),
        constructor: src.constructor.as_ref().map(|c| ConstructorDef {
            params: c.params.clone(),
            body: clone_block(&c.body),
            span: c.span,
        }),
        is_pub: src.is_pub,
        span: src.span,
        type_params: src.type_params.clone(),
    }
}

fn clone_block(src: &Block) -> Block {
    Block {
        stmts: src.stmts.iter().map(clone_stmt).collect(),
        span: src.span,
    }
}

fn clone_match_case(src: &MatchCase) -> MatchCase {
    MatchCase {
        pattern: clone_expr(&src.pattern),
        bindings: src.bindings.clone(),
        body: clone_block(&src.body),
        span: src.span,
    }
}

fn clone_value_source(src: &ValueSource) -> ValueSource {
    match src {
        ValueSource::Expr(e) => ValueSource::Expr(clone_expr(e)),
        ValueSource::Command(p) => ValueSource::Command(clone_pipeline(p)),
    }
}

fn clone_opt_expr(src: &Option<Expr>) -> Option<Expr> {
    match src {
        Some(e) => Some(clone_expr(e)),
        None => None,
    }
}

fn clone_opt_block(src: &Option<Block>) -> Option<Block> {
    match src {
        Some(b) => Some(clone_block(b)),
        None => None,
    }
}

fn clone_assign_target(src: &AssignTarget) -> AssignTarget {
    match src {
        AssignTarget::Var(name, span) => AssignTarget::Var(name.clone(), *span),
        AssignTarget::Member(base, field, span) => {
            AssignTarget::Member(Box::new(clone_expr(base)), field.clone(), *span)
        }
    }
}

pub(crate) fn clone_stmt(src: &Stmt) -> Stmt {
    match src {
        Stmt::Let {
            name,
            ty,
            value,
            is_pub,
            span,
        } => Stmt::Let {
            name: name.clone(),
            ty: ty.clone(),
            value: clone_value_source(value),
            is_pub: *is_pub,
            span: *span,
        },
        Stmt::Const {
            name,
            ty,
            value,
            is_pub,
            span,
        } => Stmt::Const {
            name: name.clone(),
            ty: ty.clone(),
            value: clone_expr(value),
            is_pub: *is_pub,
            span: *span,
        },
        Stmt::Set {
            target,
            value,
            span,
        } => Stmt::Set {
            target: clone_assign_target(target),
            value: clone_expr(value),
            span: *span,
        },
        Stmt::Function(def) => Stmt::Function(clone_function_def(def)),
        Stmt::Class(def) => Stmt::Class(clone_class_def(def)),
        Stmt::Interface(def) => Stmt::Interface(InterfaceDef {
            name: def.name.clone(),
            extends: def.extends.clone(),
            methods: def.methods.iter().map(clone_function_def).collect(),
            is_pub: def.is_pub,
            span: def.span,
        }),
        Stmt::Enum(def) => Stmt::Enum(def.clone()),
        Stmt::TypeAlias(def) => Stmt::TypeAlias(def.clone()),
        Stmt::If {
            cond,
            then_block,
            else_block,
            span,
        } => Stmt::If {
            cond: clone_expr(cond),
            then_block: clone_block(then_block),
            else_block: clone_opt_block(else_block),
            span: *span,
        },
        Stmt::For {
            var,
            iter,
            body,
            span,
        } => Stmt::For {
            var: var.clone(),
            iter: clone_expr(iter),
            body: clone_block(body),
            span: *span,
        },
        Stmt::While { cond, body, span } => Stmt::While {
            cond: clone_expr(cond),
            body: clone_block(body),
            span: *span,
        },
        Stmt::Match {
            subject,
            cases,
            default,
            span,
        } => Stmt::Match {
            subject: clone_expr(subject),
            cases: cases.iter().map(clone_match_case).collect(),
            default: clone_opt_block(default),
            span: *span,
        },
        Stmt::Try {
            body,
            catch_var,
            catch_block,
            span,
        } => Stmt::Try {
            body: clone_block(body),
            catch_var: catch_var.clone(),
            catch_block: clone_block(catch_block),
            span: *span,
        },
        Stmt::Throw { value, span } => Stmt::Throw {
            value: clone_expr(value),
            span: *span,
        },
        Stmt::Return { value, span } => Stmt::Return {
            value: clone_opt_expr(value),
            span: *span,
        },
        Stmt::Break { span } => Stmt::Break { span: *span },
        Stmt::Continue { span } => Stmt::Continue { span: *span },
        Stmt::Module { name, span } => Stmt::Module {
            name: name.clone(),
            span: *span,
        },
        Stmt::Import { name, span } => Stmt::Import {
            name: name.clone(),
            span: *span,
        },
        Stmt::Expr { expr, span } => Stmt::Expr {
            expr: clone_expr(expr),
            span: *span,
        },
        Stmt::Command { line, span } => Stmt::Command {
            line: clone_command_line(line),
            span: *span,
        },
    }
}

/// Work-context for the iterative expression clone.
enum Ctx<'a> {
    Expr(&'a Expr),
    Member { name: String, span: Span },
    Unary { op: UnaryOp, span: Span },
    Binary { op: BinOp, span: Span },
}

/// Clone an [`Expr`] subtree with an explicit heap work stack, so a deep
/// binary/member/unary spine does not grow the native clone stack.
pub(crate) fn clone_expr(src: &Expr) -> Expr {
    let mut work: Vec<Ctx> = Vec::new();
    let mut vals: Vec<Expr> = Vec::new();
    work.push(Ctx::Expr(src));
    while let Some(ctx) = work.pop() {
        match ctx {
            Ctx::Expr(e) => match e {
                Expr::Literal(lit, s) => vals.push(Expr::Literal(lit.clone(), *s)),
                Expr::Var(n, s) => vals.push(Expr::Var(n.clone(), *s)),
                Expr::Member(base, name, span) => {
                    work.push(Ctx::Member {
                        name: name.clone(),
                        span: *span,
                    });
                    work.push(Ctx::Expr(base));
                }
                Expr::Unary(op, inner, span) => {
                    work.push(Ctx::Unary {
                        op: *op,
                        span: *span,
                    });
                    work.push(Ctx::Expr(inner));
                }
                Expr::Binary(left, op, right, span) => {
                    work.push(Ctx::Binary {
                        op: *op,
                        span: *span,
                    });
                    work.push(Ctx::Expr(right));
                    work.push(Ctx::Expr(left));
                }
                // Command subtrees carry an Expr child; route it through the
                // iterative expression clone.
                Expr::CommandSubst(line, s) => {
                    vals.push(Expr::CommandSubst(Box::new(clone_command_line(line)), *s))
                }
                Expr::CommandExpr(pipeline, s) => {
                    vals.push(Expr::CommandExpr(Box::new(clone_pipeline(pipeline)), *s))
                }
                Expr::InlineCommand(pipeline, s) => {
                    vals.push(Expr::InlineCommand(Box::new(clone_pipeline(pipeline)), *s))
                }
                Expr::Await(inner, s) => vals.push(Expr::Await(Box::new(clone_expr(inner)), *s)),
                Expr::Index(base, idx, s) => vals.push(Expr::Index(
                    Box::new(clone_expr(base)),
                    Box::new(clone_expr(idx)),
                    *s,
                )),
                // `Interp` now holds shared `WordPart` values; deep-clone their
                // nested command/index expressions like a command word.
                Expr::Interp(parts, s) => vals.push(Expr::Interp(
                    parts.iter().map(clone_word_part).collect(),
                    *s,
                )),
            },
            Ctx::Member { name, span } => {
                let base = vals.pop().expect("member base on clone stack");
                vals.push(Expr::Member(Box::new(base), name, span));
            }
            Ctx::Unary { op, span } => {
                let inner = vals.pop().expect("unary operand on clone stack");
                vals.push(Expr::Unary(op, Box::new(inner), span));
            }
            Ctx::Binary { op, span } => {
                let right = vals.pop().expect("binary right on clone stack");
                let left = vals.pop().expect("binary left on clone stack");
                vals.push(Expr::Binary(Box::new(left), op, Box::new(right), span));
            }
        }
    }
    vals.pop().expect("cloned expression on value stack")
}

// ---------------------------------------------------------------------------
// Command / pipeline / argument subtrees.  The metadata (names, words,
// redirects) is shallow; any embedded [`Expr`] is routed through [`clone_expr`].
// ---------------------------------------------------------------------------

fn clone_command_line(src: &CommandLine) -> CommandLine {
    CommandLine {
        items: src.items.iter().map(clone_chain_item).collect(),
        span: src.span,
    }
}

fn clone_chain_item(src: &ChainItem) -> ChainItem {
    ChainItem {
        op: src.op,
        background: src.background,
        pipeline: clone_pipeline(&src.pipeline),
    }
}

fn clone_pipeline(src: &Pipeline) -> Pipeline {
    Pipeline {
        mode: src.mode,
        stages: src.stages.iter().map(clone_stage).collect(),
        span: src.span,
    }
}

fn clone_stage(src: &CommandStage) -> CommandStage {
    CommandStage {
        name: src.name.clone(),
        args: src.args.iter().map(clone_arg).collect(),
        redirects: src.redirects.iter().map(clone_redirect).collect(),
        env_prefix: src.env_prefix.iter().map(clone_env_assign).collect(),
        force_external: src.force_external,
        span: src.span,
        type_args: src.type_args.clone(),
    }
}

fn clone_arg(src: &Arg) -> Arg {
    match src {
        Arg::Word(w) => Arg::Word(clone_word(w)),
        Arg::Expr(e) => Arg::Expr(clone_expr(e)),
        Arg::Spread(e) => Arg::Spread(clone_expr(e)),
    }
}

fn clone_word(src: &Word) -> Word {
    Word {
        parts: src.parts.iter().map(clone_word_part).collect(),
        literal: src.literal.clone(),
        bare_ident: src.bare_ident.clone(),
        quoted_any: src.quoted_any,
        span: src.span,
    }
}

fn clone_word_part(src: &WordPart) -> WordPart {
    match src {
        WordPart::Lit { text, quoted } => WordPart::Lit {
            text: text.clone(),
            quoted: *quoted,
        },
        WordPart::Expand(v) => WordPart::Expand(v.clone()),
        WordPart::CmdSubst(line) => WordPart::CmdSubst(Box::new(clone_command_line(line))),
        WordPart::Index { base, index, extra } => WordPart::Index {
            base: base.clone(),
            index: Box::new(clone_expr(index)),
            extra: extra.iter().map(clone_expr).collect(),
        },
    }
}

fn clone_redirect(src: &Redirect) -> Redirect {
    match src {
        Redirect::Out(a, s) => Redirect::Out(clone_arg(a), *s),
        Redirect::Append(a, s) => Redirect::Append(clone_arg(a), *s),
        Redirect::In(a, s) => Redirect::In(clone_arg(a), *s),
        Redirect::Err(a, s) => Redirect::Err(clone_arg(a), *s),
        Redirect::ErrAppend(a, s) => Redirect::ErrAppend(clone_arg(a), *s),
        Redirect::ErrToOut(s) => Redirect::ErrToOut(*s),
    }
}

fn clone_env_assign(src: &EnvAssign) -> EnvAssign {
    EnvAssign {
        name: src.name.clone(),
        value: clone_arg(&src.value),
        span: src.span,
    }
}
