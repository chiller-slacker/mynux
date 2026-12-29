//! Stack-based bytecode VM for the pure-language subset of Mynux 0.3.
//!
//! Supported: expressions, strict types (Null/Bool/Int/Float/Text/List/Map/Error/Object),
//! let/const/set with runtime type annotations, if/else, while, for/in over List,
//! match/case/default, break/continue, user functions/return with typed params/returns,
//! recursion, echo, List/Map containers with common container/text methods,
//! try/catch/throw, and class/field/constructor/method.
//!
//! Not in the bytecode VM (use the tree-walk runtime `mynux run`):
//! commands/pipelines/redirections, capture/run, modules/import, stdlib fs/json,
//! background jobs, shell escape hatch, Bytes/Job/ProcessResult values.
//!
//! # Error classification
//!
//! VM errors are exposed through [`VmError`] with a [`VmErrorKind`].  The plain
//! [`run_program`] / [`compile_program`] APIs keep returning a `String` for
//! backward compatibility; the message carries a reliable prefix so the CLI can
//! still classify exit codes:
//!
//! * `CompileError: ...` — compile / semantic resolution error -> CLI exit 2
//! * `TypeError: ...`     — runtime type mismatch          -> CLI exit 2
//! * otherwise             — ordinary runtime error / throw  -> CLI exit 1

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use mynux_ast::*;
use mynux_gc as gc;

// ----------------------------------------------------------------------
// Values
// ----------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    List(Rc<RefCell<Vec<Value>>>),
    Map(Rc<RefCell<Vec<(String, Value)>>>),
    Object(Rc<RefCell<ObjectInstance>>),
    Error(Rc<ErrorValue>),
    /// 枚举类型定义（绑定名持有），记录类型名与全部变体。
    EnumDef(Rc<EnumDefValue>),
    /// 枚举值，记录所属枚举类型名与变体名。
    Enum(Rc<EnumValue>),
}

#[derive(Clone, Debug)]
pub struct EnumDefValue {
    pub name: String,
    pub variants: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct EnumValue {
    pub enum_name: String,
    pub variant: String,
}

#[derive(Clone, Debug)]
pub struct ErrorValue {
    pub message: String,
    pub code: i64,
}

#[derive(Clone, Debug)]
pub struct ObjectInstance {
    pub class_name: String,
    /// 自身类名加上全部祖先类名，供类型标注按继承链匹配。
    pub type_names: Vec<String>,
    pub fields: HashMap<String, Value>,
}

thread_local! {
    /// repr 正在展开的容器 id 集合：再次进入同一容器时走省略写法，防自/环引用无限递归。
    static REPR_PATH: std::cell::RefCell<HashSet<usize>> = std::cell::RefCell::new(HashSet::new());
    /// 结构相等正在比较的 (左, 右) 容器 id 对集合：回溯到同一对容器时视为相等，防环上递归。
    static EQ_PATH: std::cell::RefCell<HashSet<(usize, usize)>> = std::cell::RefCell::new(HashSet::new());
}

impl Value {
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "Null",
            Value::Bool(_) => "Bool",
            Value::Int(_) => "Int",
            Value::Float(_) => "Float",
            Value::Text(_) => "Text",
            Value::List(_) => "List",
            Value::Map(_) => "Map",
            Value::Object(_) => "Object",
            Value::Error(_) => "Error",
            Value::EnumDef(_) => "EnumDef",
            Value::Enum(_) => "Enum",
        }
    }

    /// Plain value rendering used by `echo`.  Containers/objects/errors use
    /// their structural repr, mirroring the tree-walk runtime.
    fn display(&self) -> String {
        match self {
            Value::Null => "null".into(),
            Value::Bool(b) => if *b { "true" } else { "false" }.into(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => format_float(*f),
            Value::Text(s) => s.clone(),
            Value::Enum(e) => format!("{}.{}", e.enum_name, e.variant),
            Value::List(_)
            | Value::Map(_)
            | Value::Object(_)
            | Value::Error(_)
            | Value::EnumDef(_) => self.repr(),
        }
    }

    fn repr(&self) -> String {
        // 循环路径保护：再次进入同一个正在展开的容器时回退到省略写法，避免自/环引用无限递归。
        let (cycle_id, cycle_text) = match self {
            Value::List(items) => (Some(Rc::as_ptr(items) as usize), "[...]".to_string()),
            Value::Map(entries) => (Some(Rc::as_ptr(entries) as usize), "{...}".to_string()),
            Value::Object(o) => (
                Some(Rc::as_ptr(o) as usize),
                format!("{} {{...}}", o.borrow().class_name),
            ),
            _ => (None, String::new()),
        };
        if let Some(id) = cycle_id {
            if REPR_PATH.with(|p| p.borrow().contains(&id)) {
                return cycle_text;
            }
            REPR_PATH.with(|p| p.borrow_mut().insert(id));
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
            Value::Object(o) => {
                let o = o.borrow();
                let mut s = format!("{} {{", o.class_name);
                let mut first = true;
                for (k, v) in &o.fields {
                    if !first {
                        s.push(',');
                    }
                    first = false;
                    s.push_str(&format!(" {}: {}", k, v.repr()));
                }
                s.push_str(" }");
                s
            }
            Value::Error(e) => format!(
                "Error {{ message: {}, code: {} }}",
                quote_repr(&e.message),
                e.code
            ),
            Value::Enum(e) => format!("{}.{}", e.enum_name, e.variant),
            Value::EnumDef(d) => format!("enum {}", d.name),
            other => other.display(),
        };
        if let Some(id) = cycle_id {
            REPR_PATH.with(|p| p.borrow_mut().remove(&id));
        }
        result
    }
}

// ----------------------------------------------------------------------
// GC 注册表适配：List / Map / Object 是参与环回收的托管堆对象。
//
// 注册条目只持有弱引用；mark 沿容器元素 / Map 值 / 对象字段跟踪，
// sweep 对不可达对象清空出边以断开环，再由普通 Rc 释放分配。
// ----------------------------------------------------------------------

type ObjectId = gc::ObjectId;

fn managed_id(v: &Value) -> Option<ObjectId> {
    match v {
        Value::List(l) => Some(Rc::as_ptr(l) as ObjectId),
        Value::Map(m) => Some(Rc::as_ptr(m) as ObjectId),
        Value::Object(o) => Some(Rc::as_ptr(o) as ObjectId),
        _ => None,
    }
}

fn push_managed(v: &Value, out: &mut Vec<ObjectId>) {
    if let Some(id) = managed_id(v) {
        out.push(id);
    }
}

struct ListAlloc {
    weak: Weak<RefCell<Vec<Value>>>,
    id: ObjectId,
}
struct MapAlloc {
    weak: Weak<RefCell<Vec<(String, Value)>>>,
    id: ObjectId,
}
struct ObjectAlloc {
    weak: Weak<RefCell<ObjectInstance>>,
    id: ObjectId,
}

impl ListAlloc {
    fn new(v: &Rc<RefCell<Vec<Value>>>) -> Self {
        Self {
            weak: Rc::downgrade(v),
            id: Rc::as_ptr(v) as ObjectId,
        }
    }
}
impl MapAlloc {
    fn new(v: &Rc<RefCell<Vec<(String, Value)>>>) -> Self {
        Self {
            weak: Rc::downgrade(v),
            id: Rc::as_ptr(v) as ObjectId,
        }
    }
}
impl ObjectAlloc {
    fn new(v: &Rc<RefCell<ObjectInstance>>) -> Self {
        Self {
            weak: Rc::downgrade(v),
            id: Rc::as_ptr(v) as ObjectId,
        }
    }
}

impl gc::Allocation for ListAlloc {
    fn id(&self) -> ObjectId {
        self.id
    }
    fn strong_count(&self) -> usize {
        self.weak.strong_count()
    }
    fn trace(&self, edges: &mut Vec<ObjectId>) {
        if let Some(node) = self.weak.upgrade() {
            for item in node.borrow().iter() {
                push_managed(item, edges);
            }
        }
    }
    fn clear(&self) {
        if let Some(node) = self.weak.upgrade() {
            node.borrow_mut().clear();
        }
    }
    fn kind(&self) -> &'static str {
        "List"
    }
}

impl gc::Allocation for MapAlloc {
    fn id(&self) -> ObjectId {
        self.id
    }
    fn strong_count(&self) -> usize {
        self.weak.strong_count()
    }
    fn trace(&self, edges: &mut Vec<ObjectId>) {
        if let Some(node) = self.weak.upgrade() {
            for (_, value) in node.borrow().iter() {
                push_managed(value, edges);
            }
        }
    }
    fn clear(&self) {
        if let Some(node) = self.weak.upgrade() {
            node.borrow_mut().clear();
        }
    }
    fn kind(&self) -> &'static str {
        "Map"
    }
}

impl gc::Allocation for ObjectAlloc {
    fn id(&self) -> ObjectId {
        self.id
    }
    fn strong_count(&self) -> usize {
        self.weak.strong_count()
    }
    fn trace(&self, edges: &mut Vec<ObjectId>) {
        if let Some(node) = self.weak.upgrade() {
            for value in node.borrow().fields.values() {
                push_managed(value, edges);
            }
        }
    }
    fn clear(&self) {
        if let Some(node) = self.weak.upgrade() {
            node.borrow_mut().fields.clear();
        }
    }
    fn kind(&self) -> &'static str {
        "Object"
    }
}

fn gc_list(items: Vec<Value>) -> Value {
    let rc = Rc::new(RefCell::new(items));
    gc::register(Box::new(ListAlloc::new(&rc)));
    Value::List(rc)
}

fn gc_map(entries: Vec<(String, Value)>) -> Value {
    let rc = Rc::new(RefCell::new(entries));
    gc::register(Box::new(MapAlloc::new(&rc)));
    Value::Map(rc)
}

thread_local! {
    /// 触发 GC 的分配数阈值；默认 1024，测试可经 [`set_gc_threshold`] 调低。
    static GC_THRESHOLD: std::cell::Cell<usize> = std::cell::Cell::new(1024);
}

/// 设置下一次进入 VM 执行时使用的 GC 分配阈值（下限 1）。
pub fn set_gc_threshold(n: usize) {
    GC_THRESHOLD.with(|c| c.set(n.max(1)));
}

fn gc_threshold() -> usize {
    GC_THRESHOLD.with(|c| c.get())
}

fn format_float(f: f64) -> String {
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

// ----------------------------------------------------------------------
// Errors
// ----------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmErrorKind {
    /// Compile / name-resolution / semantic error discovered before execution.
    Compile,
    /// Runtime type mismatch (mirrors the runtime `TypeError`).
    TypeError,
    /// Ordinary runtime failure: arithmetic, member access, throw, arity, etc.
    Runtime,
}

#[derive(Clone, Debug)]
pub struct VmError {
    pub kind: VmErrorKind,
    pub message: String,
    /// Error code exposed on the catchable error object (`error.code`).
    pub code: i64,
}

impl VmError {
    pub fn compile(msg: impl Into<String>) -> Self {
        Self {
            kind: VmErrorKind::Compile,
            message: format!("{}{}", COMPILE_ERROR_PREFIX, msg.into()),
            code: 2,
        }
    }

    pub fn type_error(msg: impl Into<String>) -> Self {
        Self {
            kind: VmErrorKind::TypeError,
            message: format!("TypeError: {}", msg.into()),
            code: 1,
        }
    }

    pub fn runtime(msg: impl Into<String>) -> Self {
        Self {
            kind: VmErrorKind::Runtime,
            message: msg.into(),
            code: 1,
        }
    }

    /// CLI exit code: compile/type errors map to 2, ordinary runtime errors to 1.
    pub fn cli_code(&self) -> i32 {
        match self.kind {
            VmErrorKind::Compile | VmErrorKind::TypeError => 2,
            VmErrorKind::Runtime => 1,
        }
    }
}

impl std::fmt::Display for VmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for VmError {}

/// Reliable prefix used when a VM error is reported as a plain string.
pub const TYPE_ERROR_PREFIX: &str = "TypeError: ";
/// Reliable prefix used for compile / semantic errors reported as a plain string.
pub const COMPILE_ERROR_PREFIX: &str = "CompileError: ";

/// Classify a plain VM error message into a CLI exit code (2 for compile/type
/// errors, 1 otherwise).  Relies only on the stable prefixes above.
pub fn classify_message(msg: &str) -> i32 {
    if msg.starts_with(TYPE_ERROR_PREFIX) || msg.starts_with(COMPILE_ERROR_PREFIX) {
        2
    } else {
        1
    }
}

fn compile_err(msg: impl Into<String>) -> VmError {
    VmError::compile(msg)
}

fn type_err(msg: impl Into<String>) -> VmError {
    VmError::type_error(msg)
}

fn runtime_err(msg: impl Into<String>) -> VmError {
    VmError::runtime(msg)
}

// ----------------------------------------------------------------------
// Bytecode
// ----------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum Op {
    PushNull,
    PushBool(bool),
    PushInt(i64),
    PushFloat(f64),
    PushText(String),
    LoadLocal(u16),
    LoadGlobal(u16),
    DefineLocal(u16),
    DefineGlobal(u16),
    SetLocal(u16),
    SetGlobal(u16),
    Pop,
    Neg,
    Pos,
    Not,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    Jump(usize),
    JumpIfFalse(usize),
    JumpIfFalseKeep(usize),
    JumpIfTrueKeep(usize),
    /// 超级指令：比较后若结果为假则跳转（peephole 由 比较 + JumpIfFalse 融合而来）。
    CmpBranch(Box<Op>, usize),
    CheckBool,
    Call(usize, u16),
    Return,
    Print(u16),
    // Containers
    MakeList(u16),
    MakeMap(u16),
    Range(u16),
    BuiltinCall(String, u16),
    // Members
    MemberGet(String),
    MemberCall(String, u16),
    SetMember(String),
    // Classes
    Construct(usize, u16),
    MethodCall(String, u16),
    // Runtime type annotation check
    CheckType(String),
    // 只读绑定（const / status）在运行时赋值守卫
    GuardReadonly(String),
    // 同作用域重复声明：词法期检测到，延迟到运行期抛 Runtime 错误（对齐 tree 退出码 1）。
    RedeclareError(String),
    // Exception handling
    PushHandler {
        catch_pc: usize,
        var_slot: u16,
    },
    PopHandler,
    // List helpers used by `for`
    IterCheck,
    ListLen,
    ListGet,
    /// 压入一个枚举类型定义值（随后由 DefineGlobal/DefineLocal 落槽）。
    PushEnumDef {
        name: String,
        variants: Vec<String>,
    },
    Throw,
}

#[derive(Clone, Debug)]
pub struct Chunk {
    pub name: String,
    pub code: Vec<Op>,
    pub local_count: u16,
    pub param_count: u16,
    pub param_types: Vec<Option<String>>,
    pub return_type: Option<String>,
    pub self_slot: Option<u16>,
    pub const_locals: HashMap<u16, String>,
}

#[derive(Clone, Debug)]
pub struct ClassVm {
    pub name: String,
    pub extends: Option<String>,
    pub implements: Vec<String>,
    /// 自身类名加上全部祖先类名，供类型标注按继承链匹配。
    pub type_names: Vec<String>,
    pub fields: Vec<FieldDef>,
    pub methods: HashMap<String, usize>,
    pub ctor: Option<usize>,
    pub ctor_params: Vec<Param>,
}

#[derive(Clone, Debug)]
pub struct VmProgram {
    pub chunks: Vec<Chunk>,
    pub main_index: Option<usize>,
    pub global_count: u16,
    pub classes: Vec<ClassVm>,
    pub const_globals: HashMap<u16, String>,
}

#[derive(Clone, Debug)]
pub struct VmOutcome {
    pub value: Value,
    pub output: String,
    /// 本次执行期间收集到的 GC 统计（未启用/未收集时为 None）。
    pub gc_stats: Option<gc::GcStats>,
}

// ----------------------------------------------------------------------
// Public entry points
// ----------------------------------------------------------------------

/// VM 单次执行的默认步数上限（1000 万）。CLI 可经 `mynux vm --max-steps N` 调整。
pub const DEFAULT_MAX_STEPS: usize = 10_000_000;

pub fn run_program(program: &Program) -> Result<VmOutcome, String> {
    run_program_detailed(program).map_err(|e| e.message)
}

pub fn run_program_detailed(program: &Program) -> Result<VmOutcome, VmError> {
    run_program_detailed_with_limit(program, DEFAULT_MAX_STEPS)
}

