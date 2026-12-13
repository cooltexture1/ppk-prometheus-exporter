// SPDX-License-Identifier: GPL-3.0-only

//! Plugin configuration.
//!
//! The config lives in the plugin's private data folder as `config.toml`.
//! A commented default file is written on first start. If the file is missing
//! or malformed the built-in defaults are used, so a bad edit never prevents
//! the server from booting.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use tracing::{info, warn};

/// Configuration for the exporter.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Address the Prometheus HTTP endpoint binds to.
    pub address: String,
    /// Export one series per online player (name, UUID, ping, health, food).
    /// Disabled by default; enabling it exposes player-linked data.
    pub collect_players: bool,
    /// Chat notice sent to each joining player while `collect_players` is
    /// enabled. An empty string disables the notice.
    pub player_metrics_notice: String,
    /// Count loaded entities in every world on each scrape. This walks the
    /// entity list, so disable it on very large servers.
    pub collect_entities: bool,
    /// Collect CPU and memory information from the host.
    pub collect_system: bool,
    /// Maximum number of simultaneous HTTP connections.
    pub max_connections: usize,
}

impl Config {
    /// Returns the notice to send to joining players, if per-player metrics
    /// are enabled and a non-empty notice is configured.
    pub fn join_notice(&self) -> Option<String> {
        if !self.collect_players {
            return None;
        }
        let notice = self.player_metrics_notice.trim();
        (!notice.is_empty()).then(|| notice.to_string())
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            address: "127.0.0.1:9940".to_string(),
            collect_players: false,
            player_metrics_notice: "This server records per-player metrics (name, UUID, ping, health, food) for monitoring.".to_string(),
            collect_entities: true,
            collect_system: true,
            max_connections: 32,
        }
    }
}

const DEFAULT_CONFIG: &str = r#"# ppk-prometheus-exporter configuration
#
# Prometheus should scrape: http://<this-host>:9940/metrics
#
# Bind address for the HTTP endpoint. The default only accepts connections
# from the local machine. Use "0.0.0.0:9940" (or a specific interface) when
# Prometheus runs on another host, and firewall the port.
address = "127.0.0.1:9940"

# Export per-player series (online, ping, health, food level).
# This creates one time series per online player, so it is opt-in: leave it
# disabled unless you need per-player monitoring. Enabling it exposes player
# names and UUIDs to anyone who can scrape this endpoint.
collect_players = false

# Chat notice sent to each joining player while collect_players is enabled.
# Set to "" to send no notice.
player_metrics_notice = "This server records per-player metrics (name, UUID, ping, health, food) for monitoring."

# Count entities per world on every scrape. This walks every loaded entity,
# so it can be expensive on servers with many mobs. Turn it off if needed.
collect_entities = true

# Collect CPU count and memory usage from the host.
collect_system = true

# Maximum number of HTTP connections handled at the same time.
max_connections = 32
"#;

/// Loads the config from `<data_folder>/config.toml`, writing the default
/// file if it does not exist yet.
pub fn load(data_folder: &str) -> Config {
    let dir = Path::new(data_folder);
    let path = dir.join("config.toml");

    if let Err(e) = std::fs::create_dir_all(dir) {
        warn!("could not create plugin data folder {}: {e}", dir.display());
    }

    match std::fs::read_to_string(&path) {
        Ok(text) => match toml::from_str::<Config>(&text) {
            Ok(config) => config,
            Err(e) => {
                warn!(
                    "invalid config at {}: {e}; using built-in defaults",
                    path.display()
                );
                Config::default()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            write_default(&path);
            Config::default()
        }
        Err(e) => {
            warn!(
                "could not read {}: {e}; using built-in defaults",
                path.display()
            );
            Config::default()
        }
    }
}

fn write_default(path: &Path) {
    match std::fs::write(path, DEFAULT_CONFIG) {
        Ok(()) => info!("wrote default config to {}", path.display()),
        Err(e) => warn!("could not write default config to {}: {e}", path.display()),
    }
}

/// Returns the config path for logging purposes.
pub fn config_path(data_folder: &str) -> PathBuf {
    Path::new(data_folder).join("config.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let config = Config::default();
        assert_eq!(config.address, "127.0.0.1:9940");
        assert!(!config.collect_players);
        assert!(!config.player_metrics_notice.is_empty());
        assert!(config.collect_entities);
        assert!(config.collect_system);
        assert_eq!(config.max_connections, 32);
    }

    #[test]
    fn partial_config_uses_defaults() {
        let config: Config = toml::from_str("collect_players = true\n").unwrap();
        assert!(config.collect_players);
        assert!(!config.player_metrics_notice.is_empty());
        assert!(config.collect_entities);
        assert_eq!(config.address, "127.0.0.1:9940");
    }

    #[test]
    fn player_metrics_notice_can_be_disabled() {
        let config: Config =
            toml::from_str("collect_players = true\nplayer_metrics_notice = \"\"\n").unwrap();
        assert!(config.collect_players);
        assert!(config.player_metrics_notice.is_empty());
        assert_eq!(config.join_notice(), None);
    }

    #[test]
    fn join_notice_requires_per_player_metrics() {
        let mut config = Config::default();
        assert_eq!(config.join_notice(), None);

        config.collect_players = true;
        assert!(config.join_notice().is_some());

        config.player_metrics_notice = "  ".to_string();
        assert_eq!(config.join_notice(), None);
    }
}
