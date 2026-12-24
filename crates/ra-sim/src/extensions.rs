//! Native Yuri's Revenge & Mental Omega 3.3.6 (Ares/Phobos) simulation extensions
//! with zero 32-bit DLL dependencies:
//! - `CaptureManager` (mind control, Mastermind overload damage, death release)
//! - `SlaveManager` (Slave Miner gathering & emancipation on destruction)
//! - `GarrisonBunkerState` (civilian garrison, Battle Fortress `OpenTopped`, `TankBunker`)
//! - `SpawnManager` (Carrier Hornet / Dreadnought / Boris MiG spawners)
//! - `ShieldComponent` (Ares/Phobos rechargeable & absorptive shields)
//! - `AttachEffectList` & `EmpState` (timed speed/firepower/armor/ROF/cloak/EMP modifiers)
//! - `SuperWeaponSlot` & `ActiveSuperWeaponEffect` (all 19+ Vanilla/YR/Ares handlers)

use std::collections::BTreeMap;

use ra_core::{Blake3Hasher, CoordStruct, GenerationalId};
use ra_ini::{
    AresAttachEffectRules, AresEmpRules, AresShieldRules, ArmorRegistry, ArmorTypeId,
    SuperWeaponType, WarheadRules,
};

// =============================================================================
// 1. CaptureManager (Yuri Clone / Mastermind / Psychic Dominator)
// =============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MindControlEntry {
    pub controller: GenerationalId,
    pub safe_limit: u8,
    pub captured: Vec<GenerationalId>,
    pub overload_ticks: u16,
}

/// Manages active mind-control links, Mastermind overload damage, and release on controller death.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureManager {
    controllers: BTreeMap<u64, MindControlEntry>,
    /// Maps victim `GenerationalId::to_u64()` -> controller `GenerationalId::to_u64()`.
    victim_to_controller: BTreeMap<u64, u64>,
}

impl CaptureManager {
    /// Captures `victim` under `controller` (respecting `safe_limit`; Mastermind can exceed
    /// `safe_limit = 3` at the cost of periodic overload damage).
    ///
    /// Returns any previously captured victim that was evicted when `allow_overload` is `false`.
    pub fn capture(
        &mut self,
        controller: GenerationalId,
        victim: GenerationalId,
        safe_limit: u8,
        allow_overload: bool,
    ) -> Option<GenerationalId> {
        // Release victim from any prior controller first.
        self.on_victim_removed(victim);

        let ck = controller.to_u64();
        let entry = self
            .controllers
            .entry(ck)
            .or_insert_with(|| MindControlEntry {
                controller,
                safe_limit: safe_limit.max(1),
                captured: Vec::new(),
                overload_ticks: 0,
            });
        entry.safe_limit = safe_limit.max(1);

        let mut evicted = None;
        if !allow_overload
            && entry.captured.len() >= usize::from(entry.safe_limit)
            && !entry.captured.is_empty()
        {
            let old = entry.captured.remove(0);
            self.victim_to_controller.remove(&old.to_u64());
            evicted = Some(old);
        }
        entry.captured.push(victim);
        self.victim_to_controller.insert(victim.to_u64(), ck);
        evicted
    }

    /// Returns the active controller of `victim`, if mind-controlled.
    pub fn controller_of(&self, victim: GenerationalId) -> Option<GenerationalId> {
        let &ck = self.victim_to_controller.get(&victim.to_u64())?;
        Some(GenerationalId::from_u64(ck))
    }

    /// Returns all victims currently controlled by `controller`.
    pub fn captured_by(&self, controller: GenerationalId) -> &[GenerationalId] {
        self.controllers
            .get(&controller.to_u64())
            .map_or(&[], |e| e.captured.as_slice())
    }

    /// Releases all victims when `controller` dies, returning the list of freed entities.
    pub fn on_controller_death(&mut self, controller: GenerationalId) -> Vec<GenerationalId> {
        let Some(entry) = self.controllers.remove(&controller.to_u64()) else {
            return Vec::new();
        };
        for &v in &entry.captured {
            self.victim_to_controller.remove(&v.to_u64());
        }
        entry.captured
    }

