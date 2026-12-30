//! Cooperative async task / future primitives for the run backend (0.5 wave3).
//!
//! This module is the runtime foundation behind `async` / `await`; the parser
//! keywords and AST node (`Expr::Await`, `FunctionDef.is_async`) are owned by the
//! A frontend round.  The subsystem here is deliberately single-threaded and
//! cooperative: tasks are scheduled on an explicit ready queue, and an `await`
//! on a pending task parks the current task as a waiter instead of blocking the
//! interpreter thread.
//!
//! # Model
//!
//! * A [`AsyncTask`] is a unit of work identified by a numeric id.  Its state
//!   moves `Pending → Ready | Failed | Cancelled`; `Ready` carries a result
//!   [`Value`], `Failed` carries a [`RuntimeError`].
//! * A [`Value::Function`] / thunk body produced by the evaluator becomes the
//!   task's work; the async module itself only tracks state, dependencies and
//!   payloads.  When the evaluator later wires `spawn`, it evaluates the thunk
//!   and calls [`AsyncRuntime::complete`] / [`AsyncRuntime::fail`].
//! * Waiting is recorded as a waiter edge `(waiter → awaited task)`.  When a
//!   task becomes ready/failed/cancelled, its waiters are unblocked and placed
//!   back on the ready queue.
//!
//! # GC roots
//!
//! Task result payloads are managed values.  [`AsyncRuntime::root_values`] lists
//! every live payload so the runtime GC traces it alongside active environments
//! and cached modules; dropped futures release their payload through the task
//! table the same way other composite values do.
//!
//! # Step budget interaction
//!
//! The scheduler drains the ready queue cooperatively; each poll ticks the run
//! step budget (see [`crate::Runtime::check_step`]) so a busy async loop or a
//! never-resolving future cannot hang the process.

use std::collections::{HashMap, VecDeque};

use crate::error::RuntimeError;
use crate::value::Value;

/// Lifecycle state of an [`AsyncTask`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    /// Created, not yet completed or cancelled.
    Pending,
    /// Resolved with a result value.
    Ready,
    /// Resolved with an error; awaiting propagates that error.
    Failed,
    /// Explicitly cancelled before resolution.
    Cancelled,
}

/// One scheduled async task.
#[derive(Debug)]
pub struct AsyncTask {
    pub id: u64,
    pub state: TaskState,
    /// Result payload when [`TaskState::Ready`].
    pub value: Option<Value>,
    /// Failure when [`TaskState::Failed`].
    pub error: Option<RuntimeError>,
    /// Tasks parked on this one's completion.
    pub waiters: Vec<u64>,
    /// Values captured by the queued body (function closure, self value,
    /// argument values).  Kept as GC roots for the lifetime of the task.
    pub captured: Vec<Value>,
}

/// Outcome of polling an awaited task.
#[derive(Debug)]
pub enum Poll {
    /// Task resolved; carry the result value.
    Ready(Value),
    /// Task failed; carry the propagated error.
    Failed(RuntimeError),
    /// Task was cancelled before resolution.
    Cancelled(u64),
    /// Still pending; the current task is now parked as a waiter.
    Pending(u64),
}

/// Cooperative task table and ready queue.
#[derive(Debug, Default)]
pub struct AsyncRuntime {
    next_id: u64,
    tasks: HashMap<u64, AsyncTask>,
    ready: VecDeque<u64>,
}

