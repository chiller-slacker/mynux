//! Tree-walking evaluator for Mynux 0.3 language statements and expressions.

use std::cell::RefCell;
use std::rc::Rc;

use mynux_ast::*;
use mynux_resolver::check_user_symbol;

use crate::commands::{CmdArg, NumberKind};
use crate::diagnostics::StackFrame;
use crate::error::RuntimeError;
use crate::value::*;
use crate::Runtime;

#[derive(Debug)]
pub enum Flow {
    Normal,
    Return(Value),
    Break,
    Continue,
    Exit(i32),
}

/// Maximum inheritance chain depth.  A genuine single-inheritance chain beyond
/// this cap is treated as a controlled cycle instead of walking forever or
/// blowing the native stack.
pub(crate) const MAX_INHERIT_DEPTH: usize = 128;

/// Walk the parent chain from `start`, recording every class in order.
///
/// Returns a controlled runtime error if a class is revisited (inheritance
/// cycle) or the depth cap is exceeded.
pub(crate) fn ancestor_chain(start: &Rc<ClassValue>) -> Result<Vec<Rc<ClassValue>>, RuntimeError> {
    let mut out: Vec<Rc<ClassValue>> = Vec::new();
    let mut visited: std::collections::HashSet<usize> = std::collections::HashSet::new();
    let mut cur: Option<Rc<ClassValue>> = Some(start.clone());
    while let Some(c) = cur {
        let id = Rc::as_ptr(&c) as usize;
        if !visited.insert(id) {
            return Err(RuntimeError::new(format!(
                "继承链存在循环：回到类 '{}'",
                c.def.name
            )));
        }
        if out.len() >= MAX_INHERIT_DEPTH {
            return Err(RuntimeError::new(format!(
                "继承链深度超过 {} 上限，可能存在循环",
                MAX_INHERIT_DEPTH
            )));
        }
        out.push(c.clone());
        cur = c.parent.clone();
    }
    Ok(out)
}

/// Resolve a method name along the class `extends` parent chain, returning the
/// owning class and the matched method definition.  The first match wins,
/// mirroring ordinary single-inheritance shadowing.
fn find_method_chain(
    class: &Rc<ClassValue>,
    name: &str,
) -> Result<Option<(Rc<ClassValue>, FunctionDef, Rc<str>)>, RuntimeError> {
    let chain = ancestor_chain(class)?;
    for c in &chain {
        if let Some(idx) = c.def.methods.iter().position(|m| m.name == name) {
            let method = c.def.methods[idx].clone();
            // The class precomputed one frame name per method at definition
            // time; the fallback only covers hand-built ClassValues in tests.
            let frame_name = c
                .method_frame_names
                .get(idx)
                .cloned()
                .unwrap_or_else(|| Rc::from(method.name.as_str()));
            return Ok(Some((c.clone(), method, frame_name)));
        }
    }
    Ok(None)
}

/// Resolve an `extends <name>` reference against the defining module's lexical
/// environment.  Resolution order (see handoff §3.1):
///
/// 1. A bare name is looked up directly in the lexical environment.
/// 2. A dotted name `Prefix.Member[.Member]` resolves the prefix as an imported
///    module and walks the remaining segments through public module members;
///    the terminal binding must be a class.
fn resolve_parent_class(env: &Env, name: &str) -> Result<Rc<ClassValue>, RuntimeError> {
    let segments: Vec<&str> = name.split('.').collect();
    if segments.is_empty() || segments.iter().any(|s| s.is_empty()) {
        return Err(RuntimeError::new(format!("无效父类名 '{}'", name)));
    }
    if segments.len() == 1 {
        return match env_get(env, name) {
            Some(Value::Class(c)) => Ok(c),
            Some(other) => Err(RuntimeError::new(format!(
                "'{}' 不是类，不能被继承",
                other.type_name()
            ))),
            None => Err(RuntimeError::new(format!("父类 '{}' 尚未定义", name))),
        };
    }
    let head = segments[0];
    let mut cur = match env_get(env, head) {
        Some(v) => v,
        None => {
            return Err(RuntimeError::new(format!("父类 '{}' 尚未定义", name)));
        }
    };
    for seg in &segments[1..] {
        match cur {
            Value::Module(m) => {
                cur = module_get(&m, seg).ok_or_else(|| {
                    RuntimeError::new(format!("模块 '{}' 没有公开成员 '{}'", m.name, seg))
                })?;
            }
            Value::Class(_) => {
                return Err(RuntimeError::new(format!(
                    "父类 '{}' 不是模块限定的类引用",
                    name
                )));
            }
            other => {
                return Err(RuntimeError::new(format!(
                    "'{}' 不是类，不能被继承",
                    other.type_name()
                )));
            }
        }
    }
    match cur {
        Value::Class(c) => Ok(c),
        other => Err(RuntimeError::new(format!(
            "'{}' 不是类，不能被继承",
            other.type_name()
        ))),
    }
}

/// Decode an enum-variant match pattern.
///
/// Returns `(tag, bindings)`: `tag` is the optional `(enum_name, variant)`
/// match; an empty `enum_name` denotes a bare variant matched by name only.
/// `bindings` is `Some` when the parser lowered the payload binding names into
/// the inline-command stage arguments (the current qualified-pattern shape);
/// `None` means the caller should fall back to `MatchCase.bindings` (the Member
/// shape the frontend is expected to emit after the parser side is aligned).
fn decode_enum_pattern(expr: &Expr) -> (Option<(String, String)>, Option<Vec<String>>) {
    match expr {
        Expr::Member(base, variant, _) => match &**base {
            Expr::Var(enum_name, _) => (Some((enum_name.clone(), variant.clone())), None),
            _ => (None, None),
        },
        Expr::InlineCommand(pipe, _) if pipe.stages.len() == 1 => {
            let st = &pipe.stages[0];
            let segs: Vec<&str> = st.name.split('.').collect();
            if segs.len() != 2 {
                return (None, None);
            }
            let mut names = Vec::new();
            for arg in &st.args {
                match arg {
                    Arg::Expr(Expr::Var(n, _)) => names.push(n.clone()),
                    _ => return (None, None),
                }
            }
            (
                Some((segs[0].to_string(), segs[1].to_string())),
                Some(names),
            )
        }
        _ => (None, None),
    }
}

pub(crate) fn exec_statements(
    rt: &mut Runtime,
    stmts: &[Stmt],
    env: &Env,
) -> Result<Flow, RuntimeError> {
    // The current block environment is a root even when it is not a function
    // call frame (if/for/while/try/catch and ordinary lexical blocks).
    rt.active_envs.push(env.clone());
    let result = (|| -> Result<Flow, RuntimeError> {
        for stmt in stmts {
            // Run-backend step budget (ISS-P0-04): tick per executed statement
            // so a runaway loop exits bounded, aligned with the VM step limit.
            rt.check_step()?;
            // Statement-level GC safe point only: collection never runs inside
            // expression evaluation.
            rt.maybe_collect();
            // `stmt_span` was computed twice per statement (once for the line
            // event, once for the error location). It matches over the whole
            // statement enum, so hoisting it halves that walk.
            let span = stmt_span(stmt);
            rt.obs_line(span.line);
            if let Some(code) = rt.pending_exit {
                return Ok(Flow::Exit(code));
            }
            let flow = exec_stmt(rt, stmt, env).map_err(|e| rt.note_location(e, Some(span)))?;
            match flow {
                Flow::Normal => {
                    if let Some(code) = rt.pending_exit {
                        return Ok(Flow::Exit(code));
                    }
                }
                other => return Ok(other),
            }
        }
        Ok(Flow::Normal)
    })();
    rt.active_envs.pop();
    result
}

pub(crate) fn exec_block(
    rt: &mut Runtime,
    block: &Block,
    parent: &Env,
) -> Result<Flow, RuntimeError> {
    let child = new_env(Some(parent.clone()));
    exec_statements(rt, &block.stmts, &child)
}

/// True when a block contains a construct that can capture its lexical
/// environment (function or class definition, `import`, `module`).  Loop
/// bodies that cannot capture may safely reuse one environment object across
/// iterations instead of allocating a fresh scope each time.
fn block_captures_env(block: &Block) -> bool {
    fn stmt_captures(stmt: &Stmt) -> bool {
        match stmt {
            Stmt::Function(_) | Stmt::Class(_) | Stmt::Import { .. } | Stmt::Module { .. } => true,
            Stmt::If {
                then_block,
                else_block,
                ..
            } => {
                block_captures_env(then_block)
                    || else_block.as_ref().is_some_and(block_captures_env)
            }
            Stmt::For { body, .. } | Stmt::While { body, .. } => block_captures_env(body),
            Stmt::Match { cases, default, .. } => {
                cases.iter().any(|c| block_captures_env(&c.body))
                    || default.as_ref().is_some_and(block_captures_env)
            }
            Stmt::Try {
                body, catch_block, ..
            } => block_captures_env(body) || block_captures_env(catch_block),
            _ => false,
        }
    }
    block.stmts.iter().any(stmt_captures)
}

fn stmt_span(stmt: &Stmt) -> Span {
    match stmt {
        Stmt::Let { span, .. }
        | Stmt::Const { span, .. }
        | Stmt::Set { span, .. }
        | Stmt::If { span, .. }
        | Stmt::For { span, .. }
        | Stmt::While { span, .. }
        | Stmt::Match { span, .. }
        | Stmt::Try { span, .. }
        | Stmt::Throw { span, .. }
        | Stmt::Return { span, .. }
        | Stmt::Break { span }
        | Stmt::Continue { span }
        | Stmt::Module { span, .. }
        | Stmt::Import { span, .. }
        | Stmt::Expr { span, .. }
        | Stmt::Command { span, .. } => *span,
        Stmt::Function(def) => def.span,
        Stmt::Class(def) => def.span,
        Stmt::Interface(def) => def.span,
        Stmt::Enum(def) => def.span,
        Stmt::TypeAlias(def) => def.span,
    }
}

