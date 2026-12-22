// SPDX-License-Identifier: GPL-3.0-only

//! Event handlers that feed activity counters.

use std::sync::{Arc, atomic::Ordering};

use pumpkin_plugin_api::{
    EventHandler, EventRef, Server, TextComponent,
    events::{
        BlockBreakEvent, BlockPlaceEvent, PlayerChatEvent, PlayerCommandPreprocessEvent,
        PlayerJoinEvent, PlayerLeaveEvent, ServerTickEndEvent,
    },
};

use crate::stats::Stats;

macro_rules! counter_handler {
    ($handler:ident, $event:ty, $field:ident) => {
        pub struct $handler(pub Arc<Stats>);

        impl EventHandler<$event> for $handler {
            async fn handle(&self, _server: Server, _event: EventRef<'_, $event>) {
                self.0.$field.fetch_add(1, Ordering::Relaxed);
            }
        }
    };
}

/// Counts joins and, while per-player metrics are enabled, tells the joining
/// player what the server records about them.
pub struct JoinHandler {
    pub stats: Arc<Stats>,
    pub notice: Option<String>,
}

impl EventHandler<PlayerJoinEvent> for JoinHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, PlayerJoinEvent>) {
        self.stats.joins.fetch_add(1, Ordering::Relaxed);
        if let Some(notice) = &self.notice {
            let Ok(data) = event.get() else {
                return;
            };
            data.player
                .send_system_message(TextComponent::text(notice.as_str()), false);
        }
    }
}

counter_handler!(LeaveHandler, PlayerLeaveEvent, leaves);
counter_handler!(ChatHandler, PlayerChatEvent, chats);
counter_handler!(
    CommandPreprocessHandler,
    PlayerCommandPreprocessEvent,
    commands
);
counter_handler!(BlockBreakHandler, BlockBreakEvent, block_breaks);
counter_handler!(BlockPlaceHandler, BlockPlaceEvent, block_places);

/// Records tick duration and the number of completed ticks.
pub struct TickHandler(pub Arc<Stats>);

impl EventHandler<ServerTickEndEvent> for TickHandler {
    async fn handle(&self, _server: Server, event: EventRef<'_, ServerTickEndEvent>) {
        let Ok(data) = event.get() else {
            return;
        };
        self.0.observe_tick(data.tick, data.duration_nanos);
    }
}
