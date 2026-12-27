use pumpkin_core::server::Server;
use serde::Serialize;
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;
use sysinfo::{Disks, System};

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
}

pub struct MetricsCollector {
    sys: Mutex<Option<System>>,
    disks: Mutex<Option<Disks>>,
    started_at: Instant,
}

impl MetricsCollector {
    #[must_use]
    pub fn new() -> Self {
        let mut sys = System::new().ok();
        if let Some(ref mut s) = sys {
            s.refresh_cpu_usage();
            s.refresh_memory();
        }
        let disks = Disks::new_with_refreshed_list().ok();
        Self {
            sys: Mutex::new(sys),
            disks: Mutex::new(disks),
            started_at: Instant::now(),
        }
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

        let mspt_avg = server.get_mspt();
        let mspt_p50 = percentile(&samples, 50);
        let mspt_p95 = percentile(&samples, 95);
        let mspt_p99 = percentile(&samples, 99);
        let raw_tps = server.get_tps();
        let target_tps = f64::from(server.basic_config.tps);
        let tps = if raw_tps <= 0.0 {
            target_tps
        } else {
            raw_tps.min(target_tps)
        };

        let (cpu_usage, memory_used_mb, memory_total_mb) = {
            let mut sys_guard = self
                .sys
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sys_guard.as_mut().map_or((0.0, 0, 0), |sys| {
                sys.refresh_cpu_usage();
                sys.refresh_memory();
                (
                    sys.global_cpu_usage(),
                    sys.used_memory() / (1024 * 1024),
                    sys.total_memory() / (1024 * 1024),
                )
            })
        };

        let (disk_used_gb, disk_total_gb) = {
            let mut disks_guard = self
                .disks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            disks_guard.as_mut().map_or((0.0, 0.0), |disks| {
                disks.refresh(false);
                let canonical = server_root
                    .canonicalize()
                    .unwrap_or_else(|_| server_root.to_path_buf());
                let best = disks
                    .iter()
                    .filter(|d| canonical.starts_with(d.mount_point()))
                    .max_by_key(|d| d.mount_point().as_os_str().len())
                    .or_else(|| disks.first());
                best.map_or((0.0, 0.0), |d| {
                    let total = d.total_space() as f64 / 1_073_741_824.0;
                    let avail = d.available_space() as f64 / 1_073_741_824.0;
                    ((total - avail).max(0.0), total)
                })
            })
        };

        MetricsSnapshot {
            tps,
            mspt_avg,
            mspt_p50,
            mspt_p95,
            mspt_p99,
            online_players: server.get_all_players().len(),
            max_players: server.advanced_config.networking.java.max_players,
            cpu_usage,
            memory_used_mb,
            memory_total_mb,
            disk_used_gb,
            disk_total_gb,
            uptime_secs: self.started_at.elapsed().as_secs(),
            is_subserver: server.advanced_config.networking.proxy.enabled,
            tick_count,
        }
    }
}

impl Default for MetricsCollector {
    fn default() -> Self {
        Self::new()
    }
}

fn percentile(sorted: &[f64], pct: usize) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = (sorted.len().saturating_sub(1) * pct) / 100;
    sorted.get(idx).copied().unwrap_or(0.0)
}