fn exec_stmt(rt: &mut Runtime, stmt: &Stmt, env: &Env) -> Result<Flow, RuntimeError> {
    match stmt {
        Stmt::Let {
            name,
            ty,
            value,
            is_pub,
            ..
        } => {
            let v = match value {
                ValueSource::Expr(expr) => {
                    let v = rt.eval_expr(expr, env)?;
                    if matches!(expr, Expr::Var(_, _)) {
                        rt.maybe_auto_call(v, env)?
                    } else {
                        v
                    }
                }
                ValueSource::Command(pipe) => match pipe.mode {
                    CaptureMode::Capture => {
                        let text = rt.capture_text_from_pipeline(pipe, env)?;
                        Value::text(text)
                    }
                    CaptureMode::Run => rt.run_result_from_pipeline(pipe, env)?,
                    CaptureMode::None => {
                        let out = rt.execute_pipeline_mode(pipe, false, env)?;
                        out.last_value.unwrap_or(Value::Null)
                    }
                },
            };
            if let Some(t) = ty {
                // Erased generics: a `let x:T` annotation naming a type
                // parameter in scope accepts any value.
                if !rt.type_annotation_erased(t) {
                    check_type(&v, t).map_err(|m| {
                        RuntimeError::type_error(format!("变量 '{}' 声明类型：{}", name, m))
                    })?;
                }
            }
            env_define(env, name, v, true, *is_pub, BindingKind::Let, ty.clone())?;
            Ok(Flow::Normal)
        }
        Stmt::Const {
            name,
            ty,
            value,
            is_pub,
            ..
        } => {
            let v = rt.eval_expr(value, env)?;
            if let Some(t) = ty {
                if !rt.type_annotation_erased(t) {
                    check_type(&v, t).map_err(|m| {
                        RuntimeError::type_error(format!("常量 '{}' 声明类型：{}", name, m))
                    })?;
                }
            }
            env_define(env, name, v, false, *is_pub, BindingKind::Const, ty.clone())?;
            Ok(Flow::Normal)
        }
        Stmt::Set { target, value, .. } => {
            let v = rt.eval_expr(value, env)?;
            match target {
                AssignTarget::Var(name, _) => {
                    if name == "status" {
                        return Err(RuntimeError::new("status 是只读全局变量，不能被 set"));
                    }
                    env_assign(env, name, v)?;
                }
                AssignTarget::Member(base, field, _) => {
                    let obj = rt.eval_expr(base, env)?;
                    match &obj {
                        Value::Object(o) => set_object_field(o, field, v)?,
                        Value::Map(m) => {
                            let mut entries = m.borrow_mut();
                            if let Some(e) = entries.iter_mut().find(|(k, _)| k == field) {
                                e.1 = v;
                            } else {
                                entries.push((field.clone(), v));
                            }
                        }
                        other => {
                            return Err(RuntimeError::type_error(format!(
                                "不能给 {} 类型的字段 '{}' 赋值",
                                other.type_name(),
                                field
                            )));
                        }
                    }
                }
            }
            Ok(Flow::Normal)
        }
        Stmt::Function(def) => {
            check_user_symbol("函数", &def.name, &rt.resolver).map_err(RuntimeError::new)?;
            let function_def = crate::ast_clone::clone_function_def(def);
            let frame_name = Rc::from(function_def.name.as_str());
            let fv = Rc::new(FunctionValue {
                def: function_def,
                closure: env.clone(),
                def_file: rt.current_file.clone(),
                frame_name,
            });
            let fv_val = Value::Function(fv);
            crate::gc::register_value(&fv_val);
            env_define(
                env,
                &def.name,
                fv_val,
                false,
                def.is_pub,
                BindingKind::Function,
                None,
            )?;
            Ok(Flow::Normal)
        }
        Stmt::Class(def) => {
            check_user_symbol("类", &def.name, &rt.resolver).map_err(RuntimeError::new)?;
            let parent = match &def.extends {
                Some(name) if name == &def.name => {
                    return Err(RuntimeError::new(format!("类 '{}' 不能继承自身", def.name)));
                }
                Some(name) => Some(resolve_parent_class(env, name)?),
                None => None,
            };
            let class_def = crate::ast_clone::clone_class_def(def);
            let method_frame_names = class_def
                .methods
                .iter()
                .map(|m| Rc::from(m.name.as_str()))
                .collect();
            let constructor_frame_name = class_def
                .constructor
                .as_ref()
                .map(|_| Rc::from(format!("new {}", class_def.name).as_str()));
            let cv = Rc::new(ClassValue {
                def: class_def,
                closure: env.clone(),
                parent,
                def_file: rt.current_file.clone(),
                method_frame_names,
                constructor_frame_name,
            });
            let cv_val = Value::Class(cv);
            crate::gc::register_value(&cv_val);
            env_define(
                env,
                &def.name,
                cv_val,
                false,
                def.is_pub,
                BindingKind::Class,
                None,
            )?;
            Ok(Flow::Normal)
        }
        // Interfaces and type aliases are already expanded / resolved by the
        // parser; the runtime has nothing to bind for them.
        Stmt::Interface(_) | Stmt::TypeAlias(_) => Ok(Flow::Normal),
        Stmt::Enum(def) => {
            check_user_symbol("枚举", &def.name, &rt.resolver).map_err(RuntimeError::new)?;
            let ed = Rc::new(EnumDefValue {
                name: def.name.clone(),
                variants: def.variants.clone(),
                params: def.variant_params.clone(),
            });
            env_define(
                env,
                &def.name,
                Value::EnumDef(ed),
                false,
                def.is_pub,
                BindingKind::Const,
                None,
            )?;
            Ok(Flow::Normal)
        }
        Stmt::If {
            cond,
            then_block,
            else_block,
            ..
        } => {
            let c = rt.eval_expr(cond, env)?;
            let b = expect_bool(&c, "if 条件")?;
            if b {
                exec_block(rt, then_block, env)
            } else if let Some(eb) = else_block {
                exec_block(rt, eb, env)
            } else {
                Ok(Flow::Normal)
            }
        }
        Stmt::For {
            var, iter, body, ..
        } => {
            let it = rt.eval_expr(iter, env)?;
            let items: Vec<Value> = match &it {
                Value::List(l) => l.borrow().clone(),
                Value::Map(m) => m
                    .borrow()
                    .iter()
                    .map(|(k, _)| Value::text(k.clone()))
                    .collect(),
                Value::Text(s) => s.chars().map(Value::text).collect(),
                Value::Bytes(b) => b.iter().map(|u| Value::Int(*u as i64)).collect(),
                other => {
                    return Err(RuntimeError::type_error(format!(
                        "for 不能迭代 {} 类型（支持 List、Map、Text、Bytes）",
                        other.type_name()
                    )));
                }
            };
            let mgr_len = rt.managed_roots.len();
            for item in &items {
                rt.push_managed(item.clone());
            }
            let flow = (|| -> Result<Flow, RuntimeError> {
                // Same per-iteration environment reuse as `while`: reuse one
                // scope and rebind the loop variable unless the body captures it.
                let reusable = !block_captures_env(body);
                let mut reused_env: Option<Env> = if reusable {
                    Some(new_env(Some(env.clone())))
                } else {
                    None
                };
                for item in items {
                    // ISS-W4-01: tick one budget step per iteration so an empty
                    // body over a large list still hits the step budget instead
                    // of looping without any statement-level tick.
                    rt.check_step()?;
                    let iter_env = match reused_env.take() {
                        Some(e) => {
                            e.borrow_mut().vars.clear();
                            e
                        }
                        None => new_env(Some(env.clone())),
                    };
                    env_define(&iter_env, var, item, true, false, BindingKind::Let, None)?;
                    let flow = exec_statements(rt, &body.stmts, &iter_env)?;
                    match flow {
                        Flow::Normal => {}
                        Flow::Continue => {}
                        Flow::Break => break,
                        other => return Ok(other),
                    }
                    if reusable {
                        reused_env = Some(iter_env);
                    }
                }
                Ok(Flow::Normal)
            })();
            rt.restore_managed(mgr_len);
            flow
        }
        Stmt::While { cond, body, .. } => {
            // Loop bodies re-declare their locals every iteration, so a fresh
            // environment per iteration is semantically right but allocates a
            // HashMap (and a GC registration) each time — the single largest
            // cost in a hot loop.  When the body cannot capture the iteration
            // environment (no function/class definition inside) we reuse one
            // environment and clear its bindings, which is observably identical
            // and removes the allocation from the loop.
            let reusable = !block_captures_env(body);
            let mut reused_env: Option<Env> = if reusable {
                Some(new_env(Some(env.clone())))
            } else {
                None
            };
            loop {
                let c = rt.eval_expr(cond, env)?;
                let b = expect_bool(&c, "while 条件")?;
                if !b {
                    break;
                }
                // ISS-W4-01: tick one budget step per true iteration before the
                // body, so an empty body (`while true {}`) still hits the step
                // budget. `while false {}` performs zero iterations and burns
                // no iteration step.
                rt.check_step()?;
                let body_env = match reused_env.take() {
                    Some(e) => {
                        e.borrow_mut().vars.clear();
                        e
                    }
                    None => new_env(Some(env.clone())),
                };
                let flow = exec_statements(rt, &body.stmts, &body_env)?;
                match flow {
                    Flow::Normal => {}
                    Flow::Continue => {}
                    Flow::Break => break,
                    other => return Ok(other),
                }
                if reusable {
                    reused_env = Some(body_env);
                }
            }
            Ok(Flow::Normal)
        }
        Stmt::Match {
            subject,
            cases,
            default,
            ..
        } => {
            let subj = rt.eval_expr(subject, env)?;
            let mgr_len = rt.managed_roots.len();
            rt.push_managed(subj.clone());
            let result = (|| -> Result<Flow, RuntimeError> {
                for case in cases {
                    // Enum variant patterns are matched by tag without evaluating
                    // the pattern as a standalone expression: qualified `Enum.Variant`,
                    // and bare `Variant` (empty base identifier) which matches by
                    // variant name only.  The parser currently lowers a qualified
                    // payload pattern `Enum.Variant(a, b)` into an inline-command
                    // stage `Enum.Variant` whose argument names carry the binding
                    // identifiers, so both the Member shape and that lowering are
                    // decoded here.  Any other pattern falls back to plain value
                    // equality against an evaluated pattern expression.
                    let (tag, decoded) = decode_enum_pattern(&case.pattern);
                    let pat_bindings: Vec<String> = match decoded {
                        Some(v) => v,
                        None => case.bindings.clone(),
                    };
                    let matches = match &tag {
                        Some((enum_name, variant)) => match &subj {
                            Value::Enum(e) => {
                                (enum_name.is_empty() || e.enum_name == *enum_name)
                                    && e.variant == *variant
                            }
                            _ => false,
                        },
                        None => {
                            let pat = rt.eval_expr(&case.pattern, env)?;
                            value_eq(&subj, &pat)?
                        }
                    };
                    if matches {
                        let body_env = new_env(Some(env.clone()));
                        if !pat_bindings.is_empty() {
                            let e = match &subj {
                                Value::Enum(e) => e.clone(),
                                other => {
                                    return Err(RuntimeError::type_error(format!(
                                        "match 绑定只能作用于带关联值的枚举，得到 {}",
                                        other.type_name()
                                    )));
                                }
                            };
                            if e.payload.len() != pat_bindings.len() {
                                return Err(RuntimeError::new(format!(
                                    "枚举变体 '{}.{}' 绑定数不匹配：需要 {} 个，实际带 {} 个关联值",
                                    e.enum_name,
                                    e.variant,
                                    pat_bindings.len(),
                                    e.payload.len()
                                )));
                            }
                            for (name, val) in pat_bindings.iter().zip(e.payload.iter().cloned()) {
                                env_define(
                                    &body_env,
                                    name,
                                    val,
                                    false,
                                    false,
                                    BindingKind::Let,
                                    None,
                                )?;
                            }
                        }
                        return exec_statements(rt, &case.body.stmts, &body_env);
                    }
                }
                if let Some(d) = default {
                    return exec_block(rt, d, env);
                }
                Ok(Flow::Normal)
            })();
            rt.restore_managed(mgr_len);
            result
        }
        Stmt::Try {
            body,
            catch_var,
            catch_block,
            ..
        } => {
            let body_env = new_env(Some(env.clone()));
            match exec_statements(rt, &body.stmts, &body_env) {
                Ok(flow) => Ok(flow),
                Err(err) => {
                    let catch_env = new_env(Some(env.clone()));
                    let ev = Value::Error(Rc::new(ErrorValue {
                        message: err.message.clone(),
                        code: err.code,
                    }));
                    env_define(
                        &catch_env,
                        catch_var,
                        ev,
                        false,
                        false,
                        BindingKind::Let,
                        None,
                    )?;
                    exec_statements(rt, &catch_block.stmts, &catch_env)
                }
            }
        }
        Stmt::Throw { value, span, .. } => {
            let v = rt.eval_expr(value, env)?;
            let mut err = value_to_error(&v);
            err.note_location(Some(*span), rt.current_file.as_deref().map(str::to_owned));
            Err(err)
        }
        Stmt::Return { value, .. } => {
            let v = match value {
                Some(e) => rt.eval_expr(e, env)?,
                None => Value::Null,
            };
            Ok(Flow::Return(v))
        }
        Stmt::Break { .. } => Ok(Flow::Break),
        Stmt::Continue { .. } => Ok(Flow::Continue),
        Stmt::Module { name, .. } => {
            rt.current_module = name.clone();
            Ok(Flow::Normal)
        }
        Stmt::Import { name, .. } => {
            let module = rt.import_module(name)?;
            let short = name.rsplit('.').next().unwrap_or(name);
            let short = short.to_string();
            env_define(env, &short, module, false, false, BindingKind::Import, None)?;
            Ok(Flow::Normal)
        }
        Stmt::Expr { expr, .. } => {
            let _ = rt.eval_expr(expr, env)?;
            Ok(Flow::Normal)
        }
        Stmt::Command { line, .. } => {
            rt.execute_command_line(line, env)?;
            Ok(Flow::Normal)
        }
    }
}