    /// Cleans up tracking if a captured victim dies or is freed.
    pub fn on_victim_removed(&mut self, victim: GenerationalId) -> bool {
        let vk = victim.to_u64();
        let Some(ck) = self.victim_to_controller.remove(&vk) else {
            return false;
        };
        if let Some(entry) = self.controllers.get_mut(&ck) {
            entry.captured.retain(|&id| id != victim);
        }
        true
    }

    /// Advances Mastermind overload timers, returning `(controller_id, overload_damage)` pairs.
    pub fn step_overload(&mut self) -> Vec<(GenerationalId, i32)> {
        let mut dmg_events = Vec::new();
        for entry in self.controllers.values_mut() {
            let excess = entry
                .captured
                .len()
                .saturating_sub(usize::from(entry.safe_limit));
            if excess > 0 {
                entry.overload_ticks = entry.overload_ticks.saturating_add(1);
                if entry.overload_ticks.is_multiple_of(15) {
                    dmg_events.push((entry.controller, (excess as i32) * 35));
                }
            } else {
                entry.overload_ticks = 0;
            }
        }
        dmg_events
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&(self.controllers.len() as u32).to_le_bytes());
        for (&ck, e) in &self.controllers {
            hasher.update(&ck.to_le_bytes());
            hasher.update(&[e.safe_limit]);
            hasher.update(&e.overload_ticks.to_le_bytes());
            hasher.update(&(e.captured.len() as u32).to_le_bytes());
            for id in &e.captured {
                hasher.update(&id.to_u64().to_le_bytes());
            }
        }
    }
}

// =============================================================================
// 2. SlaveManager (Yuri Slave Miner)
// =============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlaveMinerEntry {
    pub miner: GenerationalId,
    pub slave_type: String,
    pub max_slaves: u8,
    pub slaves: Vec<GenerationalId>,
    pub respawn_timer: u16,
    pub harvest_timer: u16,
}

/// Output of [`SlaveManager::step`]: `(slaves_to_spawn, credit_deposits)`.
pub type SlaveStepResult = (Vec<(GenerationalId, String)>, Vec<(GenerationalId, i32)>);

/// Manages Yuri's Revenge Slave Miner slave squads, periodic ore deposit, and emancipation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlaveManager {
    miners: BTreeMap<u64, SlaveMinerEntry>,
    slave_to_miner: BTreeMap<u64, u64>,
}

impl SlaveManager {
    pub fn register_miner(&mut self, miner: GenerationalId, slave_type: &str, max_slaves: u8) {
        self.miners.insert(
            miner.to_u64(),
            SlaveMinerEntry {
                miner,
                slave_type: slave_type.to_owned(),
                max_slaves: max_slaves.max(1),
                slaves: Vec::new(),
                respawn_timer: 0,
                harvest_timer: 0,
            },
        );
    }

    pub fn attach_slave(&mut self, miner: GenerationalId, slave: GenerationalId) {
        let mk = miner.to_u64();
        if let Some(entry) = self.miners.get_mut(&mk) {
            if !entry.slaves.contains(&slave) {
                entry.slaves.push(slave);
                self.slave_to_miner.insert(slave.to_u64(), mk);
            }
        }
    }

    pub fn slaves_of(&self, miner: GenerationalId) -> &[GenerationalId] {
        self.miners
            .get(&miner.to_u64())
            .map_or(&[], |e| e.slaves.as_slice())
    }

    /// Emancipates all surviving slaves when their Slave Miner is destroyed.
    pub fn on_miner_destroyed(&mut self, miner: GenerationalId) -> Vec<GenerationalId> {
        let Some(entry) = self.miners.remove(&miner.to_u64()) else {
            return Vec::new();
        };
        for &s in &entry.slaves {
            self.slave_to_miner.remove(&s.to_u64());
        }
        entry.slaves
    }

    pub fn on_slave_destroyed(&mut self, slave: GenerationalId) {
        if let Some(mk) = self.slave_to_miner.remove(&slave.to_u64()) {
            if let Some(entry) = self.miners.get_mut(&mk) {
                entry.slaves.retain(|&id| id != slave);
            }
        }
    }