/// 与 [`run_program_detailed`] 相同，但显式指定单次执行的步数上限。
pub fn run_program_detailed_with_limit(
    program: &Program,
    max_steps: usize,
) -> Result<VmOutcome, VmError> {
    let vm_prog = compile_program_detailed(program)?;
    run_compiled_detailed_with_limit(&vm_prog, max_steps)
}

pub fn compile_program(program: &Program) -> Result<VmProgram, String> {
    compile_program_detailed(program).map_err(|e| e.message)
}

pub fn compile_program_detailed(program: &Program) -> Result<VmProgram, VmError> {
    // Collect top-level functions and assign indices (chunk 0 is the global init chunk).
    let mut funcs: Vec<&FunctionDef> = Vec::new();
    let mut func_index: HashMap<String, usize> = HashMap::new();
    let mut classes: Vec<&ClassDef> = Vec::new();
    let mut class_index: HashMap<String, usize> = HashMap::new();
    for st in &program.items {
        match st {
            Stmt::Function(f) => {
                if VM_BUILTINS.contains(&f.name.as_str()) {
                    // 与树遍历 resolver 对齐：同名冲突按运行时错误上报（CLI 退出码 1）。
                    return Err(runtime_err(format!(
                        "函数 '{}' 与 Mynux 内建命令同名，不能定义",
                        f.name
                    )));
                }
                if func_index.contains_key(&f.name) {
                    return Err(compile_err(format!("vm: 函数 '{}' 重复定义", f.name)));
                }
                let idx = funcs.len() + 1;
                func_index.insert(f.name.clone(), idx);
                funcs.push(f);
            }
            Stmt::Class(c) => {
                if VM_BUILTINS.contains(&c.name.as_str()) {
                    return Err(runtime_err(format!(
                        "类 '{}' 与 Mynux 内建命令同名，不能定义",
                        c.name
                    )));
                }
                if class_index.contains_key(&c.name) {
                    return Err(compile_err(format!("vm: 类 '{}' 重复定义", c.name)));
                }
                let idx = classes.len();
                class_index.insert(c.name.clone(), idx);
                classes.push(c);
            }
            _ => {}
        }
    }

    // 收集被调用户函数/构造器/方法的形参类型，供调用点按“显式类型形参”决定裸标识符
    // 是否回退到调用者作用域解析变量（对齐 tree：typed 形参才解析 bare_ident）。
    let mut callee_param_types: HashMap<String, Vec<Option<String>>> = HashMap::new();
    for f in &funcs {
        callee_param_types.insert(
            format!("fn:{}", f.name),
            f.params.iter().map(|p| p.ty.clone()).collect(),
        );
    }
    for c in &classes {
        if let Some(ctor) = &c.constructor {
            callee_param_types.insert(
                format!("ctor:{}", c.name),
                ctor.params.iter().map(|p| p.ty.clone()).collect(),
            );
        }
        for m in &c.methods {
            callee_param_types.insert(
                format!("method:{}", m.name),
                m.params.iter().map(|p| p.ty.clone()).collect(),
            );
        }
    }

    // Pre-scan top-level let/const for global slots visible to functions.
    let mut globals: HashMap<String, GlobalSlot> = HashMap::new();
    let mut next_global: u16 = 0;
    let mut g_scope_names: Vec<String> = Vec::new();
    let mut enum_names: HashSet<String> = HashSet::new();
    for st in &program.items {
        match st {
            Stmt::Let {
                name, is_pub: _, ..
            } => {
                if globals.contains_key(name) && g_scope_names.contains(name) {
                    return Err(compile_err(format!("vm: 全局变量 '{}' 重复声明", name)));
                }
                let slot = next_global;
                next_global += 1;
                globals.insert(
                    name.clone(),
                    GlobalSlot {
                        slot,
                        mutable: true,
                    },
                );
                g_scope_names.push(name.clone());
            }
            Stmt::Const { name, .. } => {
                if globals.contains_key(name) && g_scope_names.contains(name) {
                    return Err(compile_err(format!("vm: 全局常量 '{}' 重复声明", name)));
                }
                let slot = next_global;
                next_global += 1;
                globals.insert(
                    name.clone(),
                    GlobalSlot {
                        slot,
                        mutable: false,
                    },
                );
                g_scope_names.push(name.clone());
            }
            Stmt::Enum(def) => {
                if globals.contains_key(&def.name) && g_scope_names.contains(&def.name) {
                    return Err(compile_err(format!("vm: 全局枚举 '{}' 重复声明", def.name)));
                }
                let slot = next_global;
                next_global += 1;
                globals.insert(
                    def.name.clone(),
                    GlobalSlot {
                        slot,
                        mutable: false,
                    },
                );
                g_scope_names.push(def.name.clone());
                enum_names.insert(def.name.clone());
            }
            _ => {}
        }
    }
    let mut max_global = next_global;
    let const_globals: HashMap<u16, String> = globals
        .iter()
        .filter(|(_, g)| !g.mutable)
        .map(|(name, g)| (g.slot, name.clone()))
        .collect();

    // Compile global init chunk.
    let mut gc = Compiler::new_global(globals.clone());
    gc.func_index = func_index.clone();
    gc.class_index = class_index.clone();
    gc.next_slot = next_global;
    gc.declare_prescan = true;
    gc.enum_def_names = enum_names.clone();
    gc.callee_param_types = callee_param_types.clone();
    for st in &program.items {
        match st {
            Stmt::Function(_) | Stmt::Class(_) => {}
            other => gc.compile_stmt(other, &func_index)?,
        }
    }
    gc.emit(Op::PushNull);
    gc.emit(Op::Return);
    max_global = max_global.max(gc.max_slots);

    let mut chunks = Vec::new();
    chunks.push(Chunk {
        name: "<global>".into(),
        code: gc.code,
        local_count: max_global,
        param_count: 0,
        param_types: Vec::new(),
        return_type: None,
        self_slot: None,
        const_locals: gc.const_locals,
    });

    // Compile user functions.
    for f in &funcs {
        let mut fc = Compiler::new_function(globals.clone(), &func_index, &class_index);
        fc.enum_def_names = enum_names.clone();
        fc.callee_param_types = callee_param_types.clone();
        let param_types: Vec<Option<String>> = f.params.iter().map(|p| p.ty.clone()).collect();
        for p in &f.params {
            let slot = fc.alloc_slot();
            fc.current_scope_mut()
                .insert(p.name.clone(), LocalSlot { slot });
        }
        fc.compile_body_stmts(&f.body.stmts)?;
        fc.emit(Op::PushNull);
        fc.emit(Op::Return);
        chunks.push(Chunk {
            name: f.name.clone(),
            code: fc.code,
            local_count: fc.max_slots,
            param_count: f.params.len() as u16,
            param_types,
            return_type: f.returns.clone(),
            self_slot: None,
            const_locals: fc.const_locals,
        });
    }

    // Compile class constructors and methods into their own chunks.
    let mut class_vms: Vec<ClassVm> = Vec::new();
    for c in &classes {
        let mut methods: HashMap<String, usize> = HashMap::new();
        let mut ctor: Option<usize> = None;
        let mut ctor_params: Vec<Param> = Vec::new();

        if let Some(ctor_def) = &c.constructor {
            let mut cc = Compiler::new_method(globals.clone(), &func_index, &class_index);
            cc.enum_def_names = enum_names.clone();
            cc.callee_param_types = callee_param_types.clone();
            let self_slot = cc.alloc_slot();
            cc.current_scope_mut()
                .insert("self".into(), LocalSlot { slot: self_slot });
            for p in &ctor_def.params {
                let slot = cc.alloc_slot();
                cc.current_scope_mut()
                    .insert(p.name.clone(), LocalSlot { slot });
            }
            cc.compile_body_stmts(&ctor_def.body.stmts)?;
            cc.emit(Op::PushNull);
            cc.emit(Op::Return);
            ctor_params = ctor_def.params.clone();
            chunks.push(Chunk {
                name: format!("{}::constructor", c.name),
                code: cc.code,
                local_count: cc.max_slots,
                param_count: ctor_def.params.len() as u16,
                param_types: ctor_def.params.iter().map(|p| p.ty.clone()).collect(),
                return_type: None,
                self_slot: Some(self_slot),
                const_locals: cc.const_locals,
            });
            ctor = Some(chunks.len() - 1);
        }

        for m in &c.methods {
            let mut mc = Compiler::new_method(globals.clone(), &func_index, &class_index);
            mc.enum_def_names = enum_names.clone();
            mc.callee_param_types = callee_param_types.clone();
            let self_slot = mc.alloc_slot();
            mc.current_scope_mut()
                .insert("self".into(), LocalSlot { slot: self_slot });
            for p in &m.params {
                let slot = mc.alloc_slot();
                mc.current_scope_mut()
                    .insert(p.name.clone(), LocalSlot { slot });
            }
            mc.compile_body_stmts(&m.body.stmts)?;
            mc.emit(Op::PushNull);
            mc.emit(Op::Return);
            chunks.push(Chunk {
                name: format!("{}::{}", c.name, m.name),
                code: mc.code,
                local_count: mc.max_slots,
                param_count: m.params.len() as u16,
                param_types: m.params.iter().map(|p| p.ty.clone()).collect(),
                return_type: m.returns.clone(),
                self_slot: Some(self_slot),
                const_locals: mc.const_locals,
            });
            methods.insert(m.name.clone(), chunks.len() - 1);
        }

        // AST 已把父类字段/方法/构造器展平到 c 上，这里只沿 extends 链收集类型名，
        // 供类型标注接受自身与全部祖先类名；不重复拼接继承成员。
        let mut type_names = vec![c.name.clone()];
        let mut seen = vec![c.name.clone()];
        let mut cur_parent = c.extends.clone();
        while let Some(parent) = cur_parent {
            if seen.contains(&parent) {
                break;
            }
            seen.push(parent.clone());
            type_names.push(parent.clone());
            cur_parent = classes
                .iter()
                .find(|x| x.name == parent)
                .and_then(|x| x.extends.clone());
        }

        class_vms.push(ClassVm {
            name: c.name.clone(),
            extends: c.extends.clone(),
            implements: c.implements.clone(),
            type_names,
            fields: c.fields.clone(),
            methods,
            ctor,
            ctor_params,
        });
    }

    let main_index = if func_index.contains_key("main") {
        let idx = func_index["main"];
        let main_chunk = &chunks[idx];
        if main_chunk.param_count != 0 {
            return Err(compile_err("vm: main 不能带参数"));
        }
        Some(idx)
    } else {
        None
    };
    for ch in &mut chunks {
        peephole_fuse_cmp_branch(&mut ch.code);
    }

    Ok(VmProgram {
        chunks,
        main_index,
        global_count: max_global,
        classes: class_vms,
        const_globals,
    })
}

fn is_cmp_op(op: &Op) -> bool {
    matches!(op, Op::Eq | Op::Ne | Op::Lt | Op::Gt | Op::Le | Op::Ge)
}

fn remap_jump_target(t: usize, new_idx: &[usize]) -> usize {
    new_idx[t]
}

fn remap_jump_op(op: Op, new_idx: &[usize]) -> Op {
    match op {
        Op::Jump(t) => Op::Jump(remap_jump_target(t, new_idx)),
        Op::JumpIfFalse(t) => Op::JumpIfFalse(remap_jump_target(t, new_idx)),
        Op::JumpIfFalseKeep(t) => Op::JumpIfFalseKeep(remap_jump_target(t, new_idx)),
        Op::JumpIfTrueKeep(t) => Op::JumpIfTrueKeep(remap_jump_target(t, new_idx)),
        Op::CmpBranch(cmp, t) => Op::CmpBranch(cmp, remap_jump_target(t, new_idx)),
        other => other,
    }
}

