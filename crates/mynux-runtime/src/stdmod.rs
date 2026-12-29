//! Built-in standard modules (`import std.fs`, ...) and module loading.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use mynux_ast::CaptureMode;
use mynux_parser::parse_program;
use mynux_std::json::{self, JsonValue};

use crate::commands::CmdArg;
use crate::error::RuntimeError;
use crate::eval::{arg_as_bool, arg_as_int, arg_as_text, arg_as_text_strict, require_argc, Flow};
use crate::value::*;
use crate::Runtime;

pub const STD_MODULES: &[&str] = &[
    "fs",
    "text",
    "collections",
    "json",
    "process",
    "math",
    "time",
    "random",
];

pub fn is_std_module(name: &str) -> bool {
    STD_MODULES.contains(&name)
}

pub fn std_module_exports(name: &str) -> Option<HashMap<String, Value>> {
    let fns: &[&str] = match name {
        "fs" => &[
            "read_file",
            "write_file",
            "append_file",
            "exists",
            "list_dir",
            "mkdir",
            "remove",
            "cwd",
        ],
        "text" => &[
            "lines",
            "split",
            "trim",
            "join",
            "lower",
            "upper",
            "contains",
            "replace",
            "len",
            "from_int",
            "from_float",
            "from_bool",
        ],
        "collections" => &[
            "len", "keys", "values", "has", "get", "set", "push", "pop", "range", "list", "map",
            "unique", "sort", "reverse", "slice",
        ],
        "json" => &["parse", "stringify"],
        "process" => &["capture", "run", "spawn"],
        "math" => &["abs", "max", "min", "sqrt", "floor"],
        "time" => &["now_ms", "sleep_ms"],
        "random" => &["seed", "rand_int"],
        _ => return None,
    };
    let mut map = HashMap::new();
    for f in fns {
        map.insert((*f).to_string(), Value::native(name, f));
    }
    Some(map)
}

pub fn std_module_value(name: &str) -> Option<Value> {
    std_module_exports(name).map(|exports| Value::module(format!("std.{}", name), exports))
}

