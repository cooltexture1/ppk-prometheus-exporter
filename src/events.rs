// SPDX-License-Identifier: GPL-3.0-only

//! Event handlers that feed activity counters.

use std::sync::{Arc, atomic::Ordering};

use pumpkin_plugin_api::{
    EventHandler, Server,
    events::{
        BlockBreakEvent, BlockPlaceEvent, PlayerChatEvent, PlayerCommandSendEvent, PlayerJoinEvent,
        PlayerLeaveEvent, ServerTickEndEvent,
    },
    wit::pumpkin::plugin::event::{
        BlockBreakEventData, BlockPlaceEventData, PlayerChatEventData, PlayerCommandSendEventData,
        PlayerJoinEventData, PlayerLeaveEventData, ServerTickEndEventData,
    },
};

use crate::stats::Stats;

macro_rules! counter_handler {
    ($handler:ident, $event:ty, $data:ty, $field:ident) => {
        pub struct $handler(pub Arc<Stats>);

        impl EventHandler<$event> for $handler {
            fn handle(&self, _server: Server, event: $data) -> $data {
                self.0.$field.fetch_add(1, Ordering::Relaxed);
                event
            }
        }
    };
}

counter_handler!(JoinHandler, PlayerJoinEvent, PlayerJoinEventData, joins);
counter_handler!(LeaveHandler, PlayerLeaveEvent, PlayerLeaveEventData, leaves);
counter_handler!(ChatHandler, PlayerChatEvent, PlayerChatEventData, chats);
counter_handler!(
    CommandHandler,
    PlayerCommandSendEvent,
    PlayerCommandSendEventData,
    commands
);
counter_handler!(
    BlockBreakHandler,
    BlockBreakEvent,
    BlockBreakEventData,
    block_breaks
);
counter_handler!(
    BlockPlaceHandler,
    BlockPlaceEvent,
    BlockPlaceEventData,
    block_places
);

/// Records tick duration and the number of completed ticks.
pub struct TickHandler(pub Arc<Stats>);

impl EventHandler<ServerTickEndEvent> for TickHandler {
    fn handle(&self, _server: Server, event: ServerTickEndEventData) -> ServerTickEndEventData {
        self.0.observe_tick(event.tick, event.duration_nanos);
        event
    }
}
