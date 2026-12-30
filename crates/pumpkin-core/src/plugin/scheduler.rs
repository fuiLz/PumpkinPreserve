//! Tick-based delayed and repeating task scheduler for plugins.
//!
//! Provides Paper/Bukkit-style synchronous server-tick scheduling (`run_task`,
//! `run_task_later`, `run_task_timer`) with cancellation handles, deterministic
//! same-tick FIFO ordering, re-entrancy safety, panic isolation, and automatic
//! cleanup when a plugin unloads.

use std::{
    cmp::Ordering,
    collections::{BinaryHeap, HashMap},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering as AtomicOrdering},
    },
};

use tracing::error;

use crate::server::Server;

/// Unique identifier for a scheduled plugin task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PluginTaskId(u64);

impl PluginTaskId {
    /// Returns the raw numeric identifier of this task.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

/// Handle returned when scheduling a task, allowing callers to inspect or cancel it.
#[derive(Debug, Clone)]
pub struct PluginTaskHandle {
    id: PluginTaskId,
    cancelled: Arc<AtomicBool>,
}

impl PluginTaskHandle {
    /// Returns the unique task identifier.
    #[must_use]
    pub const fn id(&self) -> PluginTaskId {
        self.id
    }

    /// Requests cancellation of this task.
    ///
    /// Returns `true` if this call transitioned the handle from active to cancelled.
    #[must_use]
    pub fn cancel(&self) -> bool {
        !self.cancelled.swap(true, AtomicOrdering::AcqRel)
    }

    /// Returns `true` if this task has been cancelled.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(AtomicOrdering::Acquire)
    }
}

type TaskCallback<Ctx> = Box<dyn FnMut(&Ctx) + Send + 'static>;

struct ScheduledTask<Ctx> {
    id: PluginTaskId,
    owner: Option<String>,
    period_ticks: Option<u64>,
    cancelled: Arc<AtomicBool>,
    callback: TaskCallback<Ctx>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HeapEntry {
    due_tick: u64,
    id: PluginTaskId,
}

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap ordering: earlier `due_tick` first, then smaller `id` (FIFO).
        other
            .due_tick
            .cmp(&self.due_tick)
            .then_with(|| other.id.cmp(&self.id))
    }
}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

struct SchedulerInner<Ctx> {
    tasks: HashMap<PluginTaskId, ScheduledTask<Ctx>>,
    /// Tasks currently popped for execution in `tick()`, tracked so re-entrant
    /// `cancel_task` / `cancel_plugin_tasks` calls cancel same-tick or self tasks too.
    in_flight: HashMap<PluginTaskId, (Option<String>, Arc<AtomicBool>)>,
    heap: BinaryHeap<HeapEntry>,
}

impl<Ctx> Default for SchedulerInner<Ctx> {
    fn default() -> Self {
        Self {
            tasks: HashMap::new(),
            in_flight: HashMap::new(),
            heap: BinaryHeap::new(),
        }
    }
}

/// Generic tick-driven synchronous scheduler.
///
/// The server uses [`PluginScheduler`] (`TickScheduler<Arc<Server>>`). Keeping the
/// context generic allows deterministic unit tests without constructing a full server.
pub struct TickScheduler<Ctx> {
    next_id: AtomicU64,
    current_tick: AtomicU64,
    active_count: AtomicUsize,
    inner: Mutex<SchedulerInner<Ctx>>,
}

