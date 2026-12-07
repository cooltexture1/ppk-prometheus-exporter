// SPDX-License-Identifier: GPL-3.0-only

//! Runtime counters and the tick-duration histogram.
//!
//! Events run on the server's tick thread. All state here is lock-free
//! (atomics) so event handlers can update it without ever holding a lock
//! across a host call.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use pumpkin_plugin_api::Server;

use crate::metrics::Renderer;

/// How often the relatively expensive host system-info call is refreshed.
const SYS_INFO_TTL: Duration = Duration::from_secs(60);

/// Tick-duration histogram buckets, in milliseconds.
///
/// The label is exactly how it appears in the `le` label. A tick at or below
/// the bound lands in that bucket. The last slot in [`Stats::tick_buckets`]
/// counts ticks slower than every bound (the `+Inf` bucket).
pub const TICK_BUCKETS: [(&str, u64); 12] = [
    ("0.005", 5),
    ("0.010", 10),
    ("0.015", 15),
    ("0.020", 20),
    ("0.025", 25),
    ("0.030", 30),
    ("0.040", 40),
    ("0.050", 50),
    ("0.075", 75),
    ("0.100", 100),
    ("0.150", 150),
    ("0.250", 250),
];

const BUCKET_COUNT: usize = TICK_BUCKETS.len() + 1;

/// All counters exported by the plugin.
pub struct Stats {
    /// Successful player joins.
    pub joins: AtomicU64,
    /// Player leaves.
    pub leaves: AtomicU64,
    /// Chat messages sent by players.
    pub chats: AtomicU64,
    /// Commands sent by players.
    pub commands: AtomicU64,
    /// Blocks broken.
    pub block_breaks: AtomicU64,
    /// Blocks placed.
    pub block_places: AtomicU64,

    /// Number of completed server ticks observed since load.
    pub ticks: AtomicU64,
    /// Latest server tick number (since server start).
    pub server_tick: AtomicU64,
    /// Total time spent in ticks, in nanoseconds.
    pub tick_sum_nanos: AtomicU64,
    /// Non-cumulative tick-duration buckets.
    tick_buckets: [AtomicU64; BUCKET_COUNT],

    /// Number of `/metrics` scrapes served.
    pub scrapes: AtomicU64,
    /// Number of HTTP requests handled.
    pub requests: AtomicU64,
    /// Number of failed/4xx/5xx responses.
    pub errors: AtomicU64,
    /// Number of currently open HTTP connections.
    pub connections: AtomicU64,
    /// Duration of the previous scrape, in nanoseconds.
    pub last_scrape_nanos: AtomicU64,

    sys_cache: Mutex<Option<SysCache>>,
}

/// A snapshot of the host system information.
///
/// The host's `get-sys-info` call is fairly expensive (it refreshes CPU and
/// memory information), so it is cached instead of being called on every
/// scrape.
#[derive(Clone, Default)]
pub struct SysSnapshot {
    pub cpu_count: Option<u32>,
    pub total_memory: Option<u64>,
    pub used_memory: Option<u64>,
    pub os_name: Option<String>,
    pub os_version: Option<String>,
    pub pumpkin_version: String,
}

struct SysCache {
    at: Instant,
    snapshot: SysSnapshot,
}

impl Stats {
    pub fn new() -> Self {
        Self {
            joins: AtomicU64::new(0),
            leaves: AtomicU64::new(0),
            chats: AtomicU64::new(0),
            commands: AtomicU64::new(0),
            block_breaks: AtomicU64::new(0),
            block_places: AtomicU64::new(0),
            ticks: AtomicU64::new(0),
            server_tick: AtomicU64::new(0),
            tick_sum_nanos: AtomicU64::new(0),
            tick_buckets: std::array::from_fn(|_| AtomicU64::new(0)),
            scrapes: AtomicU64::new(0),
            requests: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            connections: AtomicU64::new(0),
            last_scrape_nanos: AtomicU64::new(0),
            sys_cache: Mutex::new(None),
        }
    }