fn native_zero_arg_callable(module: &str, name: &str) -> bool {
    // 容器构造器的判定与 VM/CLI 共用 `mynux_std`；`fs.cwd` / `time.now_ms` 是
    // tree 独有（VM 不接入这两个模块），因此在此额外并上。
    mynux_std::std_zero_arg_value_callable(module, name)
        || matches!((module, name), ("fs", "cwd") | ("time", "now_ms"))
}

fn expect_bool(v: &Value, what: &str) -> Result<bool, RuntimeError> {
    match v {
        Value::Bool(b) => Ok(*b),
        other => Err(RuntimeError::type_error(format!(
            "{}必须是 Bool，实际为 {}",
            what,
            other.type_name()
        ))),
    }
}

fn value_to_error(v: &Value) -> RuntimeError {
    match v {
        Value::Error(e) => RuntimeError::with_code(e.message.clone(), e.code),
        other => RuntimeError::with_code(other.display_plain(), 1),
    }
}

/// Type parameter names declared by the class that *declares* `field`, walking
/// the ancestor chain.  Used to decide whether the field's type annotation is a
/// (runtime-erased) type parameter rather than a concrete type.
fn declaring_type_params(class: &Rc<ClassValue>, field: &str) -> Vec<String> {
    let mut cur = Some(class.clone());
    let mut depth = 0;
    while let Some(c) = cur {
        if c.def.fields.iter().any(|f| f.name == field) {
            return c.type_params_names();
        }
        cur = c.parent.clone();
        depth += 1;
        if depth > MAX_INHERIT_DEPTH {
            break;
        }
    }
    class.type_params_names()
}

fn set_object_field(
    obj: &Rc<RefCell<ObjectInstance>>,
    field: &str,
    val: Value,
) -> Result<(), RuntimeError> {
    let mut o = obj.borrow_mut();
    // Field declarations are looked up along the ancestor chain as well, so a
    // cross-file subclass (whose front-end declaration was not flattened) can
    // still set fields initialized by an ancestor constructor.
    let mut decl: Option<FieldDef> = None;
    let mut chain_cur: Option<Rc<ClassValue>> = Some(o.class.clone());
    let mut depth = 0;
    while let Some(c) = chain_cur {
        if let Some(f) = c.def.fields.iter().find(|f| f.name == field).cloned() {
            decl = Some(f);
            break;
        }
        chain_cur = c.parent.clone();
        depth += 1;
        if depth > MAX_INHERIT_DEPTH {
            return Err(RuntimeError::new("继承链深度超过上限，可能存在循环"));
        }
    }
    let decl = decl.ok_or_else(|| {
        RuntimeError::new(format!(
            "类 '{}' 没有声明字段 '{}'",
            o.class.def.name, field
        ))
    })?;
    // Erased generics: a field whose declared type names one of the declaring
    // class's type parameters accepts any value (the parameter is erased at
    // runtime).  Look the declaration up on the owner of the field, not on the
    // instance's dynamic class, so `Box<Int>(10)` does not compare `Int`
    // against the literal `T`.
    if !is_erased_type(&decl.ty, &declaring_type_params(&o.class, field)) {
        check_type(&val, &decl.ty).map_err(|m| {
            RuntimeError::type_error(format!(
                "字段 '{}.{}' 类型不匹配：{}",
                o.class.def.name, field, m
            ))
        })?;
    }
    o.fields.insert(field.to_string(), val);
    Ok(())
}

impl Runtime {
    /// True when a `ty:T` annotation names a type parameter that is in scope at
    /// the current call site (the enclosing method's class or the function's
    /// own generic list).  Such an annotation is erased at runtime.
    pub(crate) fn type_annotation_erased(&self, ty: &str) -> bool {
        if let Some(class) = &self.current_method_class {
            if class.type_params_names().iter().any(|p| p == ty) {
                return true;
            }
        }
        self.generic_params_in_scope.iter().any(|p| p == ty)
    }

    pub(crate) fn maybe_auto_call(&mut self, v: Value, env: &Env) -> Result<Value, RuntimeError> {
        match &v {
            Value::Function(f) if f.def.params.is_empty() => {
                self.call_function(f, Vec::new(), None, env)
            }
            Value::Class(c) => {
                let c = c.clone();
                self.construct_class(&c, Vec::new(), env)
            }
            _ => Ok(v),
        }
    }

    pub(crate) fn eval_expr(&mut self, expr: &Expr, env: &Env) -> Result<Value, RuntimeError> {
        // Allocation-free fast path for the two most frequent expression nodes
        // in loop bodies (literals and variable reads). Semantics and error spans
        // match the general work-stack evaluator below.
        match expr {
            Expr::Literal(lit, _) => {
                return Ok(match lit {
                    Literal::Null => Value::Null,
                    Literal::Bool(b) => Value::Bool(*b),
                    Literal::Int(i) => Value::Int(*i),
                    Literal::Float(f) => Value::Float(*f),
                    Literal::Text(s) => Value::text(s.clone()),
                });
            }
            Expr::Var(name, span) if name != "super" => {
                let v = if let Some(v) = env_get(env, name) {
                    Some(v)
                } else if name == "status" {
                    Some(Value::Int(self.session.last_status as i64))
                } else if name == "last_job" {
                    Some(match &self.session.last_job {
                        Some(j) => Value::Job(j.clone()),
                        None => Value::Null,
                    })
                } else {
                    None
                };
                return match v {
                    Some(v) => Ok(v),
                    None => Err(RuntimeError::new(format!("未定义变量 '{}'", name)))
                        .map_err(|e| self.note_location(e, Some(*span))),
                };
            }
            Expr::Binary(left, op, right, span)
                if matches!(**left, Expr::Literal(_, _) | Expr::Var(_, _))
                    && matches!(**right, Expr::Literal(_, _) | Expr::Var(_, _)) =>
            {
                let l = self.eval_expr(left, env)?;
                let r = self.eval_expr(right, env)?;
                return eval_binary_values(l, *op, r)
                    .map_err(|e| self.note_location(e, Some(*span)));
            }
            _ => {}
        }
        self.eval_expr_stack(expr, env)
            .map_err(|e| self.note_location(e, Some(expr.span())))
    }

