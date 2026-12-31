use pumpkin_core::server::Server;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use time::OffsetDateTime;
use tracing::{info, warn};

const TASKS_FILE: &str = "panel_tasks.toml";
const MAX_TASK_ID_LEN: usize = 128;

pub const COMMAND_TASK_TIMEOUT: Duration = Duration::from_secs(30);
pub const BACKUP_SAVE_TIMEOUT: Duration = Duration::from_secs(60);
pub const BACKUP_ARCHIVE_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "snake_case")]
pub enum TaskAction {
    Save,
    Backup,
    Broadcast,
    Command,
    Restart,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ScheduledTask {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub action: TaskAction,
    #[serde(default)]
    pub payload: String,
    /// Run every N minutes (when > 0).
    #[serde(default)]
    pub interval_minutes: u64,
    /// Run daily at `HH:MM` UTC (optional, used when `interval_minutes == 0`).
    #[serde(default)]
    pub daily_hhmm: String,
    #[serde(default)]
    pub last_run_unix: u64,
}

#[derive(Serialize, Deserialize, Default)]
struct TasksFile {
    #[serde(default)]
    tasks: Vec<ScheduledTask>,
}

/// RAII single-flight guard ensuring a scheduled task cannot re-enter while an earlier
/// invocation of the same task ID is still running.
pub struct InFlightGuard {
    in_flight: Arc<Mutex<HashSet<String>>>,
    task_id: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut guard = self
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(&self.task_id);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum TaskExecutionStatus {
    Completed,
    SkippedAlreadyRunning,
    TimedOut,
    Failed(String),
}

pub struct TaskScheduler {
    root: PathBuf,
    backup_dir: String,
    max_backups: usize,
    world_name: String,
    tasks: Mutex<Vec<ScheduledTask>>,
    in_flight: Arc<Mutex<HashSet<String>>>,
    loop_started: AtomicBool,
}

impl TaskScheduler {
    #[must_use]
    pub fn load(
        root: PathBuf,
        backup_dir: String,
        max_backups: usize,
        world_name: String,
    ) -> Arc<Self> {
        let tasks = read_tasks_file(&root);
        Arc::new(Self {
            root,
            backup_dir,
            max_backups,
            world_name,
            tasks: Mutex::new(tasks),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            loop_started: AtomicBool::new(false),
        })
    }

    #[must_use]
    pub fn list(&self) -> Vec<ScheduledTask> {
        self.tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Attempts to claim single-flight execution ownership for `task_id`.
    /// Returns `None` if an execution of `task_id` is already in progress.
    #[must_use]
    pub fn try_acquire_in_flight(&self, task_id: &str) -> Option<InFlightGuard> {
        let mut guard = self
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(task_id.to_string()).then(|| InFlightGuard {
            in_flight: Arc::clone(&self.in_flight),
            task_id: task_id.to_string(),
        })
    }

    #[must_use]
    pub fn is_task_running(&self, task_id: &str) -> bool {
        self.in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(task_id)
    }

    /// Executes an async task operation under a single-flight guard and a hard timeout.
    pub async fn run_guarded_with_timeout<F, Fut>(
        &self,
        task_id: &str,
        timeout: Duration,
        op: F,
    ) -> TaskExecutionStatus
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<(), String>>,
    {
        let Some(_guard) = self.try_acquire_in_flight(task_id) else {
            return TaskExecutionStatus::SkippedAlreadyRunning;
        };
        match tokio::time::timeout(timeout, op()).await {
            Ok(Ok(())) => TaskExecutionStatus::Completed,
            Ok(Err(err)) => TaskExecutionStatus::Failed(err),
            Err(_) => TaskExecutionStatus::TimedOut,
        }
    }

    pub fn upsert(&self, mut task: ScheduledTask) -> Result<Vec<ScheduledTask>, String> {
        let trimmed_id = task.id.trim();
        if trimmed_id.is_empty() {
            return Err("Task id cannot be empty".to_string());
        }
        if trimmed_id.len() > MAX_TASK_ID_LEN || trimmed_id.chars().any(char::is_control) {
            return Err("Task id is invalid or too long".to_string());
        }
        if task.interval_minutes == 0
            && !task.daily_hhmm.is_empty()
            && !is_valid_daily_hhmm(&task.daily_hhmm)
        {
            return Err("daily_hhmm must be in HH:MM format (00:00..=23:59)".to_string());
        }
        if task.interval_minutes > 0 && task.last_run_unix == 0 {
            task.last_run_unix =
                u64::try_from(OffsetDateTime::now_utc().unix_timestamp()).unwrap_or(0);
        }
        let mut guard = self
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.iter_mut().find(|t| t.id == task.id) {
            *existing = task;
        } else {
            guard.push(task);
        }
        let snapshot = guard.clone();
        drop(guard);
        write_tasks_file(&self.root, &snapshot)?;
        Ok(snapshot)
    }

    pub fn delete(&self, id: &str) -> Result<Vec<ScheduledTask>, String> {
        if id.trim().is_empty() {
            return Err("Task id cannot be empty".to_string());
        }
        let mut guard = self
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|t| t.id != id);
        let snapshot = guard.clone();
        drop(guard);
        write_tasks_file(&self.root, &snapshot)?;
        Ok(snapshot)
    }