impl<Ctx> Default for TickScheduler<Ctx> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Ctx> TickScheduler<Ctx> {
    /// Creates an empty tick scheduler starting at tick 0.
    #[must_use]
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            current_tick: AtomicU64::new(0),
            active_count: AtomicUsize::new(0),
            inner: Mutex::new(SchedulerInner::default()),
        }
    }

    /// Schedules a one-shot task to run on the next server tick.
    pub fn run_task<F>(&self, owner: Option<String>, callback: F) -> PluginTaskHandle
    where
        F: FnMut(&Ctx) + Send + 'static,
    {
        self.schedule_internal(owner, 1, None, callback)
    }

    /// Schedules a one-shot task to run after `delay_ticks` server ticks.
    ///
    /// A delay of `0` runs on the very next [`tick`](Self::tick) call.
    pub fn run_task_later<F>(
        &self,
        owner: Option<String>,
        delay_ticks: u64,
        callback: F,
    ) -> PluginTaskHandle
    where
        F: FnMut(&Ctx) + Send + 'static,
    {
        self.schedule_internal(owner, delay_ticks, None, callback)
    }

    /// Schedules a repeating task that runs after `delay_ticks` and repeats every
    /// `period_ticks.max(1)` ticks until cancelled.
    pub fn run_task_timer<F>(
        &self,
        owner: Option<String>,
        delay_ticks: u64,
        period_ticks: u64,
        callback: F,
    ) -> PluginTaskHandle
    where
        F: FnMut(&Ctx) + Send + 'static,
    {
        self.schedule_internal(owner, delay_ticks, Some(period_ticks.max(1)), callback)
    }

    fn schedule_internal<F>(
        &self,
        owner: Option<String>,
        delay_ticks: u64,
        period_ticks: Option<u64>,
        callback: F,
    ) -> PluginTaskHandle
    where
        F: FnMut(&Ctx) + Send + 'static,
    {
        let id = PluginTaskId(self.next_id.fetch_add(1, AtomicOrdering::Relaxed));
        let cancelled = Arc::new(AtomicBool::new(false));
        let handle = PluginTaskHandle {
            id,
            cancelled: Arc::clone(&cancelled),
        };

        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let due_tick = self
            .current_tick
            .load(AtomicOrdering::Acquire)
            .saturating_add(delay_ticks.max(1));
        inner.tasks.insert(
            id,
            ScheduledTask {
                id,
                owner,
                period_ticks,
                cancelled,
                callback: Box::new(callback),
            },
        );
        inner.heap.push(HeapEntry { due_tick, id });
        self.active_count
            .store(inner.tasks.len(), AtomicOrdering::Release);
        handle
    }

    /// Cancels a scheduled task by its ID regardless of owner.
    ///
    /// Returns `true` if the task existed and was not already cancelled.
    pub fn cancel_task(&self, id: PluginTaskId) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(task) = inner.tasks.remove(&id) {
            let was_active = !task.cancelled.swap(true, AtomicOrdering::AcqRel);
            self.active_count
                .store(inner.tasks.len(), AtomicOrdering::Release);
            was_active
        } else if let Some((_, cancelled)) = inner.in_flight.get(&id) {
            !cancelled.swap(true, AtomicOrdering::AcqRel)
        } else {
            false
        }
    }

    /// Cancels a scheduled task by ID only if it is owned by `plugin_name`.
    ///
    /// Returns `true` if a matching active task was cancelled.
    pub fn cancel_plugin_task(&self, plugin_name: &str, id: PluginTaskId) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(task) = inner.tasks.get(&id) {
            if task.owner.as_deref() != Some(plugin_name) {
                return false;
            }
            if let Some(task) = inner.tasks.remove(&id) {
                let was_active = !task.cancelled.swap(true, AtomicOrdering::AcqRel);
                self.active_count
                    .store(inner.tasks.len(), AtomicOrdering::Release);
                return was_active;
            }
        } else if let Some((owner, cancelled)) = inner.in_flight.get(&id) {
            if owner.as_deref() != Some(plugin_name) {
                return false;
            }
            return !cancelled.swap(true, AtomicOrdering::AcqRel);
        }
        false
    }

    /// Cancels all scheduled tasks owned by `plugin_name`.
    ///
    /// Returns the number of cancelled tasks.
    pub fn cancel_plugin_tasks(&self, plugin_name: &str) -> usize {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut cancelled_count = 0usize;
        inner.tasks.retain(|_, task| {
            if task.owner.as_deref() == Some(plugin_name) {
                if !task.cancelled.swap(true, AtomicOrdering::AcqRel) {
                    cancelled_count += 1;
                }
                false
            } else {
                true
            }
        });
        for (owner, cancelled) in inner.in_flight.values() {
            if owner.as_deref() == Some(plugin_name)
                && !cancelled.swap(true, AtomicOrdering::AcqRel)
            {
                cancelled_count += 1;
            }
        }
        self.active_count
            .store(inner.tasks.len(), AtomicOrdering::Release);
        cancelled_count
    }

    /// Returns `true` if `plugin_name` currently has any callback executing in `tick()`.
    #[must_use]
    pub fn has_in_flight_tasks(&self, plugin_name: &str) -> bool {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner
            .in_flight
            .values()
            .any(|(owner, _)| owner.as_deref() == Some(plugin_name))
    }

    /// Returns `true` if the task is currently pending and not cancelled.
    #[must_use]
    pub fn is_scheduled(&self, id: PluginTaskId) -> bool {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner
            .tasks
            .get(&id)
            .is_some_and(|task| !task.cancelled.load(AtomicOrdering::Acquire))
    }

    /// Returns the number of tasks currently queued in the scheduler.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.active_count.load(AtomicOrdering::Acquire)
    }

    /// Returns the current scheduler tick counter.
    #[must_use]
    pub fn current_tick(&self) -> u64 {
        self.current_tick.load(AtomicOrdering::Acquire)
    }

    /// Advances the scheduler by one tick and executes all due tasks synchronously.
    ///
    /// Locks are released before invoking any callback so tasks can safely schedule
    /// new tasks or cancel existing ones without deadlocking. Panics inside callbacks
    /// are caught and logged so they never crash the server tick loop.
    pub fn tick(&self, ctx: &Ctx) {
        let now = self
            .current_tick
            .fetch_add(1, AtomicOrdering::AcqRel)
            .saturating_add(1);

        // Fast path: avoid acquiring the mutex on every server tick when no tasks exist.
        if self.active_count.load(AtomicOrdering::Acquire) == 0 {
            return;
        }

        let due_tasks = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let mut due = Vec::new();

            while let Some(top) = inner.heap.peek().copied() {
                if top.due_tick > now {
                    break;
                }
                inner.heap.pop();
                if let Some(task) = inner.tasks.remove(&top.id)
                    && !task.cancelled.load(AtomicOrdering::Acquire)
                {
                    inner
                        .in_flight
                        .insert(task.id, (task.owner.clone(), Arc::clone(&task.cancelled)));
                    due.push(task);
                }
            }

            self.active_count
                .store(inner.tasks.len(), AtomicOrdering::Release);
            due
        };

        if due_tasks.is_empty() {
            return;
        }

        let mut reschedule = Vec::new();
        for mut task in due_tasks {
            if task.cancelled.load(AtomicOrdering::Acquire) {
                continue;
            }
            let result = catch_unwind(AssertUnwindSafe(|| {
                (task.callback)(ctx);
            }));
            if result.is_err() {
                let owner = task.owner.as_deref().unwrap_or("<anonymous>");
                error!(
                    "Plugin task {} (owner: {}) panicked during tick {}",
                    task.id.as_u64(),
                    owner,
                    now
                );
                task.cancelled.store(true, AtomicOrdering::Release);
                continue;
            }

            if let Some(period) = task.period_ticks
                && !task.cancelled.load(AtomicOrdering::Acquire)
            {
                reschedule.push((now.saturating_add(period), task));
            }
        }

        {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.in_flight.clear();
            for (next_due, task) in reschedule {
                if task.cancelled.load(AtomicOrdering::Acquire) {
                    continue;
                }
                let id = task.id;
                inner.tasks.insert(id, task);
                inner.heap.push(HeapEntry {
                    due_tick: next_due,
                    id,
                });
            }
            self.active_count
                .store(inner.tasks.len(), AtomicOrdering::Release);
        }
    }
}

