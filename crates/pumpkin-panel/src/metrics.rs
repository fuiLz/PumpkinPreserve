use pumpkin_core::server::Server;
use serde::Serialize;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use sysinfo::{Disks, System};
use time::OffsetDateTime;

pub const DEFAULT_METRICS_HISTORY_CAPACITY: usize = 120;
pub const MAX_METRICS_HISTORY_CAPACITY: usize = 3_600;
const SYS_REFRESH_MIN_INTERVAL: Duration = Duration::from_millis(750);
const DISK_REFRESH_MIN_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Serialize)]
pub struct MetricsHistoryPoint {
    pub timestamp_unix: u64,
    pub tps: f64,
    pub mspt_avg: f64,
    pub mspt_p95: f64,
    pub mspt_p99: f64,
    pub cpu_usage: f32,
    pub memory_used_mb: u64,
    pub online_players: usize,
}

#[derive(Serialize)]
pub struct MetricsSnapshot {
    pub tps: f64,
    pub mspt_avg: f64,
    pub mspt_p50: f64,
    pub mspt_p95: f64,
    pub mspt_p99: f64,
    pub online_players: usize,
    pub max_players: u32,
    pub cpu_usage: f32,
    pub memory_used_mb: u64,
    pub memory_total_mb: u64,
    pub disk_used_gb: f64,
    pub disk_total_gb: f64,
    pub uptime_secs: u64,
    pub is_subserver: bool,
    pub tick_count: i32,
    pub history: Vec<MetricsHistoryPoint>,
}

struct CachedSystemState {
    sys: Option<System>,
    last_refresh: Option<Instant>,
    cpu_usage: f32,
    memory_used_mb: u64,
    memory_total_mb: u64,
}

struct CachedDiskState {
    disks: Option<Disks>,
    last_refresh: Option<Instant>,
    disk_used_gb: f64,
    disk_total_gb: f64,
}

struct BoundedHistory {
    points: VecDeque<MetricsHistoryPoint>,
    capacity: usize,
}

impl BoundedHistory {
    fn new(capacity: usize) -> Self {
        let cap = capacity.clamp(1, MAX_METRICS_HISTORY_CAPACITY);
        Self {
            points: VecDeque::with_capacity(cap.min(256)),
            capacity: cap,
        }
    }

    fn push(&mut self, point: MetricsHistoryPoint) {
        while self.points.len() >= self.capacity {
            self.points.pop_front();
        }
        self.points.push_back(point);
    }

    fn snapshot(&self) -> Vec<MetricsHistoryPoint> {
        self.points.iter().cloned().collect()
    }
}

pub struct MetricsCollector {
    sys: Mutex<CachedSystemState>,
    disks: Mutex<CachedDiskState>,
    history: Mutex<BoundedHistory>,
    started_at: Instant,
}

impl MetricsCollector {
    #[must_use]
    pub fn new() -> Self {
        Self::with_history_capacity(DEFAULT_METRICS_HISTORY_CAPACITY)
    }

    #[must_use]
    pub fn with_history_capacity(history_capacity: usize) -> Self {
        let mut sys = System::new().ok();
        let (cpu_usage, memory_used_mb, memory_total_mb) = sys.as_mut().map_or((0.0, 0, 0), |s| {
            s.refresh_cpu_usage();
            s.refresh_memory();
            (
                sanitize_f32(s.global_cpu_usage()),
                s.used_memory() / (1024 * 1024),
                s.total_memory() / (1024 * 1024),
            )
        });
        let disks = Disks::new_with_refreshed_list().ok();
        Self {
            sys: Mutex::new(CachedSystemState {
                sys,
                last_refresh: None,
                cpu_usage,
                memory_used_mb,
                memory_total_mb,
            }),
            disks: Mutex::new(CachedDiskState {
                disks,
                last_refresh: None,
                disk_used_gb: 0.0,
                disk_total_gb: 0.0,
            }),
            history: Mutex::new(BoundedHistory::new(history_capacity)),
            started_at: Instant::now(),
        }
    }

    /// Appends a metrics history sample while strictly enforcing the configured ring-buffer cap.
    pub fn record_history_point(&self, point: MetricsHistoryPoint) -> Vec<MetricsHistoryPoint> {
        let mut guard = self
            .history
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.push(point);
        guard.snapshot()
    }

    #[must_use]
    pub fn history_snapshot(&self) -> Vec<MetricsHistoryPoint> {
        let guard = self
            .history
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.snapshot()
    }

    #[must_use]
    pub fn history_capacity(&self) -> usize {
        let guard = self
            .history
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.capacity
    }

    fn refresh_system_metrics(&self, now: Instant) -> (f32, u64, u64) {
        let mut sys_guard = self
            .sys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let should_refresh = sys_guard
            .last_refresh
            .is_none_or(|t| now.saturating_duration_since(t) >= SYS_REFRESH_MIN_INTERVAL);
        if should_refresh {
            if let Some(ref mut sys) = sys_guard.sys {
                sys.refresh_cpu_usage();
                sys.refresh_memory();
                let cpu = sanitize_f32(sys.global_cpu_usage());
                let used = sys.used_memory() / (1024 * 1024);
                let total = sys.total_memory() / (1024 * 1024);
                sys_guard.cpu_usage = cpu;
                sys_guard.memory_used_mb = used;
                sys_guard.memory_total_mb = total;
            }
            sys_guard.last_refresh = Some(now);
        }
        (
            sys_guard.cpu_usage,
            sys_guard.memory_used_mb,
            sys_guard.memory_total_mb,
        )
    }

