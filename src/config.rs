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
    pub collect_players: bool,
    /// Count loaded entities in every world on each scrape. This walks the
    /// entity list, so disable it on very large servers.
    pub collect_entities: bool,
    /// Collect CPU and memory information from the host.
    pub collect_system: bool,
    /// Maximum number of simultaneous HTTP connections.
    pub max_connections: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            address: "127.0.0.1:9940".to_string(),
            collect_players: true,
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
# This creates one time series per online player.
collect_players = true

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
        assert!(config.collect_players);
        assert!(config.collect_entities);
        assert!(config.collect_system);
        assert_eq!(config.max_connections, 32);
    }

    #[test]
    fn partial_config_uses_defaults() {
        let config: Config = toml::from_str("collect_players = false\n").unwrap();
        assert!(!config.collect_players);
        assert!(config.collect_entities);
        assert_eq!(config.address, "127.0.0.1:9940");
    }
}
