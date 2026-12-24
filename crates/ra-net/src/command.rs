//! Westwood RA2/YR 47-`EventClass` command model plus Red Alert Web extensions
//! (`DevHotReloadLua`, `MountPackAck`, `FrameSync`).

use ra_core::{CellCoord, CoordStruct, GenerationalId};
use serde::{Deserialize, Serialize};

/// Exact number of classic Westwood RA2/YR `EventClass` types (`0..=46`).
pub const WESTWOOD_EVENT_COUNT: usize = 47;

/// Wire discriminant covering all 47 classic Westwood RA2/YR `EventClass` types (`0..=46`)
/// plus Red Alert Web protocol extensions (`47..=49`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum EventType {
    Empty = 0,
    Alley = 1,
    MegaMission = 2,
    Idle = 3,
    Scatter = 4,
    Destruct = 5,
    Deploy = 6,
    Detonate = 7,
    Place = 8,
    Options = 9,
    GameSpeed = 10,
    Produce = 11,
    Suspend = 12,
    Abandon = 13,
    Primary = 14,
    SpecialPlace = 15,
    Exit = 16,
    Animation = 17,
    Repair = 18,
    Sell = 19,
    SellCell = 20,
    Special = 21,
    FrameSync = 22,
    Message = 23,
    ResponseTime = 24,
    FrameSendRate = 25,
    SaveGame = 26,
    Archive = 27,
    AddPlayer = 28,
    Timing = 29,
    ProcessTime = 30,
    PageUser = 31,
    RemovePlayer = 32,
    LatencyFudge = 33,
    MegaFrameInfo = 34,
    PacketTiming = 35,
    AboutToExit = 36,
    FallbackHostHandle = 37,
    AddressChange = 38,
    PlanConnect = 39,
    PlanCommit = 40,
    PlanNodeDelete = 41,
    AllCheer = 42,
    AbandonAll = 43,
    CarryallUnload = 44,
    BeaconPlace = 45,
    BeaconDelete = 46,
    /// Red Alert Web extension: deterministic tick-boundary Lua script hot reload.
    DevHotReloadLua = 47,
    /// Red Alert Web extension: remote Mod pack CAS mount acknowledgement.
    MountPackAck = 48,
    /// Red Alert Web extension: custom mod script command payload.
    CustomExtension = 49,
}

impl EventType {
    /// Converts a raw wire discriminant (`0..=49`) into an [`EventType`].
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Empty),
            1 => Some(Self::Alley),
            2 => Some(Self::MegaMission),
            3 => Some(Self::Idle),
            4 => Some(Self::Scatter),
            5 => Some(Self::Destruct),
            6 => Some(Self::Deploy),
            7 => Some(Self::Detonate),
            8 => Some(Self::Place),
            9 => Some(Self::Options),
            10 => Some(Self::GameSpeed),
            11 => Some(Self::Produce),
            12 => Some(Self::Suspend),
            13 => Some(Self::Abandon),
            14 => Some(Self::Primary),
            15 => Some(Self::SpecialPlace),
            16 => Some(Self::Exit),
            17 => Some(Self::Animation),
            18 => Some(Self::Repair),
            19 => Some(Self::Sell),
            20 => Some(Self::SellCell),
            21 => Some(Self::Special),
            22 => Some(Self::FrameSync),
            23 => Some(Self::Message),
            24 => Some(Self::ResponseTime),
            25 => Some(Self::FrameSendRate),
            26 => Some(Self::SaveGame),
            27 => Some(Self::Archive),
            28 => Some(Self::AddPlayer),
            29 => Some(Self::Timing),
            30 => Some(Self::ProcessTime),
            31 => Some(Self::PageUser),
            32 => Some(Self::RemovePlayer),
            33 => Some(Self::LatencyFudge),
            34 => Some(Self::MegaFrameInfo),
            35 => Some(Self::PacketTiming),
            36 => Some(Self::AboutToExit),
            37 => Some(Self::FallbackHostHandle),
            38 => Some(Self::AddressChange),
            39 => Some(Self::PlanConnect),
            40 => Some(Self::PlanCommit),
            41 => Some(Self::PlanNodeDelete),
            42 => Some(Self::AllCheer),
            43 => Some(Self::AbandonAll),
            44 => Some(Self::CarryallUnload),
            45 => Some(Self::BeaconPlace),
            46 => Some(Self::BeaconDelete),
            47 => Some(Self::DevHotReloadLua),
            48 => Some(Self::MountPackAck),
            49 => Some(Self::CustomExtension),
            _ => None,
        }
    }

    /// Returns `true` if this event belongs to the classic 47 Westwood `EventClass` types (`0..=46`).
    #[inline(always)]
    pub const fn is_westwood_core(self) -> bool {
        (self as u8) < WESTWOOD_EVENT_COUNT as u8
    }
}

