//! Campaign `[TeamTypes]` / `[ScriptTypes]` AI squad VM (with Westwood 1-indexed
//! `JumpToLine` semantics) and per-tick `SimEventFeed` for `ra-lua`, `ra-audio`, and `ra-render`.

use ra_core::{Blake3Hasher, CellCoord, CoordStruct, GenerationalId, MissionOutcome};
use ra_ini::{MissionIr, ScriptStepDef, SuperWeaponType};

use crate::ecs::VeterancyRank;

/// Canonical Westwood `[ScriptTypes]` opcodes executed by [`TeamScriptVm`].
pub const SCRIPT_OP_ATTACK_NEAREST: u32 = 0;
pub const SCRIPT_OP_ATTACK_WAYPOINT: u32 = 1;
pub const SCRIPT_OP_MOVE_WAYPOINT: u32 = 3;
pub const SCRIPT_OP_GUARD_AREA: u32 = 5;
/// Westwood `JumpToLine`: **1-indexed** line number (`param = 1` jumps to step index `0`).
pub const SCRIPT_OP_JUMP_TO_LINE: u32 = 6;
pub const SCRIPT_OP_ASSIGN_MISSION: u32 = 11;
pub const SCRIPT_OP_PATROL_WAYPOINT: u32 = 16;
pub const SCRIPT_OP_UNLOAD: u32 = 49;
pub const SCRIPT_OP_WAIT_TICKS: u32 = 53;

/// Runtime squad instance controlled by a `[TeamTypes]` + `[ScriptTypes]` program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamInstance {
    pub instance_id: u32,
    pub team_id: String,
    pub script_id: String,
    pub house_id: u8,
    pub members: Vec<GenerationalId>,
    /// Current 0-based instruction pointer into `ScriptTypeDef::steps`.
    pub pc: usize,
    /// Remaining wait ticks for `SCRIPT_OP_WAIT_TICKS` or waypoint arrival pacing.
    pub wait_ticks: u16,
    /// Total loop jumps executed (telemetry & infinite-loop guard).
    pub jump_count: u32,
    pub completed: bool,
}

impl TeamInstance {
    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&self.instance_id.to_le_bytes());
        hasher.update(self.team_id.as_bytes());
        hasher.update(self.script_id.as_bytes());
        hasher.update(&[self.house_id, u8::from(self.completed)]);
        hasher.update(&(self.pc as u32).to_le_bytes());
        hasher.update(&self.wait_ticks.to_le_bytes());
        hasher.update(&self.jump_count.to_le_bytes());
        hasher.update(&(self.members.len() as u32).to_le_bytes());
        for m in &self.members {
            hasher.update(&m.to_u64().to_le_bytes());
        }
    }
}

/// High-level squad command produced by stepping [`TeamScriptVm`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TeamOrder {
    MoveTo {
        members: Vec<GenerationalId>,
        dest: CellCoord,
    },
    AttackMoveTo {
        members: Vec<GenerationalId>,
        dest: CellCoord,
    },
    HuntNearest {
        members: Vec<GenerationalId>,
    },
    GuardArea {
        members: Vec<GenerationalId>,
    },
    UnloadAll {
        members: Vec<GenerationalId>,
    },
}

/// Executes compiled `[TeamTypes]` / `[ScriptTypes]` campaign squad loops deterministically.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TeamScriptVm {
    pub teams: Vec<TeamInstance>,
    next_instance_id: u32,
}

impl TeamScriptVm {
    pub fn spawn_team_instance(
        &mut self,
        team_id: impl Into<String>,
        script_id: impl Into<String>,
        house_id: u8,
        members: Vec<GenerationalId>,
    ) -> u32 {
        self.next_instance_id = self.next_instance_id.saturating_add(1);
        let id = self.next_instance_id;
        self.teams.push(TeamInstance {
            instance_id: id,
            team_id: team_id.into(),
            script_id: script_id.into(),
            house_id,
            members,
            pc: 0,
            wait_ticks: 0,
            jump_count: 0,
            completed: false,
        });
        id
    }

    pub fn remove_dead_member(&mut self, dead: GenerationalId) {
        for t in &mut self.teams {
            t.members.retain(|&m| m != dead);
        }
        self.teams.retain(|t| !t.members.is_empty());
    }

