use pumpkin_core::server::Server;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use time::OffsetDateTime;
use tracing::{info, warn};

const TASKS_FILE: &str = "panel_tasks.toml";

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

pub struct TaskScheduler {
    root: PathBuf,
    backup_dir: String,
    max_backups: usize,
    world_name: String,
    tasks: Mutex<Vec<ScheduledTask>>,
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
        })
    }

    #[must_use]
    pub fn list(&self) -> Vec<ScheduledTask> {
        self.tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn upsert(&self, mut task: ScheduledTask) -> Result<Vec<ScheduledTask>, String> {
        if task.id.trim().is_empty() {
            return Err("Task id cannot be empty".to_string());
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
        let scheduler = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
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
        });
    }

    async fn run_due_tasks(&self, server: &Arc<Server>) {
        let now = OffsetDateTime::now_utc();
        let now_unix = u64::try_from(now.unix_timestamp()).unwrap_or(0);
        let now_hhmm = format!("{:02}:{:02}", now.hour(), now.minute());

        let (due, snapshot_to_save): (Vec<ScheduledTask>, Option<Vec<ScheduledTask>>) = {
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
                    now_unix.saturating_sub(task.last_run_unix) >= task.interval_minutes * 60
                } else if !task.daily_hhmm.is_empty() {
                    task.daily_hhmm == now_hhmm
                        && now_unix.saturating_sub(task.last_run_unix) >= 120
                } else {
                    false
                };
                if is_due {
                    task.last_run_unix = now_unix;
                    triggered.push(task.clone());
                }
            }
            let snapshot = (!triggered.is_empty()).then(|| guard.clone());
            (triggered, snapshot)
        };

        if let Some(snapshot) = snapshot_to_save
            && let Err(err) = write_tasks_file(&self.root, &snapshot)
        {
            warn!("Failed to persist scheduled task timestamps: {err}");
        }

        for task in due {
            info!("Panel scheduler executing task '{}'", task.name);
            match task.action {
                TaskAction::Save => {
                    pumpkin_core::execute_console_command(server, "save-all".to_string()).await;
                }
                TaskAction::Backup => {
                    if let Err(err) = server.save_all().await {
                        warn!("Scheduled backup aborted because save_all failed: {err}");
                        continue;
                    }
                    let root = self.root.clone();
                    let world_name = self.world_name.clone();
                    let backup_dir = self.backup_dir.clone();
                    let max_backups = self.max_backups;
                    match tokio::task::spawn_blocking(move || {
                        crate::backup::create_world_backup(
                            &root,
                            &world_name,
                            &backup_dir,
                            max_backups,
                        )
                    })
                    .await
                    {
                        Ok(Ok(entry)) => info!("Scheduled backup created: {}", entry.name),
                        Ok(Err(err)) => warn!("Scheduled backup failed: {err}"),
                        Err(err) => warn!("Scheduled backup task failed: {err}"),
                    }
                }
                TaskAction::Broadcast => {
                    if !task.payload.is_empty() {
                        pumpkin_core::execute_console_command(
                            server,
                            format!("say {}", task.payload),
                        )
                        .await;
                    }
                }
                TaskAction::Command => {
                    if !task.payload.is_empty() {
                        pumpkin_core::execute_console_command(server, task.payload).await;
                    }
                }
                TaskAction::Restart => {
                    pumpkin_core::request_restart();
                }
            }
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
}