    /// Explicit work-stack expression evaluator.
    ///
    /// The expression tree is walked with an in-memory task stack instead of
    /// Rust-level recursion, so a deep left- or right-associative operator
    /// chain (tens/hundreds of thousands of binary nodes) does not grow the
    /// native interpreter stack.  Evaluation order, short-circuit semantics,
    /// type errors and i64 wrapping are kept identical to the previous
    /// recursive walk.
    fn eval_expr_stack<'a>(&mut self, root: &'a Expr, env: &Env) -> Result<Value, RuntimeError> {
        let mut tasks: Vec<Task<'a>> = Vec::new();
        let mut values: Vec<Value> = Vec::new();
        tasks.push(Task::Eval(root));
        while let Some(task) = tasks.pop() {
            match task {
                Task::Eval(e) => {
                    self.eval_expr_push(e, env, &mut tasks, &mut values)?;
                }
                Task::AfterMember { member, span } => {
                    let recv = values.pop().expect("member receiver on value stack");
                    match self.auto_member(&recv, member, env) {
                        Ok(v) => values.push(v),
                        Err(mut e) => {
                            // Keep the inner diagnostic's more precise span and
                            // stack; the enclosing location is attached through
                            // `note_location` only when the inner error has none.
                            e.note_location(
                                Some(span),
                                self.current_file.as_deref().map(str::to_owned),
                            );
                            return Err(e);
                        }
                    }
                }
                Task::AfterIndex { span } => {
                    let idx = values.pop().expect("index operand on value stack");
                    let base = values.pop().expect("index base on value stack");
                    values.push(index_value(&base, &idx).map_err(|e| {
                        let mut e = e;
                        e.note_location(
                            Some(span),
                            self.current_file.as_deref().map(str::to_owned),
                        );
                        e
                    })?);
                }
                Task::AfterUnary { op, span } => {
                    let v = values.pop().expect("unary operand on value stack");
                    values.push(eval_unary(op, v, span)?);
                }
                Task::AfterBinLeft { right, op } => {
                    let left = values.last().expect("binary left on value stack");
                    match op {
                        BinOp::And => {
                            let lb = expect_bool(left, "and 左操作数")?;
                            if !lb {
                                values.pop();
                                values.push(Value::Bool(false));
                            } else {
                                tasks.push(Task::AfterBinCombine { op });
                                tasks.push(Task::Eval(right));
                            }
                        }
                        BinOp::Or => {
                            let lb = expect_bool(left, "or 左操作数")?;
                            if lb {
                                values.pop();
                                values.push(Value::Bool(true));
                            } else {
                                tasks.push(Task::AfterBinCombine { op });
                                tasks.push(Task::Eval(right));
                            }
                        }
                        _ => {
                            tasks.push(Task::AfterBinCombine { op });
                            tasks.push(Task::Eval(right));
                        }
                    }
                }
                Task::AfterBinCombine { op } => {
                    let r = values.pop().expect("binary right on value stack");
                    let l = values.pop().expect("binary left on value stack");
                    values.push(eval_binary_values(l, op, r)?);
                }
            }
        }
        Ok(values.pop().expect("evaluated expression on value stack"))
    }

    fn eval_expr_push<'a>(
        &mut self,
        e: &'a Expr,
        env: &Env,
        tasks: &mut Vec<Task<'a>>,
        values: &mut Vec<Value>,
    ) -> Result<(), RuntimeError> {
        let span = e.span();
        let outcome: Result<Value, RuntimeError> = match e {
            Expr::Literal(lit, _) => Ok(match lit {
                Literal::Null => Value::Null,
                Literal::Bool(b) => Value::Bool(*b),
                Literal::Int(i) => Value::Int(*i),
                Literal::Float(f) => Value::Float(*f),
                Literal::Text(s) => Value::text(s.clone()),
            }),
            Expr::Interp(parts, _) => {
                // Same evaluator as command-argument interpolation: one
                // grammar and one set of runtime rules for both contexts.
                let out = self.eval_word_parts_text(parts, env)?;
                Ok(Value::text(out))
            }
            Expr::Var(name, _span) => {
                if name == "super" {
                    match &self.current_method_class {
                        Some(owner) => {
                            // `super` stays bound to the receiver object; the
                            // ancestor lookup uses the method's declaring class,
                            // not the object's dynamic type.
                            match &self.current_self {
                                Some(Value::Object(_)) => {}
                                _ => return Err(RuntimeError::new("super 只能出现在类方法内部")),
                            }
                            let parent = owner.parent.clone().ok_or_else(|| {
                                RuntimeError::new("当前类没有父类，不能使用 super")
                            })?;
                            Ok(Value::Class(parent))
                        }
                        None => Err(RuntimeError::new("super 只能出现在类方法内部")),
                    }
                } else if let Some(v) = env_get(env, name) {
                    Ok(v)
                } else if name == "status" {
                    Ok(Value::Int(self.session.last_status as i64))
                } else if name == "last_job" {
                    Ok(match &self.session.last_job {
                        Some(j) => Value::Job(j.clone()),
                        None => Value::Null,
                    })
                } else {
                    // The location is recorded on the structured diagnostic and
                    // printed once by the renderer; do not embed another
                    // `line:col:` prefix in the catch-visible message.
                    Err(RuntimeError::new(format!("未定义变量 '{}'", name)))
                }
            }
            Expr::Member(base, member, span) => {
                tasks.push(Task::AfterMember {
                    member,
                    span: *span,
                });
                tasks.push(Task::Eval(base));
                return Ok(());
            }
            Expr::Unary(op, inner, span) => {
                tasks.push(Task::AfterUnary {
                    op: *op,
                    span: *span,
                });
                tasks.push(Task::Eval(inner));
                return Ok(());
            }
            Expr::Binary(left, op, right, _) => {
                tasks.push(Task::AfterBinLeft { right, op: *op });
                tasks.push(Task::Eval(left));
                return Ok(());
            }
            Expr::CommandSubst(line, _) => {
                let out = self.execute_command_line_capture(line, env)?;
                if out.code != 0 {
                    let detail = String::from_utf8_lossy(&out.stderr);
                    let detail = detail.trim();
                    let msg = if detail.is_empty() {
                        format!("命令替换退出码 {}", out.code)
                    } else {
                        format!("命令替换退出码 {}：{}", out.code, detail)
                    };
                    return Err(RuntimeError::command_error(msg, out.code as i64));
                }
                Ok(Value::text(trim_command_output(&out.stdout)))
            }
            Expr::CommandExpr(pipe, _) => match pipe.mode {
                CaptureMode::Capture => {
                    let t = self.capture_text_from_pipeline(pipe, env)?;
                    Ok(Value::text(t))
                }
                CaptureMode::Run => self.run_result_from_pipeline(pipe, env),
                CaptureMode::None => {
                    Err(RuntimeError::new("内部错误：CommandExpr 缺少 capture/run"))
                }
            },
            Expr::InlineCommand(pipe, _) => {
                let out = self.execute_pipeline_mode(pipe, false, env)?;
                Ok(out.last_value.unwrap_or(Value::Null))
            }
            Expr::Index(base, idx, _) => {
                tasks.push(Task::AfterIndex { span });
                tasks.push(Task::Eval(idx));
                tasks.push(Task::Eval(base));
                return Ok(());
            }
            Expr::Await(inner, _) => {
                let target = self.eval_expr(inner, env)?;
                let handle = match &target {
                    Value::Future(h) => h.task,
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "await 只能作用于 Future，得到 {}",
                            other.type_name()
                        )));
                    }
                };
                Ok(self.await_future(handle)?)
            }
        };
        match outcome {
            Ok(v) => values.push(v),
            Err(err) => {
                let err = self.note_location(err, Some(span));
                return Err(err);
            }
        }
        Ok(())
    }

    pub(crate) fn auto_member(
        &mut self,
        recv: &Value,
        member: &str,
        env: &Env,
    ) -> Result<Value, RuntimeError> {
        match recv {
            Value::Future(_) => match member {
                "cancel" => self.call_member_value(recv, member, Vec::new(), env),
                other => Err(RuntimeError::new(format!(
                    "Future 没有成员 '{}'（可用：cancel）",
                    other
                ))),
            },
            Value::Object(o) => {
                let (has_field, method) = {
                    let obj = o.borrow();
                    let has_field = obj.fields.contains_key(member);
                    let method = find_method_chain(&obj.class, member)?;
                    (has_field, method)
                };
                if has_field {
                    let v = o.borrow().fields.get(member).cloned().unwrap();
                    return Ok(v);
                }
                if let Some((owner, m, frame_name)) = method {
                    return self.call_class_method(o, &owner, &m, frame_name, Vec::new(), env);
                }
                Err(RuntimeError::new(format!(
                    "类 '{}' 的实例没有字段或方法 '{}'",
                    o.borrow().class.def.name,
                    member
                )))
            }
            Value::Class(c) => self.call_super_method(c, member, Vec::new(), env),
            Value::Module(m) => match module_get(m, member) {
                Some(Value::Function(f)) if f.def.params.is_empty() => {
                    self.call_function(&f, Vec::new(), None, env)
                }
                Some(Value::Native(n)) if native_zero_arg_callable(&n.module, &n.name) => {
                    self.call_native(&n, Vec::new(), env)
                }
                Some(v) => Ok(v),
                None => Err(RuntimeError::new(format!(
                    "模块 '{}' 没有公开成员 '{}'",
                    m.name, member
                ))),
            },
            Value::EnumDef(d) => match d.variants.iter().position(|v| *v == member) {
                Some(idx) => {
                    let params = &d.params[idx];
                    if !params.is_empty() {
                        return Err(RuntimeError::new(format!(
                            "枚举变体 '{}.{}' 带关联值（需要 {} 个参数），请以构造形式传参",
                            d.name,
                            member,
                            params.len()
                        )));
                    }
                    let v = Value::Enum(Rc::new(EnumValue {
                        enum_name: d.name.clone(),
                        variant: member.to_string(),
                        payload: Vec::new(),
                    }));
                    crate::gc::register_value(&v);
                    Ok(v)
                }
                None => Err(RuntimeError::new(format!(
                    "枚举 '{}' 没有变体 '{}'（可用：{}）",
                    d.name,
                    member,
                    d.variants.join(", ")
                ))),
            },
            Value::Enum(e) => Err(RuntimeError::new(format!(
                "枚举值 '{}.{}' 没有成员 '{}'",
                e.enum_name, e.variant, member
            ))),
            Value::ProcessResult(r) => match member {
                "code" => Ok(Value::Int(r.code)),
                "stdout" => Ok(Value::text(r.stdout.clone())),
                "stderr" => Ok(Value::text(r.stderr.clone())),
                _ => Err(RuntimeError::new(format!(
                    "ProcessResult 没有成员 '{}'（可用：code、stdout、stderr）",
                    member
                ))),
            },
            Value::Error(e) => match member {
                "message" => Ok(Value::text(e.message.clone())),
                "code" => Ok(Value::Int(e.code)),
                _ => Err(RuntimeError::new(format!(
                    "Error 没有成员 '{}'（可用：message、code）",
                    member
                ))),
            },
            Value::Job(j) => {
                if member == "wait" {
                    return self.call_member_value(recv, member, Vec::new(), env);
                }
                let mut job = j.borrow_mut();
                job.poll();
                match member {
                    "id" => Ok(Value::Int(job.id as i64)),
                    "pid" => Ok(Value::Int(job.pid as i64)),
                    "status" => Ok(Value::text(job.status.clone())),
                    "code" => Ok(match job.code {
                        Some(c) => Value::Int(c as i64),
                        None => Value::Null,
                    }),
                    _ => Err(RuntimeError::new(format!(
                        "Job 没有成员 '{}'（可用：id、pid、status、code）",
                        member
                    ))),
                }
            }
            Value::Map(m) => {
                if let Some((_, v)) = m.borrow().iter().find(|(k, _)| k == member) {
                    return Ok(v.clone());
                }
                match member {
                    "len" => self.native_list_map_method(recv, "len", Vec::new(), env),
                    "keys" => self.native_list_map_method(recv, "keys", Vec::new(), env),
                    "values" => self.native_list_map_method(recv, "values", Vec::new(), env),
                    "is_empty" => self.native_list_map_method(recv, "is_empty", Vec::new(), env),
                    _ => Err(RuntimeError::new(format!("Map 中不存在键 '{}'", member))),
                }
            }
            Value::Text(_) => match member {
                "lines" | "trim" | "len" | "lower" | "upper" => {
                    self.native_text_method(recv, member, Vec::new())
                }
                "split" | "join" | "replace" | "contains" => Err(RuntimeError::new(format!(
                    "Text 方法 '{}' 需要参数，请写成 obj.{} arg...",
                    member, member
                ))),
                _ => Err(RuntimeError::new(format!("Text 没有成员 '{}'", member))),
            },
            Value::List(_) => match member {
                "len" | "first" | "last" | "is_empty" => {
                    self.native_list_map_method(recv, member, Vec::new(), env)
                }
                _ => Err(RuntimeError::new(format!(
                    "List 没有零参数成员 '{}'（方法调用请写 obj.{} arg...）",
                    member, member
                ))),
            },
            Value::Bytes(_) => match member {
                "len" => self.native_list_map_method(recv, "len", Vec::new(), env),
                _ => Err(RuntimeError::new(format!("Bytes 没有成员 '{}'", member))),
            },
            other => Err(RuntimeError::new(format!(
                "{} 类型没有成员 '{}'",
                other.type_name(),
                member
            ))),
        }
    }

    /// Call a member with explicit command arguments (`obj.method arg...`).
    pub(crate) fn call_member_value(
        &mut self,
        recv: &Value,
        member: &str,
        args: Vec<CmdArg>,
        env: &Env,
    ) -> Result<Value, RuntimeError> {
        match recv {
            Value::Future(h) => match member {
                "cancel" => {
                    if !args.is_empty() {
                        return Err(RuntimeError::new("Future.cancel 不需要参数"));
                    }
                    let ok = self.async_cancel_bool(h.task)?;
                    Ok(Value::Bool(ok))
                }
                other => Err(RuntimeError::new(format!(
                    "Future 没有方法 '{}'（可用：cancel）",
                    other
                ))),
            },
            Value::Object(o) => {
                let method = find_method_chain(&o.borrow().class, member)?;
                match method {
                    Some((owner, m, frame_name)) => {
                        self.call_class_method(o, &owner, &m, frame_name, args, env)
                    }
                    None => Err(RuntimeError::new(format!(
                        "类 '{}' 没有方法 '{}'",
                        o.borrow().class.def.name,
                        member
                    ))),
                }
            }
            Value::Class(c) => self.call_super_method(c, member, args, env),
            Value::Module(m) => {
                let val = module_get(m, member);
                match val {
                    Some(v) => {
                        self.call_callable_value(&v, args, env, &format!("{}.{}", m.name, member))
                    }
                    None => Err(RuntimeError::new(format!(
                        "模块 '{}' 没有公开成员 '{}'",
                        m.name, member
                    ))),
                }
            }
            Value::EnumDef(d) => {
                let Some(idx) = d.variants.iter().position(|v| *v == member) else {
                    return Err(RuntimeError::new(format!(
                        "枚举 '{}' 没有变体 '{}'（可用：{}）",
                        d.name,
                        member,
                        d.variants.join(", ")
                    )));
                };
                let params = &d.params[idx];
                if params.len() != args.len() {
                    return Err(RuntimeError::new(format!(
                        "枚举变体 '{}.{}' 需要 {} 个关联值，实际传入 {} 个",
                        d.name,
                        member,
                        params.len(),
                        args.len()
                    )));
                }
                let payload: Vec<Value> = args.into_iter().map(|a| a.value).collect();
                let v = Value::Enum(Rc::new(EnumValue {
                    enum_name: d.name.clone(),
                    variant: member.to_string(),
                    payload,
                }));
                crate::gc::register_value(&v);
                Ok(v)
            }
            Value::Text(_) => self.native_text_method(recv, member, args),
            Value::List(_) | Value::Map(_) | Value::Bytes(_) => {
                self.native_list_map_method(recv, member, args, env)
            }
            Value::Job(j) => {
                if member == "wait" {
                    if !args.is_empty() {
                        return Err(RuntimeError::new("Job.wait 不需要参数"));
                    }
                    let mut job = j.borrow_mut();
                    let mut last_code = 0;
                    if job.children.is_empty() {
                        if let Some(c) = job.code {
                            last_code = c;
                        }
                    } else {
                        for child in job.children.iter_mut() {
                            match child.wait() {
                                Ok(st) => last_code = status_to_code(st),
                                Err(e) => {
                                    return Err(RuntimeError::new(format!(
                                        "等待后台任务失败: {}",
                                        e
                                    )));
                                }
                            }
                        }
                        job.children.clear();
                        job.code = Some(last_code);
                        job.status = if last_code == 0 {
                            "done".into()
                        } else {
                            "failed".into()
                        };
                    }
                    return Ok(Value::Int(last_code as i64));
                }
                Err(RuntimeError::new(format!("Job 没有方法 '{}'", member)))
            }
            other => Err(RuntimeError::new(format!(
                "{} 类型没有方法 '{}'",
                other.type_name(),
                member
            ))),
        }
    }

    pub(crate) fn call_callable_value(
        &mut self,
        v: &Value,
        args: Vec<CmdArg>,
        env: &Env,
        what: &str,
    ) -> Result<Value, RuntimeError> {
        match v {
            Value::Function(f) => {
                let f = f.clone();
                self.call_function(&f, args, None, env)
            }
            Value::Class(c) => {
                let c = c.clone();
                self.construct_class(&c, args, env)
            }
            Value::Native(n) => {
                let n = n.clone();
                self.call_native(&n, args, env)
            }
            other => Err(RuntimeError::type_error(format!(
                "'{}' 不是可调用对象（实际为 {}）",
                what,
                other.type_name()
            ))),
        }
    }

    pub(crate) fn call_class_method(
        &mut self,
        obj: &Rc<RefCell<ObjectInstance>>,
        owner: &Rc<ClassValue>,
        method: &FunctionDef,
        frame_name: Rc<str>,
        args: Vec<CmdArg>,
        caller_env: &Env,
    ) -> Result<Value, RuntimeError> {
        let fv = Rc::new(FunctionValue {
            def: crate::ast_clone::clone_function_def(method),
            closure: owner.closure.clone(),
            def_file: owner.def_file.clone(),
            frame_name,
        });
        let fv_val = Value::Function(fv.clone());
        crate::gc::register_value(&fv_val);
        let prev_method_class = self.current_method_class.clone();
        self.current_method_class = Some(owner.clone());
        let res =
            self.call_function_method(&fv, args, Some(Value::Object(obj.clone())), caller_env);
        self.current_method_class = prev_method_class;
        res
    }

    /// Invoke a method reached through `super.method` (or any class-chain owner)
    /// with the original receiver as `self`.
    fn call_super_method(
        &mut self,
        class: &Rc<ClassValue>,
        member: &str,
        args: Vec<CmdArg>,
        env: &Env,
    ) -> Result<Value, RuntimeError> {
        let Some((owner, m, frame_name)) = find_method_chain(class, member)? else {
            return Err(RuntimeError::new(format!(
                "类 '{}' 的父类链上没有方法 '{}'",
                class.def.name, member
            )));
        };
        let self_val = self
            .current_self
            .clone()
            .ok_or_else(|| RuntimeError::new("super 只能出现在类方法内部"))?;
        let obj = match &self_val {
            Value::Object(o) => o.clone(),
            _ => return Err(RuntimeError::new("super 只能出现在类方法内部")),
        };
        self.call_class_method(&obj, &owner, &m, frame_name, args, env)
    }

    pub(crate) fn construct_class(
        &mut self,
        cls: &Rc<ClassValue>,
        args: Vec<CmdArg>,
        caller_env: &Env,
    ) -> Result<Value, RuntimeError> {
        let obj = Rc::new(RefCell::new(ObjectInstance {
            class: cls.clone(),
            fields: std::collections::HashMap::new(),
        }));
        let obj_val = Value::Object(obj.clone());
        crate::gc::register_value(&obj_val);
        // Inherited constructors: a class without its own constructor falls back
        // to the nearest ancestor on the chain that declares one.  Cross-file
        // parents are not flattened by the front end, so the runtime resolves
        // the chain here.  Field declarations are likewise collected along the
        // whole chain.
        let chain = ancestor_chain(cls)?;
        let ctor_owner = chain.iter().find(|c| c.def.constructor.is_some()).cloned();
        match ctor_owner {
            Some(owner) => {
                let ctr = owner
                    .def
                    .constructor
                    .as_ref()
                    .expect("constructor presence checked above");
                let call_env = new_env(Some(owner.closure.clone()));
                env_define(
                    &call_env,
                    "self",
                    Value::Object(obj.clone()),
                    false,
                    false,
                    BindingKind::SelfVal,
                    None,
                )?;
                self.bind_params(
                    &ctr.params,
                    args,
                    &call_env,
                    caller_env,
                    &owner.def.name,
                    &owner.def.type_params,
                )?;
                self.call_depth += 1;
                if self.call_depth > crate::MAX_CALL_DEPTH {
                    self.call_depth -= 1;
                    return Err(RuntimeError::new(format!(
                        "递归/调用深度超过 {} 上限",
                        crate::MAX_CALL_DEPTH
                    )));
                }
                self.active_envs.push(call_env.clone());
                let ctor_frame = owner
                    .constructor_frame_name
                    .clone()
                    .unwrap_or_else(|| Rc::from(format!("new {}", owner.def.name).as_str()));
                // Attribute constructor frames and body diagnostics to the class
                // definition file, just like ordinary functions (P1-13).  The
                // previous code left current_file at the caller's file.
                let prev_file = self.current_file.clone();
                if let Some(df) = &owner.def_file {
                    self.current_file = Some(df.clone());
                }
                let frame = StackFrame {
                    function: Rc::clone(&ctor_frame),
                    file: owner.def_file.clone().or_else(|| self.current_file.clone()),
                    span: ctr.span,
                    is_method: true,
                };
                self.diag_push(frame);
                self.obs_call(ctor_frame.as_ref(), ctr.span.line, ctr.span.col);
                let prev_method_class = self.current_method_class.clone();
                self.current_method_class = Some(owner.clone());
                let flow = exec_statements(self, &ctr.body.stmts, &call_env);
                self.current_method_class = prev_method_class;
                self.current_file = prev_file;
                self.active_envs.pop();
                // Snapshot the diagnostic stack before popping this frame.
                // The frame itself was moved onto the stack, so the success
                // path does not clone its name/file fields.
                let frames: Vec<StackFrame> = match &flow {
                    Ok(_) => Vec::new(),
                    Err(_) => self.diag_snapshot_top_first(),
                };
                self.diag_pop();
                self.obs_return(ctor_frame.as_ref());
                self.call_depth -= 1;
                let flow = flow.map_err(|e| self.attach_stack(e, frames))?;
                match flow {
                    Flow::Normal => {}
                    Flow::Return(_) => {}
                    Flow::Exit(_) => {}
                    Flow::Break | Flow::Continue => {
                        return Err(RuntimeError::new("constructor 内不能使用 break/continue"));
                    }
                }
                if self.pending_exit.is_some() {
                    return Ok(Value::Object(obj));
                }
                let missing: Vec<String> = {
                    let o = obj.borrow();
                    chain
                        .iter()
                        .flat_map(|c| c.def.fields.iter())
                        .filter(|f| !o.fields.contains_key(&f.name))
                        .map(|f| f.name.clone())
                        .collect()
                };
                if !missing.is_empty() {
                    return Err(RuntimeError::new(format!(
                        "类 '{}' 的 constructor 没有初始化字段：{}",
                        cls.def.name,
                        missing.join(", ")
                    )));
                }
            }
            None => {
                let chain_fields: Vec<&str> = chain
                    .iter()
                    .flat_map(|c| c.def.fields.iter())
                    .map(|f| f.name.as_str())
                    .collect();
                if !chain_fields.is_empty() {
                    let names: Vec<String> = chain_fields.iter().map(|s| s.to_string()).collect();
                    return Err(RuntimeError::new(format!(
                        "类 '{}' 声明了字段（{}）但没有 constructor，无法初始化",
                        cls.def.name,
                        names.join(", ")
                    )));
                }
                if !args.is_empty() {
                    return Err(RuntimeError::new(format!(
                        "类 '{}' 没有 constructor，不接受参数",
                        cls.def.name
                    )));
                }
            }
        }
        Ok(Value::Object(obj))
    }

    pub(crate) fn call_function(
        &mut self,
        fv: &Rc<FunctionValue>,
        args: Vec<CmdArg>,
        self_val: Option<Value>,
        caller_env: &Env,
    ) -> Result<Value, RuntimeError> {
        self.call_function_inner(fv, args, self_val, caller_env, false)
    }

    /// Inline execution used by the async task runner; bypasses the async
    /// spawn guard so a queued body runs to completion instead of re-spawning.
    pub(crate) fn call_sync_body(
        &mut self,
        fv: &Rc<FunctionValue>,
        args: Vec<CmdArg>,
        self_val: Option<Value>,
        caller_env: &Env,
    ) -> Result<Value, RuntimeError> {
        self.call_function_body(fv, args, self_val, caller_env, false)
    }

    pub(crate) fn call_function_method(
        &mut self,
        fv: &Rc<FunctionValue>,
        args: Vec<CmdArg>,
        self_val: Option<Value>,
        caller_env: &Env,
    ) -> Result<Value, RuntimeError> {
        self.call_function_inner(fv, args, self_val, caller_env, true)
    }

    fn call_function_inner(
        &mut self,
        fv: &Rc<FunctionValue>,
        args: Vec<CmdArg>,
        self_val: Option<Value>,
        caller_env: &Env,
        is_method: bool,
    ) -> Result<Value, RuntimeError> {
        // `async function` calls do not run inline: the body becomes a
        // cooperative task and the Future handle is returned immediately.
        if fv.def.is_async {
            return self.async_spawn_call(fv, args, self_val, caller_env);
        }
        self.call_function_body(fv, args, self_val, caller_env, is_method)
    }

    /// Execute a function body inline, without the `async function` spawn guard.
    /// Used by the cooperative task runner so a queued async body does not
    /// re-spawn itself.
    fn call_function_body(
        &mut self,
        fv: &Rc<FunctionValue>,
        args: Vec<CmdArg>,
        self_val: Option<Value>,
        caller_env: &Env,
        is_method: bool,
    ) -> Result<Value, RuntimeError> {
        self.call_depth += 1;
        if self.call_depth > crate::MAX_CALL_DEPTH {
            self.call_depth -= 1;
            return Err(RuntimeError::new(format!(
                "递归/调用深度超过 {} 上限",
                crate::MAX_CALL_DEPTH
            )));
        }
        let frame = StackFrame {
            function: Rc::clone(&fv.frame_name),
            file: fv.def_file.clone().or_else(|| self.current_file.clone()),
            span: fv.def.span,
            is_method,
        };
        // 错误位置与调试行号事件归因到函数定义文件（P1-13）：模块函数在调用者
        // 上下文里执行时，current_file 若仍是调用者文件，抛错位置会错指主文件。
        let prev_file = self.current_file.clone();
        if let Some(df) = &fv.def_file {
            self.current_file = Some(df.clone());
        }
        // Move the frame onto the diagnostic stack.  The old code cloned the
        // frame here just to keep a copy for the error path, duplicating its
        // name/file strings on every successful call.  The error path now
        // snapshots the stack before popping, so no copy is needed up front.
        self.diag_push(frame);
        self.obs_call(&fv.def.name, fv.def.span.line, fv.def.span.col);
        let call_env = new_env(Some(fv.closure.clone()));
        self.active_envs.push(call_env.clone());
        let prev_self = self.current_self.clone();
        self.current_self = self_val.clone();
        let prev_generics = self.generic_params_in_scope.clone();
        // Most functions declare no type parameters; skip the per-call
        // allocation entirely in that (overwhelming) case.
        if fv.def.type_params.is_empty() {
            if !self.generic_params_in_scope.is_empty() {
                self.generic_params_in_scope.clear();
            }
        } else {
            self.generic_params_in_scope =
                fv.def.type_params.iter().map(|p| p.name.clone()).collect();
        }
        let result = (|| -> Result<Value, RuntimeError> {
            if let Some(sv) = self_val {
                env_define(
                    &call_env,
                    "self",
                    sv,
                    false,
                    false,
                    BindingKind::SelfVal,
                    None,
                )?;
            }
            self.bind_params(
                &fv.def.params,
                args,
                &call_env,
                caller_env,
                &fv.def.name,
                &fv.def.type_params,
            )?;
            let flow = exec_statements(self, &fv.def.body.stmts, &call_env)?;
            // `exit` inside a function terminates the whole program; it must
            // not trip the declared return type check with a synthetic Null.
            if self.pending_exit.is_some() {
                return Ok(Value::Null);
            }
            let ret = match flow {
                Flow::Normal => Value::Null,
                Flow::Return(v) => v,
                Flow::Break | Flow::Continue => {
                    return Err(RuntimeError::new(format!(
                        "函数 '{}' 内的 break/continue 没有对应循环",
                        fv.def.name
                    )));
                }
                Flow::Exit(_) => Value::Null,
            };
            if let Some(ty) = &fv.def.returns {
                // A return type naming a type parameter is erased: any value
                // satisfies it.  For a method the parameter may come from the
                // declaring class rather than the method's own list.
                let is_generic = fv.def.type_params.iter().any(|tp| &tp.name == ty)
                    || self
                        .current_method_class
                        .as_ref()
                        .map(|c| c.type_params_names().iter().any(|n| n == ty))
                        .unwrap_or(false);
                if !is_generic {
                    check_type(&ret, ty).map_err(|m| {
                        RuntimeError::type_error(format!(
                            "函数 '{}' 声明返回 {}：{}",
                            fv.def.name, ty, m
                        ))
                    })?;
                }
            }
            Ok(ret)
        })();
        self.active_envs.pop();
        self.current_self = prev_self;
        self.generic_params_in_scope = prev_generics;
        self.current_file = prev_file;
        // The diagnostic stack snapshot is only consumed when the call body
        // returned an error; cloning every frame (name/file strings) on the
        // hot path of every successful call was pure overhead.  Snapshot the
        // still-pushed current frame only on error, then pop it.
        let frames: Vec<StackFrame> = match &result {
            Ok(_) => Vec::new(),
            Err(_) => self.diag_snapshot_top_first(),
        };
        self.diag_pop();
        self.obs_return(&fv.def.name);
        self.call_depth -= 1;
        result.map_err(|e| self.attach_stack(e, frames))
    }

    fn bind_params(
        &mut self,
        params: &[Param],
        args: Vec<CmdArg>,
        call_env: &Env,
        caller_env: &Env,
        name: &str,
        type_params: &[GenericParam],
    ) -> Result<(), RuntimeError> {
        if args.len() != params.len() {
            return Err(RuntimeError::new(format!(
                "调用 '{}' 需要 {} 个参数，实际给了 {} 个",
                name,
                params.len(),
                args.len()
            )));
        }
        // Hoisted out of the per-parameter loop: `type_params` is the same for
        // every parameter, and most functions declare none at all.
        let has_type_params = !type_params.is_empty();
        for (p, arg) in params.iter().zip(args.into_iter()) {
            let bare_ident = arg.bare_ident.clone();
            let bare_number = arg.bare_number;
            let mut val = arg.value;
            // A bare identifier argument to a user function/method resolves to
            // the caller-scope variable of that name whenever the variable's
            // value satisfies the declared parameter type.  This used to run
            // only *after* the literal text failed the check, so a `Text`
            // parameter always kept the word itself (`speak words` spoke
            // "words").  Command-name resolution is unaffected: `echo count`
            // still prints the word for the builtin.
            if let (Some(ident), Some(ty)) = (&bare_ident, &p.ty) {
                let is_generic = has_type_params && type_params.iter().any(|tp| tp.name == *ty);
                if !is_generic {
                    if let Some(caller_val) = env_get(caller_env, ident) {
                        if check_type(&caller_val, ty).is_ok() {
                            val = caller_val;
                        }
                    }
                }
            }
            if let Some(ty) = &p.ty {
                let is_generic = has_type_params && type_params.iter().any(|tp| &tp.name == ty);
                if is_generic {
                    // 擦除式泛型：类型参数形参跳过具体类型匹配。
                } else if let Err(first_err) = check_type(&val, ty) {
                    let mut fixed = false;
                    if let (Some(nk), Value::Text(t)) = (bare_number, &val) {
                        match (ty.as_str(), nk) {
                            ("Int", NumberKind::Int) => {
                                if let Ok(i) = t.parse::<i64>() {
                                    val = Value::Int(i);
                                    fixed = true;
                                }
                            }
                            ("Float", NumberKind::Int) | ("Float", NumberKind::Float) => {
                                if let Ok(f) = t.parse::<f64>() {
                                    val = Value::Float(f);
                                    fixed = true;
                                }
                            }
                            _ => {}
                        }
                    }
                    // Compatibility for guide 4.2 (`add count 4`, where 2.4
                    // says bare words are literals): when a bare identifier
                    // does not satisfy an explicitly typed parameter, look the
                    // identifier up in the caller's lexical scope once.
                    if !fixed {
                        if let Some(ident) = &bare_ident {
                            if let Some(caller_val) = env_get(caller_env, ident) {
                                if check_type(&caller_val, ty).is_ok() {
                                    val = caller_val;
                                    fixed = true;
                                }
                            }
                        }
                    }
                    if !fixed {
                        if let Value::Text(t) = &val {
                            match (ty.as_str(), t.as_str()) {
                                ("Bool", "true") => {
                                    val = Value::Bool(true);
                                    fixed = true;
                                }
                                ("Bool", "false") => {
                                    val = Value::Bool(false);
                                    fixed = true;
                                }
                                ("Null", "null") => {
                                    val = Value::Null;
                                    fixed = true;
                                }
                                _ => {}
                            }
                        }
                    }
                    if !fixed {
                        return Err(RuntimeError::type_error(format!(
                            "调用 '{}' 参数 '{}' 类型不匹配：{}",
                            name, p.name, first_err
                        )));
                    }
                }
            }
            env_define(
                call_env,
                &p.name,
                val,
                true,
                false,
                BindingKind::Param,
                p.ty.clone(),
            )?;
        }
        Ok(())
    }

    pub(crate) fn native_text_method(
        &mut self,
        recv: &Value,
        member: &str,
        args: Vec<CmdArg>,
    ) -> Result<Value, RuntimeError> {
        let s = match recv {
            Value::Text(s) => s.as_ref().clone(),
            _ => return Err(RuntimeError::type_error("需要 Text 接收者")),
        };
        match member {
            "lines" => {
                require_argc(member, &args, 0)?;
                Ok(Value::list(
                    mynux_std::text::lines(&s)
                        .into_iter()
                        .map(Value::text)
                        .collect(),
                ))
            }
            "trim" => {
                require_argc(member, &args, 0)?;
                Ok(Value::text(mynux_std::text::trim(&s)))
            }
            "len" => {
                require_argc(member, &args, 0)?;
                Ok(Value::Int(mynux_std::text::len(&s) as i64))
            }
            "lower" => {
                require_argc(member, &args, 0)?;
                Ok(Value::text(mynux_std::text::lower(&s)))
            }
            "upper" => {
                require_argc(member, &args, 0)?;
                Ok(Value::text(mynux_std::text::upper(&s)))
            }
            "split" => {
                require_argc(member, &args, 1)?;
                let sep = arg_as_text_strict(&args[0], "split 分隔符")?;
                Ok(Value::list(
                    mynux_std::text::split(&s, &sep)
                        .into_iter()
                        .map(Value::text)
                        .collect(),
                ))
            }
            "replace" => {
                require_argc(member, &args, 2)?;
                let from = arg_as_text_strict(&args[0], "replace 旧文本")?;
                let to = arg_as_text_strict(&args[1], "replace 新文本")?;
                Ok(Value::text(mynux_std::text::replace(&s, &from, &to)))
            }
            "contains" => {
                require_argc(member, &args, 1)?;
                let needle = arg_as_text_strict(&args[0], "contains 子串")?;
                Ok(Value::Bool(mynux_std::text::contains(&s, &needle)))
            }
            "join" => Err(RuntimeError::new("Text 没有 join 方法；join 属于 List")),
            _ => Err(RuntimeError::new(format!("Text 没有方法 '{}'", member))),
        }
    }

    pub(crate) fn native_list_map_method(
        &mut self,
        recv: &Value,
        member: &str,
        args: Vec<CmdArg>,
        _env: &Env,
    ) -> Result<Value, RuntimeError> {
        match recv {
            Value::List(l) => match member {
                "len" => {
                    require_argc(member, &args, 0)?;
                    Ok(Value::Int(l.borrow().len() as i64))
                }
                "is_empty" => {
                    require_argc(member, &args, 0)?;
                    Ok(Value::Bool(l.borrow().is_empty()))
                }
                "first" => {
                    require_argc(member, &args, 0)?;
                    Ok(l.borrow().first().cloned().unwrap_or(Value::Null))
                }
                "last" => {
                    require_argc(member, &args, 0)?;
                    Ok(l.borrow().last().cloned().unwrap_or(Value::Null))
                }
                "join" => {
                    require_argc(member, &args, 1)?;
                    let sep = arg_as_text(&args[0], "join 分隔符")?;
                    let items: Vec<String> = l.borrow().iter().map(|v| v.display_plain()).collect();
                    Ok(Value::text(mynux_std::text::join(&items, &sep)))
                }
                "push" => {
                    require_argc(member, &args, 1)?;
                    l.borrow_mut().push(args[0].value.clone());
                    Ok(Value::Null)
                }
                "pop" => {
                    require_argc(member, &args, 0)?;
                    Ok(l.borrow_mut().pop().unwrap_or(Value::Null))
                }
                "get" => {
                    require_argc(member, &args, 1)?;
                    let idx = arg_as_int(&args[0], "get 下标")?;
                    let items = l.borrow();
                    if idx < 0 || idx as usize >= items.len() {
                        Ok(Value::Null)
                    } else {
                        Ok(items[idx as usize].clone())
                    }
                }
                "contains" => {
                    require_argc(member, &args, 1)?;
                    let target = &args[0].value;
                    for it in l.borrow().iter() {
                        if value_eq(it, target).unwrap_or(false) {
                            return Ok(Value::Bool(true));
                        }
                    }
                    Ok(Value::Bool(false))
                }
                _ => Err(RuntimeError::new(format!("List 没有方法 '{}'", member))),
            },
            Value::Map(m) => match member {
                "len" => {
                    require_argc(member, &args, 0)?;
                    Ok(Value::Int(m.borrow().len() as i64))
                }
                "is_empty" => {
                    require_argc(member, &args, 0)?;
                    Ok(Value::Bool(m.borrow().is_empty()))
                }
                "keys" => {
                    require_argc(member, &args, 0)?;
                    Ok(Value::list(
                        m.borrow()
                            .iter()
                            .map(|(k, _)| Value::text(k.clone()))
                            .collect(),
                    ))
                }
                "values" => {
                    require_argc(member, &args, 0)?;
                    Ok(Value::list(
                        m.borrow().iter().map(|(_, v)| v.clone()).collect(),
                    ))
                }
                "has" => {
                    require_argc(member, &args, 1)?;
                    let key = arg_as_text(&args[0], "has 键")?;
                    Ok(Value::Bool(m.borrow().iter().any(|(k, _)| k == &key)))
                }
                "get" => {
                    if args.is_empty() || args.len() > 2 {
                        return Err(RuntimeError::new("Map.get 需要 1 或 2 个参数"));
                    }
                    let key = arg_as_text(&args[0], "get 键")?;
                    if let Some((_, v)) = m.borrow().iter().find(|(k, _)| k == &key) {
                        Ok(v.clone())
                    } else if args.len() == 2 {
                        Ok(args[1].value.clone())
                    } else {
                        Ok(Value::Null)
                    }
                }
                "set" => {
                    require_argc(member, &args, 2)?;
                    let key = arg_as_text(&args[0], "set 键")?;
                    let val = args[1].value.clone();
                    let mut entries = m.borrow_mut();
                    if let Some(e) = entries.iter_mut().find(|(k, _)| k == &key) {
                        e.1 = val;
                    } else {
                        entries.push((key, val));
                    }
                    Ok(Value::Null)
                }
                "remove" => {
                    require_argc(member, &args, 1)?;
                    let key = arg_as_text(&args[0], "remove 键")?;
                    m.borrow_mut().retain(|(k, _)| k != &key);
                    Ok(Value::Null)
                }
                _ => Err(RuntimeError::new(format!("Map 没有方法 '{}'", member))),
            },
            Value::Bytes(b) => match member {
                "len" => {
                    require_argc(member, &args, 0)?;
                    Ok(Value::Int(b.len() as i64))
                }
                _ => Err(RuntimeError::new(format!("Bytes 没有方法 '{}'", member))),
            },
            other => Err(RuntimeError::type_error(format!(
                "{} 类型没有方法 '{}'",
                other.type_name(),
                member
            ))),
        }
    }
}

