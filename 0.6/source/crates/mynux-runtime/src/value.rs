//! Runtime values, lexical environments and type helpers.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

/// Fast hasher for the identifier-keyed maps on hot interpreter paths.
///
/// Variable names are short and already unique, so the default SipHash costs
/// far more than the lookup itself.  `FxHasher` is a pure byte-mix hash with no
/// keying; it is used only for internal maps, never for anything an attacker
/// controls in a way that could matter (no network-facing table).
mod fastmap {
    use std::collections::HashMap as StdHashMap;
    use std::hash::{BuildHasherDefault, Hasher};

    #[derive(Default)]
    pub struct FxHasher {
        hash: u64,
    }

    impl FxHasher {
        #[inline]
        fn add(&mut self, word: u64) {
            self.hash = (self.hash.rotate_left(5) ^ word).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
        }
    }

    impl Hasher for FxHasher {
        #[inline]
        fn write(&mut self, bytes: &[u8]) {
            let mut chunks = bytes.chunks_exact(8);
            for c in &mut chunks {
                let mut buf = [0u8; 8];
                buf.copy_from_slice(c);
                self.add(u64::from_le_bytes(buf));
            }
            let rest = chunks.remainder();
            if !rest.is_empty() {
                let mut buf = [0u8; 8];
                buf[..rest.len()].copy_from_slice(rest);
                self.add(u64::from_le_bytes(buf));
            }
        }

        #[inline]
        fn write_u8(&mut self, i: u8) {
            self.add(i as u64);
        }

        #[inline]
        fn write_usize(&mut self, i: usize) {
            self.add(i as u64);
        }

        #[inline]
        fn finish(&self) -> u64 {
            self.hash
        }
    }

    pub type FastMap<K, V> = StdHashMap<K, V, BuildHasherDefault<FxHasher>>;
}
use std::fmt;
use std::process::Child;
use std::rc::Rc;

use mynux_ast::{ClassDef, FunctionDef};

use crate::error::RuntimeError;

thread_local! {
    static REPR_PATH: RefCell<HashSet<usize>> = RefCell::new(HashSet::new());
    static EQ_PATH: RefCell<HashSet<(usize, usize)>> = RefCell::new(HashSet::new());
}

#[derive(Clone)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(Rc<String>),
    Bytes(Rc<Vec<u8>>),
    List(Rc<RefCell<Vec<Value>>>),
    Map(Rc<RefCell<Vec<(String, Value)>>>),
    Object(Rc<RefCell<ObjectInstance>>),
    Class(Rc<ClassValue>),
    Function(Rc<FunctionValue>),
    Native(Rc<NativeValue>),
    Module(Rc<ModuleValue>),
    ProcessResult(Rc<ProcessResultValue>),
    Future(Rc<FutureHandle>),
    Job(Rc<RefCell<JobState>>),
    Error(Rc<ErrorValue>),
    EnumDef(Rc<EnumDefValue>),
    Enum(Rc<EnumValue>),
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", self.type_name(), self.repr())
    }
}

#[derive(Clone)]
pub struct ClassValue {
    pub def: ClassDef,
    pub closure: Env,
    /// Superclass, resolved from the lexical environment at class definition.
    pub parent: Option<Rc<ClassValue>>,
    /// Source file active when the class was defined, shared by its frames.
    pub def_file: Option<Rc<str>>,
    /// Diagnostic function names for `def.methods`, in the same order.
    /// Precomputed once so a method call does not allocate its frame name.
    pub method_frame_names: Vec<Rc<str>>,
    /// Cached `"new <class>"` constructor frame name, when a constructor exists.
    pub constructor_frame_name: Option<Rc<str>>,
}

impl ClassValue {
    /// Names of this class's own type parameters (erased at runtime).
    pub fn type_params_names(&self) -> Vec<String> {
        self.def
            .type_params
            .iter()
            .map(|p| p.name.clone())
            .collect()
    }
}

/// True when `ty` names one of `erased` (the runtime-erased type parameters in
/// scope).  Such an annotation must accept any value, because there is no
/// runtime representation for a type parameter.
pub fn is_erased_type(ty: &str, erased: &[String]) -> bool {
    erased.iter().any(|p| p == ty)
}

/// An enum definition binding: the set of valid variant names.
#[derive(Clone, Debug)]
pub struct EnumDefValue {
    pub name: String,
    pub variants: Vec<String>,
    /// Payload parameter names aligned with `variants`; empty per no-payload
    /// variant.
    pub params: Vec<Vec<String>>,
}

