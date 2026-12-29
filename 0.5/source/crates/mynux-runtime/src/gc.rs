//! GC integration: register composite runtime values with the mynux-gc arena,
//! trace managed edges, and hand interpreter roots to the collector at safe
//! points.
//!
//! Only values that form cycles through other managed values are registered.
//! Scalars (Text/Bytes/Int/...) and leaves need no weak entry. Immutable
//! Function/Class allocations keep `clear` as a no-op; their edges are broken
//! by the Env/Object that reference them, and the collector still reaches
//! their closure/parent/exports through the trace implementations.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use mynux_gc::{Allocation, ArenaGuard, GcStats, ObjectId};

use crate::value::*;

fn id_of<T>(rc: &Rc<T>) -> ObjectId {
    Rc::as_ptr(rc) as ObjectId
}

/// ObjectId of a GC-managed composite value, if it has one.
pub fn value_id(v: &Value) -> Option<ObjectId> {
    match v {
        Value::List(l) => Some(id_of(l)),
        Value::Map(m) => Some(id_of(m)),
        Value::Object(o) => Some(id_of(o)),
        Value::Function(f) => Some(id_of(f)),
        Value::Class(c) => Some(id_of(c)),
        Value::Module(m) => Some(id_of(m)),
        Value::Enum(e) => Some(id_of(e)),
        _ => None,
    }
}

// ----------------------------------------------------------------------
// Allocations
// ----------------------------------------------------------------------

struct EnvAlloc {
    weak: Weak<RefCell<Scope>>,
    id: ObjectId,
}

impl EnvAlloc {
    fn new(env: &Env) -> Self {
        Self {
            weak: Rc::downgrade(env),
            id: id_of(env),
        }
    }
}

impl Allocation for EnvAlloc {
    fn id(&self) -> ObjectId {
        self.id
    }
    fn strong_count(&self) -> usize {
        self.weak.strong_count()
    }
    fn trace(&self, edges: &mut Vec<ObjectId>) {
        if let Some(env) = self.weak.upgrade() {
            let env = env.borrow();
            for binding in env.vars.values() {
                if let Some(id) = value_id(&binding.value) {
                    edges.push(id);
                }
            }
            if let Some(parent) = &env.parent {
                edges.push(id_of(parent));
            }
        }
    }
    fn clear(&self) {
        if let Some(env) = self.weak.upgrade() {
            let mut env = env.borrow_mut();
            env.vars.clear();
            env.parent = None;
        }
    }
    fn kind(&self) -> &'static str {
        "env"
    }
}

struct ListAlloc {
    weak: Weak<RefCell<Vec<Value>>>,
    id: ObjectId,
}

impl ListAlloc {
    fn new(list: &Rc<RefCell<Vec<Value>>>) -> Self {
        Self {
            weak: Rc::downgrade(list),
            id: id_of(list),
        }
    }
}

impl Allocation for ListAlloc {
    fn id(&self) -> ObjectId {
        self.id
    }
    fn strong_count(&self) -> usize {
        self.weak.strong_count()
    }
    fn trace(&self, edges: &mut Vec<ObjectId>) {
        if let Some(list) = self.weak.upgrade() {
            for v in list.borrow().iter() {
                if let Some(id) = value_id(v) {
                    edges.push(id);
                }
            }
        }
    }
    fn clear(&self) {
        if let Some(list) = self.weak.upgrade() {
            list.borrow_mut().clear();
        }
    }
    fn kind(&self) -> &'static str {
        "list"
    }
}

struct MapAlloc {
    weak: Weak<RefCell<Vec<(String, Value)>>>,
    id: ObjectId,
}

impl MapAlloc {
    fn new(map: &Rc<RefCell<Vec<(String, Value)>>>) -> Self {
        Self {
            weak: Rc::downgrade(map),
            id: id_of(map),
        }
    }
}

impl Allocation for MapAlloc {
    fn id(&self) -> ObjectId {
        self.id
    }
    fn strong_count(&self) -> usize {
        self.weak.strong_count()
    }
    fn trace(&self, edges: &mut Vec<ObjectId>) {
        if let Some(map) = self.weak.upgrade() {
            for (_, v) in map.borrow().iter() {
                if let Some(id) = value_id(v) {
                    edges.push(id);
                }
            }
        }
    }
    fn clear(&self) {
        if let Some(map) = self.weak.upgrade() {
            map.borrow_mut().clear();
        }
    }
    fn kind(&self) -> &'static str {
        "map"
    }
}

struct ObjectAlloc {
    weak: Weak<RefCell<ObjectInstance>>,
    id: ObjectId,
}

impl ObjectAlloc {
    fn new(obj: &Rc<RefCell<ObjectInstance>>) -> Self {
        Self {
            weak: Rc::downgrade(obj),
            id: id_of(obj),
        }
    }
}

impl Allocation for ObjectAlloc {
    fn id(&self) -> ObjectId {
        self.id
    }
    fn strong_count(&self) -> usize {
        self.weak.strong_count()
    }
    fn trace(&self, edges: &mut Vec<ObjectId>) {
        if let Some(obj) = self.weak.upgrade() {
            let obj = obj.borrow();
            edges.push(id_of(&obj.class));
            for v in obj.fields.values() {
                if let Some(id) = value_id(v) {
                    edges.push(id);
                }
            }
        }
    }
    fn clear(&self) {
        if let Some(obj) = self.weak.upgrade() {
            obj.borrow_mut().fields.clear();
        }
    }
    fn kind(&self) -> &'static str {
        "object"
    }
}