/// Task pushed onto the explicit expression evaluator work stack.
enum Task<'a> {
    Eval(&'a Expr),
    AfterMember { member: &'a str, span: Span },
    AfterIndex { span: Span },
    AfterUnary { op: UnaryOp, span: Span },
    AfterBinLeft { right: &'a Expr, op: BinOp },
    AfterBinCombine { op: BinOp },
}

/// `base[index]` with a hard error on an out-of-range index (never Null).
///
/// Lists yield the element, Text yields the i-th *character*, Map yields the
/// i-th key (insertion order).  Any other receiver, a non-Int index or an
/// out-of-range index is a `TypeError` / `RuntimeError` rather than the silent
/// text concatenation the previous `$v[i]` form produced.
pub(crate) fn index_value(base: &Value, idx: &Value) -> Result<Value, RuntimeError> {
    let i = match idx {
        Value::Int(i) => *i,
        other => {
            return Err(RuntimeError::type_error(format!(
                "下标必须是 Int，实际为 {}",
                other.type_name()
            )))
        }
    };
    match base {
        Value::List(items) => {
            let items = items.borrow();
            if i < 0 || i as usize >= items.len() {
                return Err(RuntimeError::new(format!(
                    "列表下标 {} 越界（长度 {}）",
                    i,
                    items.len()
                )));
            }
            Ok(items[i as usize].clone())
        }
        Value::Text(s) => {
            let count = s.chars().count();
            if i < 0 || i as usize >= count {
                return Err(RuntimeError::new(format!(
                    "文本下标 {} 越界（长度 {}）",
                    i, count
                )));
            }
            Ok(Value::text(s.chars().nth(i as usize).unwrap().to_string()))
        }
        Value::Map(entries) => {
            let entries = entries.borrow();
            if i < 0 || i as usize >= entries.len() {
                return Err(RuntimeError::new(format!(
                    "映射下标 {} 越界（元素数 {}）",
                    i,
                    entries.len()
                )));
            }
            Ok(Value::text(entries[i as usize].0.clone()))
        }
        other => Err(RuntimeError::type_error(format!(
            "类型 {} 不支持下标访问",
            other.type_name()
        ))),
    }
}

fn eval_unary(op: UnaryOp, v: Value, _span: Span) -> Result<Value, RuntimeError> {
    match op {
        UnaryOp::Not => Ok(Value::Bool(!expect_bool(&v, "not 操作数")?)),
        UnaryOp::Neg => match v {
            Value::Int(i) => Ok(Value::Int(i.wrapping_neg())),
            Value::Float(f) => Ok(Value::Float(-f)),
            other => Err(RuntimeError::type_error(format!(
                "一元 '-' 只作用于 Int/Float，实际为 {}",
                other.type_name()
            ))),
        },
        UnaryOp::Pos => match v {
            Value::Int(_) | Value::Float(_) => Ok(v),
            other => Err(RuntimeError::type_error(format!(
                "一元 '+' 只作用于 Int/Float，实际为 {}",
                other.type_name()
            ))),
        },
    }
}

fn eval_binary_values(l: Value, op: BinOp, r: Value) -> Result<Value, RuntimeError> {
    match op {
        BinOp::And => Ok(Value::Bool(
            expect_bool(&l, "and 左操作数")? && expect_bool(&r, "and 右操作数")?,
        )),
        BinOp::Or => Ok(Value::Bool(
            expect_bool(&l, "or 左操作数")? || expect_bool(&r, "or 右操作数")?,
        )),
        BinOp::Add => match (&l, &r) {
            (Value::Int(a), Value::Int(b)) => Ok(Value::Int(a.wrapping_add(*b))),
            (Value::Float(a), Value::Float(b)) => Ok(Value::Float(a + b)),
            (Value::Text(a), Value::Text(b)) => Ok(Value::text(format!("{}{}", a, b))),
            _ => Err(RuntimeError::type_error(format!(
                "+ 只支持 Int+Int、Float+Float、Text+Text，实际为 {}+{}",
                l.type_name(),
                r.type_name()
            ))),
        },
        BinOp::Sub => num_op(&l, &r, "-", |a, b| a.wrapping_sub(b), |a, b| a - b),
        BinOp::Mul => num_op(&l, &r, "*", |a, b| a.wrapping_mul(b), |a, b| a * b),
        BinOp::Div => match (&l, &r) {
            (Value::Int(a), Value::Int(b)) => {
                if *b == 0 {
                    Err(RuntimeError::new("除零错误：Int 除法不能除以 0"))
                } else {
                    Ok(Value::Int(a.wrapping_div(*b)))
                }
            }
            (Value::Float(a), Value::Float(b)) => {
                if *b == 0.0 {
                    Err(RuntimeError::new("除零错误：Float 除法不能除以 0.0"))
                } else {
                    Ok(Value::Float(a / b))
                }
            }
            _ => Err(RuntimeError::type_error(format!(
                "/ 只支持 Int/Int 或 Float/Float，实际为 {}/{}",
                l.type_name(),
                r.type_name()
            ))),
        },
        BinOp::Mod => match (&l, &r) {
            (Value::Int(a), Value::Int(b)) => {
                if *b == 0 {
                    Err(RuntimeError::new("除零错误：取余不能除以 0"))
                } else {
                    Ok(Value::Int(a.wrapping_rem(*b)))
                }
            }
            (Value::Float(a), Value::Float(b)) => {
                if *b == 0.0 {
                    Err(RuntimeError::new("除零错误：取余不能除以 0.0"))
                } else {
                    Ok(Value::Float(a % b))
                }
            }
            _ => Err(RuntimeError::type_error(format!(
                "% 只支持 Int/Int 或 Float/Float，实际为 {}/{}",
                l.type_name(),
                r.type_name()
            ))),
        },
        BinOp::Eq => Ok(Value::Bool(value_eq(&l, &r)?)),
        BinOp::Ne => Ok(Value::Bool(!value_eq(&l, &r)?)),
        BinOp::Lt => Ok(Value::Bool(
            value_compare(&l, &r)? == std::cmp::Ordering::Less,
        )),
        BinOp::Gt => Ok(Value::Bool(
            value_compare(&l, &r)? == std::cmp::Ordering::Greater,
        )),
        BinOp::Le => Ok(Value::Bool(
            value_compare(&l, &r)? != std::cmp::Ordering::Greater,
        )),
        BinOp::Ge => Ok(Value::Bool(
            value_compare(&l, &r)? != std::cmp::Ordering::Less,
        )),
    }
}

fn num_op(
    l: &Value,
    r: &Value,
    sym: &str,
    int_op: impl Fn(i64, i64) -> i64,
    float_op: impl Fn(f64, f64) -> f64,
) -> Result<Value, RuntimeError> {
    match (l, r) {
        (Value::Int(a), Value::Int(b)) => Ok(Value::Int(int_op(*a, *b))),
        (Value::Float(a), Value::Float(b)) => Ok(Value::Float(float_op(*a, *b))),
        _ => Err(RuntimeError::type_error(format!(
            "{} 只支持同类型 Int 或 Float，实际为 {} 与 {}",
            sym,
            l.type_name(),
            r.type_name()
        ))),
    }
}

pub(crate) fn require_argc(method: &str, args: &[CmdArg], n: usize) -> Result<(), RuntimeError> {
    if args.len() != n {
        Err(RuntimeError::new(format!(
            "方法 '{}' 需要 {} 个参数，实际给了 {} 个",
            method,
            n,
            args.len()
        )))
    } else {
        Ok(())
    }
}

pub(crate) fn arg_as_text(arg: &CmdArg, what: &str) -> Result<String, RuntimeError> {
    match &arg.value {
        Value::Text(s) => Ok(s.as_ref().clone()),
        other => other
            .external_arg_string()
            .map_err(|m| RuntimeError::type_error(format!("{}：{}", what, m))),
    }
}

/// Strict text coercion: only `Value::Text` is accepted.  Aligns with the VM
/// contract where `text.*` free functions reject non-Text receivers/inputs with
/// a TypeError (cli exit 2) instead of stringifying numbers/bools/null.
pub(crate) fn arg_as_text_strict(arg: &CmdArg, what: &str) -> Result<String, RuntimeError> {
    match &arg.value {
        Value::Text(s) => Ok(s.as_ref().clone()),
        other => Err(RuntimeError::type_error(format!(
            "{} 需要 Text，实际为 {}",
            what,
            other.type_name()
        ))),
    }
}

/// 原始字节入参：接受 `Bytes`，也接受 0..=255 的 `List[Int]`（Bin 便捷构造）。
/// `Text` 按其 UTF-8 编码处理。
pub(crate) fn arg_as_bytes(arg: &CmdArg, what: &str) -> Result<Vec<u8>, RuntimeError> {
    match &arg.value {
        Value::Bytes(b) => Ok(b.as_ref().clone()),
        Value::Text(s) => Ok(s.as_bytes().to_vec()),
        Value::List(l) => {
            let items = l.borrow();
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter() {
                match item {
                    Value::Int(i) if (0..=255).contains(i) => out.push(*i as u8),
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "{} 的字节列表元素需要 0..=255 的 Int，实际为 {}",
                            what,
                            other.type_name()
                        )))
                    }
                }
            }
            Ok(out)
        }
        other => Err(RuntimeError::type_error(format!(
            "{} 需要 Bytes，实际为 {}",
            what,
            other.type_name()
        ))),
    }
}