    /// Advances all Slave Miners: returns `(need_spawn_list, credit_deposits)`.
    pub fn step(&mut self) -> SlaveStepResult {
        let mut spawns = Vec::new();
        let mut deposits = Vec::new();
        for entry in self.miners.values_mut() {
            if entry.slaves.len() < usize::from(entry.max_slaves) {
                if entry.respawn_timer == 0 {
                    spawns.push((entry.miner, entry.slave_type.clone()));
                    entry.respawn_timer = 45;
                } else {
                    entry.respawn_timer -= 1;
                }
            }
            if !entry.slaves.is_empty() {
                entry.harvest_timer = entry.harvest_timer.saturating_add(1);
                if entry.harvest_timer >= 30 {
                    entry.harvest_timer = 0;
                    deposits.push((entry.miner, (entry.slaves.len() as i32) * 50));
                }
            }
        }
        (spawns, deposits)
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&(self.miners.len() as u32).to_le_bytes());
        for (&mk, e) in &self.miners {
            hasher.update(&mk.to_le_bytes());
            hasher.update(e.slave_type.as_bytes());
            hasher.update(&[e.max_slaves]);
            hasher.update(&e.respawn_timer.to_le_bytes());
            hasher.update(&e.harvest_timer.to_le_bytes());
            hasher.update(&(e.slaves.len() as u32).to_le_bytes());
            for s in &e.slaves {
                hasher.update(&s.to_u64().to_le_bytes());
            }
        }
    }
}

// =============================================================================
// 3. GarrisonBunkerState (Civilian Garrison, Battle Fortress OpenTopped, TankBunker)
// =============================================================================

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GarrisonKind {
    CivilianBuilding = 0,
    OpenToppedTransport = 1,
    TankBunker = 2,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GarrisonContainer {
    pub host: GenerationalId,
    pub kind: GarrisonKind,
    pub capacity: u8,
    pub occupants: Vec<GenerationalId>,
    pub can_fire_out: bool,
}

/// Manages garrisoned civilian buildings, YR Battle Fortress `OpenTopped` passengers, and `TankBunker`s.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GarrisonBunkerState {
    containers: BTreeMap<u64, GarrisonContainer>,
    occupant_to_host: BTreeMap<u64, u64>,
}

impl GarrisonBunkerState {
    pub fn register_container(
        &mut self,
        host: GenerationalId,
        kind: GarrisonKind,
        capacity: u8,
        can_fire_out: bool,
    ) {
        self.containers.insert(
            host.to_u64(),
            GarrisonContainer {
                host,
                kind,
                capacity: capacity.max(1),
                occupants: Vec::new(),
                can_fire_out,
            },
        );
    }

    /// Loads `occupant` into `host` if capacity permits.
    pub fn enter(&mut self, host: GenerationalId, occupant: GenerationalId) -> bool {
        let hk = host.to_u64();
        let ok = occupant.to_u64();
        if self.occupant_to_host.contains_key(&ok) {
            return false;
        }
        let Some(c) = self.containers.get_mut(&hk) else {
            return false;
        };
        if c.occupants.len() >= usize::from(c.capacity) {
            return false;
        }
        c.occupants.push(occupant);
        self.occupant_to_host.insert(ok, hk);
        true
    }

    /// Evicts all occupants from `host`, returning their IDs.
    pub fn evict_all(&mut self, host: GenerationalId) -> Vec<GenerationalId> {
        let Some(c) = self.containers.get_mut(&host.to_u64()) else {
            return Vec::new();
        };
        let out = core::mem::take(&mut c.occupants);
        for &id in &out {
            self.occupant_to_host.remove(&id.to_u64());
        }
        out
    }

    /// Removes container on host destruction and returns evicted occupants.
    pub fn on_host_destroyed(&mut self, host: GenerationalId) -> Vec<GenerationalId> {
        let Some(c) = self.containers.remove(&host.to_u64()) else {
            return Vec::new();
        };
        for &id in &c.occupants {
            self.occupant_to_host.remove(&id.to_u64());
        }
        c.occupants
    }