impl Runtime {
    pub(crate) fn import_module(&mut self, full_name: &str) -> Result<Value, RuntimeError> {
        if let Some(rest) = full_name.strip_prefix("std.") {
            if rest.contains('.') {
                return Err(RuntimeError::new(format!(
                    "不支持嵌套内建模块 '{}'；可用模块：{}",
                    full_name,
                    STD_MODULES.join("、")
                )));
            }
            return std_module_value(rest).ok_or_else(|| {
                RuntimeError::new(format!(
                    "未知内建模块 '{}'（可用：{}）",
                    full_name,
                    STD_MODULES.join("、")
                ))
            });
        }
        if let Some(m) = self.modules.get(full_name) {
            return Ok(Value::Module(m.clone()));
        }
        if self.loading.iter().any(|n| n == full_name) {
            let mut chain = self.loading.clone();
            chain.push(full_name.to_string());
            return Err(RuntimeError::new(format!(
                "循环导入：{}",
                chain.join(" -> ")
            )));
        }
        let segs: Vec<&str> = full_name.split('.').collect();
        if segs.is_empty() || segs.iter().any(|s| s.is_empty()) {
            return Err(RuntimeError::new(format!("无效模块名 '{}'", full_name)));
        }
        let mut base: PathBuf = self.project_root.clone();
        for s in &segs {
            base.push(s);
        }
        let file_a = base.with_extension("mynux");
        let file_b = base.join("mod.mynux");
        let path = if file_a.is_file() {
            file_a
        } else if file_b.is_file() {
            file_b
        } else {
            return Err(RuntimeError::new(format!(
                "找不到模块 '{}'：期望 {} 或 {}",
                full_name,
                file_a.display(),
                file_b.display()
            )));
        };
        let src = std::fs::read_to_string(&path).map_err(|e| {
            RuntimeError::new(format!("读取模块文件 {} 失败: {}", path.display(), e))
        })?;
        let program = parse_program(&src).map_err(|errs| {
            let first = errs.first();
            match first {
                Some(e) => RuntimeError::syntax_error(format!(
                    "模块 {} 解析错误（{}:{}:{}）：{}",
                    full_name,
                    path.display(),
                    e.span.line,
                    e.span.col,
                    e.message
                )),
                None => RuntimeError::new(format!("模块 {} 解析失败", full_name)),
            }
        })?;
        self.loading.push(full_name.to_string());
        self.module_paths
            .insert(full_name.to_string(), path.display().to_string());
        self.register_source(path.display().to_string(), &src);
        let prev_mod = self.current_module.clone();
        let prev_file = self.current_file.clone();
        self.current_module = full_name.to_string();
        self.current_file = Some(path.display().to_string());
        let mod_env = new_env(None);
        let exec_res = crate::eval::exec_statements(self, &program.items, &mod_env);
        self.current_module = prev_mod;
        self.current_file = prev_file;
        self.loading.retain(|n| n != full_name);
        match exec_res? {
            Flow::Normal => {}
            Flow::Exit(code) => {
                return Err(RuntimeError::new(format!(
                    "模块 '{}' 顶层调用了 exit {}，已中止",
                    full_name, code
                )));
            }
            Flow::Return(_) | Flow::Break | Flow::Continue => {
                return Err(RuntimeError::new(format!(
                    "模块 '{}' 顶层不能使用 return/break/continue",
                    full_name
                )));
            }
        }
        let exports = env_public_exports(&mod_env);
        let mv = Rc::new(ModuleValue {
            name: full_name.to_string(),
            exports: std::cell::RefCell::new(exports),
            env: std::cell::RefCell::new(Some(mod_env)),
        });
        let mv_val = Value::Module(mv.clone());
        crate::gc::register_value(&mv_val);
        self.modules.insert(full_name.to_string(), mv.clone());
        Ok(mv_val)
    }