    pub fn spawn_loop(self: &Arc<Self>, server: Arc<Server>) {
        if self
            .loop_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            warn!("Panel task scheduler loop is already running; ignoring duplicate start");
            return;
        }
        let scheduler = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(30));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Consume the immediate t=0 tick so tasks don't fire at server boot instant.
            interval.tick().await;
            loop {
                tokio::select! {
                    _ = interval.tick() => {
                        scheduler.run_due_tasks(&server).await;
                    }
                    () = pumpkin_core::STOP_INTERRUPT.cancelled() => {
                        break;
                    }
                }
            }
            scheduler.loop_started.store(false, Ordering::Release);
        });
    }

    fn collect_due_tasks(&self, now: OffsetDateTime) -> (Vec<ScheduledTask>, Option<Vec<ScheduledTask>>) {
        let now_unix = u64::try_from(now.unix_timestamp()).unwrap_or(0);
        let now_hhmm = format!("{:02}:{:02}", now.hour(), now.minute());

        // Snapshot currently running IDs first; never hold two mutexes simultaneously.
        let running_ids: HashSet<String> = self
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        let mut guard = self
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut triggered = Vec::new();
        for task in guard.iter_mut() {
            if !task.enabled {
                continue;
            }
            let is_due = if task.interval_minutes > 0 {
                now_unix.saturating_sub(task.last_run_unix)
                    >= task.interval_minutes.saturating_mul(60)
            } else if !task.daily_hhmm.is_empty() {
                task.daily_hhmm == now_hhmm
                    && now_unix.saturating_sub(task.last_run_unix) >= 120
            } else {
                false
            };
            if is_due {
                if running_ids.contains(&task.id) {
                    warn!(
                        "Skipping scheduled task '{}' ({}) because a previous run is still in progress",
                        task.name, task.id
                    );
                    continue;
                }
                task.last_run_unix = now_unix;
                triggered.push(task.clone());
            }
        }
        let snapshot = (!triggered.is_empty()).then(|| guard.clone());
        (triggered, snapshot)
    }

    async fn run_due_tasks(&self, server: &Arc<Server>) {
        let (due, snapshot_to_save) = self.collect_due_tasks(OffsetDateTime::now_utc());

        if let Some(snapshot) = snapshot_to_save
            && let Err(err) = write_tasks_file(&self.root, &snapshot)
        {
            warn!("Failed to persist scheduled task timestamps: {err}");
        }

        for task in due {
            self.execute_task(server, task).await;
        }
    }

    async fn execute_task(&self, server: &Arc<Server>, task: ScheduledTask) {
        info!("Panel scheduler executing task '{}'", task.name);
        match task.action {
            TaskAction::Save => {
                let status = self
                    .run_guarded_with_timeout(&task.id, COMMAND_TASK_TIMEOUT, || async {
                        pumpkin_core::execute_console_command(server, "save-all".to_string()).await;
                        Ok(())
                    })
                    .await;
                log_task_status(&task.name, status);
            }
            TaskAction::Backup => {
                let Some(in_flight_guard) = self.try_acquire_in_flight(&task.id) else {
                    warn!(
                        "Skipping scheduled backup '{}' because a previous backup is still in flight",
                        task.name
                    );
                    return;
                };
                match tokio::time::timeout(BACKUP_SAVE_TIMEOUT, server.save_all()).await {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        warn!("Scheduled backup aborted because save_all failed: {err}");
                        return;
                    }
                    Err(_) => {
                        warn!(
                            "Scheduled backup '{}' aborted: save_all timed out after {}s",
                            task.name,
                            BACKUP_SAVE_TIMEOUT.as_secs()
                        );
                        return;
                    }
                }
                let root = self.root.clone();
                let world_name = self.world_name.clone();
                let backup_dir = self.backup_dir.clone();
                let max_backups = self.max_backups;
                // Move the single-flight guard into the blocking task so even if the scheduler
                // timeout fires, no second backup can overlap until the archive thread finishes.
                let join = tokio::task::spawn_blocking(move || {
                    let _guard = in_flight_guard;
                    crate::backup::create_world_backup(&root, &world_name, &backup_dir, max_backups)
                });
                match tokio::time::timeout(BACKUP_ARCHIVE_TIMEOUT, join).await {
                    Ok(Ok(Ok(entry))) => info!("Scheduled backup created: {}", entry.name),
                    Ok(Ok(Err(err))) => warn!("Scheduled backup failed: {err}"),
                    Ok(Err(err)) => warn!("Scheduled backup task failed: {err}"),
                    Err(_) => warn!(
                        "Scheduled backup '{}' exceeded {}s timeout; scheduler continuing while archive finishes in background",
                        task.name,
                        BACKUP_ARCHIVE_TIMEOUT.as_secs()
                    ),
                }
            }
            TaskAction::Broadcast => {
                if task.payload.trim().is_empty() {
                    return;
                }
                let cmd = format!("say {}", task.payload);
                let status = self
                    .run_guarded_with_timeout(&task.id, COMMAND_TASK_TIMEOUT, || async {
                        pumpkin_core::execute_console_command(server, cmd).await;
                        Ok(())
                    })
                    .await;
                log_task_status(&task.name, status);
            }
            TaskAction::Command => {
                if task.payload.trim().is_empty() {
                    return;
                }
                let cmd = task.payload;
                let status = self
                    .run_guarded_with_timeout(&task.id, COMMAND_TASK_TIMEOUT, || async {
                        pumpkin_core::execute_console_command(server, cmd).await;
                        Ok(())
                    })
                    .await;
                log_task_status(&task.name, status);
            }
            TaskAction::Restart => {
                let status = self
                    .run_guarded_with_timeout(&task.id, COMMAND_TASK_TIMEOUT, || async {
                        pumpkin_core::request_restart();
                        Ok(())
                    })
                    .await;
                log_task_status(&task.name, status);
            }
        }
    }
}