/// Unit-group command sub-type (maps 1-to-1 to Westwood `EventType` unit verbs).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UnitOrderKind {
    Idle = 3,
    Scatter = 4,
    Deploy = 6,
    Detonate = 7,
    AllCheer = 42,
    CarryallUnload = 44,
}

impl UnitOrderKind {
    pub const fn event_type(self) -> EventType {
        match self {
            Self::Idle => EventType::Idle,
            Self::Scatter => EventType::Scatter,
            Self::Deploy => EventType::Deploy,
            Self::Detonate => EventType::Detonate,
            Self::AllCheer => EventType::AllCheer,
            Self::CarryallUnload => EventType::CarryallUnload,
        }
    }

    pub const fn from_event_type(ev: EventType) -> Option<Self> {
        match ev {
            EventType::Idle => Some(Self::Idle),
            EventType::Scatter => Some(Self::Scatter),
            EventType::Deploy => Some(Self::Deploy),
            EventType::Detonate => Some(Self::Detonate),
            EventType::AllCheer => Some(Self::AllCheer),
            EventType::CarryallUnload => Some(Self::CarryallUnload),
            _ => None,
        }
    }
}

/// Factory production queue action (`Produce`, `Suspend`, `Abandon`, `AbandonAll`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProduceAction {
    Start = 11,
    Suspend = 12,
    Abandon = 13,
    AbandonAll = 43,
}

impl ProduceAction {
    pub const fn event_type(self) -> EventType {
        match self {
            Self::Start => EventType::Produce,
            Self::Suspend => EventType::Suspend,
            Self::Abandon => EventType::Abandon,
            Self::AbandonAll => EventType::AbandonAll,
        }
    }

    pub const fn from_event_type(ev: EventType) -> Option<Self> {
        match ev {
            EventType::Produce => Some(Self::Start),
            EventType::Suspend => Some(Self::Suspend),
            EventType::Abandon => Some(Self::Abandon),
            EventType::AbandonAll => Some(Self::AbandonAll),
            _ => None,
        }
    }
}

/// Building placement, primary factory, rally point (`Archive`), repair, and sell operations.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BuildingOpKind {
    Place = 8,
    SetPrimary = 14,
    ToggleRepair = 18,
    SellBuilding = 19,
    SellCell = 20,
    SetRallyArchive = 27,
}

impl BuildingOpKind {
    pub const fn event_type(self) -> EventType {
        match self {
            Self::Place => EventType::Place,
            Self::SetPrimary => EventType::Primary,
            Self::ToggleRepair => EventType::Repair,
            Self::SellBuilding => EventType::Sell,
            Self::SellCell => EventType::SellCell,
            Self::SetRallyArchive => EventType::Archive,
        }
    }

    pub const fn from_event_type(ev: EventType) -> Option<Self> {
        match ev {
            EventType::Place => Some(Self::Place),
            EventType::Primary => Some(Self::SetPrimary),
            EventType::Repair => Some(Self::ToggleRepair),
            EventType::Sell => Some(Self::SellBuilding),
            EventType::SellCell => Some(Self::SellCell),
            EventType::Archive => Some(Self::SetRallyArchive),
            _ => None,
        }
    }
}

/// Waypoint planning mode and multiplayer tactical beacon operations.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WaypointOpKind {
    PlanConnect = 39,
    PlanCommit = 40,
    PlanNodeDelete = 41,
    BeaconPlace = 45,
    BeaconDelete = 46,
}