    pub fn host_of(&self, occupant: GenerationalId) -> Option<GenerationalId> {
        self.occupant_to_host
            .get(&occupant.to_u64())
            .map(|&hk| GenerationalId::from_u64(hk))
    }

    pub fn container(&self, host: GenerationalId) -> Option<&GarrisonContainer> {
        self.containers.get(&host.to_u64())
    }

    pub fn containers(&self) -> impl Iterator<Item = &GarrisonContainer> {
        self.containers.values()
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&(self.containers.len() as u32).to_le_bytes());
        for (&hk, c) in &self.containers {
            hasher.update(&hk.to_le_bytes());
            hasher.update(&[c.kind as u8, c.capacity, u8::from(c.can_fire_out)]);
            hasher.update(&(c.occupants.len() as u32).to_le_bytes());
            for id in &c.occupants {
                hasher.update(&id.to_u64().to_le_bytes());
            }
        }
    }
}

// =============================================================================
// 4. SpawnManager (Aircraft Carrier Hornets / Dreadnought Rockets / Boris MiGs)
// =============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnerEntry {
    pub owner: GenerationalId,
    pub spawn_type: String,
    pub max_spawns: u8,
    pub reload_ticks: u16,
    pub cooldown: u16,
    pub active_spawns: Vec<GenerationalId>,
}

/// Manages Carrier Hornets, Dreadnought Missiles, and Boris MiG strike craft.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpawnManager {
    spawners: BTreeMap<u64, SpawnerEntry>,
    spawn_to_owner: BTreeMap<u64, u64>,
}

impl SpawnManager {
    pub fn register_spawner(
        &mut self,
        owner: GenerationalId,
        spawn_type: &str,
        max_spawns: u8,
        reload_ticks: u16,
    ) {
        self.spawners.insert(
            owner.to_u64(),
            SpawnerEntry {
                owner,
                spawn_type: spawn_type.to_owned(),
                max_spawns: max_spawns.max(1),
                reload_ticks: reload_ticks.max(1),
                cooldown: 0,
                active_spawns: Vec::new(),
            },
        );
    }

    pub fn record_spawn(&mut self, owner: GenerationalId, child: GenerationalId) {
        let ok = owner.to_u64();
        if let Some(e) = self.spawners.get_mut(&ok) {
            e.active_spawns.push(child);
            e.cooldown = e.reload_ticks;
            self.spawn_to_owner.insert(child.to_u64(), ok);
        }
    }

    pub fn on_child_destroyed(&mut self, child: GenerationalId) {
        if let Some(ok) = self.spawn_to_owner.remove(&child.to_u64()) {
            if let Some(e) = self.spawners.get_mut(&ok) {
                e.active_spawns.retain(|&id| id != child);
            }
        }
    }

    pub fn on_owner_destroyed(&mut self, owner: GenerationalId) -> Vec<GenerationalId> {
        let Some(e) = self.spawners.remove(&owner.to_u64()) else {
            return Vec::new();
        };
        for &c in &e.active_spawns {
            self.spawn_to_owner.remove(&c.to_u64());
        }
        e.active_spawns
    }

    /// Ticks reload cooldowns and returns `(owner, spawn_type)` entries ready to launch a child craft.
    pub fn step_ready_launches(&mut self) -> Vec<(GenerationalId, String)> {
        let mut ready = Vec::new();
        for e in self.spawners.values_mut() {
            if e.cooldown > 0 {
                e.cooldown -= 1;
            }
            if e.cooldown == 0 && e.active_spawns.len() < usize::from(e.max_spawns) {
                ready.push((e.owner, e.spawn_type.clone()));
            }
        }
        ready
    }

    pub fn active_children(&self, owner: GenerationalId) -> &[GenerationalId] {
        self.spawners
            .get(&owner.to_u64())
            .map_or(&[], |e| e.active_spawns.as_slice())
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&(self.spawners.len() as u32).to_le_bytes());
        for (&ok, e) in &self.spawners {
            hasher.update(&ok.to_le_bytes());
            hasher.update(e.spawn_type.as_bytes());
            hasher.update(&[e.max_spawns]);
            hasher.update(&e.reload_ticks.to_le_bytes());
            hasher.update(&e.cooldown.to_le_bytes());
            hasher.update(&(e.active_spawns.len() as u32).to_le_bytes());
            for c in &e.active_spawns {
                hasher.update(&c.to_u64().to_le_bytes());
            }
        }
    }
}