/// Peephole：把相邻的「比较指令 + JumpIfFalse」融合为单条 CmpBranch 超级指令。
/// 删除被融合的 JumpIfFalse 后，按原始索引→新索引重映射所有跳转目标。
fn peephole_fuse_cmp_branch(code: &mut Vec<Op>) {
    let mut pairs: Vec<(usize, usize, usize)> = Vec::new();
    let mut removed: Vec<usize> = Vec::new();
    let mut i = 0;
    while i + 1 < code.len() {
        if is_cmp_op(&code[i]) {
            if let Op::JumpIfFalse(t) = &code[i + 1] {
                pairs.push((i, i + 1, *t));
                removed.push(i + 1);
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    if pairs.is_empty() {
        return;
    }
    // 原始索引 -> 新索引；被删除的指令记为 usize::MAX。
    let mut new_idx: Vec<usize> = Vec::with_capacity(code.len());
    let mut ni = 0;
    for orig in 0..code.len() {
        if removed.contains(&orig) {
            new_idx.push(usize::MAX);
        } else {
            new_idx.push(ni);
            ni += 1;
        }
    }
    let mut out: Vec<Op> = Vec::with_capacity(ni);
    let mut j = 0;
    for ri in 0..code.len() {
        if removed.contains(&ri) {
            continue;
        }
        if j < pairs.len() && pairs[j].0 == ri {
            let cmp = std::mem::replace(&mut code[ri], Op::Jump(0));
            let target = remap_jump_target(pairs[j].2, &new_idx);
            out.push(Op::CmpBranch(Box::new(cmp), target));
            j += 1;
        } else {
            let op = std::mem::replace(&mut code[ri], Op::Jump(0));
            out.push(remap_jump_op(op, &new_idx));
        }
    }
    *code = out;
}

pub fn run_compiled(vm_prog: &VmProgram) -> Result<VmOutcome, String> {
    run_compiled_detailed(vm_prog).map_err(|e| e.message)
}

pub fn run_compiled_detailed(vm_prog: &VmProgram) -> Result<VmOutcome, VmError> {
    run_compiled_detailed_with_limit(vm_prog, DEFAULT_MAX_STEPS)
}

/// 与 [`run_compiled_detailed`] 相同，但显式指定单次执行的步数上限。
pub fn run_compiled_detailed_with_limit(
    vm_prog: &VmProgram,
    max_steps: usize,
) -> Result<VmOutcome, VmError> {
    // GC  arena 贯穿整次执行；guard 在返回时析构，脱离线程 arena。
    let _arena = gc::enter_arena();
    gc::set_allocation_threshold(gc_threshold());
    let mut vm = Vm {
        program: vm_prog,
        globals: vec![None; vm_prog.global_count as usize],
        output: String::new(),
        handlers: Vec::new(),
        call_depth: 0,
        frames: Vec::new(),
        max_steps,
    };
    vm.exec_chunk(0, Vec::new())?;
    let value = if let Some(mi) = vm_prog.main_index {
        vm.exec_chunk(mi, Vec::new())?
    } else {
        Value::Null
    };
    let gc_stats = gc::stats();
    Ok(VmOutcome {
        value,
        output: vm.output,
        gc_stats,
    })
}

// ----------------------------------------------------------------------
// VM execution
// ----------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Handler {
    chunk: usize,
    catch_pc: usize,
    var_slot: u16,
    stack_depth: usize,
}

enum Unwind {
    Caught(usize),
}

enum Step {
    Next,
    Return(Value),
}

/// 显式调用帧：locals / 操作数栈 / pc 全部保存在帧内，GC roots 可遍历全部活跃帧。
struct Frame {
    chunk_idx: usize,
    locals: Vec<Option<Value>>,
    stack: Vec<Value>,
    pc: usize,
}

struct Vm<'a> {
    program: &'a VmProgram,
    globals: Vec<Option<Value>>,
    output: String,
    handlers: Vec<Handler>,
    call_depth: usize,
    frames: Vec<Frame>,
    /// 单次 `run_loop` 允许执行的指令条数上限。
    max_steps: usize,
}

impl<'a> Vm<'a> {
    fn build_locals(
        &self,
        chunk_idx: usize,
        args: Vec<Value>,
    ) -> Result<Vec<Option<Value>>, VmError> {
        let chunk = &self.program.chunks[chunk_idx];
        let self_offset = if chunk.self_slot.is_some() { 1 } else { 0 };
        if chunk.param_count as usize != args.len() - self_offset {
            return Err(runtime_err(format!(
                "vm: 调用 '{}' 需要 {} 个参数，实际 {} 个",
                chunk.name,
                chunk.param_count,
                args.len() - self_offset
            )));
        }
        let mut locals: Vec<Option<Value>> = vec![None; chunk.local_count as usize];
        for (i, a) in args.into_iter().enumerate() {
            if self_offset == 1 && i == 0 {
                locals[0] = Some(a);
                continue;
            }
            let param_idx = i - self_offset;
            let a = match chunk.param_types.get(param_idx).and_then(|t| t.as_ref()) {
                Some(ty) => coerce_param(a, ty)?,
                None => a,
            };
            if i < locals.len() {
                locals[i] = Some(a);
            }
        }
        Ok(locals)
    }

    fn exec_chunk(&mut self, chunk_idx: usize, args: Vec<Value>) -> Result<Value, VmError> {
        let locals = self.build_locals(chunk_idx, args)?;
        let handler_base = self.handlers.len();
        let slot = self.frames.len();
        self.frames.push(Frame {
            chunk_idx,
            locals,
            stack: Vec::new(),
            pc: 0,
        });
        let result = self.run_loop();
        self.handlers.truncate(handler_base);
        // 正常返回时帧已被 run_loop 弹出；未捕获错误时按 slot 回收残留帧。
        // 不能按 chunk_idx 匹配——递归复用同一 chunk，会误弹父帧。
        if self.frames.len() > slot {
            self.frames.truncate(slot);
        }
        result
    }

    fn run_loop(&mut self) -> Result<Value, VmError> {
        let mut steps = 0usize;
        loop {
            let fi = self.frames.len() - 1;
            let code_len = self.program.chunks[self.frames[fi].chunk_idx].code.len();
            if self.frames[fi].pc >= code_len {
                let mut frame = self.frames.pop().unwrap();
                return Ok(frame.stack.pop().unwrap_or(Value::Null));
            }
            steps += 1;
            if steps > self.max_steps {
                return Err(runtime_err(format!(
                    "vm: 执行步数超过上限 {}（当前上限 {}，可用 mynux vm --max-steps N 调整；可能存在死循环）",
                    self.max_steps, self.max_steps
                )));
            }
            let chunk_idx = self.frames[fi].chunk_idx;
            let pc = self.frames[fi].pc;
            // 直接借用指令而不是每条指令克隆整个 Op 枚举；step 只读 op。
            let op = &self.program.chunks[chunk_idx].code[pc];
            self.frames[fi].pc = pc + 1;
            match self.step(op, fi) {
                Ok(Step::Next) => {}
                Ok(Step::Return(v)) => {
                    // 帧由本 run_loop 弹出；返回值交给调用方（Op::Call / 构造器 / 方法调用）压栈。
                    let _frame = self.frames.pop().unwrap();
                    return Ok(v);
                }
                Err(e) => match self.unwind(fi, e)? {
                    Unwind::Caught(p) => self.frames[fi].pc = p,
                },
            }
        }
    }

    /// GC 安全点：roots 覆盖 globals、全部活跃帧的 locals 与操作数栈。
    fn gc_safe_point(&mut self) {
        if !gc::should_collect() {
            return;
        }
        let mut roots: Vec<ObjectId> = Vec::new();
        for g in &self.globals {
            if let Some(v) = g {
                push_managed(v, &mut roots);
            }
        }
        for frame in &self.frames {
            for loc in &frame.locals {
                if let Some(v) = loc {
                    push_managed(v, &mut roots);
                }
            }
            for v in &frame.stack {
                push_managed(v, &mut roots);
            }
        }
        gc::collect(&roots);
    }

    fn unwind(&mut self, fi: usize, err: VmError) -> Result<Unwind, VmError> {
        let chunk_idx = self.frames[fi].chunk_idx;
        let pos = self.handlers.iter().rposition(|h| h.chunk == chunk_idx);
        match pos {
            Some(p) => {
                let h = self.handlers[p].clone();
                self.handlers.truncate(p);
                self.frames[fi].stack.truncate(h.stack_depth);
                self.frames[fi].locals[h.var_slot as usize] =
                    Some(Value::Error(Rc::new(ErrorValue {
                        message: err.message,
                        code: err.code,
                    })));
                Ok(Unwind::Caught(h.catch_pc))
            }
            None => Err(err),
        }
    }

    fn step(&mut self, op: &Op, fi: usize) -> Result<Step, VmError> {
        let chunk_idx = self.frames[fi].chunk_idx;
        match op {
            Op::PushNull => self.frames[fi].stack.push(Value::Null),
            Op::PushBool(b) => self.frames[fi].stack.push(Value::Bool(*b)),
            Op::PushInt(i) => self.frames[fi].stack.push(Value::Int(*i)),
            Op::PushFloat(f) => self.frames[fi].stack.push(Value::Float(*f)),
            Op::PushText(s) => self.frames[fi].stack.push(Value::Text(s.clone())),
            Op::LoadLocal(slot) => {
                let v = self.frames[fi]
                    .locals
                    .get(*slot as usize)
                    .and_then(|x| x.clone())
                    .ok_or_else(|| runtime_err(format!("vm: 局部变量槽 {} 未初始化", slot)))?;
                self.frames[fi].stack.push(v);
            }
            Op::LoadGlobal(slot) => {
                let v = self
                    .globals
                    .get(*slot as usize)
                    .and_then(|x| x.clone())
                    .ok_or_else(|| runtime_err(format!("vm: 全局变量槽 {} 未初始化", slot)))?;
                self.frames[fi].stack.push(v);
            }
            Op::DefineLocal(slot) => {
                let v = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                self.frames[fi].locals[*slot as usize] = Some(v);
            }
            Op::DefineGlobal(slot) => {
                let v = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                ensure_slot(&mut self.globals, *slot as usize);
                self.globals[*slot as usize] = Some(v);
            }
            Op::PushEnumDef { name, variants } => {
                self.frames[fi]
                    .stack
                    .push(Value::EnumDef(Rc::new(EnumDefValue {
                        name: name.clone(),
                        variants: variants.clone(),
                    })));
            }
            Op::SetLocal(slot) => {
                let v = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                if let Some(name) = self.program.chunks[chunk_idx].const_locals.get(slot) {
                    return Err(runtime_err(format!("不能修改不可变绑定 '{}'", name)));
                }
                if (*slot as usize) >= self.frames[fi].locals.len() {
                    return Err(runtime_err(format!("vm: 局部变量槽 {} 无效", slot)));
                }
                self.frames[fi].locals[*slot as usize] = Some(v);
            }
            Op::SetGlobal(slot) => {
                let v = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                if let Some(name) = self.program.const_globals.get(slot) {
                    return Err(runtime_err(format!("不能修改不可变绑定 '{}'", name)));
                }
                if (*slot as usize) >= self.globals.len() {
                    return Err(runtime_err(format!("vm: 全局变量槽 {} 无效", slot)));
                }
                self.globals[*slot as usize] = Some(v);
            }
            Op::GuardReadonly(name) => {
                return Err(runtime_err(format!("{} 是只读全局变量，不能被 set", name)));
            }
            Op::RedeclareError(name) => {
                return Err(runtime_err(format!("同一作用域内重复声明变量 '{}'", name)));
            }
            Op::Pop => {
                self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
            }
            Op::Neg | Op::Pos | Op::Not => {
                let v = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                let r = match (op, v) {
                    (Op::Neg, Value::Int(i)) => Value::Int(i.wrapping_neg()),
                    (Op::Neg, Value::Float(f)) => Value::Float(-f),
                    (Op::Pos, Value::Int(i)) => Value::Int(i),
                    (Op::Pos, Value::Float(f)) => Value::Float(f),
                    (Op::Not, Value::Bool(b)) => Value::Bool(!b),
                    (op, v) => {
                        return Err(type_err(format!("{:?} 不支持类型 {}", op, v.type_name())));
                    }
                };
                self.frames[fi].stack.push(r);
            }
            Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Mod => {
                let b = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                let a = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                self.frames[fi].stack.push(arith(op, a, b)?);
            }
            Op::Eq | Op::Ne | Op::Lt | Op::Gt | Op::Le | Op::Ge => {
                let b = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                let a = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                self.frames[fi].stack.push(compare(op, a, b)?);
            }
            Op::Jump(target) => self.frames[fi].pc = *target,
            Op::JumpIfFalse(target) => {
                let v = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                let b = expect_bool(v, "条件")?;
                if !b {
                    self.frames[fi].pc = *target;
                }
            }
            Op::CmpBranch(cmp, target) => {
                let b = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                let a = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                let v = compare(cmp.as_ref(), a, b)?;
                let cond = expect_bool(v, "条件")?;
                if !cond {
                    self.frames[fi].pc = *target;
                }
            }
            Op::JumpIfFalseKeep(target) => {
                let v = self.frames[fi]
                    .stack
                    .last()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                let b = expect_bool(v.clone(), "and 左操作数")?;
                if !b {
                    self.frames[fi].pc = *target;
                }
            }
            Op::JumpIfTrueKeep(target) => {
                let v = self.frames[fi]
                    .stack
                    .last()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                let b = expect_bool(v.clone(), "or 左操作数")?;
                if b {
                    self.frames[fi].pc = *target;
                }
            }
            Op::CheckBool => {
                let v = self.frames[fi]
                    .stack
                    .last()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                expect_bool(v.clone(), "逻辑操作数")?;
            }
            Op::Call(idx, argc) => {
                let args = pop_args(&mut self.frames[fi].stack, *argc as usize);
                self.call_depth += 1;
                if self.call_depth > 512 {
                    self.call_depth -= 1;
                    return Err(runtime_err("递归/调用深度超过 512"));
                }
                let r = self.exec_chunk(*idx, args);
                self.call_depth -= 1;
                self.frames[fi].stack.push(r?);
                // 调用返回是天然 GC 安全点：子帧已回收，返回值在栈上成为根。
                self.gc_safe_point();
            }
            Op::Return => {
                let v = self.frames[fi].stack.pop().unwrap_or(Value::Null);
                let chunk = &self.program.chunks[chunk_idx];
                if let Some(ty) = &chunk.return_type {
                    check_type(&v, ty).map_err(|m| {
                        type_err(format!("函数 '{}' 声明返回 {}：{}", chunk.name, ty, m))
                    })?;
                }
                return Ok(Step::Return(v));
            }
            Op::Print(argc) => {
                let n = *argc as usize;
                if self.frames[fi].stack.len() < n {
                    return Err(runtime_err("vm: 栈下溢"));
                }
                let len = self.frames[fi].stack.len();
                let vals = self.frames[fi].stack.split_off(len - n);
                let line: Vec<String> = vals.iter().map(|v| v.display()).collect();
                self.output.push_str(&line.join(" "));
                self.output.push('\n');
            }
            // ---- containers ----
            Op::MakeList(n) => {
                let n = *n as usize;
                let items = pop_args(&mut self.frames[fi].stack, n);
                self.frames[fi].stack.push(gc_list(items));
                self.gc_safe_point();
            }
            Op::MakeMap(n) => {
                let n = *n as usize;
                let raw = pop_args(&mut self.frames[fi].stack, n * 2);
                let mut entries: Vec<(String, Value)> = Vec::new();
                let mut i = 0;
                while i < raw.len() {
                    let key = match &raw[i] {
                        Value::Text(s) => s.clone(),
                        other => other.display(),
                    };
                    let val = raw.get(i + 1).cloned().unwrap_or(Value::Null);
                    if let Some(e) = entries.iter_mut().find(|(k, _)| k == &key) {
                        e.1 = val;
                    } else {
                        entries.push((key, val));
                    }
                    i += 2;
                }
                self.frames[fi].stack.push(gc_map(entries));
                self.gc_safe_point();
            }
            Op::Range(argc) => {
                let args = pop_args(&mut self.frames[fi].stack, *argc as usize);
                self.frames[fi].stack.push(eval_range(args)?);
                self.gc_safe_point();
            }
            Op::BuiltinCall(name, argc) => {
                let args = pop_args(&mut self.frames[fi].stack, *argc as usize);
                let v = self.exec_builtin(name, args)?;
                self.frames[fi].stack.push(v);
                self.gc_safe_point();
            }
            Op::MemberGet(field) => {
                let recv = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                let v = self.exec_member_get(&recv, field)?;
                self.frames[fi].stack.push(v);
            }
            Op::MemberCall(field, argc) => {
                let args = pop_args(&mut self.frames[fi].stack, *argc as usize);
                let recv = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                let v = self.exec_member_call(recv, field, args)?;
                self.frames[fi].stack.push(v);
                self.gc_safe_point();
            }
            Op::SetMember(field) => {
                let val = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                let recv = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                self.exec_set_member(&recv, field, val)?;
            }
            Op::Construct(class_idx, argc) => {
                let args = pop_args(&mut self.frames[fi].stack, *argc as usize);
                let v = self.exec_construct(*class_idx, args)?;
                self.frames[fi].stack.push(v);
                self.gc_safe_point();
            }
            Op::MethodCall(method, argc) => {
                let args = pop_args(&mut self.frames[fi].stack, *argc as usize);
                let recv = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                let v = self.exec_member_call(recv, method, args)?;
                self.frames[fi].stack.push(v);
                self.gc_safe_point();
            }
            Op::CheckType(ty) => {
                let v = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                check_type(&v, ty).map_err(|m| type_err(format!("声明类型：{}", m)))?;
                self.frames[fi].stack.push(v);
            }
            Op::PushHandler { catch_pc, var_slot } => {
                self.handlers.push(Handler {
                    chunk: chunk_idx,
                    catch_pc: *catch_pc,
                    var_slot: *var_slot,
                    stack_depth: self.frames[fi].stack.len(),
                });
            }
            Op::PopHandler => {
                self.handlers.pop();
            }
            Op::IterCheck => {
                let v = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                match &v {
                    Value::List(_) | Value::Map(_) | Value::Text(_) => {
                        self.frames[fi].stack.push(v)
                    }
                    other => {
                        return Err(type_err(format!(
                            "for 需要 List、Map 或 Text，实际为 {}",
                            other.type_name()
                        )))
                    }
                }
            }
            Op::ListLen => {
                let v = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                let n = match &v {
                    Value::List(l) => l.borrow().len() as i64,
                    Value::Map(m) => m.borrow().len() as i64,
                    Value::Text(s) => s.chars().count() as i64,
                    other => {
                        return Err(type_err(format!(
                            "ListLen 不支持类型 {}",
                            other.type_name()
                        )))
                    }
                };
                self.frames[fi].stack.push(Value::Int(n));
            }
            Op::ListGet => {
                let idx = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                let list = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                let idx = match idx {
                    Value::Int(i) => i,
                    other => {
                        return Err(type_err(format!(
                            "列表下标必须是 Int，实际为 {}",
                            other.type_name()
                        )))
                    }
                };
                let v = match &list {
                    Value::List(items) => {
                        let items = items.borrow();
                        if idx < 0 || idx as usize >= items.len() {
                            Value::Null
                        } else {
                            items[idx as usize].clone()
                        }
                    }
                    Value::Map(entries) => {
                        let entries = entries.borrow();
                        if idx < 0 || idx as usize >= entries.len() {
                            Value::Null
                        } else {
                            Value::Text(entries[idx as usize].0.clone())
                        }
                    }
                    Value::Text(s) => {
                        let ch = s.chars().nth(idx as usize);
                        match ch {
                            Some(c) => Value::Text(c.to_string()),
                            None => Value::Null,
                        }
                    }
                    other => {
                        return Err(type_err(format!(
                            "ListGet 不支持类型 {}",
                            other.type_name()
                        )))
                    }
                };
                self.frames[fi].stack.push(v);
            }
            Op::Throw => {
                let v = self.frames[fi]
                    .stack
                    .pop()
                    .ok_or_else(|| runtime_err("vm: 栈下溢"))?;
                return Err(value_to_error(v));
            }
        }
        Ok(Step::Next)
    }

    // ---- built-in free functions (collections.* / text.*) ----

    fn exec_builtin(&mut self, name: &str, args: Vec<Value>) -> Result<Value, VmError> {
        let arg = |i: usize, what: &str| -> Result<Value, VmError> {
            args.get(i)
                .cloned()
                .ok_or_else(|| runtime_err(format!("内置函数 '{}' 参数不足", what)))
        };
        let arg_text = |i: usize, what: &str| -> Result<String, VmError> {
            let v = arg(i, what)?;
            as_text(&v).map_err(|e| {
                type_err(format!(
                    "{}：{}",
                    what,
                    e.message.trim_start_matches(TYPE_ERROR_PREFIX)
                ))
            })
        };
        let arg_int = |i: usize, what: &str| -> Result<i64, VmError> {
            let v = arg(i, what)?;
            as_int(&v).map_err(|e| {
                type_err(format!(
                    "{}：{}",
                    what,
                    e.message.trim_start_matches(TYPE_ERROR_PREFIX)
                ))
            })
        };
        // text.* 标准库入口要求显式 Text，不做数值/布尔宽松转换（与 tree 严格语义对齐）。
        let arg_strict_text = |i: usize, what: &str| -> Result<String, VmError> {
            match arg(i, what)? {
                Value::Text(s) => Ok(s),
                other => Err(type_err(format!(
                    "{} 必须是 Text，实际为 {}",
                    what,
                    other.type_name()
                ))),
            }
        };
        match name {
            "collections.list" => Ok(gc_list(args)),
            "collections.map" => {
                let mut entries: Vec<(String, Value)> = Vec::new();
                let mut i = 0;
                while i < args.len() {
                    let key = match &args[i] {
                        Value::Text(s) => s.clone(),
                        other => other.display(),
                    };
                    let val = args.get(i + 1).cloned().unwrap_or(Value::Null);
                    if let Some(e) = entries.iter_mut().find(|(k, _)| k == &key) {
                        e.1 = val;
                    } else {
                        entries.push((key, val));
                    }
                    i += 2;
                }
                Ok(gc_map(entries))
            }
            "collections.range" => eval_range(args),
            "collections.len" => {
                let v = arg(0, "len")?;
                let n = match &v {
                    Value::List(l) => l.borrow().len() as i64,
                    Value::Map(m) => m.borrow().len() as i64,
                    Value::Text(s) => s.chars().count() as i64,
                    other => {
                        return Err(type_err(format!(
                            "collections.len 不支持 {}",
                            other.type_name()
                        )))
                    }
                };
                Ok(Value::Int(n))
            }
            "collections.keys" => match arg(0, "keys")? {
                Value::Map(m) => Ok(gc_list(
                    m.borrow()
                        .iter()
                        .map(|(k, _)| Value::Text(k.clone()))
                        .collect(),
                )),
                other => Err(type_err(format!(
                    "collections.keys 需要 Map，实际为 {}",
                    other.type_name()
                ))),
            },
            "collections.values" => match arg(0, "values")? {
                Value::Map(m) => Ok(gc_list(m.borrow().iter().map(|(_, v)| v.clone()).collect())),
                other => Err(type_err(format!(
                    "collections.values 需要 Map，实际为 {}",
                    other.type_name()
                ))),
            },
            "collections.has" => {
                let key = arg_text(1, "collections.has 键")?;
                match arg(0, "has")? {
                    Value::Map(m) => Ok(Value::Bool(m.borrow().iter().any(|(k, _)| k == &key))),
                    other => Err(type_err(format!(
                        "collections.has 需要 Map，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            "collections.get" => {
                if args.len() != 2 && args.len() != 3 {
                    return Err(runtime_err("collections.get 需要 2 或 3 个参数"));
                }
                let dflt = args.get(2).cloned().unwrap_or(Value::Null);
                match arg(0, "get")? {
                    Value::Map(m) => {
                        let key = arg_text(1, "collections.get 键")?;
                        Ok(m.borrow()
                            .iter()
                            .find(|(k, _)| k == &key)
                            .map(|(_, v)| v.clone())
                            .unwrap_or(dflt))
                    }
                    Value::List(l) => {
                        let idx = arg_int(1, "collections.get 下标")?;
                        let items = l.borrow();
                        if idx >= 0 && (idx as usize) < items.len() {
                            Ok(items[idx as usize].clone())
                        } else {
                            Ok(dflt)
                        }
                    }
                    other => Err(type_err(format!(
                        "collections.get 需要 Map 或 List，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            "collections.set" => {
                let val = arg(2, "set 值")?;
                match arg(0, "set")? {
                    Value::Map(m) => {
                        let key = arg_text(1, "collections.set 键")?;
                        let mut entries = m.borrow_mut();
                        if let Some(e) = entries.iter_mut().find(|(k, _)| k == &key) {
                            e.1 = val;
                        } else {
                            entries.push((key, val));
                        }
                        Ok(Value::Null)
                    }
                    Value::List(l) => {
                        let idx = arg_int(1, "collections.set 下标")?;
                        let mut items = l.borrow_mut();
                        if idx < 0 || idx as usize >= items.len() {
                            return Err(runtime_err(format!(
                                "列表下标 {} 越界（长度 {}）",
                                idx,
                                items.len()
                            )));
                        }
                        items[idx as usize] = val;
                        Ok(Value::Null)
                    }
                    other => Err(type_err(format!(
                        "collections.set 需要 Map 或 List，实际为 {}",
                        other.type_name()
                    ))),
                }
            }
            "collections.push" => match arg(0, "push")? {
                Value::List(l) => {
                    l.borrow_mut().push(arg(1, "push 元素")?);
                    Ok(Value::Null)
                }
                other => Err(type_err(format!(
                    "collections.push 需要 List，实际为 {}",
                    other.type_name()
                ))),
            },
            "collections.pop" => match arg(0, "pop")? {
                Value::List(l) => Ok(l.borrow_mut().pop().unwrap_or(Value::Null)),
                other => Err(type_err(format!(
                    "collections.pop 需要 List，实际为 {}",
                    other.type_name()
                ))),
            },
            "collections.unique" => match arg(0, "unique")? {
                Value::List(l) => {
                    let mut out: Vec<Value> = Vec::new();
                    for item in l.borrow().iter() {
                        if !out.iter().any(|e| eq_value(e, item)) {
                            out.push(item.clone());
                        }
                    }
                    Ok(gc_list(out))
                }
                other => Err(type_err(format!(
                    "collections.unique 需要 List，实际为 {}",
                    other.type_name()
                ))),
            },
            "text.trim" => Ok(Value::Text(
                arg_strict_text(0, "text.trim 文本")?.trim().to_string(),
            )),
            "text.lower" => Ok(Value::Text(
                arg_strict_text(0, "text.lower 文本")?.to_lowercase(),
            )),
            "text.upper" => Ok(Value::Text(
                arg_strict_text(0, "text.upper 文本")?.to_uppercase(),
            )),
            "text.len" => Ok(Value::Int(
                arg_strict_text(0, "text.len 文本")?.chars().count() as i64,
            )),
            "text.lines" => {
                let s = arg_strict_text(0, "text.lines 文本")?;
                Ok(gc_list(
                    s.lines().map(|l| Value::Text(l.to_string())).collect(),
                ))
            }
            "text.split" => {
                let s = arg_strict_text(0, "text.split 文本")?;
                let sep = arg_strict_text(1, "text.split 分隔符")?;
                let parts: Vec<String> = if sep.is_empty() {
                    s.chars().map(|c| c.to_string()).collect()
                } else {
                    s.split(&sep).map(|x| x.to_string()).collect()
                };
                Ok(gc_list(
                    parts.into_iter().map(Value::Text).collect::<Vec<Value>>(),
                ))
            }
            "text.replace" => {
                let s = arg_strict_text(0, "text.replace 文本")?;
                let from = arg_strict_text(1, "text.replace 旧文本")?;
                let to = arg_strict_text(2, "text.replace 新文本")?;
                Ok(Value::Text(s.replace(&from, &to)))
            }
            "text.contains" => {
                let s = arg_strict_text(0, "text.contains 文本")?;
                let needle = arg_strict_text(1, "text.contains 子串")?;
                Ok(Value::Bool(s.contains(&needle)))
            }
            other => Err(runtime_err(format!("vm: 暂不支持标准库函数 '{}'", other))),
        }
    }

    // ---- member access & methods ----

    fn exec_member_get(&mut self, recv: &Value, member: &str) -> Result<Value, VmError> {
        match recv {
            Value::EnumDef(def) => {
                if !def.variants.iter().any(|v| v == member) {
                    return Err(runtime_err(format!(
                        "枚举 '{}' 没有变体 '{}'",
                        def.name, member
                    )));
                }
                Ok(Value::Enum(Rc::new(EnumValue {
                    enum_name: def.name.clone(),
                    variant: member.to_string(),
                })))
            }
            Value::Object(o) => {
                let ob = o.borrow();
                if let Some(v) = ob.fields.get(member) {
                    return Ok(v.clone());
                }
                // 零参数方法也可以通过成员访问触发（user.greet）。
                let cls = self
                    .program
                    .classes
                    .iter()
                    .find(|c| c.name == ob.class_name)
                    .ok_or_else(|| runtime_err("vm: 对象所属类未知"))?;
                if !cls.methods.contains_key(member) {
                    return Err(runtime_err(format!(
                        "类 '{}' 的实例没有字段或方法 '{}'",
                        ob.class_name, member
                    )));
                }
                drop(ob);
                let res = self.exec_method_call(recv.clone(), member, Vec::new())?;
                Ok(res)
            }
            Value::Map(m) => {
                if let Some((_, v)) = m.borrow().iter().find(|(k, _)| k == member) {
                    return Ok(v.clone());
                }
                match member {
                    "len" => Ok(Value::Int(m.borrow().len() as i64)),
                    "is_empty" => Ok(Value::Bool(m.borrow().is_empty())),
                    "keys" => Ok(gc_list(
                        m.borrow()
                            .iter()
                            .map(|(k, _)| Value::Text(k.clone()))
                            .collect(),
                    )),
                    "values" => Ok(gc_list(m.borrow().iter().map(|(_, v)| v.clone()).collect())),
                    _ => Err(runtime_err(format!("Map 中不存在键 '{}'", member))),
                }
            }
            Value::List(l) => match member {
                "len" => Ok(Value::Int(l.borrow().len() as i64)),
                "is_empty" => Ok(Value::Bool(l.borrow().is_empty())),
                "first" => Ok(l.borrow().first().cloned().unwrap_or(Value::Null)),
                "last" => Ok(l.borrow().last().cloned().unwrap_or(Value::Null)),
                _ => Err(runtime_err(format!(
                    "List 没有零参数成员 '{}'（方法调用请写 obj.{} arg...）",
                    member, member
                ))),
            },
            Value::Text(s) => match member {
                "lines" => Ok(gc_list(
                    s.lines().map(|l| Value::Text(l.to_string())).collect(),
                )),
                "trim" => Ok(Value::Text(s.trim().to_string())),
                "len" => Ok(Value::Int(s.chars().count() as i64)),
                "lower" => Ok(Value::Text(s.to_lowercase())),
                "upper" => Ok(Value::Text(s.to_uppercase())),
                _ => Err(runtime_err(format!("Text 没有成员 '{}'", member))),
            },
            Value::Error(e) => match member {
                "message" => Ok(Value::Text(e.message.clone())),
                "code" => Ok(Value::Int(e.code)),
                _ => Err(runtime_err(format!(
                    "Error 没有成员 '{}'（可用：message、code）",
                    member
                ))),
            },
            other => Err(runtime_err(format!(
                "{} 类型没有成员 '{}'",
                other.type_name(),
                member
            ))),
        }
    }

    fn exec_member_call(
        &mut self,
        recv: Value,
        member: &str,
        args: Vec<Value>,
    ) -> Result<Value, VmError> {
        match &recv {
            Value::Object(_) => self.exec_method_call(recv, member, args),
            Value::List(l) => match member {
                "join" => {
                    let sep = as_text(&arg0(&args, "join 分隔符")?)?;
                    let items: Vec<String> = l.borrow().iter().map(|v| v.display()).collect();
                    Ok(Value::Text(items.join(&sep)))
                }
                "push" => {
                    require_argc(member, &args, 1)?;
                    l.borrow_mut().push(args[0].clone());
                    Ok(Value::Null)
                }
                "pop" => {
                    require_argc(member, &args, 0)?;
                    Ok(l.borrow_mut().pop().unwrap_or(Value::Null))
                }
                "get" => {
                    require_argc(member, &args, 1)?;
                    let idx = as_int(&args[0])?;
                    let items = l.borrow();
                    if idx < 0 || idx as usize >= items.len() {
                        Ok(Value::Null)
                    } else {
                        Ok(items[idx as usize].clone())
                    }
                }
                "contains" => {
                    require_argc(member, &args, 1)?;
                    let target = &args[0];
                    for it in l.borrow().iter() {
                        if eq_value(it, target) {
                            return Ok(Value::Bool(true));
                        }
                    }
                    Ok(Value::Bool(false))
                }
                _ => Err(runtime_err(format!("List 没有方法 '{}'", member))),
            },
            Value::Map(m) => match member {
                "has" => {
                    require_argc(member, &args, 1)?;
                    let key = as_text(&args[0])?;
                    Ok(Value::Bool(m.borrow().iter().any(|(k, _)| k == &key)))
                }
                "get" => {
                    if args.is_empty() || args.len() > 2 {
                        return Err(runtime_err("Map.get 需要 1 或 2 个参数"));
                    }
                    let key = as_text(&args[0])?;
                    let dflt = args.get(1).cloned().unwrap_or(Value::Null);
                    Ok(m.borrow()
                        .iter()
                        .find(|(k, _)| k == &key)
                        .map(|(_, v)| v.clone())
                        .unwrap_or(dflt))
                }
                "set" => {
                    require_argc(member, &args, 2)?;
                    let key = as_text(&args[0])?;
                    let val = args[1].clone();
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
                    let key = as_text(&args[0])?;
                    m.borrow_mut().retain(|(k, _)| k != &key);
                    Ok(Value::Null)
                }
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
                    Ok(gc_list(
                        m.borrow()
                            .iter()
                            .map(|(k, _)| Value::Text(k.clone()))
                            .collect(),
                    ))
                }
                "values" => {
                    require_argc(member, &args, 0)?;
                    Ok(gc_list(m.borrow().iter().map(|(_, v)| v.clone()).collect()))
                }
                _ => Err(runtime_err(format!("Map 没有方法 '{}'", member))),
            },
            Value::Text(s) => match member {
                "lines" => {
                    require_argc(member, &args, 0)?;
                    Ok(gc_list(
                        s.lines().map(|l| Value::Text(l.to_string())).collect(),
                    ))
                }
                "trim" => {
                    require_argc(member, &args, 0)?;
                    Ok(Value::Text(s.trim().to_string()))
                }
                "len" => {
                    require_argc(member, &args, 0)?;
                    Ok(Value::Int(s.chars().count() as i64))
                }
                "lower" => {
                    require_argc(member, &args, 0)?;
                    Ok(Value::Text(s.to_lowercase()))
                }
                "upper" => {
                    require_argc(member, &args, 0)?;
                    Ok(Value::Text(s.to_uppercase()))
                }
                "split" => {
                    require_argc(member, &args, 1)?;
                    let sep = require_text(&args[0])?;
                    let parts: Vec<String> = if sep.is_empty() {
                        s.chars().map(|c| c.to_string()).collect()
                    } else {
                        s.split(&sep).map(|x| x.to_string()).collect()
                    };
                    Ok(gc_list(
                        parts.into_iter().map(Value::Text).collect::<Vec<Value>>(),
                    ))
                }
                "replace" => {
                    require_argc(member, &args, 2)?;
                    let from = require_text(&args[0])?;
                    let to = require_text(&args[1])?;
                    Ok(Value::Text(s.replace(&from, &to)))
                }
                "contains" => {
                    require_argc(member, &args, 1)?;
                    let needle = require_text(&args[0])?;
                    Ok(Value::Bool(s.contains(&needle)))
                }
                _ => Err(runtime_err(format!("Text 没有方法 '{}'", member))),
            },
            other => Err(runtime_err(format!(
                "{} 类型没有方法 '{}'",
                other.type_name(),
                member
            ))),
        }
    }

    fn exec_set_member(&mut self, recv: &Value, field: &str, val: Value) -> Result<(), VmError> {
        match recv {
            Value::EnumDef(_) => Err(type_err("枚举定义不可修改，不能设置成员")),
            Value::Enum(_) => Err(type_err("枚举值不可修改，不能设置成员")),
            Value::Object(o) => {
                let mut ob = o.borrow_mut();
                let decl = self
                    .program
                    .classes
                    .iter()
                    .find(|c| c.name == ob.class_name)
                    .and_then(|c| c.fields.iter().find(|f| f.name == field).cloned())
                    .ok_or_else(|| {
                        runtime_err(format!("类 '{}' 没有声明字段 '{}'", ob.class_name, field))
                    })?;
                check_type(&val, &decl.ty).map_err(|m| {
                    type_err(format!(
                        "字段 '{}.{}' 类型不匹配：{}",
                        ob.class_name, field, m
                    ))
                })?;
                ob.fields.insert(field.to_string(), val);
                Ok(())
            }
            Value::Map(m) => {
                let key = field.to_string();
                let mut entries = m.borrow_mut();
                if let Some(e) = entries.iter_mut().find(|(k, _)| k == &key) {
                    e.1 = val;
                } else {
                    entries.push((key, val));
                }
                Ok(())
            }
            other => Err(type_err(format!(
                "不能给 {} 类型的字段 '{}' 赋值",
                other.type_name(),
                field
            ))),
        }
    }

    fn exec_construct(&mut self, class_idx: usize, args: Vec<Value>) -> Result<Value, VmError> {
        let cls = self
            .program
            .classes
            .get(class_idx)
            .ok_or_else(|| runtime_err("vm: 类索引无效"))?;
        let obj = Rc::new(RefCell::new(ObjectInstance {
            class_name: cls.name.clone(),
            type_names: cls.type_names.clone(),
            fields: HashMap::new(),
        }));
        gc::register(Box::new(ObjectAlloc::new(&obj)));
        if let Some(ctor_chunk) = cls.ctor {
            if cls.ctor_params.len() != args.len() {
                return Err(runtime_err(format!(
                    "调用 '{}' 构造器需要 {} 个参数，实际 {} 个",
                    cls.name,
                    cls.ctor_params.len(),
                    args.len()
                )));
            }
            let mut ctor_args = Vec::with_capacity(args.len() + 1);
            ctor_args.push(Value::Object(obj.clone()));
            ctor_args.extend(args);
            self.call_depth += 1;
            if self.call_depth > 512 {
                self.call_depth -= 1;
                return Err(runtime_err("递归/调用深度超过 512"));
            }
            let ctor_res = self.exec_chunk(ctor_chunk, ctor_args);
            self.call_depth -= 1;
            ctor_res?;
            let missing: Vec<String> = {
                let ob = obj.borrow();
                cls.fields
                    .iter()
                    .filter(|f| !ob.fields.contains_key(&f.name))
                    .map(|f| f.name.clone())
                    .collect()
            };
            if !missing.is_empty() {
                return Err(runtime_err(format!(
                    "类 '{}' 的 constructor 没有初始化字段：{}",
                    cls.name,
                    missing.join(", ")
                )));
            }
        } else {
            if !cls.fields.is_empty() {
                let names: Vec<String> = cls.fields.iter().map(|f| f.name.clone()).collect();
                return Err(runtime_err(format!(
                    "类 '{}' 声明了字段（{}）但没有 constructor，无法初始化",
                    cls.name,
                    names.join(", ")
                )));
            }
            if !args.is_empty() {
                return Err(runtime_err(format!(
                    "类 '{}' 没有 constructor，不接受参数",
                    cls.name
                )));
            }
        }
        Ok(Value::Object(obj))
    }

    fn exec_method_call(
        &mut self,
        recv: Value,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Value, VmError> {
        let obj = match &recv {
            Value::Object(o) => o.clone(),
            other => {
                return Err(runtime_err(format!(
                    "{} 类型没有方法 '{}'",
                    other.type_name(),
                    method
                )))
            }
        };
        let cls = self
            .program
            .classes
            .iter()
            .find(|c| c.name == obj.borrow().class_name)
            .ok_or_else(|| runtime_err("vm: 对象所属类未知"))?;
        let chunk = cls
            .methods
            .get(method)
            .copied()
            .ok_or_else(|| runtime_err(format!("类 '{}' 没有方法 '{}'", cls.name, method)))?;
        let mut call_args = Vec::with_capacity(args.len() + 1);
        call_args.push(Value::Object(obj));
        call_args.extend(args);
        self.call_depth += 1;
        if self.call_depth > 512 {
            self.call_depth -= 1;
            return Err(runtime_err("递归/调用深度超过 512"));
        }
        let res = self.exec_chunk(chunk, call_args);
        self.call_depth -= 1;
        res
    }
}

// ----------------------------------------------------------------------
// Shared value / arithmetic helpers
// ----------------------------------------------------------------------

fn ensure_slot<T>(v: &mut Vec<Option<T>>, idx: usize) {
    while v.len() <= idx {
        v.push(None);
    }
}

fn pop_args(stack: &mut Vec<Value>, n: usize) -> Vec<Value> {
    // split_off 返回尾部元素，保持入栈顺序（即实参从左到右的顺序）。
    stack.split_off(stack.len().saturating_sub(n))
}

fn expect_bool(v: Value, what: &str) -> Result<bool, VmError> {
    match v {
        Value::Bool(b) => Ok(b),
        other => Err(type_err(format!(
            "{}必须是 Bool，实际为 {}",
            what,
            other.type_name()
        ))),
    }
}

fn arith(op: &Op, a: Value, b: Value) -> Result<Value, VmError> {
    match (op, a, b) {
        (Op::Add, Value::Int(x), Value::Int(y)) => Ok(Value::Int(x.wrapping_add(y))),
        (Op::Add, Value::Float(x), Value::Float(y)) => Ok(Value::Float(x + y)),
        (Op::Add, Value::Text(x), Value::Text(y)) => Ok(Value::Text(format!("{}{}", x, y))),
        (Op::Sub, Value::Int(x), Value::Int(y)) => Ok(Value::Int(x.wrapping_sub(y))),
        (Op::Sub, Value::Float(x), Value::Float(y)) => Ok(Value::Float(x - y)),
        (Op::Mul, Value::Int(x), Value::Int(y)) => Ok(Value::Int(x.wrapping_mul(y))),
        (Op::Mul, Value::Float(x), Value::Float(y)) => Ok(Value::Float(x * y)),
        (Op::Div, Value::Int(x), Value::Int(y)) => {
            if y == 0 {
                Err(runtime_err("vm: 除零错误"))
            } else {
                Ok(Value::Int(x.wrapping_div(y)))
            }
        }
        (Op::Div, Value::Float(x), Value::Float(y)) => {
            if y == 0.0 {
                Err(runtime_err("vm: 除零错误"))
            } else {
                Ok(Value::Float(x / y))
            }
        }
        (Op::Mod, Value::Int(x), Value::Int(y)) => {
            if y == 0 {
                Err(runtime_err("vm: 除零错误"))
            } else {
                Ok(Value::Int(x.wrapping_rem(y)))
            }
        }
        (Op::Mod, Value::Float(x), Value::Float(y)) => {
            if y == 0.0 {
                Err(runtime_err("vm: 除零错误"))
            } else {
                Ok(Value::Float(x % y))
            }
        }
        (op, a, b) => Err(type_err(format!(
            "{:?} 不支持 {} 与 {}",
            op,
            a.type_name(),
            b.type_name()
        ))),
    }
}

fn compare(op: &Op, a: Value, b: Value) -> Result<Value, VmError> {
    // == / != 允许 Null 与其它类型比较（跨类型一律不等），与树遍历运行时一致。
    if matches!(op, Op::Eq | Op::Ne) && (matches!(&a, Value::Null) || matches!(&b, Value::Null)) {
        let eq = matches!(&a, Value::Null) && matches!(&b, Value::Null);
        return Ok(Value::Bool(if matches!(op, Op::Eq) { eq } else { !eq }));
    }
    if std::mem::discriminant(&a) != std::mem::discriminant(&b) {
        return Err(type_err(format!(
            "比较两边类型必须相同，实际为 {} 与 {}",
            a.type_name(),
            b.type_name()
        )));
    }
    match (op, a, b) {
        (Op::Eq, a, b) => Ok(Value::Bool(eq_value(&a, &b))),
        (Op::Ne, a, b) => Ok(Value::Bool(!eq_value(&a, &b))),
        (Op::Lt, Value::Int(x), Value::Int(y)) => Ok(Value::Bool(x < y)),
        (Op::Gt, Value::Int(x), Value::Int(y)) => Ok(Value::Bool(x > y)),
        (Op::Le, Value::Int(x), Value::Int(y)) => Ok(Value::Bool(x <= y)),
        (Op::Ge, Value::Int(x), Value::Int(y)) => Ok(Value::Bool(x >= y)),
        (Op::Lt, Value::Float(x), Value::Float(y)) => Ok(Value::Bool(x < y)),
        (Op::Gt, Value::Float(x), Value::Float(y)) => Ok(Value::Bool(x > y)),
        (Op::Le, Value::Float(x), Value::Float(y)) => Ok(Value::Bool(x <= y)),
        (Op::Ge, Value::Float(x), Value::Float(y)) => Ok(Value::Bool(x >= y)),
        (Op::Lt, Value::Text(x), Value::Text(y)) => Ok(Value::Bool(x < y)),
        (Op::Gt, Value::Text(x), Value::Text(y)) => Ok(Value::Bool(x > y)),
        (Op::Le, Value::Text(x), Value::Text(y)) => Ok(Value::Bool(x <= y)),
        (Op::Ge, Value::Text(x), Value::Text(y)) => Ok(Value::Bool(x >= y)),
        (op, a, _) => Err(type_err(format!(
            "{:?} 不支持类型 {} 的大小比较",
            op,
            a.type_name()
        ))),
    }
}

fn eq_value(a: &Value, b: &Value) -> bool {
    // 共归纳相等：同一对容器回溯到时视为相等，避免环上无限递归；指针相同直接相等。
    let pair = match (a, b) {
        (Value::List(x), Value::List(y)) => {
            if Rc::ptr_eq(x, y) {
                return true;
            }
            Some((Rc::as_ptr(x) as usize, Rc::as_ptr(y) as usize))
        }
        (Value::Map(x), Value::Map(y)) => {
            if Rc::ptr_eq(x, y) {
                return true;
            }
            Some((Rc::as_ptr(x) as usize, Rc::as_ptr(y) as usize))
        }
        _ => None,
    };
    if let Some(pair) = pair {
        if EQ_PATH.with(|p| p.borrow().contains(&pair)) {
            return true;
        }
        EQ_PATH.with(|p| p.borrow_mut().insert(pair));
    }
    let result = eq_value_inner(a, b);
    if let Some(pair) = pair {
        EQ_PATH.with(|p| p.borrow_mut().remove(&pair));
    }
    result
}

fn eq_value_inner(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::Text(x), Value::Text(y)) => x == y,
        (Value::Error(x), Value::Error(y)) => x.code == y.code && x.message == y.message,
        (Value::List(x), Value::List(y)) => {
            let x = x.borrow();
            let y = y.borrow();
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(xi, yi)| eq_value(xi, yi))
        }
        (Value::Map(x), Value::Map(y)) => {
            let x = x.borrow();
            let y = y.borrow();
            x.len() == y.len()
                && x.iter().all(|(k, v)| {
                    y.iter()
                        .find(|(k2, _)| k2 == k)
                        .map(|(_, v2)| eq_value(v, v2))
                        .unwrap_or(false)
                })
        }
        (Value::Object(x), Value::Object(y)) => Rc::ptr_eq(x, y),
        (Value::Enum(a), Value::Enum(b)) => a.enum_name == b.enum_name && a.variant == b.variant,
        (Value::EnumDef(a), Value::EnumDef(b)) => a.name == b.name && a.variants == b.variants,
        _ => false,
    }
}

fn eval_range(args: Vec<Value>) -> Result<Value, VmError> {
    let (start, end) = match args.len() {
        1 => (0, as_int(&args[0])?),
        2 => (as_int(&args[0])?, as_int(&args[1])?),
        _ => return Err(runtime_err("collections.range 需要 1 或 2 个整数参数")),
    };
    if (end as i128 - start as i128) > 1_000_000 {
        return Err(runtime_err("collections.range 范围过大"));
    }
    let mut items = Vec::new();
    let mut i = start;
    while i < end {
        items.push(Value::Int(i));
        i += 1;
    }
    Ok(gc_list(items))
}

fn arg0(args: &[Value], what: &str) -> Result<Value, VmError> {
    args.first()
        .cloned()
        .ok_or_else(|| runtime_err(format!("{} 需要参数", what)))
}

/// 宽松文本 coercion：与 tree 运行时 `external_arg_string` 对齐——数值/布尔/Null 直接转字符串，
/// 容器/对象/错误/枚举不能作为文本键。
fn as_text(v: &Value) -> Result<String, VmError> {
    match v {
        Value::Text(s) => Ok(s.clone()),
        Value::Int(i) => Ok(i.to_string()),
        Value::Float(f) => Ok(format_float(*f)),
        Value::Bool(b) => Ok(if *b { "true" } else { "false" }.into()),
        Value::Null => Ok("null".into()),
        other => Err(type_err(format!("需要 Text，实际为 {}", other.type_name()))),
    }
}

/// 严格文本检查：只接受 Text，其余类型报 TypeError（text.* 标准库入口使用）。
fn require_text(v: &Value) -> Result<String, VmError> {
    match v {
        Value::Text(s) => Ok(s.clone()),
        other => Err(type_err(format!("需要 Text，实际为 {}", other.type_name()))),
    }
}

/// 宽松整数 coercion：与 tree 运行时 `arg_as_int` 对齐——Float 截断、Text 解析为 Int，其余类型报错。
fn as_int(v: &Value) -> Result<i64, VmError> {
    match v {
        Value::Int(i) => Ok(*i),
        Value::Float(f) => Ok(*f as i64),
        Value::Text(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| type_err(format!("需要 Int，无法解析 '{}'", s))),
        other => Err(type_err(format!("需要 Int，实际为 {}", other.type_name()))),
    }
}

fn require_argc(method: &str, args: &[Value], n: usize) -> Result<(), VmError> {
    if args.len() != n {
        Err(runtime_err(format!(
            "方法 '{}' 需要 {} 个参数，实际给了 {} 个",
            method,
            n,
            args.len()
        )))
    } else {
        Ok(())
    }
}

fn value_to_error(v: Value) -> VmError {
    match v {
        Value::Error(e) => VmError {
            kind: VmErrorKind::Runtime,
            message: e.message.clone(),
            code: e.code,
        },
        other => VmError::runtime(other.display()),
    }
}

// ----------------------------------------------------------------------
// Runtime type annotations
// ----------------------------------------------------------------------

fn check_type(v: &Value, ty: &str) -> Result<(), String> {
    let expected = ty.trim();
    let ok = match expected {
        "Any" | "any" => true,
        "Null" => matches!(v, Value::Null),
        "Bool" => matches!(v, Value::Bool(_)),
        "Int" => matches!(v, Value::Int(_)),
        "Float" => matches!(v, Value::Float(_)),
        "Text" | "String" => matches!(v, Value::Text(_)),
        "List" => matches!(v, Value::List(_)),
        "Map" => matches!(v, Value::Map(_)),
        "Object" => matches!(v, Value::Object(_)),
        "Error" => matches!(v, Value::Error(_)),
        "Enum" => matches!(v, Value::Enum(_)),
        "Function" => false,
        _ => {
            let is_ident = expected
                .chars()
                .next()
                .map(|c| c == '_' || c.is_alphabetic())
                .unwrap_or(false)
                && expected.chars().all(|c| c == '_' || c.is_alphanumeric());
            if is_ident {
                match v {
                    Value::Object(o) => o.borrow().type_names.iter().any(|n| n == expected),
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

/// Mirror the runtime's bare-argument coercion: plain text spellings of
/// booleans/null and numeric text are coerced to the annotated parameter type.
fn coerce_param(v: Value, ty: &str) -> Result<Value, VmError> {
    let v = match (&v, ty.trim()) {
        (Value::Text(s), "Bool") => match s.as_str() {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => v,
        },
        (Value::Text(s), "Null") if s == "null" => Value::Null,
        (Value::Text(s), "Int") => s.parse::<i64>().map(Value::Int).unwrap_or(v),
        (Value::Text(s), "Float") => s.parse::<f64>().map(Value::Float).unwrap_or(v),
        _ => v,
    };
    check_type(&v, ty).map_err(|m| type_err(format!("参数类型不匹配：{}", m)))?;
    Ok(v)
}

// ----------------------------------------------------------------------
// Compiler
// ----------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct GlobalSlot {
    slot: u16,
    mutable: bool,
}

#[derive(Clone, Copy, Debug)]
struct LocalSlot {
    slot: u16,
}

struct LoopCtx {
    break_jumps: Vec<usize>,
    continue_jumps: Vec<usize>,
}

#[derive(Clone, Debug)]
enum StageCall {
    Builtin(String),
    Func(usize),
    ClassCtor(usize),
    Method(Vec<String>, String),
}

struct Compiler {
    code: Vec<Op>,
    is_global: bool,
    scopes: Vec<HashMap<String, LocalSlot>>,
    const_locals: HashMap<u16, String>,
    global_slots: HashMap<String, GlobalSlot>,
    func_index: HashMap<String, usize>,
    class_index: HashMap<String, usize>,
    max_slots: u16,
    next_slot: u16,
    loops: Vec<LoopCtx>,
    declare_prescan: bool,
    defined_globals: HashSet<String>,
    enum_def_names: HashSet<String>,
    // 被调用户函数/构造器/方法声明的形参类型，键为 `fn:<名>` / `ctor:<名>` / `method:<名>`。
    callee_param_types: HashMap<String, Vec<Option<String>>>,
}

impl Compiler {
    fn new_global(globals: HashMap<String, GlobalSlot>) -> Self {
        let mut root = HashMap::new();
        for (name, g) in &globals {
            root.insert(name.clone(), LocalSlot { slot: g.slot });
        }
        let max = globals.values().map(|g| g.slot + 1).max().unwrap_or(0);
        Self {
            code: Vec::new(),
            is_global: true,
            scopes: vec![root],
            const_locals: HashMap::new(),
            global_slots: globals,
            func_index: HashMap::new(),
            class_index: HashMap::new(),
            max_slots: max,
            next_slot: max,
            loops: Vec::new(),
            declare_prescan: false,
            defined_globals: HashSet::new(),
            enum_def_names: HashSet::new(),
            callee_param_types: HashMap::new(),
        }
    }

    fn new_function(
        globals: HashMap<String, GlobalSlot>,
        func_index: &HashMap<String, usize>,
        class_index: &HashMap<String, usize>,
    ) -> Self {
        Self {
            code: Vec::new(),
            is_global: false,
            scopes: vec![HashMap::new()],
            const_locals: HashMap::new(),
            global_slots: globals,
            func_index: func_index.clone(),
            class_index: class_index.clone(),
            max_slots: 0,
            next_slot: 0,
            loops: Vec::new(),
            declare_prescan: false,
            defined_globals: HashSet::new(),
            enum_def_names: HashSet::new(),
            callee_param_types: HashMap::new(),
        }
    }

    fn new_method(
        globals: HashMap<String, GlobalSlot>,
        func_index: &HashMap<String, usize>,
        class_index: &HashMap<String, usize>,
    ) -> Self {
        Self::new_function(globals, func_index, class_index)
    }

    fn current_scope_mut(&mut self) -> &mut HashMap<String, LocalSlot> {
        self.scopes.last_mut().unwrap()
    }

    fn alloc_slot(&mut self) -> u16 {
        let s = self.next_slot;
        self.next_slot += 1;
        if self.next_slot > self.max_slots {
            self.max_slots = self.next_slot;
        }
        s
    }

    fn alloc_temp(&mut self) -> u16 {
        self.alloc_slot()
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }

    fn emit(&mut self, op: Op) -> usize {
        let idx = self.code.len();
        self.code.push(op);
        idx
    }

    fn here(&self) -> usize {
        self.code.len()
    }

    fn patch_jump(&mut self, idx: usize, target: usize) {
        match &mut self.code[idx] {
            Op::Jump(t) | Op::JumpIfFalse(t) | Op::JumpIfFalseKeep(t) | Op::JumpIfTrueKeep(t) => {
                *t = target
            }
            Op::CmpBranch(_, t) => *t = target,
            other => panic!("patch_jump on non-jump {:?}", other),
        }
    }

    fn resolve_local(&self, name: &str) -> Option<LocalSlot> {
        for sc in self.scopes.iter().rev() {
            if let Some(s) = sc.get(name) {
                return Some(*s);
            }
        }
        None
    }

    fn load_slot(&mut self, slot: u16) {
        if self.is_global {
            self.emit(Op::LoadGlobal(slot));
        } else {
            self.emit(Op::LoadLocal(slot));
        }
    }

    fn define_slot(&mut self, slot: u16) {
        if self.is_global {
            self.emit(Op::DefineGlobal(slot));
        } else {
            self.emit(Op::DefineLocal(slot));
        }
    }

    fn compile_block_stmts(&mut self, stmts: &[Stmt]) -> Result<(), VmError> {
        self.push_scope();
        let r = self.compile_body_stmts(stmts);
        self.pop_scope();
        r
    }

    /// 编译函数/构造器/方法体：与形参共享同一词法作用域，因此同作用域内 `let` 重复声明
    /// 形参名会触发重复声明检查；函数体内嵌套的 if/for/try 块仍会各自 push 独立作用域。
    fn compile_body_stmts(&mut self, stmts: &[Stmt]) -> Result<(), VmError> {
        for st in stmts {
            self.compile_stmt(st, &self.func_index.clone())?;
        }
        Ok(())
    }

    fn compile_stmt(
        &mut self,
        stmt: &Stmt,
        func_index: &HashMap<String, usize>,
    ) -> Result<(), VmError> {
        match stmt {
            Stmt::Let {
                name,
                ty,
                value,
                is_pub: _,
                span,
                ..
            } => {
                self.compile_value_source(value, func_index)?;
                if let Some(t) = ty {
                    self.emit(Op::CheckType(t.clone()));
                }
                self.define_var(name, true, *span)?;
                Ok(())
            }
            Stmt::Const {
                name,
                ty,
                value,
                is_pub: _,
                span,
                ..
            } => {
                self.compile_expr(value, func_index)?;
                if let Some(t) = ty {
                    self.emit(Op::CheckType(t.clone()));
                }
                self.define_var(name, false, *span)?;
                Ok(())
            }
            Stmt::Set {
                target,
                value,
                span,
            } => match target {
                AssignTarget::Var(name, _) => {
                    self.compile_expr(value, func_index)?;
                    self.set_var(name, *span)?;
                    Ok(())
                }
                AssignTarget::Member(base, field, _) => {
                    self.compile_expr(base, func_index)?;
                    self.compile_expr(value, func_index)?;
                    self.emit(Op::SetMember(field.clone()));
                    Ok(())
                }
            },
            Stmt::If {
                cond,
                then_block,
                else_block,
                ..
            } => {
                self.compile_expr(cond, func_index)?;
                let jf = self.emit(Op::JumpIfFalse(0));
                self.compile_block_stmts(&then_block.stmts)?;
                let jend = self.emit(Op::Jump(0));
                let else_start = self.here();
                self.patch_jump(jf, else_start);
                if let Some(eb) = else_block {
                    self.compile_block_stmts(&eb.stmts)?;
                }
                let end = self.here();
                self.patch_jump(jend, end);
                Ok(())
            }
            Stmt::For {
                var, iter, body, ..
            } => {
                self.compile_expr(iter, func_index)?;
                self.emit(Op::IterCheck);
                let list_slot = self.alloc_temp();
                self.define_slot(list_slot);
                let idx_slot = self.alloc_temp();
                self.emit(Op::PushInt(0));
                self.define_slot(idx_slot);

                let loop_start = self.here();
                self.load_slot(idx_slot);
                self.load_slot(list_slot);
                self.emit(Op::ListLen);
                self.emit(Op::Lt);
                let jf = self.emit(Op::JumpIfFalse(0));

                let var_slot = self.alloc_slot();
                self.load_slot(list_slot);
                self.load_slot(idx_slot);
                self.emit(Op::ListGet);
                self.define_slot(var_slot);

                self.push_scope();
                self.current_scope_mut()
                    .insert(var.clone(), LocalSlot { slot: var_slot });
                self.loops.push(LoopCtx {
                    break_jumps: Vec::new(),
                    continue_jumps: Vec::new(),
                });
                for st in &body.stmts {
                    self.compile_stmt(st, func_index)?;
                }
                let ctx = self.loops.pop().unwrap();
                self.pop_scope();

                let inc_target = self.here();
                self.load_slot(idx_slot);
                self.emit(Op::PushInt(1));
                self.emit(Op::Add);
                self.set_slot(idx_slot);
                self.emit(Op::Jump(loop_start));

                let end = self.here();
                self.patch_jump(jf, end);
                for j in ctx.break_jumps {
                    self.patch_jump(j, end);
                }
                for j in ctx.continue_jumps {
                    self.patch_jump(j, inc_target);
                }
                Ok(())
            }
            Stmt::While { cond, body, span } => {
                let loop_start = self.here();
                self.compile_expr(cond, func_index)?;
                let jf = self.emit(Op::JumpIfFalse(0));
                self.loops.push(LoopCtx {
                    break_jumps: Vec::new(),
                    continue_jumps: Vec::new(),
                });
                let body_res = self.compile_block_stmts(&body.stmts);
                let ctx = self.loops.pop().unwrap();
                body_res?;
                self.emit(Op::Jump(loop_start));
                let end = self.here();
                self.patch_jump(jf, end);
                for j in ctx.break_jumps {
                    self.patch_jump(j, end);
                }
                for j in ctx.continue_jumps {
                    self.patch_jump(j, loop_start);
                }
                let _ = span;
                Ok(())
            }
            Stmt::Break { span } => {
                if self.loops.is_empty() {
                    return Err(compile_err(self.err(*span, "vm: break 只能出现在循环内")));
                }
                let j = self.emit(Op::Jump(0));
                self.loops.last_mut().unwrap().break_jumps.push(j);
                Ok(())
            }
            Stmt::Continue { span } => {
                if self.loops.is_empty() {
                    return Err(compile_err(
                        self.err(*span, "vm: continue 只能出现在循环内"),
                    ));
                }
                let j = self.emit(Op::Jump(0));
                self.loops.last_mut().unwrap().continue_jumps.push(j);
                Ok(())
            }
            Stmt::Match {
                subject,
                cases,
                default,
                ..
            } => {
                self.compile_expr(subject, func_index)?;
                let tmp = self.alloc_temp();
                self.define_slot(tmp);
                let mut end_jumps = Vec::new();
                for case in cases {
                    self.load_slot(tmp);
                    self.compile_expr(&case.pattern, func_index)?;
                    self.emit(Op::Eq);
                    let jf = self.emit(Op::JumpIfFalse(0));
                    self.compile_block_stmts(&case.body.stmts)?;
                    end_jumps.push(self.emit(Op::Jump(0)));
                    let next = self.here();
                    self.patch_jump(jf, next);
                }
                if let Some(d) = default {
                    self.compile_block_stmts(&d.stmts)?;
                }
                let end = self.here();
                for j in end_jumps {
                    self.patch_jump(j, end);
                }
                Ok(())
            }
            Stmt::Try {
                body,
                catch_var,
                catch_block,
                ..
            } => {
                let var_slot = self.alloc_slot();
                let handler_idx = self.code.len();
                self.emit(Op::PushHandler {
                    catch_pc: 0,
                    var_slot,
                });
                self.push_scope();
                for st in &body.stmts {
                    self.compile_stmt(st, func_index)?;
                }
                self.pop_scope();
                self.emit(Op::PopHandler);
                let jend = self.emit(Op::Jump(0));
                let catch_start = self.here();
                match &mut self.code[handler_idx] {
                    Op::PushHandler { catch_pc, .. } => *catch_pc = catch_start,
                    _ => unreachable!(),
                }
                self.push_scope();
                self.current_scope_mut()
                    .insert(catch_var.clone(), LocalSlot { slot: var_slot });
                for st in &catch_block.stmts {
                    self.compile_stmt(st, func_index)?;
                }
                self.pop_scope();
                let end = self.here();
                self.patch_jump(jend, end);
                Ok(())
            }
            Stmt::Throw { value, .. } => {
                self.compile_expr(value, func_index)?;
                self.emit(Op::Throw);
                Ok(())
            }
            Stmt::Return { value, .. } => {
                if self.is_global {
                    return Err(compile_err("vm: return 只能出现在函数内"));
                }
                if let Some(e) = value {
                    self.compile_expr(e, func_index)?;
                } else {
                    self.emit(Op::PushNull);
                }
                self.emit(Op::Return);
                Ok(())
            }
            Stmt::Expr { expr, .. } => {
                self.compile_expr(expr, func_index)?;
                self.emit(Op::Pop);
                Ok(())
            }
            Stmt::Command { line, span } => {
                if line.items.len() == 1
                    && line.items[0].op == ChainOp::First
                    && !line.items[0].background
                    && line.items[0].pipeline.stages.len() == 1
                {
                    let stage = &line.items[0].pipeline.stages[0];
                    if stage.name == "echo" {
                        let argc = self.compile_cmd_args(&stage.args, func_index, None)?;
                        self.emit(Op::Print(argc));
                        return Ok(());
                    }
                    match self.classify_stage(&stage.name)? {
                        StageCall::Builtin(name) => {
                            let argc = self.compile_cmd_args(&stage.args, func_index, None)?;
                            self.emit(Op::BuiltinCall(name, argc));
                            self.emit(Op::Pop);
                        }
                        StageCall::Func(idx) => {
                            let params = self.callee_params(&format!("fn:{}", stage.name));
                            let argc =
                                self.compile_cmd_args(&stage.args, func_index, params.as_deref())?;
                            self.emit(Op::Call(idx, argc));
                            self.emit(Op::Pop);
                        }
                        StageCall::ClassCtor(idx) => {
                            let params = self.callee_params(&format!("ctor:{}", stage.name));
                            let argc =
                                self.compile_cmd_args(&stage.args, func_index, params.as_deref())?;
                            self.emit(Op::Construct(idx, argc));
                            self.emit(Op::Pop);
                        }
                        StageCall::Method(path, method) => {
                            self.compile_var(&path[0], *span, false)?;
                            for seg in &path[1..] {
                                self.emit(Op::MemberGet(seg.clone()));
                            }
                            let params = self.callee_params(&format!("method:{}", method));
                            let argc =
                                self.compile_cmd_args(&stage.args, func_index, params.as_deref())?;
                            self.emit(Op::MethodCall(method, argc));
                            self.emit(Op::Pop);
                        }
                    }
                    return Ok(());
                }
                Err(compile_err(self.err(
                    *span,
                    "vm: 暂不支持外部命令/内建/管道/重定向；请使用 mynux run（树遍历解释器）",
                )))
            }
            Stmt::Enum(def) => {
                self.emit(Op::PushEnumDef {
                    name: def.name.clone(),
                    variants: def.variants.clone(),
                });
                self.define_var(&def.name, false, def.span)?;
                Ok(())
            }
            // 接口与类型别名已由 parser 完成展开/消解，VM 不再产生运行时绑定。
            Stmt::Interface(_) | Stmt::TypeAlias(_) => Ok(()),
            Stmt::Class(_) => Ok(()),
            Stmt::Import { .. } | Stmt::Module { .. } => Err(compile_err(
                "vm: 暂不支持 module/import（请使用 mynux run）",
            )),
            Stmt::Function(_) => Ok(()),
        }
    }

    fn define_var(&mut self, name: &str, mutable: bool, span: Span) -> Result<(), VmError> {
        if self.is_global && self.declare_prescan && self.scopes.len() == 1 {
            if let Some(g) = self.global_slots.get(name).copied() {
                if self.defined_globals.contains(name) {
                    return Err(compile_err(
                        self.err(span, &format!("vm: 同一作用域重复声明 '{}'", name)),
                    ));
                }
                self.defined_globals.insert(name.to_string());
                self.emit(Op::DefineGlobal(g.slot));
                self.current_scope_mut()
                    .insert(name.to_string(), LocalSlot { slot: g.slot });
                return Ok(());
            }
        }
        // 同作用域重复声明：词法期检测到，但延迟到运行期抛 Runtime 错误（对齐 tree 退出码 1），
        // 不再在编译期报 CompileError（退出码 2）。嵌套块遮蔽不受影响。
        if self.scopes.last().unwrap().contains_key(name) {
            self.emit(Op::RedeclareError(name.to_string()));
        }
        if self.is_global {
            let slot = self.alloc_slot();
            self.emit(Op::DefineGlobal(slot));
            self.current_scope_mut()
                .insert(name.to_string(), LocalSlot { slot });
        } else {
            let slot = self.alloc_slot();
            self.emit(Op::DefineLocal(slot));
            self.current_scope_mut()
                .insert(name.to_string(), LocalSlot { slot });
            if !mutable {
                self.const_locals.insert(slot, name.to_string());
            }
        }
        Ok(())
    }

    fn set_slot(&mut self, slot: u16) {
        if self.is_global {
            self.emit(Op::SetGlobal(slot));
        } else {
            self.emit(Op::SetLocal(slot));
        }
    }

    fn set_var(&mut self, name: &str, span: Span) -> Result<(), VmError> {
        // status 是运行时保留的只读全局变量，赋值必须抛出可捕获的运行时错误。
        if name == "status" {
            self.emit(Op::GuardReadonly(name.to_string()));
            return Ok(());
        }
        if let Some(s) = self.resolve_local(name) {
            if self.is_global {
                self.emit(Op::SetGlobal(s.slot));
            } else if self.is_local_name(name) {
                self.emit(Op::SetLocal(s.slot));
            } else {
                self.emit(Op::SetGlobal(s.slot));
            }
            return Ok(());
        }
        if let Some(g) = self.global_slots.get(name) {
            self.emit(Op::SetGlobal(g.slot));
            return Ok(());
        }
        // 与树遍历对齐：未定义变量按运行时错误上报（CLI 退出码 1）。
        Err(runtime_err(
            self.err(span, &format!("vm: 未定义变量 '{}'", name)),
        ))
    }

    fn classify_stage(&self, name: &str) -> Result<StageCall, VmError> {
        if let Some(&idx) = self.class_index.get(name) {
            return Ok(StageCall::ClassCtor(idx));
        }
        if let Some(&idx) = self.func_index.get(name) {
            return Ok(StageCall::Func(idx));
        }
        if let Some(rest) = name.strip_prefix("collections.") {
            return Ok(StageCall::Builtin(format!("collections.{}", rest)));
        }
        if let Some(rest) = name.strip_prefix("text.") {
            return Ok(StageCall::Builtin(format!("text.{}", rest)));
        }
        if let Some(rest) = name.strip_prefix("std.collections.") {
            return Ok(StageCall::Builtin(format!("collections.{}", rest)));
        }
        if let Some(rest) = name.strip_prefix("std.text.") {
            return Ok(StageCall::Builtin(format!("text.{}", rest)));
        }
        if let Some(rest) = name.strip_prefix("std.") {
            return Err(compile_err(format!(
                "vm: 暂不支持标准模块 '{}'（请使用 mynux run）",
                rest
            )));
        }
        if name.contains('.') {
            let segs: Vec<&str> = name.split('.').collect();
            let last = segs.last().copied().unwrap_or("");
            let recv = segs.first().copied().unwrap_or("");
            if segs.len() >= 2
                && !last.is_empty()
                && segs[..segs.len() - 1].iter().all(|s| !s.is_empty())
                && (self.resolve_local(recv).is_some() || self.global_slots.contains_key(recv))
            {
                let path: Vec<String> = segs[..segs.len() - 1]
                    .iter()
                    .map(|s| s.to_string())
                    .collect();
                return Ok(StageCall::Method(path, last.to_string()));
            }
        }
        Err(compile_err(format!(
            "vm: 暂不支持命令 '{}'（仅支持用户函数/类/内置容器与文本方法）",
            name
        )))
    }

    fn callee_params(&self, key: &str) -> Option<Vec<Option<String>>> {
        self.callee_param_types.get(key).cloned()
    }

    fn compile_value_source(
        &mut self,
        value: &ValueSource,
        func_index: &HashMap<String, usize>,
    ) -> Result<(), VmError> {
        match value {
            ValueSource::Expr(e) => self.compile_expr(e, func_index),
            ValueSource::Command(pipe) => self.compile_inline_pipeline(pipe, func_index),
        }
    }

    fn compile_inline_pipeline(
        &mut self,
        pipe: &Pipeline,
        func_index: &HashMap<String, usize>,
    ) -> Result<(), VmError> {
        if pipe.mode != CaptureMode::None {
            return Err(compile_err("vm: 暂不支持 capture/run 命令管道"));
        }
        if pipe.stages.len() != 1 {
            return Err(compile_err("vm: 暂不支持多阶段管道"));
        }
        let stage = &pipe.stages[0];
        if !stage.redirects.is_empty() || !stage.env_prefix.is_empty() || stage.force_external {
            return Err(compile_err("vm: 暂不支持重定向/环境前缀"));
        }
        match self.classify_stage(&stage.name)? {
            StageCall::Builtin(name) => {
                let argc = self.compile_cmd_args(&stage.args, func_index, None)?;
                match name.as_str() {
                    "collections.list" => self.emit(Op::MakeList(argc)),
                    "collections.map" => self.emit(Op::MakeMap(argc)),
                    "collections.range" => self.emit(Op::Range(argc)),
                    other => self.emit(Op::BuiltinCall(other.to_string(), argc)),
                };
            }
            StageCall::Func(idx) => {
                let params = self.callee_params(&format!("fn:{}", stage.name));
                let argc = self.compile_cmd_args(&stage.args, func_index, params.as_deref())?;
                self.emit(Op::Call(idx, argc));
            }
            StageCall::ClassCtor(idx) => {
                let params = self.callee_params(&format!("ctor:{}", stage.name));
                let argc = self.compile_cmd_args(&stage.args, func_index, params.as_deref())?;
                self.emit(Op::Construct(idx, argc));
            }
            StageCall::Method(path, method) => {
                self.compile_var(&path[0], stage.span, false)?;
                for seg in &path[1..] {
                    self.emit(Op::MemberGet(seg.clone()));
                }
                let params = self.callee_params(&format!("method:{}", method));
                let argc = self.compile_cmd_args(&stage.args, func_index, params.as_deref())?;
                self.emit(Op::MethodCall(method, argc));
            }
        }
        Ok(())
    }

    /// 命令参数位置的裸点号词：若首段是已定义 EnumDef，按成员解析（合法变体得到类型化 Enum，
    /// 未知变体运行期报错）；否则返回 false，调用方按字面 Text 处理。
    fn compile_enum_dot(&mut self, text: &str, span: Span) -> Result<bool, VmError> {
        if let Some(dot) = text.find('.') {
            let base = &text[..dot];
            let rest: Vec<&str> = text[dot + 1..].split('.').collect();
            if self.enum_def_names.contains(base) && !rest.is_empty() {
                self.compile_var(base, span, false)?;
                for seg in &rest {
                    self.emit(Op::MemberGet((*seg).to_string()));
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn compile_cmd_args(
        &mut self,
        args: &[Arg],
        func_index: &HashMap<String, usize>,
        callee_param_types: Option<&[Option<String>]>,
    ) -> Result<u16, VmError> {
        let mut argc = 0u16;
        let mut arg_i = 0usize;
        for a in args {
            let cur = arg_i;
            arg_i += 1;
            match a {
                Arg::Expr(e) => {
                    self.compile_expr(e, func_index)?;
                }
                Arg::Spread(_) => return Err(compile_err("vm: 暂不支持 ... 展开")),
                Arg::Word(w) => {
                    if w.parts.len() == 1 {
                        match &w.parts[0] {
                            WordPart::Expand(vref) => {
                                if vref.is_status {
                                    return Err(compile_err("vm: 暂不支持 $?"));
                                }
                                self.compile_var(&vref.name, w.span, vref.fields.is_empty())?;
                                for f in &vref.fields {
                                    self.emit(Op::MemberGet(f.clone()));
                                }
                            }
                            WordPart::CmdSubst(_) => {
                                return Err(compile_err("vm: 暂不支持命令替换"));
                            }
                            WordPart::Lit { text, quoted } => {
                                if !quoted {
                                    if let Ok(i) = text.parse::<i64>() {
                                        self.emit(Op::PushInt(i));
                                        argc += 1;
                                        continue;
                                    }
                                    if text.contains('.') {
                                        if let Ok(f) = text.parse::<f64>() {
                                            self.emit(Op::PushFloat(f));
                                            argc += 1;
                                            continue;
                                        }
                                        // 裸点号词：仅当首段是已定义 EnumDef 时按成员解析，
                                        // 其余未定义点分词（如 foo.bar）仍保持字面 Text。
                                        if self.compile_enum_dot(text, w.span)? {
                                            argc += 1;
                                            continue;
                                        }
                                    }
                                    // 仅当被调用户函数/构造器/方法的对应形参有显式类型，且裸标识符在
                                    // 调用者作用域能解析到变量，才回退读取变量；echo、外部/内建命令、
                                    // 未注解形参与未定义标识符仍保持字面 Text（对齐 tree bare_ident）。
                                    let typed_target = callee_param_types
                                        .and_then(|pt| pt.get(cur))
                                        .and_then(|t| t.as_ref())
                                        .is_some();
                                    if typed_target
                                        && (self.resolve_local(text).is_some()
                                            || self.global_slots.contains_key(text))
                                    {
                                        self.compile_var(text, w.span, true)?;
                                        argc += 1;
                                        continue;
                                    }
                                }
                                self.emit(Op::PushText(text.clone()));
                            }
                        }
                    } else if let Some(lit) = &w.literal {
                        if self.compile_enum_dot(lit, w.span)? {
                            argc += 1;
                            continue;
                        }
                        self.emit(Op::PushText(lit.clone()));
                    } else {
                        return Err(compile_err("vm: 暂不支持复杂参数拼接"));
                    }
                }
            }
            argc += 1;
        }
        Ok(argc)
    }

    fn compile_expr(
        &mut self,
        expr: &Expr,
        func_index: &HashMap<String, usize>,
    ) -> Result<(), VmError> {
        match expr {
            Expr::Literal(lit, _) => {
                match lit {
                    Literal::Null => self.emit(Op::PushNull),
                    Literal::Bool(b) => self.emit(Op::PushBool(*b)),
                    Literal::Int(i) => self.emit(Op::PushInt(*i)),
                    Literal::Float(f) => self.emit(Op::PushFloat(*f)),
                    Literal::Text(s) => self.emit(Op::PushText(s.clone())),
                };
                Ok(())
            }
            Expr::Var(name, span) => self.compile_var(name, *span, false),
            Expr::Member(base, field, _) => {
                self.compile_expr(base, func_index)?;
                self.emit(Op::MemberGet(field.clone()));
                Ok(())
            }
            Expr::Unary(op, inner, _) => {
                self.compile_expr(inner, func_index)?;
                match op {
                    UnaryOp::Neg => self.emit(Op::Neg),
                    UnaryOp::Pos => self.emit(Op::Pos),
                    UnaryOp::Not => self.emit(Op::Not),
                };
                Ok(())
            }
            Expr::Binary(left, op, right, _) => match op {
                BinOp::And => {
                    self.compile_expr(left, func_index)?;
                    let j = self.emit(Op::JumpIfFalseKeep(0));
                    self.emit(Op::Pop);
                    self.compile_expr(right, func_index)?;
                    self.emit(Op::CheckBool);
                    let end = self.here();
                    self.patch_jump(j, end);
                    Ok(())
                }
                BinOp::Or => {
                    self.compile_expr(left, func_index)?;
                    let j = self.emit(Op::JumpIfTrueKeep(0));
                    self.emit(Op::Pop);
                    self.compile_expr(right, func_index)?;
                    self.emit(Op::CheckBool);
                    let end = self.here();
                    self.patch_jump(j, end);
                    Ok(())
                }
                _ => {
                    self.compile_expr(left, func_index)?;
                    self.compile_expr(right, func_index)?;
                    let opcode = match op {
                        BinOp::Add => Op::Add,
                        BinOp::Sub => Op::Sub,
                        BinOp::Mul => Op::Mul,
                        BinOp::Div => Op::Div,
                        BinOp::Mod => Op::Mod,
                        BinOp::Eq => Op::Eq,
                        BinOp::Ne => Op::Ne,
                        BinOp::Lt => Op::Lt,
                        BinOp::Gt => Op::Gt,
                        BinOp::Le => Op::Le,
                        BinOp::Ge => Op::Ge,
                        BinOp::And | BinOp::Or => unreachable!(),
                    };
                    self.emit(opcode);
                    Ok(())
                }
            },
            Expr::InlineCommand(pipe, _) => self.compile_inline_pipeline(pipe, func_index),
            Expr::CommandSubst(_, span) | Expr::CommandExpr(_, span) => Err(compile_err(
                self.err(*span, "vm: 暂不支持命令替换/capture/run"),
            )),
        }
    }

    fn compile_var(&mut self, name: &str, span: Span, loose: bool) -> Result<(), VmError> {
        if let Some(s) = self.resolve_local(name) {
            if self.is_global {
                self.emit(Op::LoadGlobal(s.slot));
            } else if self.is_local_name(name) {
                self.emit(Op::LoadLocal(s.slot));
            } else {
                self.emit(Op::LoadGlobal(s.slot));
            }
            return Ok(());
        }
        if let Some(g) = self.global_slots.get(name) {
            self.emit(Op::LoadGlobal(g.slot));
            return Ok(());
        }
        if loose {
            // 命令参数中的 `$var` 未定义：按 shell 语义展开为空字符串（对齐 tree eval_varref）。
            self.emit(Op::PushText(String::new()));
            return Ok(());
        }
        // 表达式上下文：未定义变量按运行时错误上报（CLI 退出码 1）。
        Err(runtime_err(
            self.err(span, &format!("vm: 未定义变量 '{}'", name)),
        ))
    }

    fn is_local_name(&self, name: &str) -> bool {
        self.scopes.iter().any(|s| s.contains_key(name))
    }

    fn err(&self, span: Span, msg: &str) -> String {
        if span.line == 0 {
            msg.to_string()
        } else {
            format!("{}:{}: {}", span.line, span.col, msg)
        }
    }
}

/// 与运行时 resolver 对齐的内建命令名（0.2），用户函数/类不得与之同名。
const VM_BUILTINS: &[&str] = &[
    "cd", "pwd", "echo", "read", "export", "unset", "exit", "command", "shell",
];

// ----------------------------------------------------------------------
// Tests
// ----------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use mynux_parser::parse_program;

    fn run(src: &str) -> Result<VmOutcome, VmError> {
        let program = parse_program(src).map_err(|errs| {
            VmError::compile(
                errs.first()
                    .map(|e| e.message.clone())
                    .unwrap_or_else(|| "parse error".into()),
            )
        })?;
        run_program_detailed(&program)
    }

    fn run_with_limit(src: &str, max_steps: usize) -> Result<VmOutcome, VmError> {
        let program = parse_program(src).map_err(|errs| {
            VmError::compile(
                errs.first()
                    .map(|e| e.message.clone())
                    .unwrap_or_else(|| "parse error".into()),
            )
        })?;
        run_program_detailed_with_limit(&program, max_steps)
    }

    #[test]
    fn default_step_limit_is_ten_million() {
        assert_eq!(DEFAULT_MAX_STEPS, 10_000_000);
    }

    #[test]
    fn step_limit_is_enforced_and_configurable() {
        let src = r#"
function main {
    let i 0
    while i < 50000 {
        set i i + 1
    }
    echo "done" $i
    return 0
}
"#;
        // 低上限触发步数上限错误，文案带上限数值与 --max-steps 调整提示。
        let err = run_with_limit(src, 10_000).expect_err("低上限应触发步数上限");
        assert_eq!(err.kind, VmErrorKind::Runtime);
        assert!(err.message.contains("10000"));
        assert!(err.message.contains("--max-steps"));
        // 提高上限后同一程序成功（兼容原 run_program_detailed 走默认上限）。
        let out = run_with_limit(src, 1_000_000).expect("提高上限后应运行完成");
        assert_eq!(out.output.trim(), "done 50000");
    }

    #[test]
    fn vm_fib_preserved() {
        let src = r#"
function fib n:Int returns:Int {
    if n <= 1 {
        return n
    }
    return (fib (n - 1)) + (fib (n - 2))
}
function main {
    echo "fib10:" (fib 10)
    return 0
}
"#;
        let out = run(src).expect("vm fib should run");
        assert_eq!(out.output.trim(), "fib10: 55");
    }

    #[test]
    fn list_map_for_and_methods() {
        let src = r#"
function main {
    let items collections.list 1 2 3 4
    let sum 0
    for x in items {
        if x == 2 {
            continue
        }
        if x == 4 {
            break
        }
        set sum sum + x
    }
    echo "for-sum:" $sum
    echo "len:" (collections.len items)
    echo "first:" (items.first)
    echo "contains:" (items.contains 3)
    echo "join:" (items.join "-")
    let m collections.map "x" 1 "y" 2
    echo "has:" (m.has "x")
    echo "get:" (m.get "z" 9)
    echo "keys:" (m.keys.join ",")
}
"#;
        let out = run(src).expect("list/map program should run");
        let lines: Vec<&str> = out.output.lines().collect();
        assert_eq!(
            lines,
            vec![
                "for-sum: 4",
                "len: 5",
                "first: 1",
                "contains: true",
                "join: 1-2-3-4",
                "has: true",
                "get: 9",
                "keys: x,y"
            ]
        );
    }

    #[test]
    fn try_catch_throw_and_error_object() {
        let src = r#"
function main {
    try {
        throw "boom"
    } catch e {
        echo "caught:" $e.message "code:" $e.code
    }
    try {
        let x 1 + true
    } catch e {
        echo "type:" $e.code
    }
    try {
        let b 10 / 0
    } catch e {
        echo "div-error"
    }
    echo "after"
}
"#;
        let out = run(src).expect("try/catch should run");
        let lines: Vec<&str> = out.output.lines().collect();
        assert_eq!(
            lines,
            vec!["caught: boom code: 1", "type: 1", "div-error", "after"]
        );
    }

    #[test]
    fn typed_params_and_return() {
        let src = r#"
function typed n:Int returns:Int {
    return n
}
function bad_return returns:Int {
    return "x"
}
function main {
    echo "ok:" (typed 7)
    try {
        let v typed "bad"
        echo $v
    } catch e {
        echo "param-type"
    }
    try {
        let v bad_return
        echo $v
    } catch e {
        echo "return-type"
    }
}
"#;
        let out = run(src).expect("typed program should run");
        let lines: Vec<&str> = out.output.lines().collect();
        assert_eq!(lines, vec!["ok: 7", "param-type", "return-type"]);
    }

    #[test]
    fn class_field_constructor_method() {
        let src = r#"
class Box {
    field v Int
    constructor v:Int {
        set self.v v
    }
    method add x:Int returns:Int {
        set self.v self.v + x
        return self.v
    }
}
function main {
    let b Box 10
    echo "add:" (b.add 5)
    echo "v:" (b.v)
}
"#;
        let out = run(src).expect("class program should run");
        assert_eq!(out.output.trim(), "add: 15\nv: 15");
    }

    #[test]
    fn uncaught_throw_is_runtime_error() {
        let src = r#"
function main {
    throw "boom"
}
"#;
        let err = run(src).expect_err("throw should propagate as runtime error");
        assert_eq!(err.kind, VmErrorKind::Runtime);
        assert_eq!(err.code, 1);
        assert_eq!(err.cli_code(), 1);
        assert_eq!(classify_message(&err.message), 1);
    }

    #[test]
    fn uncaught_type_mismatch_is_type_error() {
        let src = r#"
function main {
    let x 1 + true
    echo $x
}
"#;
        let err = run(src).expect_err("type mismatch should surface");
        assert_eq!(err.kind, VmErrorKind::TypeError);
        assert_eq!(err.cli_code(), 2);
        assert!(err.message.starts_with(TYPE_ERROR_PREFIX));
        assert_eq!(classify_message(&err.message), 2);
    }

    #[test]
    fn uncaught_divzero_is_runtime_error() {
        let src = r#"
function main {
    let z 10 / 0
    echo $z
}
"#;
        let err = run(src).expect_err("divide by zero should surface");
        assert_eq!(err.kind, VmErrorKind::Runtime);
        assert_eq!(err.cli_code(), 1);
        assert_eq!(classify_message(&err.message), 1);
    }

    #[test]
    fn builtin_name_collision_is_runtime_error() {
        let src = r#"
function echo {
    return 1
}
function main {
    echo "unreachable"
}
"#;
        let err = run(src).expect_err("builtin name collision should surface");
        assert_eq!(err.kind, VmErrorKind::Runtime);
        assert_eq!(err.cli_code(), 1);
        assert_eq!(classify_message(&err.message), 1);
    }

    #[test]
    fn compile_error_is_classified_as_compile() {
        // 不被 VM 支持的语言结构（module/import）在编译期拒绝，归类为 Compile。
        let src = r#"
import std.collections

function main {
    echo "ok"
}
"#;
        let err = run(src).expect_err("unsupported import should fail at compile");
        assert_eq!(err.kind, VmErrorKind::Compile);
        assert_eq!(err.cli_code(), 2);
        assert!(err.message.starts_with(COMPILE_ERROR_PREFIX));
        assert_eq!(classify_message(&err.message), 2);
    }

    #[test]
    fn null_comparison_and_strict_bool() {
        let src = r#"
function main {
    let empty null
    echo "n1:" (empty == null)
    let x 5
    echo "n2:" (x != null)
    echo "n3:" (x == null)
}
"#;
        let out = run(src).expect("null comparisons should run");
        assert_eq!(out.output.trim(), "n1: true\nn2: true\nn3: false");
    }

    #[test]
    fn enum_def_display_eq_and_type() {
        let src = r#"
enum Color { Red, Green, Blue }

function label c:Color returns:Text {
    return "is-color"
}

function main {
    let a Color.Red
    let b Color.Blue
    echo "enum:" $a
    echo "same:" (Color.Red == Color.Red)
    echo "diff:" (Color.Red == Color.Green)
    echo "label:" (label $b)
}
"#;
        let out = run(src).expect("enum program should run");
        assert_eq!(
            out.output.lines().collect::<Vec<_>>(),
            vec![
                "enum: Color.Red",
                "same: true",
                "diff: false",
                "label: is-color"
            ]
        );
    }

    #[test]
    fn for_iterates_map_keys_and_text_chars() {
        let src = r#"
function main {
    let m collections.map "b" 2 "a" 1
    for k in m {
        echo "key:" $k
    }
    let w "abc"
    for ch in w {
        echo "ch:" $ch
    }
}
"#;
        let out = run(src).expect("for over Map/Text should run");
        assert_eq!(
            out.output.lines().collect::<Vec<_>>(),
            vec!["key: b", "key: a", "ch: a", "ch: b", "ch: c"]
        );
    }

    #[test]
    fn class_extends_accepts_ancestor_type() {
        let src = r#"
type Label Text

interface Speaks {
    method say returns:Text
}

class Animal {
    field name Text
    constructor name:Text {
        set self.name name
    }
}

class Dog extends Animal {
    method bark returns:Text {
        return "woof"
    }
}

function adopt a:Animal returns:Text {
    return a.name
}

function main {
    let d Dog "Fido"
    echo "name:" $d.name
    echo "adopt:" (adopt $d)
    echo "bark:" (d.bark)
}
"#;
        let out = run(src).expect("extends/interface/alias should run");
        assert_eq!(
            out.output.lines().collect::<Vec<_>>(),
            vec!["name: Fido", "adopt: Fido", "bark: woof"]
        );
    }

    #[test]
    fn enum_unknown_variant_is_runtime_error() {
        let src = r#"
enum Color { Red }
function main {
    let x Color.Purple
    echo $x
}
"#;
        let err = run(src).expect_err("unknown variant should fail");
        assert_eq!(err.kind, VmErrorKind::Runtime);
        assert_eq!(err.cli_code(), 1);
        assert!(err.message.contains("Purple"));
    }

    #[test]
    fn echo_dot_resolves_enum_only_and_keeps_plain_dot_text() {
        let src = r#"
enum Color { Red Green Blue }
function main {
    echo Color.Red
    echo foo.bar
}
"#;
        let out = run(src).expect("enum echo should run");
        assert_eq!(
            out.output.lines().collect::<Vec<_>>(),
            vec!["Color.Red", "foo.bar"]
        );
    }

    #[test]
    fn typed_callee_bare_ident_resolves_variable_and_untyped_keeps_literal() {
        let src = r#"
function add n:Int m:Int returns:Int {
    return n + m
}
function echo_arg v {
    return v
}
function main {
    let a 10
    let b 20
    let sum (add a b)
    echo $sum
    let bare (echo_arg a)
    echo $bare
    echo x
}
"#;
        let out = run(src).expect("typed bare ident should run");
        assert_eq!(out.output.lines().collect::<Vec<_>>(), vec!["30", "a", "x"]);
    }

    #[test]
    fn echo_unknown_enum_variant_is_runtime_error() {
        let src = r#"
enum Color { Red }
function main {
    echo Color.Missing
}
"#;
        let err = run(src).expect_err("direct echo unknown variant should fail");
        assert_eq!(err.kind, VmErrorKind::Runtime);
        assert_eq!(err.cli_code(), 1);
        assert!(err.message.contains("Missing"));
    }

    #[test]
    fn for_over_non_iterable_is_type_error() {
        let src = r#"
function main {
    for x in 5 {
        echo $x
    }
}
"#;
        let err = run(src).expect_err("non-iterable should fail");
        assert_eq!(err.kind, VmErrorKind::TypeError);
        assert_eq!(err.cli_code(), 2);
        assert!(err.message.starts_with(TYPE_ERROR_PREFIX));
    }

    #[test]
    fn enum_member_is_readonly() {
        let src = r#"
enum Color { Red }
function main {
    set Color.Red 1
}
"#;
        let err = run(src).expect_err("enum member set should fail");
        assert_eq!(err.kind, VmErrorKind::TypeError);
        assert_eq!(err.cli_code(), 2);
        assert!(err.message.starts_with(TYPE_ERROR_PREFIX));
    }

    #[test]
    fn param_let_redeclare_is_runtime_error() {
        let src = r#"
function f n:Int {
    let n 2
    return n
}
function main {
    echo (f 1)
}
"#;
        let err = run(src).expect_err("形参与 let 同名应在运行期报错");
        assert_eq!(err.kind, VmErrorKind::Runtime);
        assert_eq!(err.cli_code(), 1);
        assert!(err.message.contains("重复声明"));
    }

    #[test]
    fn text_std_rejects_non_text() {
        for src in [
            "function main { echo (text.trim 5) }",
            "function main { echo (text.upper 5) }",
        ] {
            let err = run(src).expect_err("text 标准库只接受 Text");
            assert_eq!(err.kind, VmErrorKind::TypeError);
            assert_eq!(err.cli_code(), 2);
        }
    }

    #[test]
    fn gc_collects_list_map_cycles_and_keeps_live() {
        // 调低阈值，使长循环中多次触发 GC；回收大量不可达 List/Map 自循环。
        set_gc_threshold(8);
        let src = r#"
function main {
    let live collections.list "keep"
    let i 0
    while i < 2000 {
        let cyc collections.list 0
        collections.push $cyc $cyc
        let holder collections.map "n" $i "ref" $cyc
        set i i + 1
    }
    echo "survivor:" (live.first)
}
"#;
        let out = run(src).expect("pressure list/map cycles should run");
        assert_eq!(out.output.trim(), "survivor: keep");
        let stats = out.gc_stats.expect("VM 应返回 GC 统计");
        assert!(
            stats.collections >= 1,
            "应至少触发一次 GC，stats: {stats:?}"
        );
        assert!(stats.collected >= 1, "应回收不可达环，stats: {stats:?}");
        // 存活对象必须有界，不能随循环次数线性增长。
        assert!(stats.live_after < 500, "live 未有界，stats: {stats:?}");
    }

    #[test]
    fn gc_collects_object_container_cycles() {
        set_gc_threshold(8);
        let src = r#"
class Box {
    field items List
    constructor items:List {
        set self.items items
    }
}

function main {
    let i 0
    while i < 2000 {
        let holder collections.list 0
        let b Box $holder
        collections.push $holder $b
        set i i + 1
    }
    echo "done"
}
"#;
        let out = run(src).expect("pressure object cycles should run");
        assert_eq!(out.output.trim(), "done");
        let stats = out.gc_stats.expect("VM 应返回 GC 统计");
        assert!(stats.collections >= 1, "应触发 GC，stats: {stats:?}");
        assert!(
            stats.collected >= 1,
            "应回收 Object↔容器 环，stats: {stats:?}"
        );
        assert!(stats.live_after < 500, "live 未有界，stats: {stats:?}");
    }

    #[test]
    fn gc_keeps_caller_local_and_for_element() {
        set_gc_threshold(8);
        let src = r#"
function main {
    let caller_held collections.list "a" "b" "c"
    let i 0
    while i < 60 {
        let trash collections.list 0
        let j 0
        while j < 40 {
            let c collections.list 0
            collections.push $c $c
            set trash c
            set j j + 1
        }
        set i i + 1
    }
    for x in caller_held {
        echo "elem:" $x
    }
}
"#;
        let out = run(src).expect("survival program should run");
        assert_eq!(
            out.output.lines().collect::<Vec<_>>(),
            vec!["elem: a", "elem: b", "elem: c"]
        );
        let stats = out.gc_stats.expect("VM 应返回 GC 统计");
        assert!(stats.collections >= 1, "应触发 GC，stats: {stats:?}");
    }

    #[test]
    fn cyclic_list_map_repr_and_equality_terminates() {
        let list = gc_list(vec![]);
        let list_rc = match &list {
            Value::List(l) => l.clone(),
            _ => unreachable!(),
        };
        list_rc.borrow_mut().push(list.clone());
        assert_eq!(list.repr(), "[[...]]");
        assert!(eq_value(&list, &list));

        let other = gc_list(vec![]);
        let other_rc = match &other {
            Value::List(l) => l.clone(),
            _ => unreachable!(),
        };
        other_rc.borrow_mut().push(other.clone());
        assert!(eq_value(&list, &other));

        let map = gc_map(vec![]);
        let map_rc = match &map {
            Value::Map(m) => m.clone(),
            _ => unreachable!(),
        };
        map_rc.borrow_mut().push(("self".into(), map.clone()));
        assert_eq!(map.repr(), "{\"self\": {...}}");
    }

    #[test]
    fn cyclic_object_repr_terminates() {
        let obj = Rc::new(RefCell::new(ObjectInstance {
            class_name: "Box".into(),
            type_names: vec![],
            fields: HashMap::new(),
        }));
        obj.borrow_mut()
            .fields
            .insert("self".into(), Value::Object(obj.clone()));
        let v = Value::Object(obj);
        assert_eq!(v.repr(), "Box { self: Box {...} }");
    }

    #[test]
    fn structurally_different_cycles_are_not_equal() {
        let a = gc_list(vec![]);
        let a_rc = match &a {
            Value::List(l) => l.clone(),
            _ => unreachable!(),
        };
        a_rc.borrow_mut().push(a.clone());

        let c = gc_list(vec![Value::Int(1)]);
        let c_rc = match &c {
            Value::List(l) => l.clone(),
            _ => unreachable!(),
        };
        c_rc.borrow_mut().push(c.clone());

        assert!(!eq_value(&a, &c));
    }

    #[test]
    fn prime_superinstruction_correct() {
        let src = r#"
function is_prime n:Int returns:Int {
    if n < 2 { return 0 }
    if n % 2 == 0 {
        if n == 2 { return 1 }
        return 0
    }
    let i 3
    while i * i <= n {
        if n % i == 0 { return 0 }
        set i i + 2
    }
    return 1
}
function main {
    let out 0
    let x 2
    while x <= 2000 {
        set out out + (is_prime x)
        set x x + 1
    }
    echo $out
    return 0
}
"#;
        let out = run(src).expect("prime run");
        assert_eq!(out.output.trim(), "303", "output={}", out.output);
    }

    #[test]
    fn prime_repeated_compiled_reuse() {
        let src = r#"
function is_prime n:Int returns:Int {
    if n < 2 { return 0 }
    if n % 2 == 0 {
        if n == 2 { return 1 }
        return 0
    }
    let i 3
    while i * i <= n {
        if n % i == 0 { return 0 }
        set i i + 2
    }
    return 1
}
function count_primes n:Int returns:Int {
    let c 0
    let x 2
    while x <= n {
        if (is_prime x) == 1 { set c c + 1 }
        set x x + 1
    }
    return c
}
function main {
    let result (count_primes 2000)
    return result
}
"#;
        let program = parse_program(src).unwrap();
        let compiled = compile_program(&program).unwrap();
        for _ in 0..5 {
            let out = run_compiled(&compiled).expect("reuse run");
            let v = match &out.value {
                Value::Int(i) => *i,
                other => panic!("{other:?}"),
            };
            assert_eq!(v, 303, "repeated reuse result={v}");
        }
    }

    #[test]
    fn int_boundaries_negatives_and_wrapping() {
        let src = r#"
function main {
    echo "z1:" (0 - 1)
    echo "n2:" (-1 - 1)
    echo "sub:" (5 - 10)
    echo "modp:" (17 % 5)
    echo "modn:" (-17 % 5)
    echo "div:" (100 / 7)
    echo "mul:" (7 * 8)
    echo "lt:" (-1 < 0)
    echo "gt:" (-3 > -5)
    echo "eq:" (0 == 0)
}
"#;
        let out = run(src).expect("boundary run");
        assert_eq!(
            out.output.trim(),
            [
                "z1: -1", "n2: -2", "sub: -5", "modp: 2", "modn: -2", "div: 14", "mul: 56",
                "lt: true", "gt: true", "eq: true"
            ]
            .join("\n")
        );
        assert_eq!((-17i64).wrapping_rem(5), -2);
    }

    #[test]
    fn type_error_preserved_for_non_numeric() {
        let src = r#"
function main {
    let code 0
    try {
        let a 1 + "x"
    } catch e {
        set code e.code
    }
    try {
        let b 3 < "y"
    } catch e {
        set code code + 1
    }
    echo "code:" $code
}
"#;
        let out = run(src).expect("type error run");
        assert_eq!(out.output.trim(), "code: 2");
    }

    #[test]
    fn recursion_factorial_preserved() {
        let fact = r#"
function fact n:Int returns:Int {
    if n <= 1 {
        return 1
    }
    return n * (fact (n - 1))
}
function main {
    echo "fact:" (fact 20)
}
"#;
        let out = run(fact).expect("factorial run");
        assert_eq!(out.output.trim(), "fact: 2432902008176640000");
    }
}