/// A concrete enum value: one variant of a named enum, carrying positionally
/// evaluated associated values.
#[derive(Clone, Debug)]
pub struct EnumValue {
    pub enum_name: String,
    pub variant: String,
    pub payload: Vec<Value>,
}

#[derive(Clone)]
pub struct FunctionValue {
    pub def: FunctionDef,
    pub closure: Env,
    /// 定义该函数时的源文件（模块内函数为模块文件，主程序函数为主文件）。
    /// 调用期错误位置与栈帧应归因到定义文件而非调用者文件（P1-13）。
    /// 以 `Rc<str>` 预计算，调用时只增加引用计数。
    pub def_file: Option<Rc<str>>,
    /// Diagnostic frame name, interned once when the function is defined.
    /// Avoids cloning `def.name` (a heap String) on every call.
    pub frame_name: Rc<str>,
}

pub struct NativeValue {
    pub module: String,
    pub name: String,
}

pub struct ModuleValue {
    pub name: String,
    pub exports: RefCell<HashMap<String, Value>>,
    /// User modules keep their top-level environment so public bindings can be
    /// read live (a pub let reassigned by a module function stays up to date).
    /// RefCell so the GC can clear this edge when the module becomes garbage.
    pub env: RefCell<Option<Env>>,
}

pub struct ObjectInstance {
    pub class: Rc<ClassValue>,
    pub fields: HashMap<String, Value>,
}

pub struct ProcessResultValue {
    pub code: i64,
    pub stdout: String,
    pub stderr: String,
}

/// A Future / task handle produced by calling an `async function`.
///
/// The handle only carries the async task id; the task's result payload lives
/// in [`crate::async_runtime::AsyncRuntime`] and is already covered by the GC
/// root set.  The handle itself has no managed edge to trace.
#[derive(Clone, Debug)]
pub struct FutureHandle {
    pub task: u64,
}

pub struct ErrorValue {
    pub message: String,
    pub code: i64,
}

pub struct JobState {
    pub id: u64,
    pub pid: u32,
    pub children: Vec<Child>,
    pub status: String,
    pub code: Option<i32>,
}

impl JobState {
    pub fn poll(&mut self) {
        if self.children.is_empty() {
            if self.status == "running" {
                self.status = "done".into();
                self.code = Some(0);
            }
            return;
        }
        let mut all_done = true;
        let mut last_code = 0;
        for child in self.children.iter_mut() {
            match child.try_wait() {
                Ok(Some(st)) => {
                    last_code = crate::value::status_to_code(st);
                }
                Ok(None) => {
                    all_done = false;
                }
                Err(_) => {
                    last_code = 1;
                }
            }
        }
        if all_done {
            self.code = Some(last_code);
            self.status = if last_code == 0 {
                "done".into()
            } else {
                "failed".into()
            };
        }
    }
}

pub fn status_to_code(st: std::process::ExitStatus) -> i32 {
    if let Some(c) = st.code() {
        return c;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = st.signal() {
            return 128 + sig;
        }
    }
    1
}

impl Value {
    pub fn text(s: impl Into<String>) -> Value {
        Value::Text(Rc::new(s.into()))
    }

    pub fn list(items: Vec<Value>) -> Value {
        let v = Value::List(Rc::new(RefCell::new(items)));
        crate::gc::register_value(&v);
        v
    }

    /// Binary payload value backed by `bytes`.
    pub fn bytes(bytes: Vec<u8>) -> Value {
        Value::Bytes(Rc::new(bytes))
    }

    pub fn map(entries: Vec<(String, Value)>) -> Value {
        let v = Value::Map(Rc::new(RefCell::new(entries)));
        crate::gc::register_value(&v);
        v
    }

    pub fn module(name: impl Into<String>, exports: HashMap<String, Value>) -> Value {
        let v = Value::Module(Rc::new(ModuleValue {
            name: name.into(),
            exports: RefCell::new(exports),
            env: RefCell::new(None),
        }));
        crate::gc::register_value(&v);
        v
    }

