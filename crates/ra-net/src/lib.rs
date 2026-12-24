//! Player-friendly adaptive RTS lockstep / 8-tick snapshot prediction netcode,
//! compact Westwood 47-`EventClass` binary wire protocol, room manifest alignment,
//! rollback-safe audio deduplication, and `.rarpl` deterministic replay archives.
//!
//! Strictly `#![forbid(unsafe_code)]`, zero production `unwrap`/`expect`, and
//! OS-clock-free so native 64-bit clients and `wasm32-unknown-unknown` share the
//! exact same deterministic networking kernel.

#![forbid(unsafe_code)]

pub mod audio;
pub mod codec;
pub mod command;
pub mod lockstep;
pub mod manifest;
pub mod replay;

pub use audio::{AudioAction, AudioCancelEvent, AudioRollbackTracker, AUDIO_CANCEL_FADE_MS};
pub use codec::{
    decode_command, decode_packet, encode_command, encode_packet, CodecError, MAX_CHAT_BYTES,
    MAX_COMMANDS_PER_PACKET, MAX_UNITS_PER_COMMAND, PACKET_MAGIC, PROTOCOL_VERSION,
};
pub use command::{
    BuildingOpKind, EventType, NetCommand, NetPacket, ProduceAction, SessionControlKind,
    UnitOrderKind, WaypointOpKind, WESTWOOD_EVENT_COUNT,
};
pub use lockstep::{
    fold_blake3_64, AdaptiveLockstepEngine, AuthoritativeTurn, DesyncEvent, LocalAckEvent,
    LockstepError, RollbackMarker, SyncMode, TurnStepReport, LOW_RTT_THRESHOLD_MS, MAX_PLAYERS,
    PREDICTION_WINDOW_TICKS,
};
pub use manifest::{ManifestMismatch, ModPackHash, RoomManifest, RoomManifestGuard};
pub use ra_core::ENGINE_VERSION;
pub use replay::{
    KeyframeIndexEntry, ReplayArchive, ReplayHeader, ReplayPlayerSlot, ReplayTurn,
    KEYFRAME_INTERVAL_TICKS, RARPL_MAGIC,
};
