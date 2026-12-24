//! Dual-layer passability bitboards, 2-level 64-bit spatial bitset threat index,
//! bounded zero-float integer octile A*, HPA* macro-corridors, and LRU-cached
//! multi-unit Flow-Field pathfinding.
//!
//! Strictly `#![no_std]` + `alloc` and `#![forbid(unsafe_code)]` with zero floating-point
//! simulation arithmetic so native 64-bit and `wasm32-unknown-unknown` builds produce
//! bit-identical paths and target selections on every tick.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod grid;
pub mod pathfind;
pub mod spatial;

pub use grid::{
    Bitboard256, BridgeKind, ElevationLayer, MovementZone, PassabilityGrid, SubCell, TerrainKind,
    BITBOARD_WORDS, MAX_MAP_CELLS, MAX_MAP_DIM, SUBCELL_ALL_MASK, SUBCELL_CENTER, SUBCELL_NE,
    SUBCELL_NW, SUBCELL_SE, SUBCELL_SW,
};
pub use pathfind::{
    chebyshev_distance, AStarPath, BoundedAStar, FlowField, FlowFieldCache, FlowFieldKey,
    HpaMacroGraph, PathNode, PathfindingEngine, SteeringStep, DIRS8, FLOW_REACHED,
    FLOW_UNREACHABLE,
};
pub use ra_core::ENGINE_VERSION;
pub use spatial::{
    FineBitset, MacroBitset, SpatialBitsetIndex, SpatialEntry, ThreatCandidate, ThreatQuery,
    CHUNKS_PER_AXIS, CHUNK_DIM, CHUNK_SHIFT, FINE_PER_AXIS, FINE_SHIFT, FINE_WORDS, MAX_HOUSES,
    NUM_CHUNKS, NUM_FINE, TARGET_AIR, TARGET_BUILDING, TARGET_GROUND, TARGET_NAVAL,
    TARGET_STEALTHED,
};
