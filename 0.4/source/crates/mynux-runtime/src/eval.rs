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
            // Statement-level GC safe point only: collection never runs inside
            // expression evaluation.
            rt.maybe_collect();
            if let Some(code) = rt.pending_exit {
                return Ok(Flow::Exit(code));
            }
            let flow =
                exec_stmt(rt, stmt, env).map_err(|e| rt.note_location(e, Some(stmt_span(stmt))))?;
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
                check_type(&v, t).map_err(|m| {
                    RuntimeError::type_error(format!("变量 '{}' 声明类型：{}", name, m))
                })?;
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
                check_type(&v, t).map_err(|m| {
                    RuntimeError::type_error(format!("常量 '{}' 声明类型：{}", name, m))
                })?;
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
            let fv = Rc::new(FunctionValue {
                def: def.clone(),
                closure: env.clone(),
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
                Some(name) => match env_get(env, name) {
                    Some(Value::Class(parent)) => Some(parent),
                    Some(_) => {
                        return Err(RuntimeError::new(format!(
                            "'{}' 不是类，不能被 '{}' 继承",
                            name, def.name
                        )))
                    }
                    None => return Err(RuntimeError::new(format!("父类 '{}' 尚未定义", name))),
                },
                None => None,
            };
            let cv = Rc::new(ClassValue {
                def: def.clone(),
                closure: env.clone(),
                parent,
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
                for item in items {
                    let iter_env = new_env(Some(env.clone()));
                    env_define(&iter_env, var, item, true, false, BindingKind::Let, None)?;
                    let flow = exec_statements(rt, &body.stmts, &iter_env)?;
                    match flow {
                        Flow::Normal => {}
                        Flow::Continue => continue,
                        Flow::Break => break,
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal)
            })();
            rt.restore_managed(mgr_len);
            flow
        }
        Stmt::While { cond, body, .. } => {
            loop {
                let c = rt.eval_expr(cond, env)?;
                let b = expect_bool(&c, "while 条件")?;
                if !b {
                    break;
                }
                let body_env = new_env(Some(env.clone()));
                let flow = exec_statements(rt, &body.stmts, &body_env)?;
                match flow {
                    Flow::Normal => {}
                    Flow::Continue => continue,
                    Flow::Break => break,
                    other => return Ok(other),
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
                    let pat = rt.eval_expr(&case.pattern, env)?;
                    let eq = value_eq(&subj, &pat)?;
                    if eq {
                        return exec_block(rt, &case.body, env);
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
            err.note_location(Some(*span), rt.current_file.clone());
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
    matches!(
        (module, name),
        ("fs", "cwd") | ("collections", "list") | ("collections", "map") | ("time", "now_ms")
    )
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

fn set_object_field(
    obj: &Rc<RefCell<ObjectInstance>>,
    field: &str,
    val: Value,
) -> Result<(), RuntimeError> {
    let mut o = obj.borrow_mut();
    let decl = o
        .class
        .def
        .fields
        .iter()
        .find(|f| f.name == field)
        .cloned()
        .ok_or_else(|| {
            RuntimeError::new(format!(
                "类 '{}' 没有声明字段 '{}'",
                o.class.def.name, field
            ))
        })?;
    check_type(&val, &decl.ty).map_err(|m| {
        RuntimeError::type_error(format!(
            "字段 '{}.{}' 类型不匹配：{}",
            o.class.def.name, field, m
        ))
    })?;
    o.fields.insert(field.to_string(), val);
    Ok(())
}

impl Runtime {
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
        self.eval_expr_inner(expr, env)
            .map_err(|e| self.note_location(e, Some(expr.span())))
    }

    fn eval_expr_inner(&mut self, expr: &Expr, env: &Env) -> Result<Value, RuntimeError> {
        match expr {
            Expr::Literal(lit, _) => Ok(match lit {
                Literal::Null => Value::Null,
                Literal::Bool(b) => Value::Bool(*b),
                Literal::Int(i) => Value::Int(*i),
                Literal::Float(f) => Value::Float(*f),
                Literal::Text(s) => Value::text(s.clone()),
            }),
            Expr::Var(name, _span) => {
                if let Some(v) = env_get(env, name) {
                    return Ok(v);
                }
                if name == "status" {
                    return Ok(Value::Int(self.session.last_status as i64));
                }
                if name == "last_job" {
                    return Ok(match &self.session.last_job {
                        Some(j) => Value::Job(j.clone()),
                        None => Value::Null,
                    });
                }
                // The location is recorded on the structured diagnostic and
                // printed once by the renderer; do not embed another
                // `line:col:` prefix in the catch-visible message.
                Err(RuntimeError::new(format!("未定义变量 '{}'", name)))
            }
            Expr::Member(base, member, span) => {
                let recv = self.eval_expr(base, env)?;
                match self.auto_member(&recv, member, env) {
                    Ok(v) => Ok(v),
                    Err(mut e) => {
                        // Keep the inner diagnostic's more precise span and
                        // stack; the enclosing location is attached through
                        // `note_location` only when the inner error has none.
                        e.note_location(Some(*span), self.current_file.clone());
                        Err(e)
                    }
                }
            }
            Expr::Unary(op, inner, _) => {
                let v = self.eval_expr(inner, env)?;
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
            Expr::Binary(left, op, right, _) => self.eval_binary(left, *op, right, env),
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
        }
    }

    fn eval_binary(
        &mut self,
        left: &Expr,
        op: BinOp,
        right: &Expr,
        env: &Env,
    ) -> Result<Value, RuntimeError> {
        match op {
            BinOp::And => {
                let l = self.eval_expr(left, env)?;
                let lb = expect_bool(&l, "and 左操作数")?;
                if !lb {
                    return Ok(Value::Bool(false));
                }
                let r = self.eval_expr(right, env)?;
                Ok(Value::Bool(expect_bool(&r, "and 右操作数")?))
            }
            BinOp::Or => {
                let l = self.eval_expr(left, env)?;
                let lb = expect_bool(&l, "or 左操作数")?;
                if lb {
                    return Ok(Value::Bool(true));
                }
                let r = self.eval_expr(right, env)?;
                Ok(Value::Bool(expect_bool(&r, "or 右操作数")?))
            }
            _ => {
                let l = self.eval_expr(left, env)?;
                let r = self.eval_expr(right, env)?;
                match op {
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
                    BinOp::And | BinOp::Or => unreachable!(),
                }
            }
        }
    }

    pub(crate) fn auto_member(
        &mut self,
        recv: &Value,
        member: &str,
        env: &Env,
    ) -> Result<Value, RuntimeError> {
        match recv {
            Value::Object(o) => {
                let (has_field, method_def) = {
                    let obj = o.borrow();
                    let has_field = obj.fields.contains_key(member);
                    let method = obj
                        .class
                        .def
                        .methods
                        .iter()
                        .find(|m| m.name == member)
                        .cloned();
                    (has_field, method)
                };
                if has_field {
                    let v = o.borrow().fields.get(member).cloned().unwrap();
                    return Ok(v);
                }
                if let Some(m) = method_def {
                    return self.call_class_method(o, &m, Vec::new(), env);
                }
                Err(RuntimeError::new(format!(
                    "类 '{}' 的实例没有字段或方法 '{}'",
                    o.borrow().class.def.name,
                    member
                )))
            }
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
            Value::EnumDef(d) => match d.variants.iter().find(|v| *v == member) {
                Some(_) => Ok(Value::Enum(Rc::new(EnumValue {
                    enum_name: d.name.clone(),
                    variant: member.to_string(),
                }))),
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
            Value::Object(o) => {
                let method = o
                    .borrow()
                    .class
                    .def
                    .methods
                    .iter()
                    .find(|m| m.name == member)
                    .cloned();
                match method {
                    Some(m) => self.call_class_method(o, &m, args, env),
                    None => Err(RuntimeError::new(format!(
                        "类 '{}' 没有方法 '{}'",
                        o.borrow().class.def.name,
                        member
                    ))),
                }
            }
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
        method: &FunctionDef,
        args: Vec<CmdArg>,
        caller_env: &Env,
    ) -> Result<Value, RuntimeError> {
        let class = obj.borrow().class.clone();
        let fv = Rc::new(FunctionValue {
            def: method.clone(),
            closure: class.closure.clone(),
        });
        let fv_val = Value::Function(fv.clone());
        crate::gc::register_value(&fv_val);
        self.call_function_method(&fv, args, Some(Value::Object(obj.clone())), caller_env)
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
        if let Some(ctr) = &cls.def.constructor {
            let call_env = new_env(Some(cls.closure.clone()));
            env_define(
                &call_env,
                "self",
                Value::Object(obj.clone()),
                false,
                false,
                BindingKind::SelfVal,
                None,
            )?;
            self.bind_params(&ctr.params, args, &call_env, caller_env, &cls.def.name)?;
            self.call_depth += 1;
            if self.call_depth > 512 {
                self.call_depth -= 1;
                return Err(RuntimeError::new("递归/调用深度超过 512"));
            }
            self.active_envs.push(call_env.clone());
            let frame = StackFrame {
                function: format!("new {}", cls.def.name),
                file: self.current_file.clone(),
                span: ctr.span,
                is_method: true,
            };
            self.diag_push(frame);
            let flow = exec_statements(self, &ctr.body.stmts, &call_env);
            self.active_envs.pop();
            let stack_snap = self.diag_snapshot();
            self.diag_pop();
            self.call_depth -= 1;
            let frames: Vec<StackFrame> = stack_snap.into_iter().rev().collect();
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
                cls.def
                    .fields
                    .iter()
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
        } else {
            if !cls.def.fields.is_empty() {
                let names: Vec<String> = cls.def.fields.iter().map(|f| f.name.clone()).collect();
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
        self.call_depth += 1;
        if self.call_depth > 512 {
            self.call_depth -= 1;
            return Err(RuntimeError::new("递归/调用深度超过 512"));
        }
        let frame = StackFrame {
            function: fv.def.name.clone(),
            file: self.current_file.clone(),
            span: fv.def.span,
            is_method,
        };
        self.diag_push(frame);
        let call_env = new_env(Some(fv.closure.clone()));
        self.active_envs.push(call_env.clone());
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
            self.bind_params(&fv.def.params, args, &call_env, caller_env, &fv.def.name)?;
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
                check_type(&ret, ty).map_err(|m| {
                    RuntimeError::type_error(format!(
                        "函数 '{}' 声明返回 {}：{}",
                        fv.def.name, ty, m
                    ))
                })?;
            }
            Ok(ret)
        })();
        self.active_envs.pop();
        let stack_snap = self.diag_snapshot();
        self.diag_pop();
        self.call_depth -= 1;
        let frames: Vec<StackFrame> = stack_snap.into_iter().rev().collect();
        result.map_err(|e| self.attach_stack(e, frames))
    }

    fn bind_params(
        &mut self,
        params: &[Param],
        args: Vec<CmdArg>,
        call_env: &Env,
        caller_env: &Env,
        name: &str,
    ) -> Result<(), RuntimeError> {
        if args.len() != params.len() {
            return Err(RuntimeError::new(format!(
                "调用 '{}' 需要 {} 个参数，实际给了 {} 个",
                name,
                params.len(),
                args.len()
            )));
        }
        for (p, arg) in params.iter().zip(args.into_iter()) {
            let bare_ident = arg.bare_ident.clone();
            let bare_number = arg.bare_number;
            let mut val = arg.value;
            if let Some(ty) = &p.ty {
                if let Err(first_err) = check_type(&val, ty) {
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
    let s = String::from_utf8_lossy(bytes);
    s.trim_end_matches(|c| c == '\n' || c == '\r').to_string()
}