    /// Steps every active team script by up to 1 action (and resolves 1-indexed `JumpToLine` loops).
    pub fn step_all(&mut self, mission: Option<&MissionIr>) -> Vec<TeamOrder> {
        let Some(ir) = mission else {
            return Vec::new();
        };
        let mut orders = Vec::new();

        for team in &mut self.teams {
            if team.completed || team.members.is_empty() {
                continue;
            }
            if team.wait_ticks > 0 {
                team.wait_ticks -= 1;
                continue;
            }
            let Some(script) = ir.scripts.get(&team.script_id) else {
                team.completed = true;
                continue;
            };
            if script.steps.is_empty() {
                team.completed = true;
                continue;
            }

            // Guard against tight JumpToLine cycles within a single tick (max 4 jumps/tick).
            let mut hops = 0u8;
            while team.pc < script.steps.len() && hops < 4 {
                let step: ScriptStepDef = script.steps[team.pc];
                match step.opcode {
                    SCRIPT_OP_JUMP_TO_LINE => {
                        // Westwood 1-indexed JumpToLine: param=1 jumps to steps[0]!
                        let target_idx = if step.param <= 1 {
                            0usize
                        } else {
                            ((step.param - 1) as usize).min(script.steps.len() - 1)
                        };
                        team.pc = target_idx;
                        team.jump_count = team.jump_count.saturating_add(1);
                        hops += 1;
                        continue;
                    }
                    SCRIPT_OP_WAIT_TICKS => {
                        team.wait_ticks = step.param.clamp(1, i32::from(u16::MAX)) as u16;
                        team.pc += 1;
                        break;
                    }
                    SCRIPT_OP_MOVE_WAYPOINT | SCRIPT_OP_PATROL_WAYPOINT => {
                        let wp = u16::try_from(step.param).ok();
                        if let Some(cell) = wp.and_then(|w| ir.waypoints.get(&w).copied()) {
                            orders.push(TeamOrder::MoveTo {
                                members: team.members.clone(),
                                dest: cell,
                            });
                        }
                        team.wait_ticks = 15;
                        team.pc += 1;
                        break;
                    }
                    SCRIPT_OP_ATTACK_WAYPOINT => {
                        let wp = u16::try_from(step.param).ok();
                        if let Some(cell) = wp.and_then(|w| ir.waypoints.get(&w).copied()) {
                            orders.push(TeamOrder::AttackMoveTo {
                                members: team.members.clone(),
                                dest: cell,
                            });
                        }
                        team.wait_ticks = 15;
                        team.pc += 1;
                        break;
                    }
                    SCRIPT_OP_ATTACK_NEAREST | SCRIPT_OP_ASSIGN_MISSION => {
                        orders.push(TeamOrder::HuntNearest {
                            members: team.members.clone(),
                        });
                        team.wait_ticks = 15;
                        team.pc += 1;
                        break;
                    }
                    SCRIPT_OP_GUARD_AREA => {
                        orders.push(TeamOrder::GuardArea {
                            members: team.members.clone(),
                        });
                        team.wait_ticks = 15;
                        team.pc += 1;
                        break;
                    }
                    SCRIPT_OP_UNLOAD => {
                        orders.push(TeamOrder::UnloadAll {
                            members: team.members.clone(),
                        });
                        team.pc += 1;
                        break;
                    }
                    _ => {
                        team.pc += 1;
                        break;
                    }
                }
            }

            if team.pc >= script.steps.len() {
                team.completed = true;
            }
        }

        orders
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&self.next_instance_id.to_le_bytes());
        hasher.update(&(self.teams.len() as u32).to_le_bytes());
        for t in &self.teams {
            t.hash_into(hasher);
        }
    }
}

/// Deterministic event emitted by [`crate::world::SimWorld`] each tick for `ra-lua`,
/// `ra-audio`, and `ra-render`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimEvent {
    UnitSpawned {
        entity: GenerationalId,
        type_id: String,
        house: u8,
        coord: CoordStruct,
    },
    UnitDamaged {
        entity: GenerationalId,
        type_id: String,
        house: u8,
        attacker_house: u8,
        damage: i32,
        hp_remaining: i32,
        coord: CoordStruct,
    },
    UnitDestroyed {
        entity: GenerationalId,
        type_id: String,
        house: u8,
        killer: GenerationalId,
        coord: CoordStruct,
    },
    BuildingPlaced {
        entity: GenerationalId,
        type_id: String,
        house: u8,
        origin: CellCoord,
    },
    BuildingSold {
        entity: GenerationalId,
        house: u8,
        refund: i32,
    },
    UnitPromoted {
        entity: GenerationalId,
        rank: VeterancyRank,
    },
    ProjectileImpact {
        coord: CoordStruct,
        damage: i32,
        owner_house: u8,
    },
    SuperWeaponReady {
        house: u8,
        sw_id: String,
    },
    SuperWeaponFired {
        house: u8,
        sw_id: String,
        sw_type: SuperWeaponType,
        target: CoordStruct,
    },
    MindControlCaptured {
        controller: GenerationalId,
        victim: GenerationalId,
    },
    MindControlReleased {
        victim: GenerationalId,
        restored_house: u8,
    },
    BountyAwarded {
        house: u8,
        credits: i32,
    },
    ReverseEngineered {
        house: u8,
        unlocked_type: String,
    },
    CratePickedUp {
        entity: GenerationalId,
        house: u8,
        crate_id: u32,
    },
    EvaCue {
        speech_id: String,
    },
    Subtitle {
        csf_key: String,
        duration_ticks: u16,
    },
    CameraPan {
        coord: CoordStruct,
    },
    MissionOutcomeChanged {
        outcome: MissionOutcome,
    },
    TriggerDirty {
        reason: String,
    },
    CustomCommand {
        tag: String,
        payload: Vec<i32>,
    },
}

/// Per-tick event queue drained by host/Lua/audio/render layers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SimEventFeed {
    events: Vec<SimEvent>,
}

impl SimEventFeed {
    pub fn push(&mut self, event: SimEvent) {
        self.events.push(event);
    }

    pub fn events(&self) -> &[SimEvent] {
        &self.events
    }

    pub fn drain(&mut self) -> Vec<SimEvent> {
        core::mem::take(&mut self.events)
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}