fn log_task_status(name: &str, status: TaskExecutionStatus) {
    match status {
        TaskExecutionStatus::Completed => {}
        TaskExecutionStatus::SkippedAlreadyRunning => {
            warn!("Scheduled task '{name}' skipped: already running");
        }
        TaskExecutionStatus::TimedOut => {
            warn!(
                "Scheduled task '{name}' timed out after {}s",
                COMMAND_TASK_TIMEOUT.as_secs()
            );
        }
        TaskExecutionStatus::Failed(err) => {
            warn!("Scheduled task '{name}' failed: {err}");
        }
    }
}

fn is_valid_daily_hhmm(value: &str) -> bool {
    let Some((hh, mm)) = value.split_once(':') else {
        return false;
    };
    if hh.len() != 2
        || mm.len() != 2
        || !hh.bytes().all(|b| b.is_ascii_digit())
        || !mm.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let Ok(hour) = hh.parse::<u8>() else {
        return false;
    };
    let Ok(minute) = mm.parse::<u8>() else {
        return false;
    };
    hour <= 23 && minute <= 59
}

fn read_tasks_file(root: &Path) -> Vec<ScheduledTask> {
    let path = root.join(TASKS_FILE);
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    toml::from_str::<TasksFile>(&raw).map_or_else(|_| Vec::new(), |f| f.tasks)
}