impl WaypointOpKind {
    pub const fn event_type(self) -> EventType {
        match self {
            Self::PlanConnect => EventType::PlanConnect,
            Self::PlanCommit => EventType::PlanCommit,
            Self::PlanNodeDelete => EventType::PlanNodeDelete,
            Self::BeaconPlace => EventType::BeaconPlace,
            Self::BeaconDelete => EventType::BeaconDelete,
        }
    }

    pub const fn from_event_type(ev: EventType) -> Option<Self> {
        match ev {
            EventType::PlanConnect => Some(Self::PlanConnect),
            EventType::PlanCommit => Some(Self::PlanCommit),
            EventType::PlanNodeDelete => Some(Self::PlanNodeDelete),
            EventType::BeaconPlace => Some(Self::BeaconPlace),
            EventType::BeaconDelete => Some(Self::BeaconDelete),
            _ => None,
        }
    }
}

/// Remaining classic Westwood session, timing, pacing, and lifecycle control events.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SessionControlKind {
    Destruct = 5,
    Options = 9,
    GameSpeed = 10,
    Exit = 16,
    Animation = 17,
    ResponseTime = 24,
    FrameSendRate = 25,
    SaveGame = 26,
    AddPlayer = 28,
    Timing = 29,
    ProcessTime = 30,
    PageUser = 31,
    RemovePlayer = 32,
    LatencyFudge = 33,
    MegaFrameInfo = 34,
    PacketTiming = 35,
    AboutToExit = 36,
    FallbackHostHandle = 37,
    AddressChange = 38,
}

impl SessionControlKind {
    pub const fn event_type(self) -> EventType {
        match self {
            Self::Destruct => EventType::Destruct,
            Self::Options => EventType::Options,
            Self::GameSpeed => EventType::GameSpeed,
            Self::Exit => EventType::Exit,
            Self::Animation => EventType::Animation,
            Self::ResponseTime => EventType::ResponseTime,
            Self::FrameSendRate => EventType::FrameSendRate,
            Self::SaveGame => EventType::SaveGame,
            Self::AddPlayer => EventType::AddPlayer,
            Self::Timing => EventType::Timing,
            Self::ProcessTime => EventType::ProcessTime,
            Self::PageUser => EventType::PageUser,
            Self::RemovePlayer => EventType::RemovePlayer,
            Self::LatencyFudge => EventType::LatencyFudge,
            Self::MegaFrameInfo => EventType::MegaFrameInfo,
            Self::PacketTiming => EventType::PacketTiming,
            Self::AboutToExit => EventType::AboutToExit,
            Self::FallbackHostHandle => EventType::FallbackHostHandle,
            Self::AddressChange => EventType::AddressChange,
        }
    }

    pub const fn from_event_type(ev: EventType) -> Option<Self> {
        match ev {
            EventType::Destruct => Some(Self::Destruct),
            EventType::Options => Some(Self::Options),
            EventType::GameSpeed => Some(Self::GameSpeed),
            EventType::Exit => Some(Self::Exit),
            EventType::Animation => Some(Self::Animation),
            EventType::ResponseTime => Some(Self::ResponseTime),
            EventType::FrameSendRate => Some(Self::FrameSendRate),
            EventType::SaveGame => Some(Self::SaveGame),
            EventType::AddPlayer => Some(Self::AddPlayer),
            EventType::Timing => Some(Self::Timing),
            EventType::ProcessTime => Some(Self::ProcessTime),
            EventType::PageUser => Some(Self::PageUser),
            EventType::RemovePlayer => Some(Self::RemovePlayer),
            EventType::LatencyFudge => Some(Self::LatencyFudge),
            EventType::MegaFrameInfo => Some(Self::MegaFrameInfo),
            EventType::PacketTiming => Some(Self::PacketTiming),
            EventType::AboutToExit => Some(Self::AboutToExit),
            EventType::FallbackHostHandle => Some(Self::FallbackHostHandle),
            EventType::AddressChange => Some(Self::AddressChange),
            _ => None,
        }
    }
}

