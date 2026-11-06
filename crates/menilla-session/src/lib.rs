//! The WoW glue session's source behavior and native networking without an engine or window.
//! Applications seat the manager before GlueXML loads, deliver session events in wire
//! order, run its frame, and send its ordered requests through their IO owner.

mod commands;
#[cfg(not(target_arch = "wasm32"))]
pub mod io;
pub mod machine;
pub mod pin;
pub mod queue;
pub mod realm;
mod requests;
pub mod world;

pub use commands::{addon_wire_chat_type, ChatKind, ClientCommand, MoveKind};
pub use machine::{FrameContext, GlueMgr, RosterNames, ScreenState, SharedGlueMgr};
pub use requests::{
    CharRequest, GlueLogin, LoginFailedMessage, ParkGone, ParkRequest, ParkSender, RealmRequest,
};

/// The persisted 0-based selected row, written by EnterWorld in its call.
pub const CVAR_LAST_CHARACTER: &str = "lastCharacterIndex";

/// Environment credentials do not imply an unattended run.
pub fn unattended_from_env() -> bool {
    ["WOW_UNATTENDED", "WOW_CAPTURE", "WOW_RIG"]
        .iter()
        .any(|key| std::env::var_os(key).is_some())
}