pub(crate) fn arg_as_int(arg: &CmdArg, what: &str) -> Result<i64, RuntimeError> {
    match &arg.value {
        Value::Int(i) => Ok(*i),
        Value::Float(f) => Ok(*f as i64),
        Value::Text(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| RuntimeError::type_error(format!("{} 需要 Int，无法解析 '{}'", what, s))),
        other => Err(RuntimeError::type_error(format!(
            "{} 需要 Int，实际为 {}",
            what,
            other.type_name()
        ))),
    }
}

pub(crate) fn arg_as_bool(arg: &CmdArg, what: &str) -> Result<bool, RuntimeError> {
    match &arg.value {
        Value::Bool(b) => Ok(*b),
        Value::Text(s) if s.as_str() == "true" => Ok(true),
        Value::Text(s) if s.as_str() == "false" => Ok(false),
        other => Err(RuntimeError::type_error(format!(
            "{} 需要 Bool，实际为 {}",
            what,
            other.type_name()
        ))),
    }
}

pub(crate) fn trim_command_output(bytes: &[u8]) -> String {
    // Capture sites also see raw child bytes, so decode through the code-page
    // aware helper rather than assuming UTF-8 (Windows GBK console output).
    let s = crate::session::decode_child_output(bytes);
    s.trim_end_matches(|c| c == '\n' || c == '\r').to_string()
}