/// Deterministic RTS network command covering all 47 Westwood `EventClass` types plus
/// Red Alert Web hot-reload, Mod-pack mount, and per-tick `FrameSync` verification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetCommand {
    /// Classic `EventType::Empty` no-op heartbeat.
    Empty,
    /// Classic `EventType::MegaMission` with canonically sorted `GenerationalId` run-length encoding.
    MegaMission {
        units: Vec<GenerationalId>,
        mission: u8,
        target: Option<GenerationalId>,
        dest: CoordStruct,
        follow: Option<GenerationalId>,
        queued: bool,
    },
    /// Unit group verbs (`Idle`, `Scatter`, `Deploy`, `Detonate`, `AllCheer`, `CarryallUnload`).
    UnitOrder {
        kind: UnitOrderKind,
        units: Vec<GenerationalId>,
    },
    /// Factory production queue operations (`Produce`, `Suspend`, `Abandon`, `AbandonAll`).
    Produce {
        action: ProduceAction,
        factory_queue: u8,
        rtti_type: u16,
        count: u8,
    },
    /// Structure placement, primary factory, repair, sell, and rally-point (`Archive`) ops.
    BuildingOp {
        op: BuildingOpKind,
        building: Option<GenerationalId>,
        cell: CellCoord,
        rtti_type: u16,
    },
    /// Superweapon activation (`SpecialPlace` targeted / `Special` untargeted; supports 2-point Chronosphere).
    FireSuperWeapon {
        targeted: bool,
        sw_index: u16,
        target_cell: CellCoord,
        secondary_cell: Option<CellCoord>,
    },
    /// Diplomatic alliance toggle (`EventType::Alley`).
    AllianceOp { target_house: u8, allied: bool },
    /// Waypoint planning mode and multiplayer beacon placement/deletion.
    WaypointOp {
        op: WaypointOpKind,
        path_id: u16,
        node_index: u16,
        cell: CellCoord,
        units: Vec<GenerationalId>,
    },
    /// Session timing, speed, save, exit, and host-migration control events.
    SessionControl {
        kind: SessionControlKind,
        arg0: u32,
        arg1: u32,
    },
    /// In-game player chat message (`EventType::Message`).
    ChatMessage { scope: u8, text: String },
    /// Deterministic tick-boundary Lua script hot reload broadcast.
    DevHotReloadLua {
        script_path_hash: u64,
        content_blake3: [u8; 32],
        revision: u32,
    },
    /// Acknowledgement of remote Mod pack mount at a synchronized tick.
    MountPackAck { pack_hash: [u8; 32], accepted: bool },
    /// Per-tick state checksum (`EventType::FrameSync`) carrying folded 64-bit BLAKE3 digest.
    FrameSync { tick: u32, folded_blake3_64: u64 },
    /// Extensible custom mod script command.
    CustomExtension { tag: u32, payload: Vec<u8> },
}

impl NetCommand {
    /// Returns the exact [`EventType`] wire tag corresponding to this command.
    pub const fn event_type(&self) -> EventType {
        match self {
            Self::Empty => EventType::Empty,
            Self::MegaMission { .. } => EventType::MegaMission,
            Self::UnitOrder { kind, .. } => kind.event_type(),
            Self::Produce { action, .. } => action.event_type(),
            Self::BuildingOp { op, .. } => op.event_type(),
            Self::FireSuperWeapon { targeted, .. } => {
                if *targeted {
                    EventType::SpecialPlace
                } else {
                    EventType::Special
                }
            }
            Self::AllianceOp { .. } => EventType::Alley,
            Self::WaypointOp { op, .. } => op.event_type(),
            Self::SessionControl { kind, .. } => kind.event_type(),
            Self::ChatMessage { .. } => EventType::Message,
            Self::DevHotReloadLua { .. } => EventType::DevHotReloadLua,
            Self::MountPackAck { .. } => EventType::MountPackAck,
            Self::FrameSync { .. } => EventType::FrameSync,
            Self::CustomExtension { .. } => EventType::CustomExtension,
        }
    }

    /// Sorts and deduplicates entity ID lists canonically so wire encoding is bit-identical.
    pub fn canonicalize_units(units: &mut Vec<GenerationalId>) {
        units.sort_unstable_by_key(|id| (id.generation, id.index));
        units.dedup();
    }
}

/// Framed multi-command packet sent by a single player slot for a target simulation tick.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetPacket {
    pub protocol_version: u8,
    pub sender_slot: u8,
    pub turn_tick: u32,
    pub commands: Vec<NetCommand>,
}