// =============================================================================
// 5. Ares/Phobos ShieldComponent, AttachEffectList & EmpState
// =============================================================================

/// Ares / Phobos regenerating & absorptive energy shield (Mental Omega Foehn / Epsilon units).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShieldComponent {
    pub current: i32,
    pub max: i32,
    pub armor: ArmorTypeId,
    pub powered: bool,
    pub absorb_over_damage: bool,
    pub broken: bool,
    pub respawn_amount: i32,
    pub respawn_rate: u16,
    pub respawn_timer: u16,
    pub self_heal_amount: i32,
    pub self_heal_rate: u16,
    pub self_heal_timer: u16,
}

impl ShieldComponent {
    pub fn from_rules(rules: &AresShieldRules) -> Self {
        let max = rules.strength.max(1);
        let init = if rules.initial_strength > 0 {
            rules.initial_strength.min(max)
        } else {
            max
        };
        Self {
            current: init,
            max,
            armor: rules.armor,
            powered: rules.powered,
            absorb_over_damage: rules.absorb_over_damage,
            broken: init <= 0,
            respawn_amount: if rules.respawn > 0 {
                rules.respawn
            } else {
                max
            },
            respawn_rate: (rules.respawn_rate.max(15)) as u16,
            respawn_timer: 0,
            self_heal_amount: rules.self_healing.max(0),
            self_heal_rate: (rules.self_healing_rate.max(15)) as u16,
            self_heal_timer: 0,
        }
    }

    /// Absorbs incoming damage through the shield's own `ArmorTypeId`, returning
    /// `(damage_absorbed_by_shield, overflow_damage_to_hull)`.
    pub fn absorb_damage(
        &mut self,
        raw_damage: i32,
        warhead: Option<&WarheadRules>,
        armors: &ArmorRegistry,
        house_low_power: bool,
    ) -> (i32, i32) {
        if raw_damage <= 0 || self.broken || self.current <= 0 {
            return (0, raw_damage);
        }
        if self.powered && house_low_power {
            return (0, raw_damage);
        }

        let versus_pm = match warhead {
            Some(wh) => i64::from(wh.versus.multiplier_permille(self.armor, armors)),
            None => 1000,
        };
        let eff_shield_dmg = ((i64::from(raw_damage) * versus_pm) / 1000).max(1) as i32;
        if eff_shield_dmg < self.current {
            self.current -= eff_shield_dmg;
            (eff_shield_dmg, 0)
        } else {
            let absorbed = self.current;
            let overflow = eff_shield_dmg - self.current;
            self.current = 0;
            self.broken = true;
            self.respawn_timer = self.respawn_rate;
            if self.absorb_over_damage {
                (absorbed, 0)
            } else {
                (absorbed, overflow)
            }
        }
    }

    /// Advances shield break-respawn and self-healing timers by 1 tick.
    pub fn step_tick(&mut self, house_low_power: bool) {
        if self.powered && house_low_power {
            return;
        }
        if self.broken {
            if self.respawn_timer > 0 {
                self.respawn_timer -= 1;
            }
            if self.respawn_timer == 0 {
                self.broken = false;
                self.current = self.respawn_amount.clamp(1, self.max);
            }
        } else if self.self_heal_amount > 0 && self.current < self.max {
            self.self_heal_timer = self.self_heal_timer.saturating_add(1);
            if self.self_heal_timer >= self.self_heal_rate {
                self.self_heal_timer = 0;
                self.current = (self.current + self.self_heal_amount).min(self.max);
            }
        }
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&self.current.to_le_bytes());
        hasher.update(&self.max.to_le_bytes());
        hasher.update(&self.armor.0.to_le_bytes());
        hasher.update(&[
            u8::from(self.powered),
            u8::from(self.absorb_over_damage),
            u8::from(self.broken),
        ]);
        hasher.update(&self.respawn_timer.to_le_bytes());
        hasher.update(&self.self_heal_timer.to_le_bytes());
    }
}