    pub fn native(module: &str, name: &str) -> Value {
        Value::Native(Rc::new(NativeValue {
            module: module.to_string(),
            name: name.to_string(),
        }))
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "Null",
            Value::Bool(_) => "Bool",
            Value::Int(_) => "Int",
            Value::Float(_) => "Float",
            Value::Text(_) => "Text",
            Value::Bytes(_) => "Bytes",
            Value::List(_) => "List",
            Value::Map(_) => "Map",
            Value::Object(_) => "Object",
            Value::Class(_) => "Class",
            Value::Function(_) => "Function",
            Value::Native(_) => "NativeFunction",
            Value::Module(_) => "Module",
            Value::ProcessResult(_) => "ProcessResult",
            Value::Future(_) => "Future",
            Value::Job(_) => "Job",
            Value::Error(_) => "Error",
            Value::EnumDef(_) => "EnumDef",
            Value::Enum(_) => "Enum",
        }
    }

    pub fn display_plain(&self) -> String {
        match self {
            Value::Null => "null".into(),
            Value::Bool(b) => if *b { "true" } else { "false" }.into(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => format_float(*f),
            Value::Text(s) => s.as_ref().clone(),
            Value::Bytes(b) => String::from_utf8_lossy(b).to_string(),
            Value::List(_) | Value::Map(_) | Value::Object(_) => self.repr(),
            Value::Class(c) => format!("<class {}>", c.def.name),
            Value::Function(f) => "<function ".to_string() + &f.def.name + ">",
            Value::Native(n) => format!("<native {}.{}>", n.module, n.name),
            Value::Module(m) => format!("<module {}>", m.name),
            Value::ProcessResult(r) => format!(
                "ProcessResult {{ code: {}, stdout: {}, stderr: {} }}",
                r.code,
                quote_repr(&r.stdout),
                quote_repr(&r.stderr)
            ),
            Value::Future(h) => format!("<future #{}>", h.task),
            Value::Job(j) => {
                let mut j = j.borrow_mut();
                j.poll();
                format!(
                    "Job {{ id: {}, pid: {}, status: {} }}",
                    j.id, j.pid, j.status
                )
            }
            Value::Error(e) => format!(
                "Error {{ message: {}, code: {} }}",
                quote_repr(&e.message),
                e.code
            ),
            Value::EnumDef(d) => format!("<enum {}>", d.name),
            Value::Enum(e) => {
                if e.payload.is_empty() {
                    format!("{}.{}", e.enum_name, e.variant)
                } else {
                    let parts: Vec<String> = e.payload.iter().map(|v| v.repr()).collect();
                    format!("{}.{}({})", e.enum_name, e.variant, parts.join(", "))
                }
            }
        }
    }

    pub fn repr(&self) -> String {
        let (cycle_id, cycle_text) = match self {
            Value::List(items) => (Some(Rc::as_ptr(items) as usize), "[...]".to_string()),
            Value::Map(entries) => (Some(Rc::as_ptr(entries) as usize), "{...}".to_string()),
            Value::Object(object) => (
                Some(Rc::as_ptr(object) as usize),
                format!("{} {{...}}", object.borrow().class.def.name),
            ),
            _ => (None, String::new()),
        };
        if let Some(id) = cycle_id {
            let already = REPR_PATH.with(|path| path.borrow().contains(&id));
            if already {
                return cycle_text;
            }
            REPR_PATH.with(|path| {
                path.borrow_mut().insert(id);
            });
        }
        let result = match self {
            Value::Text(s) => quote_repr(s),
            Value::List(items) => {
                let items = items.borrow();
                let parts: Vec<String> = items.iter().map(|v| v.repr()).collect();
                format!("[{}]", parts.join(", "))
            }
            Value::Map(entries) => {
                let entries = entries.borrow();
                let parts: Vec<String> = entries
                    .iter()
                    .map(|(k, v)| format!("{}: {}", quote_repr(k), v.repr()))
                    .collect();
                format!("{{{}}}", parts.join(", "))
            }
            Value::Object(object) => {
                let object = object.borrow();
                let name = &object.class.def.name;
                let mut s = format!("{} {{", name);
                let mut first = true;
                for field in &object.class.def.fields {
                    if let Some(value) = object.fields.get(&field.name) {
                        if !first {
                            s.push(',');
                        }
                        first = false;
                        s.push_str(&format!(" {}: {}", field.name, value.repr()));
                    }
                }
                s.push_str(" }");
                s
            }
            other => other.display_plain(),
        };
        if let Some(id) = cycle_id {
            REPR_PATH.with(|path| {
                path.borrow_mut().remove(&id);
            });
        }
        result
    }

    /// Conventional truthiness. Evaluator conditions still require Bool via
    /// `expect_bool`; this helper classifies every value variant for embedded
    /// use and diagnostics.
    pub fn is_truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Int(i) => *i != 0,
            Value::Float(f) => *f != 0.0,
            Value::Text(s) => !s.is_empty(),
            Value::Bytes(b) => !b.is_empty(),
            Value::List(l) => !l.borrow().is_empty(),
            Value::Map(m) => !m.borrow().is_empty(),
            _ => true,
        }
    }

    pub fn external_arg_string(&self) -> Result<String, String> {
        match self {
            Value::Text(s) => Ok(s.as_ref().clone()),
            Value::Int(i) => Ok(i.to_string()),
            Value::Float(f) => Ok(format_float(*f)),
            Value::Bool(b) => Ok(if *b { "true" } else { "false" }.into()),
            Value::Null => Ok("null".into()),
            Value::Bytes(b) => Ok(String::from_utf8_lossy(b).to_string()),
            Value::List(_) | Value::Map(_) => {
                Err("列表/映射不能直接作为外部命令参数，请使用 ...$list 展开".into())
            }
            Value::Future(_) => Err("Future 不能直接作为外部命令参数，请先 await 取结果".into()),
            other => Ok(other.display_plain()),
        }
    }
}