struct FunctionAlloc {
    weak: Weak<FunctionValue>,
    id: ObjectId,
}

impl FunctionAlloc {
    fn new(f: &Rc<FunctionValue>) -> Self {
        Self {
            weak: Rc::downgrade(f),
            id: id_of(f),
        }
    }
}

impl Allocation for FunctionAlloc {
    fn id(&self) -> ObjectId {
        self.id
    }
    fn strong_count(&self) -> usize {
        self.weak.strong_count()
    }
    fn trace(&self, edges: &mut Vec<ObjectId>) {
        if let Some(f) = self.weak.upgrade() {
            edges.push(id_of(&f.closure));
        }
    }
    fn clear(&self) {
        // Immutable: no interior edges to clear.
    }
    fn kind(&self) -> &'static str {
        "function"
    }
}

struct ClassAlloc {
    weak: Weak<ClassValue>,
    id: ObjectId,
}

impl ClassAlloc {
    fn new(c: &Rc<ClassValue>) -> Self {
        Self {
            weak: Rc::downgrade(c),
            id: id_of(c),
        }
    }
}

impl Allocation for ClassAlloc {
    fn id(&self) -> ObjectId {
        self.id
    }
    fn strong_count(&self) -> usize {
        self.weak.strong_count()
    }
    fn trace(&self, edges: &mut Vec<ObjectId>) {
        if let Some(c) = self.weak.upgrade() {
            edges.push(id_of(&c.closure));
            if let Some(parent) = &c.parent {
                edges.push(id_of(parent));
            }
        }
    }
    fn clear(&self) {
        // Immutable: no interior edges to clear.
    }
    fn kind(&self) -> &'static str {
        "class"
    }
}

struct ModuleAlloc {
    weak: Weak<ModuleValue>,
    id: ObjectId,
}

impl ModuleAlloc {
    fn new(m: &Rc<ModuleValue>) -> Self {
        Self {
            weak: Rc::downgrade(m),
            id: id_of(m),
        }
    }
}

impl Allocation for ModuleAlloc {
    fn id(&self) -> ObjectId {
        self.id
    }
    fn strong_count(&self) -> usize {
        self.weak.strong_count()
    }
    fn trace(&self, edges: &mut Vec<ObjectId>) {
        if let Some(m) = self.weak.upgrade() {
            for v in m.exports.borrow().values() {
                if let Some(id) = value_id(v) {
                    edges.push(id);
                }
            }
            if let Some(env) = &*m.env.borrow() {
                edges.push(id_of(env));
            }
        }
    }
    fn clear(&self) {
        if let Some(m) = self.weak.upgrade() {
            m.exports.borrow_mut().clear();
            *m.env.borrow_mut() = None;
        }
    }
    fn kind(&self) -> &'static str {
        "module"
    }
}

// ----------------------------------------------------------------------
// Registration
// ----------------------------------------------------------------------

struct EnumAlloc {
    weak: Weak<EnumValue>,
    id: ObjectId,
}

impl EnumAlloc {
    fn new(e: &Rc<EnumValue>) -> Self {
        Self {
            weak: Rc::downgrade(e),
            id: id_of(e),
        }
    }
}

impl Allocation for EnumAlloc {
    fn id(&self) -> ObjectId {
        self.id
    }
    fn strong_count(&self) -> usize {
        self.weak.strong_count()
    }
    fn trace(&self, edges: &mut Vec<ObjectId>) {
        if let Some(e) = self.weak.upgrade() {
            for v in e.payload.iter() {
                if let Some(id) = value_id(v) {
                    edges.push(id);
                }
            }
        }
    }
    fn clear(&self) {
        // Immutable allocation: no interior edges to break on drop.
    }
    fn kind(&self) -> &'static str {
        "enum"
    }
}

/// Register a bare lexical environment.
pub fn register_env(env: &Env) {
    let _ = mynux_gc::register(Box::new(EnvAlloc::new(env)));
}

/// Register a composite value at its `Rc::new` allocation point.
pub fn register_value(v: &Value) {
    let allocated = match v {
        Value::List(l) => mynux_gc::register(Box::new(ListAlloc::new(l))),
        Value::Map(m) => mynux_gc::register(Box::new(MapAlloc::new(m))),
        Value::Object(o) => mynux_gc::register(Box::new(ObjectAlloc::new(o))),
        Value::Function(f) => mynux_gc::register(Box::new(FunctionAlloc::new(f))),
        Value::Class(c) => mynux_gc::register(Box::new(ClassAlloc::new(c))),
        Value::Module(m) => mynux_gc::register(Box::new(ModuleAlloc::new(m))),
        Value::Enum(e) => mynux_gc::register(Box::new(EnumAlloc::new(e))),
        _ => return,
    };
    let _ = allocated;
}

// ----------------------------------------------------------------------
// Thin wrappers over the GC arena
// ----------------------------------------------------------------------

pub fn enter_arena() -> ArenaGuard {
    mynux_gc::enter_arena()
}

pub fn run_collect(roots: &[ObjectId]) -> GcStats {
    mynux_gc::collect(roots)
}

pub fn should_collect() -> bool {
    mynux_gc::should_collect()
}

pub fn set_threshold(n: usize) {
    mynux_gc::set_allocation_threshold(n);
}

pub fn stats() -> Option<GcStats> {
    mynux_gc::stats()
}