    /// Calls the host and replaces the cached system snapshot.
    pub fn refresh_sys_info(&self, server: &Server) {
        let info = server.get_sys_info();
        let snapshot = SysSnapshot {
            cpu_count: info.cpu_count,
            total_memory: info.total_memory,
            used_memory: info.used_memory,
            os_name: info.os_name,
            os_version: info.os_version,
            pumpkin_version: info.pumpkin_version,
        };
        *self.sys_cache.lock().unwrap_or_else(|e| e.into_inner()) = Some(SysCache {
            at: Instant::now(),
            snapshot,
        });
    }

    /// Refreshes the snapshot when the cache has expired.
    pub fn maybe_refresh_sys_info(&self, server: &Server) {
        let expired = {
            let cache = self.sys_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache
                .as_ref()
                .is_none_or(|cache| cache.at.elapsed() >= SYS_INFO_TTL)
        };
        if expired {
            self.refresh_sys_info(server);
        }
    }

    /// Returns the last cached snapshot. Never calls the host.
    pub fn sys_info(&self) -> SysSnapshot {
        self.sys_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|cache| cache.snapshot.clone())
            .unwrap_or_else(|| SysSnapshot {
                pumpkin_version: "unknown".to_string(),
                ..SysSnapshot::default()
            })
    }

    /// Records one completed tick.
    pub fn observe_tick(&self, tick: i32, duration_nanos: i64) {
        let nanos = duration_nanos.max(0) as u64;
        self.ticks.fetch_add(1, Ordering::Relaxed);
        self.server_tick
            .store(tick.max(0) as u64, Ordering::Relaxed);
        self.tick_sum_nanos.fetch_add(nanos, Ordering::Relaxed);

        let millis = nanos / 1_000_000;
        let index = TICK_BUCKETS
            .iter()
            .position(|(_, upper)| millis <= *upper)
            .unwrap_or(TICK_BUCKETS.len());
        self.tick_buckets[index].fetch_add(1, Ordering::Relaxed);
    }

    /// Writes the `minecraft_server_tick_duration_seconds` histogram.
    pub fn render_tick_histogram(&self, r: &mut Renderer) {
        const NAME: &str = "minecraft_server_tick_duration_seconds";
        r.help(
            NAME,
            "Time taken to complete a server tick, observed by the exporter.",
        );
        r.type_(NAME, "histogram");

        let mut cumulative = 0u64;
        for (index, (le, _)) in TICK_BUCKETS.iter().enumerate() {
            cumulative += self.tick_buckets[index].load(Ordering::Relaxed);
            r.sample(&format!("{NAME}_bucket"), &[("le", le)], cumulative);
        }
        cumulative += self.tick_buckets[TICK_BUCKETS.len()].load(Ordering::Relaxed);
        r.sample(&format!("{NAME}_bucket"), &[("le", "+Inf")], cumulative);

        let sum = self.tick_sum_nanos.load(Ordering::Relaxed);
        r.sample(&format!("{NAME}_sum"), &[], sum as f64 / 1_000_000_000.0);
        r.sample(
            &format!("{NAME}_count"),
            &[],
            self.ticks.load(Ordering::Relaxed),
        );
    }
}

impl Default for Stats {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_histogram_is_cumulative() {
        let stats = Stats::new();
        stats.observe_tick(1, 1_000_000); // 1 ms
        stats.observe_tick(2, 30_000_000); // 30 ms
        stats.observe_tick(3, 300_000_000); // slower than every bucket

        let mut renderer = Renderer::new();
        stats.render_tick_histogram(&mut renderer);
        let text = renderer.into_string();

        assert!(text.contains("minecraft_server_tick_duration_seconds_bucket{le=\"0.005\"} 1"));
        assert!(text.contains("minecraft_server_tick_duration_seconds_bucket{le=\"0.050\"} 2"));
        assert!(text.contains("minecraft_server_tick_duration_seconds_bucket{le=\"+Inf\"} 3"));
        assert!(text.contains("minecraft_server_tick_duration_seconds_count 3"));
        assert_eq!(stats.server_tick.load(Ordering::Relaxed), 3);
    }
}
