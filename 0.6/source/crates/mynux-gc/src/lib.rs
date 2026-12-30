//! Cycle collection support for Mynux's existing `Rc<RefCell<_>>` values.
//!
//! The registry stores weak, type-erased allocations. At an explicit safe point,
//! the owner supplies every live root object id. Marking follows managed edges;
//! sweeping clears outgoing edges of unreachable objects, which breaks cycles and
//! lets ordinary `Rc` release their allocations. No process-exit cleanup is used.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

pub type ObjectId = usize;
pub type ArenaId = u64;

static NEXT_ARENA: AtomicU64 = AtomicU64::new(1);

/// A concrete runtime allocation adapts its weak reference to this trait.
/// Implementations must only trace/clear managed edges, never allocate or collect.
pub trait Allocation {
    fn id(&self) -> ObjectId;
    fn strong_count(&self) -> usize;
    fn trace(&self, edges: &mut Vec<ObjectId>);
    fn clear(&self);
    fn kind(&self) -> &'static str;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GcStats {
    pub allocated_total: u64,
    pub collections: u64,
    pub live_before: usize,
    pub marked: usize,
    pub collected: usize,
    pub live_after: usize,
}

struct ArenaData {
    allocations: HashMap<ObjectId, Box<dyn Allocation>>,
    stats: GcStats,
    allocation_threshold: usize,
    allocations_since_gc: usize,
}

impl ArenaData {
    fn new() -> Self {
        Self {
            allocations: HashMap::new(),
            stats: GcStats::default(),
            allocation_threshold: 1024,
            allocations_since_gc: 0,
        }
    }
}

#[derive(Default)]
struct Registry {
    arenas: HashMap<ArenaId, ArenaData>,
}

thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::new(Registry::default());
    /// 当前线程绑定的 arena 标识；Cell 只读复制，安全点请求不再走 RefCell 借用。
    static CURRENT_ARENA: Cell<Option<ArenaId>> = const { Cell::new(None) };
    /// 已达阈值、请求回收的 arena 标识；O(1) 线程本地缓存。仅当它等于当前 arena
    /// 时 `should_collect()` 才为真，从而嵌套 arena 退出时不会误清/漏恢复外层请求。
    static COLLECTION_REQUESTED: Cell<Option<ArenaId>> = const { Cell::new(None) };
}

/// Pins a runtime arena to the current thread. Construct and drop it on the same
/// thread; the `Rc` marker deliberately prevents sending the guard across threads.
pub struct ArenaGuard {
    id: ArenaId,
    previous: Option<ArenaId>,
    previous_request: Option<ArenaId>,
    _not_send: PhantomData<Rc<()>>,
}

impl ArenaGuard {
    pub fn id(&self) -> ArenaId {
        self.id
    }
}

impl Drop for ArenaGuard {
    fn drop(&mut self) {
        CURRENT_ARENA.with(|current| current.set(self.previous));
        // 恢复外层 arena 挂起的回收请求；内层 arena 的请求随其析构丢弃。
        COLLECTION_REQUESTED.with(|request| request.set(self.previous_request));
    }
}

pub fn enter_arena() -> ArenaGuard {
    let id = NEXT_ARENA.fetch_add(1, Ordering::Relaxed);
    let previous = CURRENT_ARENA.with(|current| current.replace(Some(id)));
    // 新 arena 初始无回收请求；先暂存外层请求以便退出时恢复。
    let previous_request = COLLECTION_REQUESTED.with(|request| request.replace(None));
    REGISTRY.with(|registry| {
        registry
            .borrow_mut()
            .arenas
            .entry(id)
            .or_insert_with(ArenaData::new);
    });
    ArenaGuard {
        id,
        previous,
        previous_request,
        _not_send: PhantomData,
    }
}

pub fn current_arena() -> Option<ArenaId> {
    CURRENT_ARENA.with(|current| current.get())
}

/// Register a weak allocation in the active runtime arena. Returns false when a
/// value was allocated outside an instrumented runtime; such a value is not
/// falsely reported as garbage-collected.
pub fn register(allocation: Box<dyn Allocation>) -> bool {
    let Some(arena) = current_arena() else {
        return false;
    };
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        let data = registry.arenas.entry(arena).or_insert_with(ArenaData::new);
        let id = allocation.id();
        data.allocations.insert(id, allocation);
        data.stats.allocated_total += 1;
        data.allocations_since_gc += 1;
        if data.allocations_since_gc >= data.allocation_threshold {
            COLLECTION_REQUESTED.with(|request| request.set(Some(arena)));
        }
    });
    true
}

pub fn set_allocation_threshold(threshold: usize) {
    let Some(arena) = current_arena() else { return };
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        let Some(data) = registry.arenas.get_mut(&arena) else {
            return;
        };
        data.allocation_threshold = threshold.max(1);
        let requested = data.allocations_since_gc >= data.allocation_threshold;
        COLLECTION_REQUESTED.with(|request| {
            request.set(if requested { Some(arena) } else { None });
        });
    });
}

