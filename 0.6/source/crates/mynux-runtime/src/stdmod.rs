//! Built-in standard modules (`import std.fs`, ...) and module loading.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use mynux_ast::CaptureMode;
use mynux_parser::parse_program;
use mynux_std::json::{self, JsonValue};
use mynux_std::net::NetHandle;

use crate::commands::CmdArg;
use crate::error::RuntimeError;
use crate::eval::{arg_as_bool, arg_as_int, arg_as_text, arg_as_text_strict, require_argc, Flow};
use crate::value::*;
use crate::Runtime;

#[path = "stdmod_crawl.rs"]
mod stdmod_crawl;

pub const STD_MODULES: &[&str] = mynux_std::STD_MODULE_NAMES;

pub fn is_std_module(name: &str) -> bool {
    STD_MODULES.contains(&name)
}

pub fn std_module_exports(name: &str) -> Option<HashMap<String, Value>> {
    // 导出名单一来源：`mynux_std::std_module_exports`。VM 与 CLI help 也从那里取，
    // 因此新增标准函数不会造成「run 有、vm 没有」的漂移。
    let fns = mynux_std::std_module_exports(name)?;
    let mut map = HashMap::new();
    for f in fns {
        map.insert((*f).to_string(), Value::native(name, f));
    }
    Some(map)
}

pub fn std_module_value(name: &str) -> Option<Value> {
    std_module_exports(name).map(|exports| Value::module(format!("std.{}", name), exports))
}