impl AsyncRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a new pending task.  The optional immediate payload marks an
    /// already-resolved future (e.g. a value wrapped by `async`).
    pub fn spawn(&mut self, value: Option<Value>) -> u64 {
        self.spawn_with(value, Vec::new())
    }

    /// Create a pending task carrying captured values that must stay reachable
    /// as GC roots while the task is queued or parked.
    pub fn spawn_with(&mut self, value: Option<Value>, captured: Vec<Value>) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let (state, stored) = match value {
            Some(v) => (TaskState::Ready, Some(v)),
            None => (TaskState::Pending, None),
        };
        let task = AsyncTask {
            id,
            state,
            value: stored,
            error: None,
            waiters: Vec::new(),
            captured,
        };
        self.tasks.insert(id, task);
        if state == TaskState::Ready {
            self.ready.push_back(id);
        }
        id
    }

    /// Resolve a pending task with a result; wake its waiters.
    pub fn complete(&mut self, id: u64, value: Value) -> Result<(), RuntimeError> {
        let task = self.require_task(id)?;
        match task.state {
            TaskState::Pending => {
                task.state = TaskState::Ready;
                task.value = Some(value);
                self.wake_waiters(id);
                self.ready.push_back(id);
                Ok(())
            }
            TaskState::Ready => Err(RuntimeError::new(format!(
                "异步任务 {} 已完成，不能重复完成",
                id
            ))),
            TaskState::Failed => Err(RuntimeError::new(format!(
                "异步任务 {} 已失败，不能再次完成",
                id
            ))),
            TaskState::Cancelled => Err(RuntimeError::new(format!(
                "异步任务 {} 已取消，不能完成",
                id
            ))),
        }
    }

    /// Resolve a pending task with an error; wake its waiters.
    pub fn fail(&mut self, id: u64, err: RuntimeError) -> Result<(), RuntimeError> {
        let task = self.require_task(id)?;
        match task.state {
            TaskState::Pending => {
                task.state = TaskState::Failed;
                task.error = Some(err);
                self.wake_waiters(id);
                self.ready.push_back(id);
                Ok(())
            }
            other => Err(RuntimeError::new(format!(
                "异步任务 {} 状态为 {:?}，不能标记失败",
                id, other
            ))),
        }
    }

    /// Cancel a pending task; wake its waiters as cancelled.
    ///
    /// Strict internal primitive: cancelling a terminal task is a runtime
    /// error.  The language-facing lenient variant is [`AsyncRuntime::cancel_bool`].
    pub fn cancel(&mut self, id: u64) -> Result<(), RuntimeError> {
        let task = self.require_task(id)?;
        match task.state {
            TaskState::Pending => {
                task.state = TaskState::Cancelled;
                task.value = None;
                self.wake_waiters(id);
                Ok(())
            }
            other => Err(RuntimeError::new(format!(
                "异步任务 {} 状态为 {:?}，不能取消",
                id, other
            ))),
        }
    }

    /// Language-facing cancel: cancel a pending task, returning whether this
    /// call actually performed the transition.
    ///
    /// * `Pending` → `Cancelled`, wake waiters, return `true`.
    /// * `Ready` / `Failed` / `Cancelled` → left untouched, return `false`.
    /// * Unknown id → hard runtime error (same as the other primitives).
    ///
    /// The runtime additionally detaches the not-yet-scheduled body from the
    /// ready queue before this transition; see [`crate::Runtime::async_cancel_bool`].
    pub fn cancel_bool(&mut self, id: u64) -> Result<bool, RuntimeError> {
        let task = self.require_task(id)?;
        match task.state {
            TaskState::Pending => {
                task.state = TaskState::Cancelled;
                task.value = None;
                self.wake_waiters(id);
                Ok(true)
            }
            TaskState::Ready | TaskState::Failed | TaskState::Cancelled => Ok(false),
        }
    }

    /// Await a task from `current`.
    ///
    /// If the target is already resolved, return the [`Poll`] immediately.  If
    /// still pending, park `current` as a waiter of the target and return
    /// [`Poll::Pending`] so the scheduler drives other ready tasks before
    /// re-polling.
    pub fn await_task(&mut self, target: u64, current: Option<u64>) -> Result<Poll, RuntimeError> {
        let task = self.require_task(target)?;
        match task.state {
            TaskState::Ready => Ok(Poll::Ready(task.value.clone().unwrap_or(Value::Null))),
            TaskState::Failed => Ok(Poll::Failed(
                task.error
                    .clone()
                    .unwrap_or_else(|| RuntimeError::new("异步任务失败")),
            )),
            TaskState::Cancelled => Ok(Poll::Cancelled(target)),
            TaskState::Pending => {
                if let Some(cur) = current {
                    if cur != target && !task.waiters.contains(&cur) {
                        task.waiters.push(cur);
                    }
                }
                Ok(Poll::Pending(target))
            }
        }
    }

    /// Pop the next runnable task id from the ready queue, if any.
    pub fn poll_ready(&mut self) -> Option<u64> {
        self.ready.pop_front()
    }

    /// State of a task, for diagnostics / the evaluator.
    pub fn state(&self, id: u64) -> Option<TaskState> {
        self.tasks.get(&id).map(|t| t.state)
    }

    /// Result payload of a ready task (cloned, shallow for composite values).
    pub fn value_of(&self, id: u64) -> Option<Value> {
        self.tasks.get(&id).and_then(|t| t.value.clone())
    }

    /// Drop a future's task and release its payload; no-op if the id is gone.
    pub fn drop_future(&mut self, id: u64) {
        self.tasks.remove(&id);
        self.ready.retain(|&x| x != id);
    }

    /// All live result payloads and captured body values, exposed as GC roots
    /// for the runtime collector.
    pub fn root_values(&self) -> Vec<Value> {
        let mut out: Vec<Value> = Vec::new();
        for t in self.tasks.values() {
            if let Some(v) = &t.value {
                out.push(v.clone());
            }
            out.extend(t.captured.iter().cloned());
        }
        out
    }

    /// Number of tracked tasks (diagnostics / tests).
    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    /// Whether the task table is empty.
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    fn require_task(&mut self, id: u64) -> Result<&mut AsyncTask, RuntimeError> {
        self.tasks
            .get_mut(&id)
            .ok_or_else(|| RuntimeError::new(format!("异步任务 {} 不存在", id)))
    }

    fn wake_waiters(&mut self, id: u64) {
        let waiters = match self.tasks.get(&id) {
            Some(t) => t.waiters.clone(),
            None => return,
        };
        for w in waiters {
            if let Some(wt) = self.tasks.get(&w) {
                if wt.state == TaskState::Pending {
                    self.ready.push_back(w);
                }
            }
        }
        if let Some(t) = self.tasks.get_mut(&id) {
            t.waiters.clear();
        }
    }
}