fn write_tasks_file(root: &Path, tasks: &[ScheduledTask]) -> Result<(), String> {
    let file = TasksFile {
        tasks: tasks.to_vec(),
    };
    let raw = toml::to_string_pretty(&file)
        .map_err(|e| format!("Failed to serialize panel_tasks.toml: {e}"))?;
    crate::files::write_bytes_atomic(&root.join(TASKS_FILE), raw.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn scheduler_persists_upsert_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let sched = TaskScheduler::load(
            dir.path().to_path_buf(),
            "backups".into(),
            10,
            "world".into(),
        );
        let task = ScheduledTask {
            id: "t1".into(),
            name: "Auto Save".into(),
            enabled: true,
            action: TaskAction::Save,
            payload: String::new(),
            interval_minutes: 30,
            daily_hhmm: String::new(),
            last_run_unix: 0,
        };
        assert_eq!(sched.upsert(task).unwrap().len(), 1);
        let reloaded = TaskScheduler::load(
            dir.path().to_path_buf(),
            "backups".into(),
            10,
            "world".into(),
        );
        assert_eq!(reloaded.list().len(), 1);
        assert!(reloaded.list()[0].last_run_unix > 0);
        assert_eq!(reloaded.delete("t1").unwrap().len(), 0);
    }

    #[test]
    fn upsert_validates_id_and_daily_hhmm() {
        let dir = tempfile::tempdir().unwrap();
        let sched = TaskScheduler::load(
            dir.path().to_path_buf(),
            "backups".into(),
            10,
            "world".into(),
        );

        let empty_id = ScheduledTask {
            id: "   ".into(),
            name: "Bad".into(),
            enabled: true,
            action: TaskAction::Save,
            payload: String::new(),
            interval_minutes: 10,
            daily_hhmm: String::new(),
            last_run_unix: 0,
        };
        assert!(sched.upsert(empty_id).is_err());

        for bad_time in ["24:00", "12:60", "9:30", "ab:cd", "+1:00", "12:00:00"] {
            let task = ScheduledTask {
                id: "daily-bad".into(),
                name: "Bad Daily".into(),
                enabled: true,
                action: TaskAction::Save,
                payload: String::new(),
                interval_minutes: 0,
                daily_hhmm: bad_time.into(),
                last_run_unix: 0,
            };
            assert!(
                sched.upsert(task).is_err(),
                "expected '{bad_time}' to be rejected"
            );
        }

        for ok_time in ["00:00", "08:30", "23:59"] {
            let task = ScheduledTask {
                id: "daily-ok".into(),
                name: "Good Daily".into(),
                enabled: true,
                action: TaskAction::Save,
                payload: String::new(),
                interval_minutes: 0,
                daily_hhmm: ok_time.into(),
                last_run_unix: 0,
            };
            assert!(
                sched.upsert(task).is_ok(),
                "expected '{ok_time}' to be accepted"
            );
        }
    }

    #[tokio::test]
    async fn single_flight_prevents_reentrancy_and_releases_on_completion() {
        let dir = tempfile::tempdir().unwrap();
        let sched = TaskScheduler::load(
            dir.path().to_path_buf(),
            "backups".into(),
            10,
            "world".into(),
        );
        let ran_count = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();

        let sched_a = Arc::clone(&sched);
        let ran_a = Arc::clone(&ran_count);
        let first = tokio::spawn(async move {
            sched_a
                .run_guarded_with_timeout("backup-1", Duration::from_secs(5), || async move {
                    ran_a.fetch_add(1, Ordering::SeqCst);
                    let _ = started_tx.send(());
                    let _ = release_rx.await;
                    Ok(())
                })
                .await
        });

        started_rx.await.unwrap();
        assert!(sched.is_task_running("backup-1"));

        // Re-entrant call for the same task ID must be skipped immediately.
        let second = sched
            .run_guarded_with_timeout("backup-1", Duration::from_secs(5), || async {
                ran_count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .await;
        assert_eq!(second, TaskExecutionStatus::SkippedAlreadyRunning);
        assert_eq!(ran_count.load(Ordering::SeqCst), 1);

        // A different task ID can still execute concurrently.
        let other = sched
            .run_guarded_with_timeout("save-2", Duration::from_secs(5), || async { Ok(()) })
            .await;
        assert_eq!(other, TaskExecutionStatus::Completed);

        let _ = release_tx.send(());
        assert_eq!(first.await.unwrap(), TaskExecutionStatus::Completed);
        assert!(!sched.is_task_running("backup-1"));

        // Once completed, the same task ID may run again.
        let third = sched
            .run_guarded_with_timeout("backup-1", Duration::from_secs(5), || async {
                ran_count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .await;
        assert_eq!(third, TaskExecutionStatus::Completed);
        assert_eq!(ran_count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn timeout_prevents_hanging_task_and_releases_guard() {
        let dir = tempfile::tempdir().unwrap();
        let sched = TaskScheduler::load(
            dir.path().to_path_buf(),
            "backups".into(),
            10,
            "world".into(),
        );

        let status = sched
            .run_guarded_with_timeout("slow-task", Duration::from_millis(40), || async {
                tokio::time::sleep(Duration::from_secs(10)).await;
                Ok(())
            })
            .await;
        assert_eq!(status, TaskExecutionStatus::TimedOut);
        assert!(!sched.is_task_running("slow-task"));

        let retry = sched
            .run_guarded_with_timeout("slow-task", Duration::from_secs(1), || async { Ok(()) })
            .await;
        assert_eq!(retry, TaskExecutionStatus::Completed);
    }

    #[test]
    fn collect_due_tasks_skips_in_flight_and_handles_interval_overflow() {
        let dir = tempfile::tempdir().unwrap();
        let sched = TaskScheduler::load(
            dir.path().to_path_buf(),
            "backups".into(),
            10,
            "world".into(),
        );
        sched
            .upsert(ScheduledTask {
                id: "t-running".into(),
                name: "Running".into(),
                enabled: true,
                action: TaskAction::Backup,
                payload: String::new(),
                interval_minutes: 1,
                daily_hhmm: String::new(),
                last_run_unix: 1,
            })
            .unwrap();
        sched
            .upsert(ScheduledTask {
                id: "t-overflow".into(),
                name: "Overflow".into(),
                enabled: true,
                action: TaskAction::Save,
                payload: String::new(),
                interval_minutes: u64::MAX,
                daily_hhmm: String::new(),
                last_run_unix: 1,
            })
            .unwrap();

        let _guard = sched.try_acquire_in_flight("t-running").unwrap();
        let (due, _) = sched.collect_due_tasks(OffsetDateTime::now_utc());
        assert!(due.is_empty());
    }
}