/// 读取可选 `vendor/modules.json` 清单：
///
/// ```json
/// { "mypkg": "lib/mypkg.mynux", "other": { "entry": "src/other.mynux", "version": "1.0.0" } }
/// ```
///
/// 返回 `导入名 -> 入口相对路径` 映射；文件缺失 / 非法时返回空表，不阻断模块解析。
fn read_vendor_manifest(vendor_root: &PathBuf) -> HashMap<String, String> {
    let mut out: HashMap<String, String> = HashMap::new();
    let path = vendor_root.join("modules.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => return out,
    };
    let root = match mynux_std::json::parse(&text) {
        Ok(v) => v,
        Err(_) => return out,
    };
    let JsonValue::Object(entries) = root else {
        return out;
    };
    for (name, value) in entries {
        match value {
            JsonValue::String(entry) => {
                out.insert(name, entry);
            }
            JsonValue::Object(fields) => {
                if let Some(JsonValue::String(entry)) =
                    fields.iter().find(|(k, _)| k == "entry").map(|(_, v)| v)
                {
                    out.insert(name, entry.clone());
                }
            }
            _ => {}
        }
    }
    out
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
        let (path, from_vendor) = self.resolve_module_file(&segs, full_name)?;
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
        // A declared module name is part of the module's public identity.  A
        // file loaded as `app.util` must not silently announce `app.other`,
        // because that leaves diagnostics and inherited module paths pointing
        // at a different name on different backends.  Files without a module
        // declaration remain valid and inherit the import name.
        // vendor 包子模块例外（P1-15）：`import demo-core.core` 加载
        // `vendor/demo-core/<ver>/core.mynux`，包内文件声明短名 `core`；
        // 此时应声明名与导入名的末段一致即接受，项目源码树仍要求全名一致。
        if let Some(declared) = program.items.iter().find_map(|stmt| match stmt {
            mynux_ast::Stmt::Module { name, .. } => Some(name.as_str()),
            _ => None,
        }) {
            let matches = declared == full_name
                || (from_vendor
                    && segs.len() > 1
                    && full_name.rsplit('.').next() == Some(declared));
            if !matches {
                return Err(RuntimeError::new(format!(
                    "模块声明 '{}' 与导入名 '{}' 不一致（文件 {}）",
                    declared,
                    full_name,
                    path.display()
                )));
            }
        }
        self.loading.push(full_name.to_string());
        self.module_paths
            .insert(full_name.to_string(), path.display().to_string());
        self.register_source(path.display().to_string(), &src);
        let prev_mod = self.current_module.clone();
        let prev_file = self.current_file.clone();
        self.current_module = full_name.to_string();
        self.current_file = Some(Rc::from(path.display().to_string()));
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

    /// 解析模块文件：项目源码树 → 主文件所在目录 → vendor 包布局。
    /// 返回首个存在的模块文件及其是否来自 vendor 包（影响声明名检查口径）；
    /// 全部未命中时错误消息列出已搜索路径。
    fn resolve_module_file(
        &self,
        segs: &[&str],
        full_name: &str,
    ) -> Result<(PathBuf, bool), RuntimeError> {
        let mut searched: Vec<PathBuf> = Vec::new();

        // 1. 项目源码树（既有行为，不得回退）。
        let mut base = self.project_root.clone();
        for s in segs {
            base.push(s);
        }
        let file_a = base.with_extension("mynux");
        let file_b = base.join("mod.mynux");
        if file_a.is_file() {
            return Ok((file_a, false));
        }
        searched.push(file_a.clone());
        if file_b.is_file() {
            return Ok((file_b, false));
        }
        searched.push(file_b.clone());

        // 2. 主文件所在目录：CLI 把当前程序目录加入搜索根。
        if let Some(parent) = self.main_path.parent() {
            let mut p = parent.to_path_buf();
            for s in segs {
                p.push(s);
            }
            let a = p.with_extension("mynux");
            let b = p.join("mod.mynux");
            if a.is_file() {
                return Ok((a, false));
            }
            searched.push(a.clone());
            if b.is_file() {
                return Ok((b, false));
            }
            searched.push(b.clone());
        }

        // 3. vendor 安装包布局。
        if let Some(v) = self.resolve_vendor_module(segs, &mut searched) {
            return Ok((v, true));
        }

        Err(RuntimeError::new(format!(
            "找不到模块 '{}'：已搜索：{}",
            full_name,
            searched
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join("；")
        )))
    }

    /// 在 `vendor/<pkg>/<version>/...` 与 `vendor/<pkg>/...` 布局下查找包入口；
    /// 可选 `vendor/modules.json` 清单给出导入名 → 入口相对路径的显式映射。
    fn resolve_vendor_module(&self, segs: &[&str], searched: &mut Vec<PathBuf>) -> Option<PathBuf> {
        let vendor_root = self.project_root.join("vendor");
        if !vendor_root.is_dir() {
            return None;
        }
        let pkg = segs[0];
        let sub = &segs[1..];

        let manifest = read_vendor_manifest(&vendor_root);
        let pkg_root = vendor_root.join(pkg);
        if !pkg_root.is_dir() {
            return None;
        }

        // 候选包目录：版本层目录（目录名排序稳定）优先，其次包根直接布局。
        let mut version_dirs: Vec<PathBuf> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&pkg_root) {
            let mut dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            version_dirs.append(&mut dirs);
        }
        version_dirs.push(pkg_root.clone());

        for dir in &version_dirs {
            if let Some(entry) = manifest.get(pkg) {
                let cand = dir.join(entry.as_str());
                if cand.is_file() {
                    return Some(cand);
                }
                searched.push(cand);
            }
            let rels: Vec<PathBuf> = match sub {
                [] => vec![
                    dir.join("lib").join(format!("{}.mynux", pkg)),
                    dir.join("lib").join("mod.mynux"),
                    dir.join("src").join(format!("{}.mynux", pkg)),
                    dir.join("src").join("mod.mynux"),
                    dir.join(format!("{}.mynux", pkg)),
                ],
                [sub_rest @ ..] => {
                    let mut stem = PathBuf::new();
                    for s in sub_rest {
                        stem.push(s);
                    }
                    vec![
                        dir.join("lib").join(&stem).with_extension("mynux"),
                        dir.join("lib").join(&stem).join("mod.mynux"),
                        dir.join("src").join(&stem).with_extension("mynux"),
                        dir.join("src").join(&stem).join("mod.mynux"),
                        dir.join(&stem).with_extension("mynux"),
                    ]
                }
            };
            for cand in rels {
                if cand.is_file() {
                    return Some(cand);
                }
                searched.push(cand);
            }
        }
        None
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
            ("fs", "read_bytes") => {
                require_argc(name, &args, 1)?;
                let p = arg_as_text(&args[0], "fs.read_bytes 路径")?;
                let full = self.session.resolve_path(&p);
                let data = mynux_std::fs_helpers::read_bytes(&full.to_string_lossy())
                    .map_err(RuntimeError::new)?;
                Ok(Value::bytes(data))
            }
            ("fs", "write_bytes") => {
                require_argc(name, &args, 2)?;
                let p = arg_as_text(&args[0], "fs.write_bytes 路径")?;
                let data = bytes_arg(&args[1], "fs.write_bytes 字节")?;
                let full = self.session.resolve_path(&p);
                mynux_std::fs_helpers::write_bytes(&full.to_string_lossy(), &data)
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
            ("fs", "remove_if_exists") => {
                require_argc(name, &args, 1)?;
                let p = arg_as_text(&args[0], "fs.remove_if_exists 路径")?;
                let full = self.session.resolve_path(&p);
                let removed = mynux_std::fs_helpers::remove_if_exists(&full.to_string_lossy())
                    .map_err(RuntimeError::new)?;
                Ok(Value::Bool(removed))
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
            ("text", "to_int") => {
                require_argc(name, &args, 1)?;
                let s = arg_as_text_strict(&args[0], "text.to_int 文本")?;
                mynux_std::text::to_int(&s)
                    .map(Value::Int)
                    .map_err(RuntimeError::new)
            }
            ("text", "to_float") => {
                require_argc(name, &args, 1)?;
                let s = arg_as_text_strict(&args[0], "text.to_float 文本")?;
                mynux_std::text::to_float(&s)
                    .map(Value::Float)
                    .map_err(RuntimeError::new)
            }
            ("text", "slice") => {
                require_argc(name, &args, 3)?;
                let s = arg_as_text_strict(&args[0], "text.slice 文本")?;
                let start = arg_as_int(&args[1], "text.slice 起点")?;
                let end = arg_as_int(&args[2], "text.slice 终点")?;
                Ok(Value::text(mynux_std::text::slice(&s, start, end)))
            }
            ("text", "char_at") => {
                require_argc(name, &args, 2)?;
                let s = arg_as_text_strict(&args[0], "text.char_at 文本")?;
                let idx = arg_as_int(&args[1], "text.char_at 下标")?;
                Ok(match mynux_std::text::char_at(&s, idx) {
                    Some(c) => Value::text(c.to_string()),
                    None => Value::Null,
                })
            }
            ("text", "startswith") => {
                require_argc(name, &args, 2)?;
                let s = arg_as_text_strict(&args[0], "text.startswith 文本")?;
                let prefix = arg_as_text_strict(&args[1], "text.startswith 前缀")?;
                Ok(Value::Bool(mynux_std::text::startswith(&s, &prefix)))
            }
            ("text", "endswith") => {
                require_argc(name, &args, 2)?;
                let s = arg_as_text_strict(&args[0], "text.endswith 文本")?;
                let suffix = arg_as_text_strict(&args[1], "text.endswith 后缀")?;
                Ok(Value::Bool(mynux_std::text::endswith(&s, &suffix)))
            }
            ("text", "index_of") => {
                require_argc(name, &args, 2)?;
                let s = arg_as_text_strict(&args[0], "text.index_of 文本")?;
                let needle = arg_as_text_strict(&args[1], "text.index_of 子串")?;
                Ok(Value::Int(mynux_std::text::index_of(&s, &needle)))
            }
            ("text", "repeat") => {
                require_argc(name, &args, 2)?;
                let s = arg_as_text_strict(&args[0], "text.repeat 文本")?;
                let n = arg_as_int(&args[1], "text.repeat 次数")?;
                if n < 0 {
                    return Err(RuntimeError::new(format!(
                        "text.repeat 次数不能为负数: {}",
                        n
                    )));
                }
                if n > 0 && (s.chars().count() as i128) * (n as i128) > 64 * 1024 * 1024 {
                    return Err(RuntimeError::new(
                        "text.repeat 结果过大（超过 64 MiB），请减小重复次数",
                    ));
                }
                Ok(Value::text(mynux_std::text::repeat(&s, n as usize)))
            }
            ("text", "pad_left") | ("text", "pad_right") => {
                require_argc(name, &args, 3)?;
                let s = arg_as_text_strict(&args[0], "text.pad 文本")?;
                let width = arg_as_int(&args[1], "text.pad 宽度")?;
                let fill = arg_as_text_strict(&args[2], "text.pad 填充")?;
                let out = if name == "pad_left" {
                    mynux_std::text::pad_left(&s, width, &fill)
                } else {
                    mynux_std::text::pad_right(&s, width, &fill)
                };
                out.map(Value::text)
                    .map_err(|e| RuntimeError::new(format!("text.{} {}", name, e)))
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
                    // Bytes 支持按下标取单个字节（Int），与 `collections.len` 对
                    // Bytes 返回字节数一致；越界同样走默认值。
                    Value::Bytes(b) => {
                        let idx = arg_as_int(&args[1], "collections.get 下标")?;
                        if idx >= 0 && (idx as usize) < b.len() {
                            Ok(Value::Int(b[idx as usize] as i64))
                        } else if args.len() == 3 {
                            Ok(args[2].value.clone())
                        } else {
                            Ok(Value::Null)
                        }
                    }
                    other => Err(RuntimeError::type_error(format!(
                        "collections.get 需要 Map、List 或 Bytes，实际为 {}",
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
            ("math", "round") => {
                require_argc(name, &args, 1)?;
                match &args[0].value {
                    Value::Int(i) => Ok(Value::Int(*i)),
                    Value::Float(f) => mynux_std::math::round_int(*f)
                        .map(Value::Int)
                        .map_err(RuntimeError::new),
                    other => Err(RuntimeError::type_error(format!(
                        "math.round 需要 Int 或 Float，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            ("math", "to_float") => {
                require_argc(name, &args, 1)?;
                match &args[0].value {
                    Value::Int(i) => Ok(Value::Float(mynux_std::math::int_to_float(*i))),
                    Value::Float(f) => Ok(Value::Float(*f)),
                    other => Err(RuntimeError::type_error(format!(
                        "math.to_float 需要 Int 或 Float，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            ("math", "to_int") => {
                require_argc(name, &args, 1)?;
                match &args[0].value {
                    Value::Int(i) => Ok(Value::Int(*i)),
                    Value::Float(f) => mynux_std::math::float_to_int(*f)
                        .map(Value::Int)
                        .map_err(RuntimeError::new),
                    other => Err(RuntimeError::type_error(format!(
                        "math.to_int 需要 Int 或 Float，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            ("math", "pow") => {
                require_argc(name, &args, 2)?;
                match (&args[0].value, &args[1].value) {
                    (Value::Int(base), Value::Int(exp)) => {
                        if *exp < 0 {
                            return Err(RuntimeError::new(format!(
                                "math.pow 整数指数不能为负数: {}（需要小数幂请先 math.to_float）",
                                exp
                            )));
                        }
                        if *exp > u32::MAX as i64 {
                            return Err(RuntimeError::new(format!(
                                "math.pow 整数指数过大: {}",
                                exp
                            )));
                        }
                        Ok(Value::Int(mynux_std::math::pow_int(*base, *exp as u32)))
                    }
                    (Value::Int(a), Value::Float(b)) => {
                        Ok(Value::Float(mynux_std::math::pow_float(*a as f64, *b)))
                    }
                    (Value::Float(a), Value::Int(b)) => {
                        Ok(Value::Float(mynux_std::math::pow_float(*a, *b as f64)))
                    }
                    (Value::Float(a), Value::Float(b)) => {
                        Ok(Value::Float(mynux_std::math::pow_float(*a, *b)))
                    }
                    (x, y) => Err(RuntimeError::type_error(format!(
                        "math.pow 需要 Int 或 Float，实际为 {} 与 {}",
                        x.type_name(),
                        y.type_name()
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
            ("time", "format_ms") => {
                require_argc(name, &args, 2)?;
                let ms = arg_as_int(&args[0], "time.format_ms 毫秒")?;
                let fmt = arg_as_text_strict(&args[1], "time.format_ms 格式")?;
                mynux_std::time::format_ms(ms, &fmt)
                    .map(Value::text)
                    .map_err(RuntimeError::new)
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

            // ---------------- regex ----------------
            ("regex", "is_match") => {
                require_argc(name, &args, 2)?;
                let pattern = arg_as_text_strict(&args[0], "regex.is_match 正则")?;
                let text = arg_as_text_strict(&args[1], "regex.is_match 文本")?;
                let ok = mynux_std::regex::is_match(&pattern, &text).map_err(RuntimeError::new)?;
                Ok(Value::Bool(ok))
            }
            ("regex", "find") => {
                require_argc(name, &args, 2)?;
                let pattern = arg_as_text_strict(&args[0], "regex.find 正则")?;
                let text = arg_as_text_strict(&args[1], "regex.find 文本")?;
                let m = mynux_std::regex::find(&pattern, &text).map_err(RuntimeError::new)?;
                Ok(m.map(Value::text).unwrap_or(Value::Null))
            }
            ("regex", "find_all") => {
                require_argc(name, &args, 2)?;
                let pattern = arg_as_text_strict(&args[0], "regex.find_all 正则")?;
                let text = arg_as_text_strict(&args[1], "regex.find_all 文本")?;
                let hits =
                    mynux_std::regex::find_all(&pattern, &text).map_err(RuntimeError::new)?;
                Ok(Value::list(hits.into_iter().map(Value::text).collect()))
            }
            ("regex", "captures") => {
                require_argc(name, &args, 2)?;
                let pattern = arg_as_text_strict(&args[0], "regex.captures 正则")?;
                let text = arg_as_text_strict(&args[1], "regex.captures 文本")?;
                let caps =
                    mynux_std::regex::captures(&pattern, &text).map_err(RuntimeError::new)?;
                match caps {
                    Some(groups) => Ok(Value::list(groups.into_iter().map(Value::text).collect())),
                    None => Ok(Value::Null),
                }
            }
            ("regex", "replace") => {
                require_argc(name, &args, 3)?;
                let pattern = arg_as_text_strict(&args[0], "regex.replace 正则")?;
                let text = arg_as_text_strict(&args[1], "regex.replace 文本")?;
                let replacement = arg_as_text_strict(&args[2], "regex.replace 替换文本")?;
                let out = mynux_std::regex::replace(&pattern, &text, &replacement)
                    .map_err(RuntimeError::new)?;
                Ok(Value::text(out))
            }
            ("regex", "split") => {
                require_argc(name, &args, 2)?;
                let pattern = arg_as_text_strict(&args[0], "regex.split 正则")?;
                let text = arg_as_text_strict(&args[1], "regex.split 文本")?;
                let parts = mynux_std::regex::split(&pattern, &text).map_err(RuntimeError::new)?;
                Ok(Value::list(parts.into_iter().map(Value::text).collect()))
            }

            // ---------------- csv ----------------
            ("csv", "parse") => {
                require_argc(name, &args, 1)?;
                let text = arg_as_text_strict(&args[0], "csv.parse 文本")?;
                let rows = mynux_std::csv::parse(&text).map_err(RuntimeError::new)?;
                Ok(Value::list(
                    rows.into_iter()
                        .map(|r| Value::list(r.into_iter().map(Value::text).collect()))
                        .collect(),
                ))
            }
            ("csv", "stringify") => {
                require_argc(name, &args, 1)?;
                let rows = csv_value_to_rows(&args[0].value)?;
                let out = mynux_std::csv::stringify(&rows);
                Ok(Value::text(out))
            }

            // ---------------- net ----------------
            ("net", "listen") => {
                require_argc(name, &args, 2)?;
                let host = arg_as_text_strict(&args[0], "net.listen 主机")?;
                let port =
                    mynux_std::net::validate_port(net_arg_int(&args[1], "net.listen 端口")?)?;
                let listener = mynux_std::net::listen(&host, port).map_err(RuntimeError::new)?;
                Ok(Value::Int(self.net_register(NetHandle::Listener(listener))))
            }
            ("net", "local_addr") => {
                require_argc(name, &args, 1)?;
                let id = net_handle_id(&args[0], "net.local_addr 句柄")?;
                let addr = match self.net_get(id)? {
                    NetHandle::Listener(l) => {
                        mynux_std::net::local_addr(l).map_err(RuntimeError::new)?
                    }
                    NetHandle::Stream(_) => {
                        return Err(RuntimeError::type_error(
                            "net.local_addr 需要 Listener 句柄，实际为 Stream",
                        ))
                    }
                };
                Ok(Value::text(addr))
            }
            ("net", "local_port") => {
                require_argc(name, &args, 1)?;
                let id = net_handle_id(&args[0], "net.local_port 句柄")?;
                let port = match self.net_get(id)? {
                    NetHandle::Listener(l) => {
                        mynux_std::net::local_port(l).map_err(RuntimeError::new)?
                    }
                    NetHandle::Stream(_) => {
                        return Err(RuntimeError::type_error(
                            "net.local_port 需要 Listener 句柄，实际为 Stream",
                        ))
                    }
                };
                Ok(Value::Int(port as i64))
            }
            ("net", "connect") => {
                require_argc(name, &args, 3)?;
                let host = arg_as_text_strict(&args[0], "net.connect 主机")?;
                let port =
                    mynux_std::net::validate_port(net_arg_int(&args[1], "net.connect 端口")?)?;
                let timeout = mynux_std::net::validate_timeout_ms(net_arg_int(
                    &args[2],
                    "net.connect 超时",
                )?)?;
                let stream =
                    mynux_std::net::connect(&host, port, timeout).map_err(RuntimeError::new)?;
                Ok(Value::Int(self.net_register(NetHandle::Stream(stream))))
            }
            ("net", "accept") => {
                require_argc(name, &args, 1)?;
                let id = net_handle_id(&args[0], "net.accept 句柄")?;
                let listener = match self.net_get(id)? {
                    NetHandle::Listener(l) => l,
                    NetHandle::Stream(_) => {
                        return Err(RuntimeError::type_error(
                            "net.accept 需要 Listener 句柄，实际为 Stream",
                        ))
                    }
                };
                let stream = mynux_std::net::accept(listener).map_err(RuntimeError::new)?;
                Ok(Value::Int(self.net_register(NetHandle::Stream(stream))))
            }
            ("net", "send") => {
                require_argc(name, &args, 2)?;
                let id = net_handle_id(&args[0], "net.send 句柄")?;
                let text = arg_as_text_strict(&args[1], "net.send 文本")?;
                let handle = self.net_get_mut(id)?;
                let NetHandle::Stream(stream) = handle else {
                    return Err(RuntimeError::type_error(
                        "net.send 需要 Stream 句柄，实际为 Listener",
                    ));
                };
                let n = mynux_std::net::send(stream, &text).map_err(RuntimeError::new)?;
                Ok(Value::Int(n as i64))
            }
            ("net", "recv") => {
                require_argc(name, &args, 2)?;
                let id = net_handle_id(&args[0], "net.recv 句柄")?;
                let max = mynux_std::net::validate_max_bytes(net_arg_int(
                    &args[1],
                    "net.recv max_bytes",
                )?)?;
                let handle = self.net_get_mut(id)?;
                let NetHandle::Stream(stream) = handle else {
                    return Err(RuntimeError::type_error(
                        "net.recv 需要 Stream 句柄，实际为 Listener",
                    ));
                };
                let payload = mynux_std::net::recv(stream, max).map_err(RuntimeError::new)?;
                Ok(Value::text(payload.unwrap_or_default()))
            }
            ("net", "close") => {
                require_argc(name, &args, 1)?;
                let id = net_handle_id(&args[0], "net.close 句柄")?;
                self.net_close(id)?;
                Ok(Value::Null)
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

            ("crawl", _) => stdmod_crawl::call(name, &args),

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

/// Coerce an argument to raw bytes for `fs.write_bytes`: a `Bytes` value is
/// taken verbatim; a `List[Int]` is interpreted as byte values 0..=255; a
/// `Text` is encoded as UTF-8 (handy for appending a text header to a binary
/// file).  Everything else is a TypeError.
fn bytes_arg(arg: &CmdArg, what: &str) -> Result<Vec<u8>, RuntimeError> {
    match &arg.value {
        Value::Bytes(b) => Ok(b.as_ref().clone()),
        Value::Text(s) => Ok(s.as_bytes().to_vec()),
        Value::List(l) => {
            let items = l.borrow();
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                match item {
                    Value::Int(n) if (0..=255).contains(n) => out.push(*n as u8),
                    Value::Int(n) => {
                        return Err(RuntimeError::type_error(format!(
                            "{} 第 {} 个元素 {} 超出字节范围 0..=255",
                            what, i, n
                        )))
                    }
                    other => {
                        return Err(RuntimeError::type_error(format!(
                            "{} 第 {} 个元素需要 Int，实际为 {}",
                            what,
                            i,
                            other.type_name()
                        )))
                    }
                }
            }
            Ok(out)
        }
        other => Err(RuntimeError::type_error(format!(
            "{} 需要 Bytes（List[Int] 或 Text 亦可），实际为 {}",
            what,
            other.type_name()
        ))),
    }
}

/// Read a `std.net` handle id, rejecting non-Int arguments explicitly.
fn net_handle_id(arg: &CmdArg, what: &str) -> Result<i64, RuntimeError> {
    match &arg.value {
        Value::Int(i) => Ok(*i),
        other => Err(RuntimeError::type_error(format!(
            "{} 需要 Int 句柄，实际为 {}",
            what,
            other.type_name()
        ))),
    }
}

/// Strict numeric argument for `std.net`: accepts only `Value::Int`.
/// Float truncation and Text numeric-string parsing are intentionally NOT
/// performed; those mismatches fail as `TypeError` instead of coercing.
fn net_arg_int(arg: &CmdArg, what: &str) -> Result<i64, RuntimeError> {
    match &arg.value {
        Value::Int(i) => Ok(*i),
        other => Err(RuntimeError::type_error(format!(
            "{} 需要 Int，实际为 {}",
            what,
            other.type_name()
        ))),
    }
}

/// Validate a `csv.stringify` argument as `List[List[Text]]` and convert it
/// to plain rows of strings for the pure CSV serializer.
fn csv_value_to_rows(v: &Value) -> Result<Vec<Vec<String>>, RuntimeError> {
    let top = match v {
        Value::List(l) => l.borrow(),
        other => {
            return Err(RuntimeError::type_error(format!(
                "csv.stringify 需要 List[List[Text]]，实际为 {}",
                other.type_name()
            )))
        }
    };
    let mut rows = Vec::with_capacity(top.len());
    for item in top.iter() {
        let row = match item {
            Value::List(r) => r.borrow(),
            other => {
                return Err(RuntimeError::type_error(format!(
                    "csv.stringify 每行需要 List，实际为 {}",
                    other.type_name()
                )))
            }
        };
        let mut fields = Vec::with_capacity(row.len());
        for f in row.iter() {
            match f {
                Value::Text(t) => fields.push(t.as_ref().clone()),
                other => {
                    return Err(RuntimeError::type_error(format!(
                        "csv.stringify 字段需要 Text，实际为 {}",
                        other.type_name()
                    )))
                }
            }
        }
        rows.push(fields);
    }
    Ok(rows)
}