pub fn allocation_threshold() -> usize {
    with_arena(|data| data.allocation_threshold).unwrap_or(0)
}

pub fn should_collect() -> bool {
    // O(1): read the request flag first. It is `None` on the overwhelming
    // majority of statements, so the arena lookup is skipped entirely; reading
    // both thread-locals on every statement was a measurable share of the
    // tree-walk interpreter's per-step cost.
    let Some(requested) = COLLECTION_REQUESTED.with(|r| r.get()) else {
        return false;
    };
    matches!(current_arena(), Some(arena) if arena == requested)
}

pub fn stats() -> Option<GcStats> {
    with_arena(|data| {
        let mut stats = data.stats;
        stats.live_after = data
            .allocations
            .values()
            .filter(|a| a.strong_count() > 0)
            .count();
        stats
    })
}

pub fn allocation_count() -> usize {
    with_arena(|data| {
        data.allocations
            .values()
            .filter(|a| a.strong_count() > 0)
            .count()
    })
    .unwrap_or(0)
}

pub fn allocation_count_by_kind(kind: &str) -> usize {
    with_arena(|data| {
        data.allocations
            .values()
            .filter(|a| a.strong_count() > 0 && a.kind() == kind)
            .count()
    })
    .unwrap_or(0)
}

pub fn is_registered(id: ObjectId) -> bool {
    with_arena(|data| {
        data.allocations
            .get(&id)
            .map(|a| a.strong_count() > 0)
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

/// Mark/sweep at a safe point. The caller must ensure roots cover all values
/// reachable from interpreter frames, environments, module caches and VM stacks.
pub fn collect(roots: &[ObjectId]) -> GcStats {
    let Some(arena) = current_arena() else {
        return GcStats::default();
    };
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        let data = registry.arenas.entry(arena).or_insert_with(ArenaData::new);
        data.allocations
            .retain(|_, allocation| allocation.strong_count() > 0);
        data.stats.live_before = data.allocations.len();

        let mut marked = HashSet::new();
        let mut pending: Vec<ObjectId> = roots.iter().copied().collect();
        while let Some(id) = pending.pop() {
            if !marked.insert(id) {
                continue;
            }
            if let Some(allocation) = data.allocations.get(&id) {
                allocation.trace(&mut pending);
            }
        }
        data.stats.marked = marked.len();

        let unreachable: Vec<ObjectId> = data
            .allocations
            .keys()
            .copied()
            .filter(|id| !marked.contains(id))
            .collect();
        data.stats.collected = unreachable.len();
        for id in &unreachable {
            if let Some(allocation) = data.allocations.get(id) {
                allocation.clear();
            }
        }
        data.allocations
            .retain(|_, allocation| allocation.strong_count() > 0);
        data.stats.live_after = data.allocations.len();
        data.stats.collections += 1;
        data.allocations_since_gc = 0;
        // 回收完成后清掉本 arena 挂起的请求；若缓存指向别的 arena 则不动。
        COLLECTION_REQUESTED.with(|request| {
            if request.get() == Some(arena) {
                request.set(None);
            }
        });
        data.stats
    })
}

/// Remove dead weak entries without clearing any live value. This is bookkeeping,
/// not a substitute for cycle collection.
pub fn prune_dead() {
    with_arena_mut(|data| data.allocations.retain(|_, a| a.strong_count() > 0));
}

fn with_arena<R>(f: impl FnOnce(&ArenaData) -> R) -> Option<R> {
    let arena = current_arena()?;
    REGISTRY.with(|registry| {
        let registry = registry.borrow();
        registry.arenas.get(&arena).map(f)
    })
}

fn with_arena_mut<R>(f: impl FnOnce(&mut ArenaData) -> R) -> Option<R> {
    let arena = current_arena()?;
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        registry.arenas.get_mut(&arena).map(f)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Weak;

    type Node = Rc<RefCell<NodeData>>;

    #[derive(Default)]
    struct NodeData {
        edges: Vec<Node>,
        payload: i32,
    }

    struct NodeAllocation {
        weak: Weak<RefCell<NodeData>>,
        id: ObjectId,
    }

    impl NodeAllocation {
        fn new(node: &Node) -> Self {
            Self {
                weak: Rc::downgrade(node),
                id: Rc::as_ptr(node) as ObjectId,
            }
        }
    }

    impl Allocation for NodeAllocation {
        fn id(&self) -> ObjectId {
            self.id
        }
        fn strong_count(&self) -> usize {
            self.weak.strong_count()
        }
        fn trace(&self, edges: &mut Vec<ObjectId>) {
            if let Some(node) = self.weak.upgrade() {
                edges.extend(
                    node.borrow()
                        .edges
                        .iter()
                        .map(|n| Rc::as_ptr(n) as ObjectId),
                );
            }
        }
        fn clear(&self) {
            if let Some(node) = self.weak.upgrade() {
                node.borrow_mut().edges.clear();
            }
        }
        fn kind(&self) -> &'static str {
            "test-node"
        }
    }

    fn node(payload: i32) -> Node {
        let node = Rc::new(RefCell::new(NodeData {
            edges: Vec::new(),
            payload,
        }));
        assert!(register(Box::new(NodeAllocation::new(&node))));
        node
    }

    fn id(node: &Node) -> ObjectId {
        Rc::as_ptr(node) as ObjectId
    }

    #[test]
    fn unreachable_self_cycle_is_really_released() {
        let _arena = enter_arena();
        let node = node(1);
        let weak = Rc::downgrade(&node);
        node.borrow_mut().edges.push(node.clone());
        assert_eq!(Rc::strong_count(&node), 2);
        drop(node);
        let stats = collect(&[]);
        assert_eq!(stats.collected, 1);
        assert_eq!(stats.live_after, 0);
        assert!(
            weak.upgrade().is_none(),
            "clearing the cycle must release the Rc allocation"
        );
    }

    #[test]
    fn reachable_graph_survives_and_dies_after_root_removal() {
        let _arena = enter_arena();
        let root = node(1);
        let child = node(2);
        root.borrow_mut().edges.push(child.clone());
        child.borrow_mut().edges.push(root.clone());
        let weak = Rc::downgrade(&child);
        let stats = collect(&[id(&root)]);
        assert_eq!(stats.marked, 2);
        assert_eq!(stats.collected, 0);
        assert_eq!(child.borrow().payload, 2);
        drop(child);
        drop(root);
        let stats = collect(&[]);
        assert_eq!(stats.collected, 2);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn only_unreachable_components_are_cleared() {
        let _arena = enter_arena();
        let live = node(10);
        let garbage_a = node(20);
        let garbage_b = node(30);
        garbage_a.borrow_mut().edges.push(garbage_b.clone());
        garbage_b.borrow_mut().edges.push(garbage_a.clone());
        drop(garbage_a);
        drop(garbage_b);
        let stats = collect(&[id(&live)]);
        assert_eq!(stats.marked, 1);
        assert_eq!(stats.collected, 2);
        assert_eq!(live.borrow().payload, 10);
        assert_eq!(allocation_count_by_kind("test-node"), 1);
    }

    #[test]
    fn allocation_threshold_is_safe_point_only_a_request() {
        let _arena = enter_arena();
        set_allocation_threshold(2);
        assert_eq!(allocation_threshold(), 2);
        let _a = node(1);
        assert!(!should_collect());
        let _b = node(2);
        assert!(should_collect());
        assert_eq!(stats().unwrap().collections, 0);
    }

    #[test]
    fn nested_arenas_are_isolated() {
        let outer = enter_arena();
        let outer_node = node(1);
        let outer_id = outer.id();
        {
            let _inner = enter_arena();
            let _inner_node = node(2);
            assert_eq!(allocation_count(), 1);
            assert!(!is_registered(id(&outer_node)));
        }
        assert_eq!(current_arena(), Some(outer_id));
        assert!(is_registered(id(&outer_node)));
        assert_eq!(collect(&[id(&outer_node)]).marked, 1);
    }

    #[test]
    fn nested_arena_preserves_outer_pending_request() {
        let outer = enter_arena();
        set_allocation_threshold(2);
        let o1 = node(1); // 外层 since=1，尚未请求
        assert!(!should_collect());
        {
            let _inner = enter_arena();
            let _i1 = node(2); // 内层 since=1
            assert!(!should_collect());
        }
        // 内层退出后其请求被丢弃；外层计数与请求状态不得被内层覆盖。
        let o2 = node(3); // 外层 since=2，达到阈值
        assert!(should_collect());
        let stats = collect(&[id(&o1), id(&o2)]);
        assert_eq!(stats.collections, 1);
        assert!(!should_collect());
        drop(outer);
    }

    #[test]
    fn lower_threshold_recomputes_request_raise_clears_it() {
        let _arena = enter_arena();
        set_allocation_threshold(10);
        let n1 = node(1);
        let n2 = node(2);
        let n3 = node(3);
        assert!(!should_collect());
        // 阈值下调到已有计数之上，应立即置位请求。
        set_allocation_threshold(2);
        assert!(should_collect());
        // 阈值上调到计数之上，应清掉请求。
        set_allocation_threshold(100);
        assert!(!should_collect());
        drop(n1);
        drop(n2);
        drop(n3);
    }

    #[test]
    fn pressure_allocations_trigger_then_reset_after_collect() {
        let _arena = enter_arena();
        set_allocation_threshold(5);
        let mut roots = Vec::new();
        for k in 0..4 {
            let n = node(k);
            roots.push(n);
        }
        assert!(!should_collect());
        roots.push(node(5)); // 第 5 个，达到阈值
        assert!(should_collect());
        let root_ids: Vec<ObjectId> = roots.iter().map(|r| id(r)).collect();
        let stats = collect(&root_ids);
        assert_eq!(stats.collections, 1);
        assert!(!should_collect());
    }
}
