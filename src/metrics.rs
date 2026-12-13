// SPDX-License-Identifier: GPL-3.0-only

//! Prometheus text exposition.
//!
//! Everything is rendered on demand when Prometheus requests `/metrics`.
//! The renderer keeps a compact, ordered text buffer; all metric families emit
//! their `# HELP`/`# TYPE` lines before their samples.

use std::collections::BTreeMap;
use std::fmt::{Display, Write as _};
use std::time::Instant;

use pumpkin_plugin_api::{Server, common::GameMode, server::Difficulty, uuid};

use crate::config::Config;
use crate::stats::Stats;

/// Builds a Prometheus text-format payload.
pub struct Renderer {
    out: String,
}

impl Renderer {
    pub fn new() -> Self {
        Self {
            out: String::with_capacity(8 * 1024),
        }
    }

    pub fn into_string(self) -> String {
        self.out
    }

    pub fn help(&mut self, name: &str, help: &str) {
        let _ = writeln!(self.out, "# HELP {name} {}", escape_help(help));
    }

    pub fn type_(&mut self, name: &str, kind: &str) {
        let _ = writeln!(self.out, "# TYPE {name} {kind}");
    }

    pub fn sample<V: Display>(&mut self, name: &str, labels: &[(&str, &str)], value: V) {
        self.out.push_str(name);
        if !labels.is_empty() {
            self.out.push('{');
            for (index, (key, value)) in labels.iter().enumerate() {
                if index > 0 {
                    self.out.push(',');
                }
                self.out.push_str(key);
                self.out.push_str("=\"");
                self.out.push_str(&escape_label(value));
                self.out.push('"');
            }
            self.out.push('}');
        }
        self.out.push(' ');
        let _ = write!(self.out, "{value}");
        self.out.push('\n');
    }

    /// Emits a complete unlabeled gauge.
    pub fn gauge<V: Display>(&mut self, name: &str, help: &str, value: V) {
        self.help(name, help);
        self.type_(name, "gauge");
        self.sample(name, &[], value);
    }

    /// Emits a complete unlabeled counter.
    pub fn counter<V: Display>(&mut self, name: &str, help: &str, value: V) {
        self.help(name, help);
        self.type_(name, "counter");
        self.sample(name, &[], value);
    }
}

impl Default for Renderer {
    fn default() -> Self {
        Self::new()
    }
}

fn escape_label(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_help(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\n', "\\n")
}

fn enabled(value: bool) -> u8 {
    u8::from(value)
}

fn gamemode_name(mode: GameMode) -> &'static str {
    match mode {
        GameMode::Survival => "survival",
        GameMode::Creative => "creative",
        GameMode::Adventure => "adventure",
        GameMode::Spectator => "spectator",
    }
}

fn difficulty_name(difficulty: Difficulty) -> &'static str {
    match difficulty {
        Difficulty::Peaceful => "peaceful",
        Difficulty::Easy => "easy",
        Difficulty::Normal => "normal",
        Difficulty::Hard => "hard",
    }
}