/// Single timed Ares/Phobos AttachEffect instance active on an entity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachEffectInstance {
    pub effect_id: String,
    pub remaining_ticks: u16,
    pub speed_mult_permille: i32,
    pub firepower_mult_permille: i32,
    pub armor_mult_permille: i32,
    pub rof_mult_permille: i32,
    pub force_decloak: bool,
    pub grants_cloak: bool,
    pub emp_disable: bool,
    pub cumulative: bool,
}

impl AttachEffectInstance {
    pub fn from_rules(effect_id: &str, rules: &AresAttachEffectRules) -> Self {
        Self {
            effect_id: effect_id.to_owned(),
            remaining_ticks: rules.duration.clamp(1, i32::from(u16::MAX)) as u16,
            speed_mult_permille: rules.speed_mult_permille.max(100),
            firepower_mult_permille: rules.firepower_mult_permille.max(100),
            armor_mult_permille: rules.armor_mult_permille.max(100),
            rof_mult_permille: rules.rof_mult_permille.max(100),
            force_decloak: rules.force_decloak,
            grants_cloak: false,
            emp_disable: false,
            cumulative: rules.cumulative,
        }
    }

    /// Synthesizes a named Lua/Ares effect preset (`speed`, `firepower`, `armor`, `cloak`, `emp`, etc.).
    pub fn from_preset(effect_id: &str, duration_ticks: u16) -> Self {
        let low = effect_id.to_ascii_lowercase();
        let dur = duration_ticks.max(1);
        let mut eff = Self {
            effect_id: effect_id.to_owned(),
            remaining_ticks: dur,
            speed_mult_permille: 1000,
            firepower_mult_permille: 1000,
            armor_mult_permille: 1000,
            rof_mult_permille: 1000,
            force_decloak: false,
            grants_cloak: false,
            emp_disable: false,
            cumulative: false,
        };
        if low.contains("speed") || low.contains("boost") || low.contains("haste") {
            eff.speed_mult_permille = 1400;
        }
        if low.contains("fire") || low.contains("rage") || low.contains("overclock") {
            eff.firepower_mult_permille = 1350;
            eff.rof_mult_permille = 800;
        }
        if low.contains("armor") || low.contains("fortify") || low.contains("shield") {
            eff.armor_mult_permille = 1500;
        }
        if low.contains("cloak") || low.contains("stealth") {
            eff.grants_cloak = true;
        }
        if low.contains("decloak") || low.contains("sonar") {
            eff.force_decloak = true;
        }
        if low.contains("emp") || low.contains("stun") {
            eff.emp_disable = true;
        }
        eff
    }
}

/// Aggregated deterministic combat & movement multipliers derived from [`AttachEffectList`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectiveModifiers {
    pub speed_permille: i32,
    pub firepower_permille: i32,
    pub armor_permille: i32,
    pub rof_permille: i32,
    pub grants_cloak: bool,
    pub force_decloak: bool,
    pub emp_disable: bool,
}

impl Default for EffectiveModifiers {
    fn default() -> Self {
        Self {
            speed_permille: 1000,
            firepower_permille: 1000,
            armor_permille: 1000,
            rof_permille: 1000,
            grants_cloak: false,
            force_decloak: false,
            emp_disable: false,
        }
    }
}

/// Per-entity list of active Ares/Phobos AttachEffects.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AttachEffectList {
    pub effects: Vec<AttachEffectInstance>,
}

impl AttachEffectList {
    pub fn apply(&mut self, inst: AttachEffectInstance) {
        if !inst.cumulative {
            if let Some(existing) = self
                .effects
                .iter_mut()
                .find(|e| e.effect_id.eq_ignore_ascii_case(&inst.effect_id))
            {
                existing.remaining_ticks = existing.remaining_ticks.max(inst.remaining_ticks);
                return;
            }
        }
        self.effects.push(inst);
    }

    pub fn step_tick(&mut self) {
        for e in &mut self.effects {
            e.remaining_ticks = e.remaining_ticks.saturating_sub(1);
        }
        self.effects.retain(|e| e.remaining_ticks > 0);
    }