pub fn format_float(f: f64) -> String {
    if f.is_nan() {
        return "nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let s = format!("{}", f);
    if !s.contains('.') && !s.contains('e') && !s.contains('E') {
        format!("{}.0", s)
    } else {
        s
    }
}

fn quote_repr(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// True when `c` is `expected` itself or inherits from it (ancestor walk).
///
/// The walk is bounded by the same 128-level cap as the runtime chain walk so
/// a malformed cycle cannot loop forever here.
fn class_matches(mut cur: &Rc<ClassValue>, expected: &str) -> bool {
    let mut depth = 0usize;
    loop {
        if cur.def.name == expected {
            return true;
        }
        match &cur.parent {
            Some(parent) => cur = parent,
            None => return false,
        }
        depth += 1;
        if depth > 128 {
            return false;
        }
    }
}

pub fn check_type(v: &Value, ty: &str) -> Result<(), String> {
    let expected = ty.trim();
    let ok = match expected {
        "Any" | "any" => true,
        "Null" => matches!(v, Value::Null),
        "Bool" => matches!(v, Value::Bool(_)),
        "Int" => matches!(v, Value::Int(_)),
        "Float" => matches!(v, Value::Float(_)),
        "Text" | "String" => matches!(v, Value::Text(_)),
        "Bytes" => matches!(v, Value::Bytes(_)),
        "List" => matches!(v, Value::List(_)),
        "Map" => matches!(v, Value::Map(_)),
        "Object" => matches!(v, Value::Object(_)),
        "ProcessResult" => matches!(v, Value::ProcessResult(_)),
        "Error" => matches!(v, Value::Error(_)),
        "Job" => matches!(v, Value::Job(_)),
        "Function" => matches!(v, Value::Function(_) | Value::Native(_)),
        "Module" => matches!(v, Value::Module(_)),
        _ => {
            // A user-defined class name is a valid runtime type annotation.
            let is_ident = expected
                .chars()
                .next()
                .map(|c| c == '_' || c.is_alphabetic())
                .unwrap_or(false)
                && expected.chars().all(|c| c == '_' || c.is_alphanumeric());
            if is_ident {
                match v {
                    Value::Object(o) => class_matches(&o.borrow().class, expected),
                    Value::Class(c) => class_matches(c, expected),
                    Value::Enum(e) => e.enum_name == expected,
                    _ => false,
                }
            } else {
                return Err(format!("未知类型名 '{}'", expected));
            }
        }
    };
    if ok {
        Ok(())
    } else {
        Err(format!("需要 {}，实际为 {}", expected, v.type_name()))
    }
}

pub fn type_error(v: &Value, ty: &str) -> RuntimeError {
    match check_type(v, ty) {
        Ok(()) => RuntimeError::new("类型检查失败"),
        Err(msg) => RuntimeError::type_error(msg),
    }
}

pub fn same_type(a: &Value, b: &Value) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b)
}