/// Renders all metrics for one scrape.
pub fn render(server: &Server, config: &Config, stats: &Stats) -> String {
    let started = Instant::now();
    stats
        .scrapes
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    let mut r = Renderer::new();
    let sys = stats.sys_info();

    // --- Exporter / build information -------------------------------------

    r.help(
        "minecraft_exporter_build_info",
        "Always 1. Carries the exporter version.",
    );
    r.type_("minecraft_exporter_build_info", "gauge");
    r.sample(
        "minecraft_exporter_build_info",
        &[
            ("version", env!("CARGO_PKG_VERSION")),
            ("plugin", "ppk-prometheus-exporter"),
        ],
        1,
    );

    // --- Host system -------------------------------------------------------

    if config.collect_system {
        if let Some(cpu_count) = sys.cpu_count {
            r.gauge(
                "minecraft_system_cpu_count",
                "Number of logical CPUs visible to the server.",
                cpu_count,
            );
        }
        if let Some(total) = sys.total_memory {
            r.gauge(
                "minecraft_system_memory_total_bytes",
                "Total physical memory of the host, in bytes.",
                total,
            );
        }
        if let Some(used) = sys.used_memory {
            r.gauge(
                "minecraft_system_memory_used_bytes",
                "Memory currently in use on the host, in bytes.",
                used,
            );
        }
        if let (Some(total), Some(used)) = (sys.total_memory, sys.used_memory) {
            r.gauge(
                "minecraft_system_memory_free_bytes",
                "Memory currently available on the host, in bytes.",
                total.saturating_sub(used),
            );
        }
        if let (Some(name), Some(version)) = (&sys.os_name, &sys.os_version) {
            r.help(
                "minecraft_system_os_info",
                "Operating system information. Always 1.",
            );
            r.type_("minecraft_system_os_info", "gauge");
            r.sample(
                "minecraft_system_os_info",
                &[("name", name), ("version", version)],
                1,
            );
        }
    }

    // --- Server ------------------------------------------------------------

    r.help(
        "minecraft_server_info",
        "Server build information. Always 1.",
    );
    r.type_("minecraft_server_info", "gauge");
    r.sample(
        "minecraft_server_info",
        &[
            ("implementation", "pumpkin"),
            ("version", &sys.pumpkin_version),
        ],
        1,
    );

    r.gauge(
        "minecraft_server_players_online",
        "Number of players currently connected.",
        server.get_player_count(),
    );
    r.gauge(
        "minecraft_server_players_max",
        "Configured maximum number of players.",
        server.get_max_players(),
    );
    r.gauge(
        "minecraft_server_tps",
        "Actual ticks per second, averaged over the last 60 seconds from the server tick counter.",
        stats.actual_tps(),
    );
    r.gauge(
        "minecraft_server_tps_uncapped",
        "Pumpkin's raw TPS estimate (1000 / MSPT), uncapped. Values above 20 are normal on an idle server.",
        server.get_tps(),
    );
    r.gauge(
        "minecraft_mspt_milliseconds",
        "Rolling average tick work time over the last 100 ticks, in milliseconds. Excludes idle time; values above 50 ms mean the server cannot keep up with 20 TPS.",
        server.get_mspt(),
    );

    let server_tick = stats.server_tick.load(std::sync::atomic::Ordering::Relaxed);
    r.gauge(
        "minecraft_server_uptime_seconds",
        "Seconds since the server started, measured with a monotonic wall clock so low TPS does not make it fall behind.",
        stats.uptime_seconds(),
    );
    r.counter(
        "minecraft_server_ticks_total",
        "Server tick number, counted since the server started. Rate gives actual ticks per second.",
        server_tick,
    );

    stats.render_tick_histogram(&mut r);

    r.gauge(
        "minecraft_server_whitelist_enabled",
        "Whether the whitelist is enabled (1) or not (0).",
        enabled(server.has_whitelist()),
    );
    r.gauge(
        "minecraft_server_online_mode",
        "Whether online mode (Mojang authentication) is enabled (1) or not (0).",
        enabled(server.is_online_mode()),
    );
    r.gauge(
        "minecraft_server_hardcore",
        "Whether hardcore mode is enabled (1) or not (0).",
        enabled(server.is_hardcore()),
    );
    r.gauge(
        "minecraft_server_allow_nether",
        "Whether the Nether is enabled (1) or not (0).",
        enabled(server.get_allow_nether()),
    );
    r.gauge(
        "minecraft_server_allow_end",
        "Whether the End is enabled (1) or not (0).",
        enabled(server.get_allow_end()),
    );
    r.gauge(
        "minecraft_server_view_distance_chunks",
        "Maximum view distance, in chunks.",
        server.get_view_distance(),
    );
    r.gauge(
        "minecraft_server_simulation_distance_chunks",
        "Maximum simulation distance, in chunks.",
        server.get_simulation_distance(),
    );

    r.help(
        "minecraft_server_difficulty",
        "Current server difficulty. Always 1, with the level in a label.",
    );
    r.type_("minecraft_server_difficulty", "gauge");
    r.sample(
        "minecraft_server_difficulty",
        &[("difficulty", difficulty_name(server.get_difficulty()))],
        1,
    );

    // --- Players (also used for per-world counts) --------------------------

    let players = server.get_all_players();

    // --- Worlds ------------------------------------------------------------

    let worlds = server.get_all_worlds();
    r.gauge(
        "minecraft_server_worlds",
        "Number of loaded worlds.",
        worlds.len(),
    );

    // Several worlds (for example the default overworld, nether and end) can
    // share the same folder name, so the world name alone is not unique. Key
    // by name and dimension to count every online player exactly once.
    let mut world_player_counts: BTreeMap<(String, String), u32> = BTreeMap::new();
    for player in &players {
        let world = player.get_world();
        let key = (world.get_name(), world.get_dimension());
        *world_player_counts.entry(key).or_insert(0) += 1;
    }

    r.help(
        "minecraft_world_players",
        "Number of players in each world.",
    );
    r.type_("minecraft_world_players", "gauge");
    if config.collect_entities {
        r.help(
            "minecraft_world_entities",
            "Number of loaded entities in each world.",
        );
        r.type_("minecraft_world_entities", "gauge");
    }
    r.help(
        "minecraft_world_time_ticks",
        "Current time of day per world.",
    );
    r.type_("minecraft_world_time_ticks", "gauge");
    r.help(
        "minecraft_world_age_ticks",
        "Total age of each world in ticks.",
    );
    r.type_("minecraft_world_age_ticks", "gauge");
    r.help(
        "minecraft_world_raining",
        "Whether it is raining in the world (1) or not (0).",
    );
    r.type_("minecraft_world_raining", "gauge");
    r.help(
        "minecraft_world_thundering",
        "Whether there is a thunderstorm in the world (1) or not (0).",
    );
    r.type_("minecraft_world_thundering", "gauge");
    r.help(
        "minecraft_world_border_diameter",
        "Current world border diameter, in blocks.",
    );
    r.type_("minecraft_world_border_diameter", "gauge");

    for world in &worlds {
        let world_name = world.get_name();
        let dimension = world.get_dimension();
        let labels = [
            ("world", world_name.as_str()),
            ("dimension", dimension.as_str()),
        ];
        r.sample(
            "minecraft_world_players",
            &labels,
            world_player_counts
                .get(&(world_name.clone(), dimension.clone()))
                .copied()
                .unwrap_or(0),
        );
        if config.collect_entities {
            r.sample(
                "minecraft_world_entities",
                &labels,
                world.get_entities().len(),
            );
        }
        r.sample(
            "minecraft_world_time_ticks",
            &labels,
            world.get_time_of_day(),
        );
        r.sample("minecraft_world_age_ticks", &labels, world.get_world_age());
        r.sample(
            "minecraft_world_raining",
            &labels,
            enabled(world.is_raining()),
        );
        r.sample(
            "minecraft_world_thundering",
            &labels,
            enabled(world.is_thundering()),
        );
        r.sample(
            "minecraft_world_border_diameter",
            &labels,
            world.get_world_border().get_diameter(),
        );
    }

    // --- Players -----------------------------------------------------------

    r.help(
        "minecraft_server_players_by_gamemode",
        "Number of online players per game mode.",
    );
    r.type_("minecraft_server_players_by_gamemode", "gauge");
    let mut gamemode_counts = [0u32; 4];
    for player in &players {
        gamemode_counts[gamemode_index(player.get_gamemode())] += 1;
    }
    for (index, mode) in [
        GameMode::Survival,
        GameMode::Creative,
        GameMode::Adventure,
        GameMode::Spectator,
    ]
    .iter()
    .enumerate()
    {
        r.sample(
            "minecraft_server_players_by_gamemode",
            &[("gamemode", gamemode_name(*mode))],
            gamemode_counts[index],
        );
    }

    if config.collect_players {
        r.help(
            "minecraft_player_online",
            "Always 1 for an online player. The player is identified by name and UUID.",
        );
        r.type_("minecraft_player_online", "gauge");
        for player in &players {
            let name = player.get_name();
            let id = uuid::to_string(player.get_id());
            r.sample(
                "minecraft_player_online",
                &[("player", &name), ("uuid", &id)],
                1,
            );
        }

        r.help(
            "minecraft_player_ping_milliseconds",
            "Current round-trip latency of each online player, in milliseconds.",
        );
        r.type_("minecraft_player_ping_milliseconds", "gauge");
        for player in &players {
            let name = player.get_name();
            r.sample(
                "minecraft_player_ping_milliseconds",
                &[("player", &name)],
                player.get_ping(),
            );
        }

        r.help(
            "minecraft_player_health",
            "Current health of each online player.",
        );
        r.type_("minecraft_player_health", "gauge");
        for player in &players {
            let name = player.get_name();
            r.sample(
                "minecraft_player_health",
                &[("player", &name)],
                player.get_health(),
            );
        }

        r.help(
            "minecraft_player_food_level",
            "Current food level of each online player (0-20).",
        );
        r.type_("minecraft_player_food_level", "gauge");
        for player in &players {
            let name = player.get_name();
            r.sample(
                "minecraft_player_food_level",
                &[("player", &name)],
                player.get_food_level(),
            );
        }
    }

    // --- Player activity counters -----------------------------------------

    use std::sync::atomic::Ordering::Relaxed;
    r.counter(
        "minecraft_player_joins_total",
        "Player joins since the plugin loaded.",
        stats.joins.load(Relaxed),
    );
    r.counter(
        "minecraft_player_leaves_total",
        "Player leaves since the plugin loaded.",
        stats.leaves.load(Relaxed),
    );
    r.counter(
        "minecraft_chat_messages_total",
        "Chat messages sent by players since the plugin loaded.",
        stats.chats.load(Relaxed),
    );
    r.counter(
        "minecraft_commands_total",
        "Commands sent by players since the plugin loaded.",
        stats.commands.load(Relaxed),
    );
    r.counter(
        "minecraft_block_breaks_total",
        "Blocks broken since the plugin loaded.",
        stats.block_breaks.load(Relaxed),
    );
    r.counter(
        "minecraft_block_places_total",
        "Blocks placed since the plugin loaded.",
        stats.block_places.load(Relaxed),
    );

    // --- Exporter self-metrics --------------------------------------------

    r.counter(
        "minecraft_exporter_scrapes_total",
        "Number of /metrics scrapes served.",
        stats.scrapes.load(Relaxed),
    );
    r.counter(
        "minecraft_exporter_http_requests_total",
        "Number of HTTP requests handled by the exporter.",
        stats.requests.load(Relaxed),
    );
    r.counter(
        "minecraft_exporter_http_errors_total",
        "Number of failed HTTP requests handled by the exporter.",
        stats.errors.load(Relaxed),
    );
    r.gauge(
        "minecraft_exporter_connections",
        "Number of open HTTP connections.",
        stats.connections.load(Relaxed),
    );
    r.gauge(
        "minecraft_exporter_last_scrape_duration_seconds",
        "Duration of the previous scrape, in seconds.",
        stats.last_scrape_nanos.load(Relaxed) as f64 / 1_000_000_000.0,
    );

    let elapsed = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    stats
        .last_scrape_nanos
        .store(elapsed, std::sync::atomic::Ordering::Relaxed);

    r.into_string()
}

fn gamemode_index(mode: GameMode) -> usize {
    match mode {
        GameMode::Survival => 0,
        GameMode::Creative => 1,
        GameMode::Adventure => 2,
        GameMode::Spectator => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_label_values() {
        assert_eq!(
            escape_label("plain"),
            "plain",
            "plain labels should be unchanged"
        );
        assert_eq!(escape_label("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
    }

    #[test]
    fn renders_a_complete_gauge() {
        let mut renderer = Renderer::new();
        renderer.gauge("example_metric", "An example.", 42);
        assert_eq!(
            renderer.into_string(),
            "# HELP example_metric An example.\n# TYPE example_metric gauge\nexample_metric 42\n"
        );
    }

    #[test]
    fn renders_labeled_samples() {
        let mut renderer = Renderer::new();
        renderer.help("example_metric", "An example.");
        renderer.type_("example_metric", "gauge");
        renderer.sample(
            "example_metric",
            &[("world", "world"), ("dimension", "minecraft:overworld")],
            1,
        );
        assert_eq!(
            renderer.into_string(),
            "# HELP example_metric An example.\n# TYPE example_metric gauge\nexample_metric{world=\"world\",dimension=\"minecraft:overworld\"} 1\n"
        );
    }
}
