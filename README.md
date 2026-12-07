# ppk-prometheus-exporter

A [Prometheus](https://prometheus.io/) exporter for [Pumpkin](https://pumpkinmc.org/)
Minecraft servers, packaged as a WebAssembly Pumpkin plugin.

It runs a small HTTP server inside the plugin sandbox and exposes server, world,
player and activity metrics at `/metrics` in the Prometheus text format. It is
modelled after the Java/Fabric Prometheus exporters and uses the same
`minecraft_*` metric names where possible.

## Metrics

| Metric | Type | Labels | Description |
|---|---|---|---|
| `minecraft_server_info` | gauge | `implementation`, `version` | Pumpkin build. Always `1`. |
| `minecraft_server_players_online` | gauge | | Connected players. |
| `minecraft_server_players_max` | gauge | | Configured player limit. |
| `minecraft_server_tps` | gauge | | Actual ticks per second (60-second average from the tick counter). |
| `minecraft_server_tps_uncapped` | gauge | | Pumpkin's raw `1000 / MSPT` estimate. Values above 20 are normal on an idle server. |
| `minecraft_mspt_milliseconds` | gauge | | Average tick work time over the last 100 ticks. Excludes idle time. |
| `minecraft_server_uptime_seconds` | gauge | | Seconds since the server started ticking. |
| `minecraft_server_ticks_total` | counter | | Server tick number. `rate()` gives actual TPS. |
| `minecraft_server_tick_duration_seconds` | histogram | `le` | Tick work duration observed by the plugin. Excludes idle time. |
| `minecraft_server_whitelist_enabled` | gauge | | Whitelist on/off. |
| `minecraft_server_online_mode` | gauge | | Mojang authentication on/off. |
| `minecraft_server_hardcore` | gauge | | Hardcore mode on/off. |
| `minecraft_server_allow_nether` | gauge | | Nether enabled. |
| `minecraft_server_allow_end` | gauge | | End enabled. |
| `minecraft_server_view_distance_chunks` | gauge | | View distance. |
| `minecraft_server_simulation_distance_chunks` | gauge | | Simulation distance. |
| `minecraft_server_difficulty` | gauge | `difficulty` | Current difficulty. Always `1`. |
| `minecraft_server_worlds` | gauge | | Loaded worlds. |
| `minecraft_server_players_by_gamemode` | gauge | `gamemode` | Online players per game mode. |
| `minecraft_world_players` | gauge | `world`, `dimension` | Players per world. |
| `minecraft_world_entities` | gauge | `world`, `dimension` | Loaded entities per world. |
| `minecraft_world_time_ticks` | gauge | `world`, `dimension` | Time of day. |
| `minecraft_world_age_ticks` | gauge | `world`, `dimension` | World age. |
| `minecraft_world_raining` | gauge | `world`, `dimension` | Rain on/off. |
| `minecraft_world_thundering` | gauge | `world`, `dimension` | Thunderstorm on/off. |
| `minecraft_world_border_diameter` | gauge | `world`, `dimension` | World border diameter. |
| `minecraft_player_online` | gauge | `player`, `uuid` | Always `1` for each online player. |
| `minecraft_player_ping_milliseconds` | gauge | `player` | Player latency. |
| `minecraft_player_health` | gauge | `player` | Player health. |
| `minecraft_player_food_level` | gauge | `player` | Player food level. |
| `minecraft_player_joins_total` | counter | | Player joins since load. |
| `minecraft_player_leaves_total` | counter | | Player leaves since load. |
| `minecraft_chat_messages_total` | counter | | Chat messages since load. |
| `minecraft_commands_total` | counter | | Commands since load. |
| `minecraft_block_breaks_total` | counter | | Blocks broken since load. |
| `minecraft_block_places_total` | counter | | Blocks placed since load. |
| `minecraft_system_cpu_count` | gauge | | Logical CPUs. |
| `minecraft_system_memory_total_bytes` | gauge | | Host physical memory. |
| `minecraft_system_memory_used_bytes` | gauge | | Host memory in use. |
| `minecraft_system_memory_free_bytes` | gauge | | Host memory available. |
| `minecraft_system_os_info` | gauge | `name`, `version` | Operating system. Always `1`. |
| `minecraft_exporter_build_info` | gauge | `version`, `plugin` | Exporter build. Always `1`. |
| `minecraft_exporter_scrapes_total` | counter | | `/metrics` requests served. |
| `minecraft_exporter_http_requests_total` | counter | | All HTTP requests. |
| `minecraft_exporter_http_errors_total` | counter | | Failed HTTP requests. |
| `minecraft_exporter_connections` | gauge | | Open HTTP connections. |
| `minecraft_exporter_last_scrape_duration_seconds` | gauge | | Duration of the previous scrape. |

The per-player metrics are optional (they create one time series per online
player). Entity counting and host system metrics can also be disabled; see
[Configuration](#configuration).

### TPS vs MSPT

Pumpkin's host `get_tps()` returns `1000 / MSPT`, where MSPT is the average
tick **work** time. That value is uncapped and ignores the idle time the ticker
spends waiting between ticks, so an idle server can report thousands of
"TPS".

This exporter therefore exposes:

- `minecraft_server_tps` — actual ticks per second, computed from the server
  tick counter over the last 60 seconds. Use this for dashboards and alerts.
- `minecraft_server_tps_uncapped` — Pumpkin's raw `1000 / MSPT` estimate.
  Useful for diagnostics; values above 20 are normal when the server is idle.
- `minecraft_mspt_milliseconds` — average tick work time over the last 100
  ticks. It excludes idle time, so values above 50 ms mean the server cannot
  keep up with 20 TPS.
- `minecraft_server_tick_duration_seconds` — histogram of the same tick work
  duration.

You can also compute actual TPS in PromQL with
`rate(minecraft_server_ticks_total[5m])`.

## Install

1. Build the plugin or copy an existing `.wasm` file into your server's
   `plugins/` folder. Rename it to `ppk-prometheus-exporter.wasm` if you like;
   only the `.wasm` extension matters.
2. Start the server. Pumpkin asks you to approve the requested permissions:
   - `network.tcp` / `network.tcp.bind` — run the HTTP endpoint
   - `fs.read.data` / `fs.write.data` — read and create `config.toml`
   - `sys.info` — CPU and memory metrics
3. The exporter starts on `127.0.0.1:9940`. Check it with:

   ```bash
   curl http://127.0.0.1:9940/metrics
   ```

   `GET /health` returns `ok`, and `GET /` lists the endpoints.

The config file is created at:

```text
plugins/data/ppk-prometheus-exporter/config.toml
```

## Configuration

```toml
# Bind address. The default only accepts local connections. Use
# "0.0.0.0:9940" (or a specific interface) for a remote Prometheus.
address = "127.0.0.1:9940"

# One series per online player: online, ping, health and food level.
collect_players = true

# Count entities per world on each scrape. Disable on very large servers.
collect_entities = true

# Host CPU count and memory usage.
collect_system = true

# Maximum number of concurrent HTTP connections.
max_connections = 32
```

`address` must be a literal IP socket address such as `127.0.0.1:9940`,
`0.0.0.0:9940` or `[::]:9940`. Hostnames are not resolved.

Changes require a plugin reload or server restart, because the config is read
when the plugin loads.

## Prometheus

```yaml
scrape_configs:
  - job_name: pumpkin
    static_configs:
      - targets: ["127.0.0.1:9940"]
```

If Prometheus runs on another machine, either bind to `0.0.0.0`/a specific
interface and firewall the port, or keep the exporter on loopback and put a
reverse proxy in front of it.

## Perses dashboard

A ready-to-import [Perses](https://perses.dev/) dashboard is included:

```text
dashboards/ppk-prometheus-exporter.json
```

It contains six rows:

- **Overview** — players online/slots, TPS, MSPT, uptime, worlds
- **Tick performance** — actual TPS, MSPT and p50/p95/p99 tick work duration
- **Players** — game-mode breakdown, players over time, ping, health, food
- **Worlds** — players and entities per world, world time and age
- **Activity** — join/leave, chat/command and block break/place rates
- **System and exporter** — host memory, scrape duration, HTTP errors,
  connections and scrape count

Import it through the Perses UI (**Import Dashboard**) or with the CLI:

```bash
percli apply -f dashboards/ppk-prometheus-exporter.json --project <your-project>
```

The dashboard uses the default Prometheus datasource and exposes two variables:

- `job` — the Prometheus scrape job that contains the Pumpkin target
- `instance` — the exporter target

Both default to **All**, so the dashboard works across multiple Pumpkins. The
per-player, entity, and host-memory panels stay empty if
`collect_players`, `collect_entities`, or `collect_system` is disabled in the
plugin config.

If you import the JSON as a file instead of using `percli apply --project`,
set `metadata.project` to a project that exists on your Perses instance.

## How it works

- The HTTP server is non-blocking. A scheduled task runs once per tick,
  accepts pending connections and advances each request a little. No socket
  operation ever blocks the Minecraft tick thread.
- Each response uses `Connection: close`; Prometheus does not need keep-alive.
- Metrics are rendered on demand. Host system information
  (`get-sys-info`) is relatively expensive, so it is cached for 60 seconds and
  refreshed by the scheduled task instead of on every scrape.
- Activity counters are fed by typed plugin events (`PlayerJoinEvent`,
  `PlayerChatEvent`, `BlockBreakEvent`, …) and use atomics only.
- Responses are served at `/metrics`, `/health` (also `/healthz` and
  `/-/healthy`) and `/`.

## Build

Requirements: Rust and the `wasm32-wasip2` target.

```bash
rustup target add wasm32-wasip2
cargo build --release
```

`.cargo/config.toml` sets the target, so the plugin is written to:

```text
target/wasm32-wasip2/release/ppk_prometheus_exporter.wasm
```

For development builds without the target flag:

```bash
cargo build --target wasm32-wasip2
```

Unit tests cover config parsing, the metric text renderer and HTTP request
parsing. Because the default build target is WebAssembly, run them against the
host target:

```bash
cargo test --target x86_64-unknown-linux-gnu
```

Tested with Pumpkin `0.2.2+26.3-26.60` and `pumpkin-plugin-api` `0.2.1`.

## License

GPL-3.0-only. See [LICENSE](LICENSE).