pub fn value_eq(a: &Value, b: &Value) -> Result<bool, RuntimeError> {
    let pair = match (a, b) {
        (Value::List(x), Value::List(y)) => {
            if Rc::ptr_eq(x, y) {
                return Ok(true);
            }
            Some((Rc::as_ptr(x) as usize, Rc::as_ptr(y) as usize))
        }
        (Value::Map(x), Value::Map(y)) => {
            if Rc::ptr_eq(x, y) {
                return Ok(true);
            }
            Some((Rc::as_ptr(x) as usize, Rc::as_ptr(y) as usize))
        }
        _ => None,
    };
    if let Some(pair) = pair {
        let already = EQ_PATH.with(|path| path.borrow().contains(&pair));
        if already {
            return Ok(true);
        }
        EQ_PATH.with(|path| {
            path.borrow_mut().insert(pair);
        });
    }
    let result = value_eq_inner(a, b);
    if let Some(pair) = pair {
        EQ_PATH.with(|path| {
            path.borrow_mut().remove(&pair);
        });
    }
    result
}

fn value_eq_inner(a: &Value, b: &Value) -> Result<bool, RuntimeError> {
    if matches!(a, Value::Null) || matches!(b, Value::Null) {
        return Ok(matches!(a, Value::Null) && matches!(b, Value::Null));
    }
    if !same_type(a, b) {
        return Err(RuntimeError::type_error(format!(
            "== / != 两边类型必须相同，实际为 {} 与 {}",
            a.type_name(),
            b.type_name()
        )));
    }
    Ok(match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::Text(x), Value::Text(y)) => x == y,
        (Value::Bytes(x), Value::Bytes(y)) => x == y,
        (Value::List(x), Value::List(y)) => {
            let x = x.borrow();
            let y = y.borrow();
            if x.len() != y.len() {
                false
            } else {
                let mut eq = true;
                for (xi, yi) in x.iter().zip(y.iter()) {
                    if !value_eq(xi, yi)? {
                        eq = false;
                        break;
                    }
                }
                eq
            }
        }
        (Value::Map(x), Value::Map(y)) => {
            let x = x.borrow();
            let y = y.borrow();
            if x.len() != y.len() {
                false
            } else {
                let mut eq = true;
                for (k, v) in x.iter() {
                    match y.iter().find(|(k2, _)| k2 == k) {
                        Some((_, v2)) => {
                            if !value_eq(v, v2)? {
                                eq = false;
                                break;
                            }
                        }
                        None => {
                            eq = false;
                            break;
                        }
                    }
                }
                eq
            }
        }
        (Value::Object(x), Value::Object(y)) => Rc::ptr_eq(x, y),
        (Value::Class(x), Value::Class(y)) => Rc::ptr_eq(x, y),
        (Value::Function(x), Value::Function(y)) => Rc::ptr_eq(x, y),
        (Value::Native(x), Value::Native(y)) => Rc::ptr_eq(x, y),
        (Value::Module(x), Value::Module(y)) => Rc::ptr_eq(x, y),
        (Value::ProcessResult(_), Value::ProcessResult(_)) => false,
        (Value::Future(x), Value::Future(y)) => Rc::ptr_eq(x, y),
        (Value::Job(x), Value::Job(y)) => Rc::ptr_eq(x, y),
        (Value::Error(x), Value::Error(y)) => x.code == y.code && x.message == y.message,
        (Value::Enum(x), Value::Enum(y)) => {
            if x.enum_name != y.enum_name || x.variant != y.variant {
                false
            } else if x.payload.len() != y.payload.len() {
                false
            } else {
                let mut eq = true;
                for (xi, yi) in x.payload.iter().zip(y.payload.iter()) {
                    if !value_eq(xi, yi)? {
                        eq = false;
                        break;
                    }
                }
                eq
            }
        }
        (Value::EnumDef(x), Value::EnumDef(y)) => Rc::ptr_eq(x, y),
        _ => false,
    })
}

pub fn value_compare(a: &Value, b: &Value) -> Result<std::cmp::Ordering, RuntimeError> {
    if !same_type(a, b) {
        return Err(RuntimeError::type_error(format!(
            "比较运算两边类型必须相同，实际为 {} 与 {}",
            a.type_name(),
            b.type_name()
        )));
    }
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Ok(x.cmp(y)),
        (Value::Float(x), Value::Float(y)) => x
            .partial_cmp(y)
            .ok_or_else(|| RuntimeError::new("NaN 不能参与排序比较")),
        (Value::Text(x), Value::Text(y)) => Ok(x.cmp(y)),
        _ => Err(RuntimeError::type_error(format!(
            "类型 {} 不支持大小比较",
            a.type_name()
        ))),
    }
}