/// Server-bound tick scheduler used by [`PluginManager`](super::PluginManager).
pub type PluginScheduler = TickScheduler<Arc<Server>>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn delayed_one_shot_and_repeating_timer_exact_tick_timing() {
        let scheduler = TickScheduler::<()>::new();
        let log: Arc<Mutex<Vec<(&'static str, u64)>>> = Arc::new(Mutex::new(Vec::new()));

        let log_zero = Arc::clone(&log);
        let tick_zero = Arc::new(AtomicU64::new(0));
        let tick_zero_cb = Arc::clone(&tick_zero);
        scheduler.run_task_later(Some("p1".to_string()), 0, move |()| {
            let t = tick_zero_cb.load(AtomicOrdering::Acquire);
            log_zero.lock().unwrap().push(("delay0", t));
        });

        let log_three = Arc::clone(&log);
        let tick_three = Arc::clone(&tick_zero);
        scheduler.run_task_later(Some("p1".to_string()), 3, move |()| {
            let t = tick_three.load(AtomicOrdering::Acquire);
            log_three.lock().unwrap().push(("delay3", t));
        });

        let log_timer = Arc::clone(&log);
        let tick_timer = Arc::clone(&tick_zero);
        let timer_handle = scheduler.run_task_timer(Some("p1".to_string()), 2, 3, move |()| {
            let t = tick_timer.load(AtomicOrdering::Acquire);
            log_timer.lock().unwrap().push(("timer", t));
        });

        for t in 1..=9 {
            tick_zero.store(t, AtomicOrdering::Release);
            scheduler.tick(&());
        }

        assert!(timer_handle.cancel());
        tick_zero.store(10, AtomicOrdering::Release);
        scheduler.tick(&());

        let entries = log.lock().unwrap().clone();
        assert_eq!(
            entries,
            vec![
                ("delay0", 1),
                ("timer", 2),
                ("delay3", 3),
                ("timer", 5),
                ("timer", 8),
            ]
        );
    }

    #[test]
    fn cancellation_before_execution_and_self_cancellation_inside_callback() {
        let scheduler = Arc::new(TickScheduler::<()>::new());
        let cancelled_ran = Arc::new(AtomicBool::new(false));
        let cancelled_ran_cb = Arc::clone(&cancelled_ran);

        let handle = scheduler.run_task_later(Some("p1".to_string()), 2, move |()| {
            cancelled_ran_cb.store(true, AtomicOrdering::Release);
        });
        assert!(scheduler.is_scheduled(handle.id()));
        assert!(scheduler.cancel_task(handle.id()));
        assert!(!scheduler.is_scheduled(handle.id()));
        assert!(!scheduler.cancel_task(handle.id()));

        let runs = Arc::new(AtomicUsize::new(0));
        let runs_cb = Arc::clone(&runs);
        let self_handle_slot: Arc<Mutex<Option<PluginTaskHandle>>> = Arc::new(Mutex::new(None));
        let self_handle_cb = Arc::clone(&self_handle_slot);
        let h_timer = scheduler.run_task_timer(Some("p1".to_string()), 1, 1, move |()| {
            let n = runs_cb.fetch_add(1, AtomicOrdering::AcqRel) + 1;
            if n == 2
                && let Some(h) = self_handle_cb.lock().unwrap().as_ref()
            {
                let _ = h.cancel();
            }
        });
        *self_handle_slot.lock().unwrap() = Some(h_timer);

        let runs_by_id = Arc::new(AtomicUsize::new(0));
        let runs_by_id_cb = Arc::clone(&runs_by_id);
        let id_slot: Arc<Mutex<Option<PluginTaskId>>> = Arc::new(Mutex::new(None));
        let id_slot_cb = Arc::clone(&id_slot);
        let sched_cb = Arc::clone(&scheduler);
        let h_timer2 = scheduler.run_task_timer(Some("p2".to_string()), 1, 1, move |()| {
            let n = runs_by_id_cb.fetch_add(1, AtomicOrdering::AcqRel) + 1;
            if n == 2
                && let Some(id) = *id_slot_cb.lock().unwrap()
            {
                sched_cb.cancel_task(id);
            }
        });
        *id_slot.lock().unwrap() = Some(h_timer2.id());

        for _ in 0..6 {
            scheduler.tick(&());
        }

        assert!(!cancelled_ran.load(AtomicOrdering::Acquire));
        assert_eq!(runs.load(AtomicOrdering::Acquire), 2);
        assert_eq!(runs_by_id.load(AtomicOrdering::Acquire), 2);
        assert_eq!(scheduler.pending_count(), 0);
    }

    #[test]
    fn same_tick_tasks_execute_in_deterministic_fifo_order() {
        let scheduler = TickScheduler::<()>::new();
        let order = Arc::new(Mutex::new(Vec::new()));

        for idx in 0..10 {
            let order_cb = Arc::clone(&order);
            scheduler.run_task_later(None, 2, move |()| {
                order_cb.lock().unwrap().push(idx);
            });
        }

        scheduler.tick(&());
        assert!(order.lock().unwrap().is_empty());
        scheduler.tick(&());
        assert_eq!(*order.lock().unwrap(), (0..10).collect::<Vec<_>>());
    }

    #[test]
    fn reentrancy_schedule_and_cancel_inside_callback_without_deadlock() {
        let scheduler = Arc::new(TickScheduler::<()>::new());
        let events = Arc::new(Mutex::new(Vec::new()));

        let events_future = Arc::clone(&events);
        let future_victim = scheduler.run_task_later(Some("v".to_string()), 3, move |()| {
            events_future.lock().unwrap().push("future_victim");
        });

        let same_tick_victim_id: Arc<Mutex<Option<PluginTaskId>>> = Arc::new(Mutex::new(None));
        let same_tick_victim_id_cb = Arc::clone(&same_tick_victim_id);

        let sched_cb = Arc::clone(&scheduler);
        let events_actor = Arc::clone(&events);
        scheduler.run_task(Some("actor".to_string()), move |()| {
            events_actor.lock().unwrap().push("actor");
            assert!(sched_cb.cancel_task(future_victim.id()));
            if let Some(id) = *same_tick_victim_id_cb.lock().unwrap() {
                assert!(sched_cb.cancel_task(id));
            }
            let events_spawned = Arc::clone(&events_actor);
            sched_cb.run_task_later(Some("actor".to_string()), 1, move |()| {
                events_spawned.lock().unwrap().push("spawned_reentrant");
            });
        });

        let events_same = Arc::clone(&events);
        let same_victim = scheduler.run_task(Some("v".to_string()), move |()| {
            events_same.lock().unwrap().push("same_tick_victim");
        });
        *same_tick_victim_id.lock().unwrap() = Some(same_victim.id());

        for _ in 0..4 {
            scheduler.tick(&());
        }

        assert_eq!(*events.lock().unwrap(), vec!["actor", "spawned_reentrant"]);
    }

    #[test]
    fn panic_isolation_cancels_panicking_task_and_runs_subsequent_tasks() {
        let scheduler = TickScheduler::<()>::new();
        let panic_attempts = Arc::new(AtomicUsize::new(0));
        let panic_attempts_cb = Arc::clone(&panic_attempts);
        let survivor_runs = Arc::new(AtomicUsize::new(0));
        let survivor_runs_cb = Arc::clone(&survivor_runs);

        let panicker = scheduler.run_task_timer(Some("buggy".to_string()), 1, 1, move |()| {
            panic_attempts_cb.fetch_add(1, AtomicOrdering::AcqRel);
            panic!("simulated plugin bug");
        });

        scheduler.run_task(Some("healthy".to_string()), move |()| {
            survivor_runs_cb.fetch_add(1, AtomicOrdering::AcqRel);
        });

        scheduler.tick(&());
        scheduler.tick(&());
        scheduler.tick(&());

        assert!(panicker.is_cancelled());
        assert_eq!(panic_attempts.load(AtomicOrdering::Acquire), 1);
        assert_eq!(survivor_runs.load(AtomicOrdering::Acquire), 1);
        assert_eq!(scheduler.pending_count(), 0);
    }

    #[test]
    fn cancel_plugin_tasks_only_cancels_matching_owner() {
        let scheduler = TickScheduler::<()>::new();
        let executed = Arc::new(Mutex::new(Vec::new()));

        let ex_a1 = Arc::clone(&executed);
        scheduler.run_task_later(Some("alpha".to_string()), 2, move |()| {
            ex_a1.lock().unwrap().push("alpha1");
        });
        let ex_a2 = Arc::clone(&executed);
        scheduler.run_task_timer(Some("alpha".to_string()), 1, 1, move |()| {
            ex_a2.lock().unwrap().push("alpha2");
        });
        let ex_b = Arc::clone(&executed);
        scheduler.run_task_later(Some("beta".to_string()), 2, move |()| {
            ex_b.lock().unwrap().push("beta");
        });
        let ex_anon = Arc::clone(&executed);
        scheduler.run_task_later(None, 2, move |()| {
            ex_anon.lock().unwrap().push("anon");
        });

        assert_eq!(scheduler.cancel_plugin_tasks("alpha"), 2);
        assert_eq!(scheduler.pending_count(), 2);

        scheduler.tick(&());
        scheduler.tick(&());

        assert_eq!(*executed.lock().unwrap(), vec!["beta", "anon"]);
    }

    #[test]
    fn current_tick_advances_when_idle_and_delayed_tasks_run_at_expected_tick() {
        let scheduler = TickScheduler::<()>::new();
        for _ in 0..5 {
            scheduler.tick(&());
        }
        assert_eq!(scheduler.current_tick(), 5);

        let ran_at = Arc::new(AtomicU64::new(0));
        let ran_at_cb = Arc::clone(&ran_at);
        let sched_tick = Arc::new(AtomicU64::new(5));
        let sched_tick_cb = Arc::clone(&sched_tick);
        scheduler.run_task_later(Some("p1".to_string()), 3, move |()| {
            ran_at_cb.store(sched_tick_cb.load(AtomicOrdering::Acquire), AtomicOrdering::Release);
        });

        for t in 6..=8 {
            sched_tick.store(t, AtomicOrdering::Release);
            scheduler.tick(&());
        }
        assert_eq!(scheduler.current_tick(), 8);
        assert_eq!(ran_at.load(AtomicOrdering::Acquire), 8);
    }

    #[test]
    fn cancel_plugin_task_enforces_owner_for_pending_and_in_flight_tasks() {
        let scheduler = Arc::new(TickScheduler::<()>::new());
        let handle_a = scheduler.run_task_later(Some("alpha".to_string()), 5, |()| {});
        assert!(!scheduler.cancel_plugin_task("beta", handle_a.id()));
        assert!(scheduler.is_scheduled(handle_a.id()));
        assert!(scheduler.cancel_plugin_task("alpha", handle_a.id()));
        assert!(!scheduler.is_scheduled(handle_a.id()));

        let in_flight_victim_id: Arc<Mutex<Option<PluginTaskId>>> = Arc::new(Mutex::new(None));
        let victim_id_cb = Arc::clone(&in_flight_victim_id);
        let sched_cb = Arc::clone(&scheduler);
        let victim_ran = Arc::new(AtomicBool::new(false));
        let victim_ran_cb = Arc::clone(&victim_ran);

        scheduler.run_task(Some("attacker".to_string()), move |()| {
            if let Some(id) = *victim_id_cb.lock().unwrap() {
                assert!(!sched_cb.cancel_plugin_task("attacker", id));
            }
        });
        let victim = scheduler.run_task(Some("victim".to_string()), move |()| {
            victim_ran_cb.store(true, AtomicOrdering::Release);
        });
        *in_flight_victim_id.lock().unwrap() = Some(victim.id());

        scheduler.tick(&());
        assert!(victim_ran.load(AtomicOrdering::Acquire));
    }
}
