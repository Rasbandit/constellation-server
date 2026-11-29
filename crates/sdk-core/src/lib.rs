//! The client side of a CWP session for games (design doc 21, D-145): the given set, the
//! checked bitset and the resume point, ack gating on `saved(gen)`, `Give::Later`, dedupe by
//! delivery uid, backoff, checks on untrusted frames, the save blob codec and the name map.
//!
//! Sans-IO: the core never touches a socket, a clock or a file. The host feeds it [`Input`]s
//! and calls [`Session::poll`] with `now`; it gets [`Output`]s back, and `on_item` runs only
//! inside `poll`. `no_std` with `alloc`.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod blob;
mod session;
mod text;
mod world;

#[cfg(test)]
mod tests;

pub use blob::{Blob, LocalSave, Mode, Source, Token};
pub use session::{Class, Event, Give, Input, Item, Output, Session, Status};
pub use world::World;

use alloc::string::String;

/// The `sdk.*` error keys (doc 21 section 1.3); messages are localized from the key.
pub mod keys {
    /// The id or name is not a location of this world.
    pub const UNKNOWN_LOCATION: &str = "sdk.unknown_location";
    /// The blob was written by a newer SDK; it is never overwritten.
    pub const SAVE_TOO_NEW: &str = "sdk.save_too_new";
    /// The blob fails its checks (doc 21 section 2.6).
    pub const SAVE_INVALID: &str = "sdk.save_invalid";
    /// The blob belongs to another world or world version.
    pub const WORLD_MISMATCH: &str = "sdk.world_mismatch";
    /// `saved` with a `gen` that `blob` never issued.
    pub const BAD_GEN: &str = "sdk.bad_gen";
    /// The given set is at `SAVE_GIVEN_MAX`; the item was given but not recorded.
    pub const GIVEN_OVERFLOW: &str = "sdk.given_overflow";
    /// `give_done` with an `item_seq` that is not pending.
    pub const NOT_PENDING: &str = "sdk.not_pending";
    /// `start_fresh` outside `NewTimeline`.
    pub const NOT_NEW_TIMELINE: &str = "sdk.not_new_timeline";
    /// A server frame failed the checks of doc 21 section 2.8; it was not delivered.
    pub const FRAME_INVALID: &str = "sdk.frame_invalid";
    /// The world's id table (`rando.lock`) could not be read.
    pub const WORLD_INVALID: &str = "sdk.world_invalid";
    /// The host or room key is malformed or above its cap.
    pub const BAD_ADDRESS: &str = "sdk.bad_address";
}

/// A synchronous error: a mistake in the call (doc 21 section 1.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    /// One of [`keys`].
    pub key: &'static str,
    /// What was wrong, for logs; never shown as the message.
    pub detail: String,
}

impl Error {
    pub(crate) fn new(key: &'static str, detail: impl Into<String>) -> Self {
        Self { key, detail: detail.into() }
    }
}
