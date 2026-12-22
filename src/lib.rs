// SPDX-License-Identifier: GPL-3.0-only

//! `ppk-prometheus-exporter` — a Prometheus exporter for Pumpkin.
//!
//! Runs a small HTTP server inside the plugin sandbox and exposes server,
//! world, player and activity metrics in the Prometheus text format.
//!
//! The plugin binds a TCP port (`network.tcp.bind`), reads/writes its config
//! in `plugins/data/ppk-prometheus-exporter/config.toml` and, when allowed,
//! reads host CPU/memory information.

mod config;
mod events;
mod http;
mod metrics;
mod stats;

use std::sync::{Arc, Mutex};

use pumpkin_plugin_api::{
    Context, Plugin, PluginMetadata,
    events::{
        BlockBreakEvent, BlockPlaceEvent, EventPriority, PlayerChatEvent,
        PlayerCommandPreprocessEvent, PlayerJoinEvent, PlayerLeaveEvent, ServerTickEndEvent,
    },
    permissions, scheduler,
};
use tracing::{error, info};

use crate::http::HttpServer;
use crate::stats::Stats;

struct PrometheusExporter {
    runtime: Mutex<Option<Runtime>>,
}

struct Runtime {
    http: Arc<HttpServer>,
    task_id: u32,
}

impl Plugin for PrometheusExporter {
    fn new() -> Self {
        Self {
            runtime: Mutex::new(None),
        }
    }

    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            name: "ppk-prometheus-exporter".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            authors: vec!["ppk".into()],
            description: "Prometheus metrics for Pumpkin over a local HTTP endpoint. Per-player metrics are opt-in; no data is sent to the plugin author.".into(),
            dependencies: vec![],
            permissions: vec![
                permissions::NETWORK_TCP.to_string(),
                permissions::NETWORK_TCP_BIND.to_string(),
                permissions::FS_READ_DATA.to_string(),
                permissions::FS_WRITE_DATA.to_string(),
                permissions::SYS_INFO.to_string(),
            ],
        }
    }

    async fn on_load(&self, context: Context) -> pumpkin_plugin_api::Result<()> {
        let data_folder = context.get_data_folder();
        let config = config::load(&data_folder);
        info!(
            "loading config from {}",
            config::config_path(&data_folder).display()
        );

        let stats = Arc::new(Stats::new());
        stats.refresh_sys_info(&context.get_server());
        let notice = config.join_notice();
        let http = Arc::new(HttpServer::bind(config, stats.clone()).map_err(|e| {
            error!("could not start HTTP server: {e}");
            e
        })?);

        context.register_event_handler::<PlayerJoinEvent, _>(
            events::JoinHandler {
                stats: stats.clone(),
                notice,
            },
            EventPriority::Low,
            false,
        );
        context.register_event_handler::<PlayerLeaveEvent, _>(
            events::LeaveHandler(stats.clone()),
            EventPriority::Low,
            false,
        );
        context.register_event_handler::<PlayerChatEvent, _>(
            events::ChatHandler(stats.clone()),
            EventPriority::Low,
            false,
        );
        context.register_event_handler::<PlayerCommandPreprocessEvent, _>(
            events::CommandPreprocessHandler(stats.clone()),
            EventPriority::Low,
            false,
        );
        context.register_event_handler::<BlockBreakEvent, _>(
            events::BlockBreakHandler(stats.clone()),
            EventPriority::Low,
            false,
        );
        context.register_event_handler::<BlockPlaceEvent, _>(
            events::BlockPlaceHandler(stats.clone()),
            EventPriority::Low,
            false,
        );
        context.register_event_handler::<ServerTickEndEvent, _>(
            events::TickHandler(stats),
            EventPriority::Low,
            false,
        );

        let task_http = http.clone();
        let task_id = scheduler::schedule_repeating_task(1, 1, move |server| {
            let task_http = task_http.clone();
            async move {
                task_http.tick(&server);
            }
        });

        info!(
            "Prometheus exporter ready at http://{}/metrics",
            http.local_addr()
        );

        *self.runtime.lock().unwrap_or_else(|e| e.into_inner()) = Some(Runtime { http, task_id });
        Ok(())
    }

    async fn on_unload(&self, _context: Context) -> pumpkin_plugin_api::Result<()> {
        if let Some(runtime) = self
            .runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            scheduler::cancel_task(runtime.task_id);
            runtime.http.shutdown();
        }
        info!("ppk-prometheus-exporter unloaded");
        Ok(())
    }
}

pumpkin_plugin_api::register_plugin!(PrometheusExporter);