    pub fn effective_modifiers(&self) -> EffectiveModifiers {
        let mut m = EffectiveModifiers::default();
        for e in &self.effects {
            m.speed_permille = ((m.speed_permille as i64 * e.speed_mult_permille as i64) / 1000)
                .clamp(100, 5000) as i32;
            m.firepower_permille =
                ((m.firepower_permille as i64 * e.firepower_mult_permille as i64) / 1000)
                    .clamp(100, 5000) as i32;
            m.armor_permille = ((m.armor_permille as i64 * e.armor_mult_permille as i64) / 1000)
                .clamp(100, 5000) as i32;
            m.rof_permille = ((m.rof_permille as i64 * e.rof_mult_permille as i64) / 1000)
                .clamp(200, 5000) as i32;
            m.grants_cloak |= e.grants_cloak;
            m.force_decloak |= e.force_decloak;
            m.emp_disable |= e.emp_disable;
        }
        m
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&(self.effects.len() as u32).to_le_bytes());
        for e in &self.effects {
            hasher.update(e.effect_id.as_bytes());
            hasher.update(&e.remaining_ticks.to_le_bytes());
            hasher.update(&e.speed_mult_permille.to_le_bytes());
            hasher.update(&e.firepower_mult_permille.to_le_bytes());
            hasher.update(&e.armor_mult_permille.to_le_bytes());
            hasher.update(&e.rof_mult_permille.to_le_bytes());
            hasher.update(&[
                u8::from(e.force_decloak),
                u8::from(e.grants_cloak),
                u8::from(e.emp_disable),
            ]);
        }
    }
}

/// Per-entity Ares EMP state (`remaining_ticks`, immunity, and cap).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EmpState {
    pub remaining_ticks: u16,
    pub immune: bool,
    pub cap_ticks: u16,
}

impl EmpState {
    pub fn from_rules(rules: &AresEmpRules) -> Self {
        let cap = if rules.cap > 0 {
            rules.cap.min(i32::from(u16::MAX)) as u16
        } else {
            600
        };
        Self {
            remaining_ticks: 0,
            immune: rules.immune_to_emp,
            cap_ticks: cap,
        }
    }

    pub fn apply_emp(&mut self, ticks: u16) -> bool {
        if self.immune || ticks == 0 {
            return false;
        }
        self.remaining_ticks = self
            .remaining_ticks
            .saturating_add(ticks)
            .min(self.cap_ticks.max(ticks));
        true
    }

    pub fn step_tick(&mut self) -> bool {
        if self.remaining_ticks > 0 {
            self.remaining_ticks -= 1;
        }
        self.remaining_ticks > 0
    }
}

// =============================================================================
// 6. SuperWeapon Engine (All 19+ Vanilla/YR/Ares Handlers)
// =============================================================================

/// Recharge state for one superweapon unlocked by a house.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuperWeaponSlot {
    pub sw_id: String,
    pub sw_type: SuperWeaponType,
    pub recharge_ticks: u32,
    pub remaining_ticks: u32,
    pub is_powered: bool,
    pub ready: bool,
}

impl SuperWeaponSlot {
    pub fn new(
        sw_id: impl Into<String>,
        sw_type: SuperWeaponType,
        recharge_ticks: u32,
        is_powered: bool,
    ) -> Self {
        let rt = recharge_ticks.max(1);
        Self {
            sw_id: sw_id.into(),
            sw_type,
            recharge_ticks: rt,
            remaining_ticks: rt,
            is_powered,
            ready: false,
        }
    }

    pub fn step_tick(&mut self, house_low_power: bool) -> bool {
        if self.ready {
            return false;
        }
        if self.is_powered && house_low_power {
            return false;
        }
        if self.remaining_ticks > 0 {
            self.remaining_ticks -= 1;
        }
        if self.remaining_ticks == 0 {
            self.ready = true;
            return true;
        }
        false
    }

    pub fn consume_fire(&mut self) {
        self.ready = false;
        self.remaining_ticks = self.recharge_ticks;
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(self.sw_id.as_bytes());
        hasher.update(&self.recharge_ticks.to_le_bytes());
        hasher.update(&self.remaining_ticks.to_le_bytes());
        hasher.update(&[u8::from(self.is_powered), u8::from(self.ready)]);
    }
}