    pub(crate) fn call_native(
        &mut self,
        native: &Rc<NativeValue>,
        args: Vec<CmdArg>,
        _env: &Env,
    ) -> Result<Value, RuntimeError> {
        let module = native.module.as_str();
        let name = native.name.as_str();
        match (module, name) {
            // ---------------- fs ----------------
            ("fs", "read_file") => {
                require_argc(name, &args, 1)?;
                let p = arg_as_text(&args[0], "fs.read_file 路径")?;
                let full = self.session.resolve_path(&p);
                let text = mynux_std::fs_helpers::read_file(&full.to_string_lossy())
                    .map_err(RuntimeError::new)?;
                Ok(Value::text(text))
            }
            ("fs", "write_file") => {
                require_argc(name, &args, 2)?;
                let p = arg_as_text(&args[0], "fs.write_file 路径")?;
                let content = arg_as_text(&args[1], "fs.write_file 内容")?;
                let full = self.session.resolve_path(&p);
                mynux_std::fs_helpers::write_file(&full.to_string_lossy(), &content)
                    .map_err(RuntimeError::new)?;
                Ok(Value::Null)
            }
            ("fs", "append_file") => {
                require_argc(name, &args, 2)?;
                let p = arg_as_text(&args[0], "fs.append_file 路径")?;
                let content = arg_as_text(&args[1], "fs.append_file 内容")?;
                let full = self.session.resolve_path(&p);
                mynux_std::fs_helpers::append_file(&full.to_string_lossy(), &content)
                    .map_err(RuntimeError::new)?;
                Ok(Value::Null)
            }
            ("fs", "exists") => {
                require_argc(name, &args, 1)?;
                let p = arg_as_text(&args[0], "fs.exists 路径")?;
                let full = self.session.resolve_path(&p);
                Ok(Value::Bool(mynux_std::fs_helpers::exists(
                    &full.to_string_lossy(),
                )))
            }
            ("fs", "list_dir") => {
                require_argc(name, &args, 1)?;
                let p = arg_as_text(&args[0], "fs.list_dir 路径")?;
                let full = self.session.resolve_path(&p);
                let names = mynux_std::fs_helpers::list_dir(&full.to_string_lossy())
                    .map_err(RuntimeError::new)?;
                Ok(Value::list(names.into_iter().map(Value::text).collect()))
            }
            ("fs", "mkdir") => {
                require_argc(name, &args, 1)?;
                let p = arg_as_text(&args[0], "fs.mkdir 路径")?;
                let full = self.session.resolve_path(&p);
                mynux_std::fs_helpers::mkdir(&full.to_string_lossy()).map_err(RuntimeError::new)?;
                Ok(Value::Null)
            }
            ("fs", "remove") => {
                require_argc(name, &args, 1)?;
                let p = arg_as_text(&args[0], "fs.remove 路径")?;
                let full = self.session.resolve_path(&p);
                mynux_std::fs_helpers::remove(&full.to_string_lossy())
                    .map_err(RuntimeError::new)?;
                Ok(Value::Null)
            }
            ("fs", "cwd") => {
                require_argc(name, &args, 0)?;
                Ok(Value::text(self.session.cwd.to_string_lossy().to_string()))
            }

            // ---------------- text ----------------
            ("text", "lines") => {
                require_argc(name, &args, 1)?;
                let s = arg_as_text_strict(&args[0], "text.lines 文本")?;
                Ok(Value::list(
                    mynux_std::text::lines(&s)
                        .into_iter()
                        .map(Value::text)
                        .collect(),
                ))
            }
            ("text", "split") => {
                require_argc(name, &args, 2)?;
                let s = arg_as_text_strict(&args[0], "text.split 文本")?;
                let sep = arg_as_text_strict(&args[1], "text.split 分隔符")?;
                Ok(Value::list(
                    mynux_std::text::split(&s, &sep)
                        .into_iter()
                        .map(Value::text)
                        .collect(),
                ))
            }
            ("text", "trim") => {
                require_argc(name, &args, 1)?;
                let s = arg_as_text_strict(&args[0], "text.trim 文本")?;
                Ok(Value::text(mynux_std::text::trim(&s)))
            }
            ("text", "join") => {
                require_argc(name, &args, 2)?;
                let items = match &args[0].value {
                    Value::List(l) => l
                        .borrow()
                        .iter()
                        .map(|v| v.display_plain())
                        .collect::<Vec<_>>(),
                    Value::Text(s) => vec![s.as_ref().clone()],
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "text.join 第一个参数需要 List，实际为 {}",
                            other.type_name()
                        )));
                    }
                };
                let sep = arg_as_text_strict(&args[1], "text.join 分隔符")?;
                Ok(Value::text(mynux_std::text::join(&items, &sep)))
            }
            ("text", "lower") => {
                require_argc(name, &args, 1)?;
                let s = arg_as_text_strict(&args[0], "text.lower 文本")?;
                Ok(Value::text(mynux_std::text::lower(&s)))
            }
            ("text", "upper") => {
                require_argc(name, &args, 1)?;
                let s = arg_as_text_strict(&args[0], "text.upper 文本")?;
                Ok(Value::text(mynux_std::text::upper(&s)))
            }
            ("text", "contains") => {
                require_argc(name, &args, 2)?;
                let s = arg_as_text_strict(&args[0], "text.contains 文本")?;
                let needle = arg_as_text_strict(&args[1], "text.contains 子串")?;
                Ok(Value::Bool(mynux_std::text::contains(&s, &needle)))
            }
            ("text", "replace") => {
                require_argc(name, &args, 3)?;
                let s = arg_as_text_strict(&args[0], "text.replace 文本")?;
                let from = arg_as_text_strict(&args[1], "text.replace 旧文本")?;
                let to = arg_as_text_strict(&args[2], "text.replace 新文本")?;
                Ok(Value::text(mynux_std::text::replace(&s, &from, &to)))
            }
            ("text", "len") => {
                require_argc(name, &args, 1)?;
                let s = arg_as_text_strict(&args[0], "text.len 文本")?;
                Ok(Value::Int(mynux_std::text::len(&s) as i64))
            }
            ("text", "from_int") => {
                require_argc(name, &args, 1)?;
                match &args[0].value {
                    Value::Int(i) => Ok(Value::text(i.to_string())),
                    other => Err(RuntimeError::type_error(format!(
                        "text.from_int 需要 Int，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            ("text", "from_float") => {
                require_argc(name, &args, 1)?;
                match &args[0].value {
                    Value::Float(f) => Ok(Value::text(crate::value::format_float(*f))),
                    other => Err(RuntimeError::type_error(format!(
                        "text.from_float 需要 Float，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            ("text", "from_bool") => {
                require_argc(name, &args, 1)?;
                match &args[0].value {
                    Value::Bool(b) => Ok(Value::text(if *b { "true" } else { "false" })),
                    other => Err(RuntimeError::type_error(format!(
                        "text.from_bool 需要 Bool，实际为 {}",
                        other.type_name()
                    ))),
                }
            }

            // ---------------- collections ----------------
            ("collections", "len") => {
                require_argc(name, &args, 1)?;
                let n = match &args[0].value {
                    Value::List(l) => l.borrow().len() as i64,
                    Value::Map(m) => m.borrow().len() as i64,
                    Value::Text(s) => s.chars().count() as i64,
                    Value::Bytes(b) => b.len() as i64,
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "collections.len 不支持 {}",
                            other.type_name()
                        )));
                    }
                };
                Ok(Value::Int(n))
            }
            ("collections", "keys") => {
                require_argc(name, &args, 1)?;
                match &args[0].value {
                    Value::Map(m) => Ok(Value::list(
                        m.borrow()
                            .iter()
                            .map(|(k, _)| Value::text(k.clone()))
                            .collect(),
                    )),
                    other => Err(RuntimeError::type_error(format!(
                        "collections.keys 需要 Map，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            ("collections", "values") => {
                require_argc(name, &args, 1)?;
                match &args[0].value {
                    Value::Map(m) => Ok(Value::list(
                        m.borrow().iter().map(|(_, v)| v.clone()).collect(),
                    )),
                    other => Err(RuntimeError::type_error(format!(
                        "collections.values 需要 Map，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            ("collections", "has") => {
                require_argc(name, &args, 2)?;
                let key = arg_as_text(&args[1], "collections.has 键")?;
                match &args[0].value {
                    Value::Map(m) => Ok(Value::Bool(m.borrow().iter().any(|(k, _)| k == &key))),
                    other => Err(RuntimeError::type_error(format!(
                        "collections.has 需要 Map，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            ("collections", "get") => {
                if args.len() != 2 && args.len() != 3 {
                    return Err(RuntimeError::new("collections.get 需要 2 或 3 个参数"));
                }
                let key = arg_as_text(&args[1], "collections.get 键")?;
                match &args[0].value {
                    Value::Map(m) => {
                        if let Some((_, v)) = m.borrow().iter().find(|(k, _)| k == &key) {
                            Ok(v.clone())
                        } else if args.len() == 3 {
                            Ok(args[2].value.clone())
                        } else {
                            Ok(Value::Null)
                        }
                    }
                    Value::List(l) => {
                        let idx = arg_as_int(&args[1], "collections.get 下标")?;
                        let items = l.borrow();
                        if idx >= 0 && (idx as usize) < items.len() {
                            Ok(items[idx as usize].clone())
                        } else if args.len() == 3 {
                            Ok(args[2].value.clone())
                        } else {
                            Ok(Value::Null)
                        }
                    }
                    other => Err(RuntimeError::type_error(format!(
                        "collections.get 需要 Map 或 List，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            ("collections", "set") => {
                require_argc(name, &args, 3)?;
                match &args[0].value {
                    Value::Map(m) => {
                        let key = arg_as_text(&args[1], "collections.set 键")?;
                        let val = args[2].value.clone();
                        let mut entries = m.borrow_mut();
                        if let Some(e) = entries.iter_mut().find(|(k, _)| k == &key) {
                            e.1 = val;
                        } else {
                            entries.push((key, val));
                        }
                        Ok(Value::Null)
                    }
                    Value::List(l) => {
                        let idx = arg_as_int(&args[1], "collections.set 下标")?;
                        let val = args[2].value.clone();
                        let mut items = l.borrow_mut();
                        if idx < 0 || idx as usize >= items.len() {
                            return Err(RuntimeError::new(format!(
                                "列表下标 {} 越界（长度 {}）",
                                idx,
                                items.len()
                            )));
                        }
                        items[idx as usize] = val;
                        Ok(Value::Null)
                    }
                    other => Err(RuntimeError::type_error(format!(
                        "collections.set 需要 Map 或 List，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            ("collections", "push") => {
                require_argc(name, &args, 2)?;
                match &args[0].value {
                    Value::List(l) => {
                        l.borrow_mut().push(args[1].value.clone());
                        Ok(Value::Null)
                    }
                    other => Err(RuntimeError::type_error(format!(
                        "collections.push 需要 List，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            ("collections", "pop") => {
                require_argc(name, &args, 1)?;
                match &args[0].value {
                    Value::List(l) => Ok(l.borrow_mut().pop().unwrap_or(Value::Null)),
                    other => Err(RuntimeError::type_error(format!(
                        "collections.pop 需要 List，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            ("collections", "range") => {
                if args.is_empty() || args.len() > 2 {
                    return Err(RuntimeError::new(
                        "collections.range 需要 1 或 2 个整数参数",
                    ));
                }
                let (start, end) = if args.len() == 1 {
                    (0, arg_as_int(&args[0], "range 结束值")?)
                } else {
                    (
                        arg_as_int(&args[0], "range 起始值")?,
                        arg_as_int(&args[1], "range 结束值")?,
                    )
                };
                if (end as i128 - start as i128) > 1_000_000 {
                    return Err(RuntimeError::new("collections.range 范围过大"));
                }
                let mut items = Vec::new();
                let mut i = start;
                while i < end {
                    items.push(Value::Int(i));
                    i += 1;
                }
                Ok(Value::list(items))
            }
            ("collections", "list") => Ok(Value::list(args.into_iter().map(|a| a.value).collect())),
            ("collections", "map") => {
                let mut entries: Vec<(String, Value)> = Vec::new();
                let mut it = args.into_iter();
                while let Some(k) = it.next() {
                    let key = match &k.value {
                        Value::Text(s) => s.as_ref().clone(),
                        other => other.display_plain(),
                    };
                    let val = match it.next() {
                        Some(v) => v.value,
                        None => Value::Null,
                    };
                    if let Some(e) = entries.iter_mut().find(|(kk, _)| kk == &key) {
                        e.1 = val;
                    } else {
                        entries.push((key, val));
                    }
                }
                Ok(Value::map(entries))
            }
            ("collections", "unique") => {
                require_argc(name, &args, 1)?;
                match &args[0].value {
                    Value::List(l) => {
                        let mut out: Vec<Value> = Vec::new();
                        for item in l.borrow().iter() {
                            let mut exists = false;
                            for existing in &out {
                                if value_eq(existing, item).unwrap_or(false) {
                                    exists = true;
                                    break;
                                }
                            }
                            if !exists {
                                out.push(item.clone());
                            }
                        }
                        Ok(Value::list(out))
                    }
                    other => Err(RuntimeError::type_error(format!(
                        "collections.unique 需要 List，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            ("collections", "sort") => {
                require_argc(name, &args, 1)?;
                let items = match &args[0].value {
                    Value::List(l) => l.borrow().clone(),
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "collections.sort 需要 List，实际为 {}",
                            other.type_name()
                        )))
                    }
                };
                if !items.is_empty() {
                    let first = &items[0];
                    match first {
                        Value::Int(_) | Value::Text(_) => {}
                        other => {
                            return Err(RuntimeError::type_error(format!(
                                "collections.sort 不支持元素类型 {}，仅支持 Int 或 Text",
                                other.type_name()
                            )))
                        }
                    }
                    let first_ty = std::mem::discriminant(first);
                    for item in items.iter().skip(1) {
                        if std::mem::discriminant(item) != first_ty {
                            return Err(RuntimeError::type_error(format!(
                                "collections.sort 列表元素类型不一致：{} 与 {}，只能对同类型 Int 或 Text 排序",
                                first.type_name(),
                                item.type_name()
                            )));
                        }
                    }
                }
                // `sort_by` is stable: equal elements keep their original order.
                let mut out = items;
                out.sort_by(|a, b| value_compare(a, b).unwrap_or(std::cmp::Ordering::Equal));
                Ok(Value::list(out))
            }
            ("collections", "reverse") => {
                require_argc(name, &args, 1)?;
                match &args[0].value {
                    Value::List(l) => {
                        let out: Vec<Value> = l.borrow().iter().rev().cloned().collect();
                        Ok(Value::list(out))
                    }
                    other => Err(RuntimeError::type_error(format!(
                        "collections.reverse 需要 List，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            ("collections", "slice") => {
                require_argc(name, &args, 3)?;
                let items = match &args[0].value {
                    Value::List(l) => l.borrow().clone(),
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "collections.slice 需要 List，实际为 {}",
                            other.type_name()
                        )))
                    }
                };
                let start = match &args[1].value {
                    Value::Int(i) => *i,
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "collections.slice 起点需要 Int，实际为 {}",
                            other.type_name()
                        )))
                    }
                };
                let end = match &args[2].value {
                    Value::Int(i) => *i,
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "collections.slice 终点需要 Int，实际为 {}",
                            other.type_name()
                        )))
                    }
                };
                let n = items.len() as i64;
                if start < 0 || end < 0 || start > end || end > n {
                    return Err(RuntimeError::new(format!(
                        "collections.slice 切片范围 [{}, {}) 越界（列表长度 {}）",
                        start,
                        end,
                        items.len()
                    )));
                }
                let out: Vec<Value> = items[start as usize..end as usize].to_vec();
                Ok(Value::list(out))
            }

            // ---------------- math ----------------
            ("math", "abs") => {
                require_argc(name, &args, 1)?;
                match &args[0].value {
                    Value::Int(i) => Ok(Value::Int(mynux_std::math::abs_int(*i))),
                    Value::Float(f) => Ok(Value::Float(mynux_std::math::abs_float(*f))),
                    other => Err(RuntimeError::type_error(format!(
                        "math.abs 需要 Int 或 Float，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            ("math", "max") | ("math", "min") => {
                require_argc(name, &args, 2)?;
                match (&args[0].value, &args[1].value) {
                    (Value::Int(a), Value::Int(b)) => Ok(Value::Int(if name == "max" {
                        mynux_std::math::max_int(*a, *b)
                    } else {
                        mynux_std::math::min_int(*a, *b)
                    })),
                    (Value::Float(a), Value::Float(b)) => Ok(Value::Float(if name == "max" {
                        mynux_std::math::max_float(*a, *b)
                    } else {
                        mynux_std::math::min_float(*a, *b)
                    })),
                    (Value::Int(_), Value::Float(_)) | (Value::Float(_), Value::Int(_)) => {
                        Err(RuntimeError::type_error(format!(
                            "math.{} 不允许 Int 与 Float 隐式混合，实际为 {} 与 {}",
                            name,
                            args[0].value.type_name(),
                            args[1].value.type_name()
                        )))
                    }
                    (x, y) => Err(RuntimeError::type_error(format!(
                        "math.{} 需要 Int 或 Float，实际为 {} 与 {}",
                        name,
                        x.type_name(),
                        y.type_name()
                    ))),
                }
            }
            ("math", "sqrt") => {
                require_argc(name, &args, 1)?;
                let x = match &args[0].value {
                    Value::Int(i) => *i as f64,
                    Value::Float(f) => *f,
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "math.sqrt 需要 Int 或 Float，实际为 {}",
                            other.type_name()
                        )))
                    }
                };
                if x < 0.0 {
                    return Err(RuntimeError::new(format!(
                        "math.sqrt 参数为负数 {}，实数平方根不存在",
                        x
                    )));
                }
                Ok(Value::Float(mynux_std::math::sqrt(x)))
            }
            ("math", "floor") => {
                require_argc(name, &args, 1)?;
                match &args[0].value {
                    Value::Int(i) => Ok(Value::Int(*i)),
                    Value::Float(f) => mynux_std::math::floor_int(*f)
                        .map(Value::Int)
                        .map_err(RuntimeError::new),
                    other => Err(RuntimeError::type_error(format!(
                        "math.floor 需要 Int 或 Float，实际为 {}",
                        other.type_name()
                    ))),
                }
            }

            // ---------------- time ----------------
            ("time", "now_ms") => {
                require_argc(name, &args, 0)?;
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|e| RuntimeError::new(format!("time.now_ms 获取系统时间失败: {}", e)))?
                    .as_millis() as i64;
                // Keep the sequence monotonically non-decreasing even if the
                // system clock steps back between two calls.
                let v = if now > self.last_now_ms {
                    now
                } else {
                    self.last_now_ms
                };
                self.last_now_ms = v;
                Ok(Value::Int(v))
            }
            ("time", "sleep_ms") => {
                require_argc(name, &args, 1)?;
                let ms = match &args[0].value {
                    Value::Int(i) => *i,
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "time.sleep_ms 需要 Int，实际为 {}",
                            other.type_name()
                        )))
                    }
                };
                if ms < 0 {
                    return Err(RuntimeError::new(format!(
                        "time.sleep_ms 休眠毫秒数不能为负数: {}",
                        ms
                    )));
                }
                std::thread::sleep(std::time::Duration::from_millis(ms as u64));
                Ok(Value::Null)
            }

            // ---------------- random ----------------
            ("random", "seed") => {
                require_argc(name, &args, 1)?;
                let s = match &args[0].value {
                    Value::Int(i) => *i,
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "random.seed 需要 Int，实际为 {}",
                            other.type_name()
                        )))
                    }
                };
                self.rng.seed(s);
                Ok(Value::Null)
            }
            ("random", "rand_int") => {
                require_argc(name, &args, 2)?;
                let min = match &args[0].value {
                    Value::Int(i) => *i,
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "random.rand_int 下界需要 Int，实际为 {}",
                            other.type_name()
                        )))
                    }
                };
                let max = match &args[1].value {
                    Value::Int(i) => *i,
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "random.rand_int 上界需要 Int，实际为 {}",
                            other.type_name()
                        )))
                    }
                };
                if min > max {
                    return Err(RuntimeError::new(format!(
                        "random.rand_int 下界 {} 大于上界 {}",
                        min, max
                    )));
                }
                Ok(Value::Int(self.rng.next_i64(min, max)))
            }

            // ---------------- json ----------------
            ("json", "parse") => {
                require_argc(name, &args, 1)?;
                let s = arg_as_text(&args[0], "json.parse 文本")?;
                let jv = json::parse(&s)
                    .map_err(|e| RuntimeError::new(format!("JSON 解析失败: {}", e)))?;
                Ok(json_to_value(&jv))
            }
            ("json", "stringify") => {
                if args.is_empty() || args.len() > 2 {
                    return Err(RuntimeError::new("json.stringify 需要 1 或 2 个参数"));
                }
                let pretty = if args.len() == 2 {
                    arg_as_bool(&args[1], "json.stringify pretty")?
                } else {
                    false
                };
                let jv = value_to_json(&args[0].value)?;
                Ok(Value::text(json::stringify(&jv, pretty)))
            }

            // ---------------- process ----------------
            ("process", "capture") | ("process", "run") | ("process", "spawn") => {
                if args.is_empty() {
                    return Err(RuntimeError::new(format!("process.{} 需要命令名", name)));
                }
                let cmd = arg_as_text(&args[0], "process 命令名")?;
                let mut cmd_args = Vec::new();
                for a in args.iter().skip(1) {
                    cmd_args.push(
                        a.value
                            .external_arg_string()
                            .map_err(RuntimeError::type_error)?,
                    );
                }
                let mode = match name {
                    "capture" => CaptureMode::Capture,
                    "run" => CaptureMode::Run,
                    _ => CaptureMode::None,
                };
                self.run_process_native(mode, &cmd, cmd_args)
            }

            _ => Err(RuntimeError::new(format!(
                "内建模块函数 {}.{} 未实现",
                module, name
            ))),
        }
    }
}

fn json_to_value(j: &JsonValue) -> Value {
    match j {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(b) => Value::Bool(*b),
        JsonValue::Int(i) => Value::Int(*i),
        JsonValue::Float(f) => Value::Float(*f),
        JsonValue::String(s) => Value::text(s.clone()),
        JsonValue::Array(items) => Value::list(items.iter().map(json_to_value).collect()),
        JsonValue::Object(entries) => Value::map(
            entries
                .iter()
                .map(|(k, v)| (k.clone(), json_to_value(v)))
                .collect(),
        ),
    }
}

fn value_to_json(v: &Value) -> Result<JsonValue, RuntimeError> {
    value_to_json_inner(v, &mut HashSet::new())
}

fn value_to_json_inner(v: &Value, path: &mut HashSet<usize>) -> Result<JsonValue, RuntimeError> {
    let cycle_id = match v {
        Value::List(list) => Some(Rc::as_ptr(list) as usize),
        Value::Map(map) => Some(Rc::as_ptr(map) as usize),
        _ => None,
    };
    if let Some(id) = cycle_id {
        if !path.insert(id) {
            return Err(RuntimeError::type_error(
                "json.stringify 检测到循环引用，JSON 无法表示循环图",
            ));
        }
    }
    let result = match v {
        Value::Null => Ok(JsonValue::Null),
        Value::Bool(b) => Ok(JsonValue::Bool(*b)),
        Value::Int(i) => Ok(JsonValue::Int(*i)),
        Value::Float(f) => Ok(JsonValue::Float(*f)),
        Value::Text(s) => Ok(JsonValue::String(s.as_ref().clone())),
        Value::Bytes(b) => Ok(JsonValue::String(String::from_utf8_lossy(b).to_string())),
        Value::List(l) => {
            let mut out = Vec::new();
            for item in l.borrow().iter() {
                out.push(value_to_json_inner(item, path)?);
            }
            Ok(JsonValue::Array(out))
        }
        Value::Map(m) => {
            let mut out = Vec::new();
            for (k, val) in m.borrow().iter() {
                out.push((k.clone(), value_to_json_inner(val, path)?));
            }
            Ok(JsonValue::Object(out))
        }
        Value::ProcessResult(r) => {
            let mut fields = Vec::new();
            fields.push(("code".into(), JsonValue::Int(r.code)));
            fields.push(("stdout".into(), JsonValue::String(r.stdout.clone())));
            fields.push(("stderr".into(), JsonValue::String(r.stderr.clone())));
            Ok(JsonValue::Object(fields))
        }
        other => Err(RuntimeError::type_error(format!(
            "json.stringify 不支持类型 {}",
            other.type_name()
        ))),
    };
    if let Some(id) = cycle_id {
        path.remove(&id);
    }
    result
}
