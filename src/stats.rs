// SPDX-License-Identifier: GPL-3.0-only

//! Runtime counters, the tick-duration histogram and actual TPS.
//!
//! Events run on the server's tick thread. Counters use atomics and the few
//! small caches use mutexes that are never held across a host call.

use std::{
    collections::VecDeque,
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

/// Window used for the actual TPS gauge.
const TPS_WINDOW: Duration = Duration::from_secs(60);
/// How often a tick-counter sample is stored.
const TICK_RATE_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
/// Keep enough history for the TPS window plus some margin.
const TICK_RATE_HISTORY: Duration = Duration::from_secs(15 * 60);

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
    /// Tick-counter samples used to calculate actual TPS.
    tick_rate: Mutex<TickRateHistory>,
    /// Wall-clock anchor for the uptime gauge, set on the first observed tick.
    uptime: Mutex<Option<UptimeAnchor>>,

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

#[derive(Clone, Copy)]
struct TickSample {
    at: Instant,
    tick: u64,
}

/// Ties the server tick counter to the monotonic clock so uptime can keep
/// advancing with wall-clock time even when TPS drops.
#[derive(Clone, Copy)]
struct UptimeAnchor {
    at: Instant,
    tick: u64,
}

impl UptimeAnchor {
    /// Seconds since the server started.
    ///
    /// The tick count at the anchor estimates time before the plugin loaded;
    /// afterwards elapsed wall-clock time is used, so a stalled tick loop does
    /// not freeze the gauge.
    fn seconds_at(self, now: Instant) -> f64 {
        self.tick as f64 / 20.0 + now.saturating_duration_since(self.at).as_secs_f64()
    }
}

#[derive(Default)]
struct TickRateHistory {
    samples: VecDeque<TickSample>,
    last_recorded: Option<Instant>,
}

impl TickRateHistory {
    /// Stores at most one sample per second. `tick` is the server tick number.
    fn record(&mut self, now: Instant, tick: u64) {
        if self
            .last_recorded
            .is_some_and(|last| now.saturating_duration_since(last) < TICK_RATE_SAMPLE_INTERVAL)
        {
            return;
        }

        self.samples.push_back(TickSample { at: now, tick });
        self.last_recorded = Some(now);

        while self
            .samples
            .front()
            .is_some_and(|sample| now.saturating_duration_since(sample.at) > TICK_RATE_HISTORY)
        {
            self.samples.pop_front();
        }
    }

    /// Returns the average ticks per second over `window`.
    ///
    /// The denominator is the wall-clock time since the oldest sample in the
    /// window, so a server that stops ticking decays towards 0 instead of
    /// keeping its last rate forever.
    fn tps(&self, now: Instant, window: Duration) -> f64 {
        let Some(latest) = self.samples.back() else {
            return 0.0;
        };

        let cutoff = now.checked_sub(window);
        if let Some(cutoff) = cutoff
            && latest.at < cutoff
        {
            // No tick was observed during the whole window.
            return 0.0;
        }

        let baseline = self
            .samples
            .iter()
            .rev()
            .find(|sample| cutoff.is_none_or(|cutoff| sample.at <= cutoff))
            .or_else(|| self.samples.front())
            .copied();
        let Some(baseline) = baseline else {
            return 0.0;
        };

        let elapsed = now.saturating_duration_since(baseline.at).as_secs_f64();
        if elapsed <= 0.0 {
            return 0.0;
        }

        latest.tick.saturating_sub(baseline.tick) as f64 / elapsed
    }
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
            tick_rate: Mutex::new(TickRateHistory::default()),
            uptime: Mutex::new(None),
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
        let tick = tick.max(0) as u64;
        let now = Instant::now();
        self.ticks.fetch_add(1, Ordering::Relaxed);
        self.server_tick.store(tick, Ordering::Relaxed);
        self.tick_sum_nanos.fetch_add(nanos, Ordering::Relaxed);

        self.tick_rate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record(now, tick);
        self.uptime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert(UptimeAnchor { at: now, tick });

        let millis = nanos / 1_000_000;
        let index = TICK_BUCKETS
            .iter()
            .position(|(_, upper)| millis <= *upper)
            .unwrap_or(TICK_BUCKETS.len());
        self.tick_buckets[index].fetch_add(1, Ordering::Relaxed);
    }

    /// Returns actual ticks per second over the last minute.
    pub fn actual_tps(&self) -> f64 {
        self.tick_rate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tps(Instant::now(), TPS_WINDOW)
    }

    /// Returns seconds since the server started, based on wall-clock time
    /// rather than the number of completed ticks.
    pub fn uptime_seconds(&self) -> f64 {
        let now = Instant::now();
        self.uptime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map_or(0.0, |anchor| anchor.seconds_at(now))
    }

    /// Writes the `minecraft_server_tick_duration_seconds` histogram.
    pub fn render_tick_histogram(&self, r: &mut Renderer) {
        const NAME: &str = "minecraft_server_tick_duration_seconds";
        r.help(
            NAME,
            "Time spent completing tick work, excluding idle time between ticks.",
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

    #[test]
    fn uptime_uses_wall_clock_not_tick_count() {
        let base = Instant::now();
        let anchor = UptimeAnchor {
            at: base,
            tick: 100, // five seconds of ticks before the anchor
        };

        // Ten wall-clock seconds later the server is still 15 seconds old,
        // even if the tick loop has stopped completely.
        let uptime = anchor.seconds_at(base + Duration::from_secs(10));
        assert!((uptime - 15.0).abs() < f64::EPSILON);
    }

    #[test]
    fn tps_uses_the_tick_counter() {
        let base = Instant::now();
        let mut history = TickRateHistory::default();
        history.record(base, 100);
        history.record(base + Duration::from_secs(1), 120);
        history.record(base + Duration::from_secs(2), 140);

        let tps = history.tps(base + Duration::from_secs(2), Duration::from_secs(60));
        assert!((tps - 20.0).abs() < f64::EPSILON);
    }

    #[test]
    fn tps_reflects_lag() {
        let base = Instant::now();
        let mut history = TickRateHistory::default();
        history.record(base, 0);
        history.record(base + Duration::from_secs(1), 10);
        history.record(base + Duration::from_secs(2), 20);

        let tps = history.tps(base + Duration::from_secs(2), Duration::from_secs(60));
        assert!((tps - 10.0).abs() < f64::EPSILON);
    }

    #[test]
    fn tps_is_zero_without_a_full_sample() {
        let base = Instant::now();
        let mut history = TickRateHistory::default();
        history.record(base, 42);
        assert_eq!(
            history.tps(base + Duration::from_secs(5), Duration::from_secs(60)),
            0.0
        );
    }

    #[test]
    fn tps_decays_after_ticks_stop() {
        let base = Instant::now();
        let mut history = TickRateHistory::default();
        history.record(base, 0);
        history.record(base + Duration::from_secs(1), 20);

        let tps = history.tps(base + Duration::from_secs(10), Duration::from_secs(60));
        assert!((tps - 2.0).abs() < f64::EPSILON);

        let tps = history.tps(base + Duration::from_secs(120), Duration::from_secs(60));
        assert_eq!(tps, 0.0);
    }

    #[test]
    fn tick_rate_samples_at_most_once_per_second() {
        let base = Instant::now();
        let mut history = TickRateHistory::default();
        history.record(base, 0);
        history.record(base + Duration::from_millis(500), 10);
        history.record(base + Duration::from_secs(1), 20);

        assert_eq!(history.samples.len(), 2);
    }
}