/// Active multi-tick superweapon effect (e.g., Nuke flight delay, Lightning Storm clouds,
/// Psychic Dominator windup, Firestorm defense barrier).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveSuperWeaponEffect {
    pub sw_id: String,
    pub sw_type: SuperWeaponType,
    pub house_id: u8,
    pub target: CoordStruct,
    pub ticks_remaining: u16,
    pub damage: i32,
    pub radius_leptons: i32,
    pub warhead_id: Option<String>,
}

impl ActiveSuperWeaponEffect {
    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(self.sw_id.as_bytes());
        hasher.update(&[self.house_id]);
        hasher.update(&self.target.x.to_le_bytes());
        hasher.update(&self.target.y.to_le_bytes());
        hasher.update(&self.target.z.to_le_bytes());
        hasher.update(&self.ticks_remaining.to_le_bytes());
        hasher.update(&self.damage.to_le_bytes());
        hasher.update(&self.radius_leptons.to_le_bytes());
    }
}

/// Unified container for all native YR / Mental Omega / Ares / Phobos mechanics.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditionExtensions {
    pub capture: CaptureManager,
    pub slaves: SlaveManager,
    pub garrison: GarrisonBunkerState,
    pub spawners: SpawnManager,
    /// Per-entity shields keyed by `GenerationalId::to_u64()`.
    pub shields: BTreeMap<u64, ShieldComponent>,
    /// Per-entity AttachEffects keyed by `GenerationalId::to_u64()`.
    pub attach_effects: BTreeMap<u64, AttachEffectList>,
    /// Per-entity EMP states keyed by `GenerationalId::to_u64()`.
    pub emp_states: BTreeMap<u64, EmpState>,
    /// Per-house superweapon slots (`house_id -> (sw_id_lower -> slot)`).
    pub superweapons: BTreeMap<u8, BTreeMap<String, SuperWeaponSlot>>,
    /// Active delayed/ongoing superweapon effects (Nuke countdown, Lightning Storm, etc.).
    pub active_sw_effects: Vec<ActiveSuperWeaponEffect>,
}

impl EditionExtensions {
    pub fn remove_entity_components(&mut self, id: GenerationalId) {
        let key = id.to_u64();
        self.shields.remove(&key);
        self.attach_effects.remove(&key);
        self.emp_states.remove(&key);
    }

    pub fn effective_modifiers(&self, id: GenerationalId) -> EffectiveModifiers {
        self.attach_effects.get(&id.to_u64()).map_or_else(
            EffectiveModifiers::default,
            AttachEffectList::effective_modifiers,
        )
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        self.capture.hash_into(hasher);
        self.slaves.hash_into(hasher);
        self.garrison.hash_into(hasher);
        self.spawners.hash_into(hasher);

        hasher.update(&(self.shields.len() as u32).to_le_bytes());
        for (&k, s) in &self.shields {
            hasher.update(&k.to_le_bytes());
            s.hash_into(hasher);
        }

        hasher.update(&(self.attach_effects.len() as u32).to_le_bytes());
        for (&k, a) in &self.attach_effects {
            hasher.update(&k.to_le_bytes());
            a.hash_into(hasher);
        }

        hasher.update(&(self.emp_states.len() as u32).to_le_bytes());
        for (&k, e) in &self.emp_states {
            hasher.update(&k.to_le_bytes());
            hasher.update(&e.remaining_ticks.to_le_bytes());
            hasher.update(&[u8::from(e.immune)]);
        }

        hasher.update(&(self.superweapons.len() as u32).to_le_bytes());
        for (&house, map) in &self.superweapons {
            hasher.update(&[house]);
            hasher.update(&(map.len() as u32).to_le_bytes());
            for slot in map.values() {
                slot.hash_into(hasher);
            }
        }

        hasher.update(&(self.active_sw_effects.len() as u32).to_le_bytes());
        for eff in &self.active_sw_effects {
            eff.hash_into(hasher);
        }
    }
}