    fn refresh_disk_metrics(&self, server_root: &Path, now: Instant) -> (f64, f64) {
        let mut disks_guard = self
            .disks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let should_refresh = disks_guard
            .last_refresh
            .is_none_or(|t| now.saturating_duration_since(t) >= DISK_REFRESH_MIN_INTERVAL);
        if should_refresh {
            if let Some(ref mut disks) = disks_guard.disks {
                disks.refresh(false);
                let canonical = server_root
                    .canonicalize()
                    .unwrap_or_else(|_| server_root.to_path_buf());
                let best = disks
                    .iter()
                    .filter(|d| canonical.starts_with(d.mount_point()))
                    .max_by_key(|d| d.mount_point().as_os_str().len())
                    .or_else(|| disks.first());
                let (used, total) = best.map_or((0.0, 0.0), |d| {
                    let total = d.total_space() as f64 / 1_073_741_824.0;
                    let avail = d.available_space() as f64 / 1_073_741_824.0;
                    (sanitize_f64((total - avail).max(0.0)), sanitize_f64(total))
                });
                disks_guard.disk_used_gb = used;
                disks_guard.disk_total_gb = total;
            }
            disks_guard.last_refresh = Some(now);
        }
        (disks_guard.disk_used_gb, disks_guard.disk_total_gb)
    }

    #[must_use]
    pub fn collect(&self, server: &Server, server_root: &Path) -> MetricsSnapshot {
        let tick_times = server.get_tick_times_nanos_copy();
        let tick_count = server.tick_count.load(std::sync::atomic::Ordering::Relaxed);
        let sample_len = usize::try_from(tick_count)
            .unwrap_or(0)
            .min(tick_times.len());
        let mut samples: Vec<f64> = tick_times[..sample_len]
            .iter()
            .map(|&ns| ns as f64 / 1_000_000.0)
            .collect();
        samples.sort_by(f64::total_cmp);

        let mspt_avg = sanitize_f64(server.get_mspt());
        let mspt_p50 = sanitize_f64(percentile(&samples, 50));
        let mspt_p95 = sanitize_f64(percentile(&samples, 95));
        let mspt_p99 = sanitize_f64(percentile(&samples, 99));
        let raw_tps = sanitize_f64(server.get_tps());
        let target_tps = f64::from(server.basic_config.tps);
        let tps = if raw_tps <= 0.0 {
            target_tps
        } else {
            raw_tps.min(target_tps)
        };

        let now = Instant::now();
        let (cpu_usage, memory_used_mb, memory_total_mb) = self.refresh_system_metrics(now);
        let (disk_used_gb, disk_total_gb) = self.refresh_disk_metrics(server_root, now);

        let online_players = server.get_all_players().len();
        let timestamp_unix =
            u64::try_from(OffsetDateTime::now_utc().unix_timestamp()).unwrap_or(0);
        let history = self.record_history_point(MetricsHistoryPoint {
            timestamp_unix,
            tps,
            mspt_avg,
            mspt_p95,
            mspt_p99,
            cpu_usage,
            memory_used_mb,
            online_players,
        });

        MetricsSnapshot {
            tps,
            mspt_avg,
            mspt_p50,
            mspt_p95,
            mspt_p99,
            online_players,
            max_players: server.advanced_config.networking.java.max_players,
            cpu_usage,
            memory_used_mb,
            memory_total_mb,
            disk_used_gb,
            disk_total_gb,
            uptime_secs: self.started_at.elapsed().as_secs(),
            is_subserver: server.advanced_config.networking.proxy.enabled,
            tick_count,
            history,
        }
    }
}

impl Default for MetricsCollector {
    fn default() -> Self {
        Self::new()
    }
}

const fn sanitize_f64(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

const fn sanitize_f32(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

fn percentile(sorted: &[f64], pct: usize) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = (sorted.len().saturating_sub(1) * pct) / 100;
    sorted.get(idx).copied().unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_point(ts: u64, mspt: f64) -> MetricsHistoryPoint {
        MetricsHistoryPoint {
            timestamp_unix: ts,
            tps: 20.0,
            mspt_avg: mspt,
            mspt_p95: mspt + 1.0,
            mspt_p99: mspt + 2.0,
            cpu_usage: 12.5,
            memory_used_mb: 512,
            online_players: 3,
        }
    }

    #[test]
    fn metrics_history_enforces_hard_ring_cap_and_clamps_extreme_capacity() {
        let collector = MetricsCollector::with_history_capacity(16);
        assert_eq!(collector.history_capacity(), 16);

        for i in 0..40u64 {
            collector.record_history_point(sample_point(i, i as f64));
        }
        let hist = collector.history_snapshot();
        assert_eq!(hist.len(), 16);
        assert_eq!(hist.first().map(|p| p.timestamp_unix), Some(24));
        assert_eq!(hist.last().map(|p| p.timestamp_unix), Some(39));

        let min_collector = MetricsCollector::with_history_capacity(0);
        assert_eq!(min_collector.history_capacity(), 1);
        min_collector.record_history_point(sample_point(1, 1.0));
        min_collector.record_history_point(sample_point(2, 2.0));
        assert_eq!(min_collector.history_snapshot().len(), 1);
        assert_eq!(min_collector.history_snapshot()[0].timestamp_unix, 2);

        let max_collector = MetricsCollector::with_history_capacity(usize::MAX);
        assert_eq!(max_collector.history_capacity(), MAX_METRICS_HISTORY_CAPACITY);
    }

    #[test]
    fn percentile_and_sanitize_handle_edge_cases() {
        assert_eq!(percentile(&[], 95), 0.0);
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0, 5.0], 50), 3.0);
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0, 5.0], 99), 4.0);
        assert_eq!(sanitize_f64(f64::NAN), 0.0);
        assert_eq!(sanitize_f64(f64::INFINITY), 0.0);
        assert_eq!(sanitize_f32(f32::NEG_INFINITY), 0.0);
    }
}