// ----------------------------------------------------------------------
// Lexical environment
// ----------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingKind {
    Let,
    Const,
    Param,
    SelfVal,
    Function,
    Class,
    Import,
}

#[derive(Clone)]
pub struct Binding {
    pub value: Value,
    pub mutable: bool,
    pub public: bool,
    pub kind: BindingKind,
    pub ty: Option<String>,
}

pub struct Scope {
    pub vars: fastmap::FastMap<String, Binding>,
    pub parent: Option<Env>,
}

pub type Env = Rc<RefCell<Scope>>;

pub fn new_env(parent: Option<Env>) -> Env {
    let env = Rc::new(RefCell::new(Scope {
        vars: fastmap::FastMap::default(),
        parent,
    }));
    crate::gc::register_env(&env);
    env
}

impl Scope {
    pub fn get_binding(&self, name: &str) -> Option<Binding> {
        if let Some(b) = self.vars.get(name) {
            return Some(b.clone());
        }
        if let Some(p) = &self.parent {
            return p.borrow().get_binding(name);
        }
        None
    }

    pub fn define(&mut self, name: &str, binding: Binding) -> Result<(), RuntimeError> {
        if self.vars.contains_key(name) {
            return Err(RuntimeError::new(format!(
                "同一作用域内重复声明变量 '{}'",
                name
            )));
        }
        self.vars.insert(name.to_string(), binding);
        Ok(())
    }

    pub fn assign(&mut self, name: &str, new_value: Value) -> Result<(), RuntimeError> {
        if let Some(b) = self.vars.get_mut(name) {
            if !b.mutable
                || matches!(
                    b.kind,
                    BindingKind::Const
                        | BindingKind::Import
                        | BindingKind::Class
                        | BindingKind::Function
                        | BindingKind::SelfVal
                )
            {
                return Err(RuntimeError::new(format!("不能修改不可变绑定 '{}'", name)));
            }
            if let Some(ty) = &b.ty {
                check_type(&new_value, ty).map_err(RuntimeError::type_error)?;
            }
            b.value = new_value;
            return Ok(());
        }
        if let Some(p) = &self.parent {
            return p.borrow_mut().assign(name, new_value);
        }
        Err(RuntimeError::new(format!(
            "未定义变量 '{}'，不能用 set 赋值",
            name
        )))
    }
}

pub fn env_get(env: &Env, name: &str) -> Option<Value> {
    // Hot path: only clone the Value, never allocate a Binding.ty String just
    // to read a variable; walk the parent chain iteratively to avoid stack frames.
    let mut current = env.clone();
    loop {
        let next = {
            let scope = current.borrow();
            if let Some(b) = scope.vars.get(name) {
                return Some(b.value.clone());
            }
            scope.parent.clone()
        };
        current = next?;
    }
}

pub fn env_define(
    env: &Env,
    name: &str,
    value: Value,
    mutable: bool,
    public: bool,
    kind: BindingKind,
    ty: Option<String>,
) -> Result<(), RuntimeError> {
    env.borrow_mut().define(
        name,
        Binding {
            value,
            mutable,
            public,
            kind,
            ty,
        },
    )
}

pub fn env_assign(env: &Env, name: &str, value: Value) -> Result<(), RuntimeError> {
    env.borrow_mut().assign(name, value)
}

/// Look up a member of a module.  User modules resolve public top-level
/// bindings live from their environment; std modules use the export table.
pub fn module_get(m: &ModuleValue, member: &str) -> Option<Value> {
    if let Some(env) = &*m.env.borrow() {
        let scope = env.borrow();
        if let Some(b) = scope.vars.get(member) {
            return if b.public {
                Some(b.value.clone())
            } else {
                None
            };
        }
        return None;
    }
    m.exports.borrow().get(member).cloned()
}

/// Collect public top-level bindings of a module environment.
pub fn env_public_exports(env: &Env) -> HashMap<String, Value> {
    let mut out = HashMap::new();
    for (k, b) in &env.borrow().vars {
        if b.public {
            out.insert(k.clone(), b.value.clone());
        }
    }
    out
}
