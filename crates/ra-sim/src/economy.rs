//! Four-edition RTS economy: Ore/Gem grid growth & harvester loops (including Chrono Miner
//! teleport return), power grid & low-power penalties, 6-category factory production queues,
//! MCV deploy & building placement, per-house shroud/fog bitboards, crates, and skirmish AI.

use std::collections::{BTreeMap, BTreeSet};

use ra_core::{Blake3Hasher, CellCoord, CoordStruct, GenerationalId, LEPTONS_PER_CELL};
use ra_ini::{LocomotorKind, RulesRegistry, TechnoCategory, TechnoRules};
use ra_path::PassabilityGrid;

/// Canonical 6 Westwood RA2/YR/MO factory production tabs.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProductionQueueKind {
    Building = 0,
    Defense = 1,
    Infantry = 2,
    Vehicle = 3,
    Aircraft = 4,
    Naval = 5,
}

impl ProductionQueueKind {
    pub const COUNT: usize = 6;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Building,
        Self::Defense,
        Self::Infantry,
        Self::Vehicle,
        Self::Aircraft,
        Self::Naval,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Maps a compiled [`TechnoRules`] entry to its exact production queue category.
    pub fn classify(rules: &TechnoRules) -> Self {
        match rules.category {
            TechnoCategory::Infantry => Self::Infantry,
            TechnoCategory::Aircraft => Self::Aircraft,
            TechnoCategory::Vehicle => {
                if rules.locomotor == LocomotorKind::Ship {
                    Self::Naval
                } else {
                    Self::Vehicle
                }
            }
            TechnoCategory::Building => {
                let is_defense = rules.primary.is_some()
                    && !rules.construction_yard
                    && rules.factory.is_none()
                    && !rules.refinery
                    && rules.super_weapon.is_none();
                if is_defense {
                    Self::Defense
                } else {
                    Self::Building
                }
            }
        }
    }
}

/// Active build order inside one of the 6 factory queues.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProductionOrder {
    pub techno_id: String,
    pub total_cost: i32,
    pub paid_cost: i32,
    pub total_ticks: u32,
    pub progress_ticks: u32,
    pub on_hold: bool,
    pub ready: bool,
    pub count: u16,
}

impl ProductionOrder {
    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&(self.techno_id.len() as u32).to_le_bytes());
        hasher.update(self.techno_id.as_bytes());
        hasher.update(&self.total_cost.to_le_bytes());
        hasher.update(&self.paid_cost.to_le_bytes());
        hasher.update(&self.total_ticks.to_le_bytes());
        hasher.update(&self.progress_ticks.to_le_bytes());
        hasher.update(&[u8::from(self.on_hold), u8::from(self.ready)]);
        hasher.update(&self.count.to_le_bytes());
    }
}

/// Outcome returned when advancing a [`ProductionQueue`] by one tick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProductionTickEvent {
    None,
    /// Building or defense finished and awaits placement on the map.
    BuildingReady(String),
    /// Mobile unit finished and should spawn immediately from its factory.
    UnitCompleted(String),
}

/// Single factory category production queue supporting queuing, hold, cancel refund,
/// progressive cost deduction, and low-power slowdown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProductionQueue {
    pub orders: Vec<ProductionOrder>,
}

impl ProductionQueue {
    pub fn enqueue(&mut self, techno_id: &str, cost: i32, build_speed_permille: i32) {
        self.enqueue_with_factories(techno_id, cost, build_speed_permille, 1);
    }

    /// Enqueues a build/train order calibrated for `30 Hz` RA2 skirmish pacing, optionally
    /// applying Westwood multiple-factory speed bonus (`0.85x` per extra factory, floor `0.5x`).
    pub fn enqueue_with_factories(
        &mut self,
        techno_id: &str,
        cost: i32,
        build_speed_permille: i32,
        factory_count: u32,
    ) {
        if let Some(existing) = self
            .orders
            .iter_mut()
            .find(|o| o.techno_id.eq_ignore_ascii_case(techno_id) && !o.ready)
        {
            existing.count = existing.count.saturating_add(1);
            return;
        }
        let eff_cost = cost.max(1);
        let speed = build_speed_permille.clamp(100, 5000);
        // 30 Hz RA2 skirmish curve (`build_speed_permille = 700..=1000`):
        // $100 infantry ~80-90 ticks (2.7-3.0s), $200 GI ~130-146 ticks (4.3-4.9s),
        // $800 Power Plant ~422-477 ticks (14-16s), $2000 War Factory ~830-939 ticks (28-31s).
        let cost_low = i64::from(eff_cost.min(1000));
        let cost_high = i64::from((eff_cost - 1000).max(0));
        let base_ticks = 34 + (cost_low * 530) / 1000 + (cost_high * 336) / 1000;
        let scaled_ticks = (base_ticks * 2400) / (1600 + i64::from(speed));

        let extra_factories = factory_count.saturating_sub(1).min(8);
        let mut mult_permille = 1000i64;
        for _ in 0..extra_factories {
            mult_permille = ((mult_permille * 850) / 1000).max(500);
        }
        let total_ticks = ((scaled_ticks * mult_permille) / 1000).clamp(15, 4500) as u32;
        self.orders.push(ProductionOrder {
            techno_id: techno_id.to_owned(),
            total_cost: eff_cost,
            paid_cost: 0,
            total_ticks,
            progress_ticks: 0,
            on_hold: false,
            ready: false,
            count: 1,
        });
    }

    pub fn toggle_hold(&mut self) -> bool {
        if let Some(front) = self.orders.first_mut() {
            front.on_hold = !front.on_hold;
            return front.on_hold;
        }
        false
    }

    /// Cancels the active order (or decrements queued count) and returns refunded credits.
    pub fn cancel_front(&mut self) -> i32 {
        let Some(front) = self.orders.first_mut() else {
            return 0;
        };
        if front.count > 1 && !front.ready {
            front.count -= 1;
            return 0;
        }
        let removed = self.orders.remove(0);
        removed.paid_cost
    }

    /// Returns the front building ID if finished and ready to place.
    pub fn ready_building(&self) -> Option<&str> {
        let front = self.orders.first()?;
        if front.ready {
            Some(front.techno_id.as_str())
        } else {
            None
        }
    }

    /// Consumes a placed building order from the front of the queue.
    pub fn consume_ready_building(&mut self) -> Option<String> {
        if self.orders.first().is_some_and(|o| o.ready) {
            let mut order = self.orders.remove(0);
            let id = order.techno_id.clone();
            if order.count > 1 {
                order.count -= 1;
                order.paid_cost = 0;
                order.progress_ticks = 0;
                order.ready = false;
                self.orders.insert(0, order);
            }
            Some(id)
        } else {
            None
        }
    }

    /// Advances the active order by 1 tick, deducting progressive credits from `credits`.
    ///
    /// Low power halves progress rate (every second tick), matching Westwood RA2/YR rules.
    pub fn step_tick(
        &mut self,
        queue_kind: ProductionQueueKind,
        tick: u32,
        low_power: bool,
        credits: &mut i32,
        total_spent: &mut i64,
    ) -> ProductionTickEvent {
        let Some(front) = self.orders.first_mut() else {
            return ProductionTickEvent::None;
        };
        if front.on_hold || front.ready {
            return ProductionTickEvent::None;
        }
        if low_power && !tick.is_multiple_of(2) {
            return ProductionTickEvent::None;
        }

        let remaining_ticks = front
            .total_ticks
            .saturating_sub(front.progress_ticks)
            .max(1);
        let remaining_cost = front.total_cost.saturating_sub(front.paid_cost);
        let step_cost = if remaining_cost > 0 {
            ((remaining_cost as u32).div_ceil(remaining_ticks)) as i32
        } else {
            0
        };

        if step_cost > 0 {
            if *credits < step_cost {
                return ProductionTickEvent::None;
            }
            *credits -= step_cost;
            front.paid_cost += step_cost;
            *total_spent += i64::from(step_cost);
        }

        front.progress_ticks = front.progress_ticks.saturating_add(1);
        if front.progress_ticks < front.total_ticks {
            return ProductionTickEvent::None;
        }

        match queue_kind {
            ProductionQueueKind::Building | ProductionQueueKind::Defense => {
                front.ready = true;
                ProductionTickEvent::BuildingReady(front.techno_id.clone())
            }
            ProductionQueueKind::Infantry
            | ProductionQueueKind::Vehicle
            | ProductionQueueKind::Aircraft
            | ProductionQueueKind::Naval => {
                let completed_id = front.techno_id.clone();
                if front.count > 1 {
                    front.count -= 1;
                    front.paid_cost = 0;
                    front.progress_ticks = 0;
                } else {
                    self.orders.remove(0);
                }
                ProductionTickEvent::UnitCompleted(completed_id)
            }
        }
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&(self.orders.len() as u32).to_le_bytes());
        for order in &self.orders {
            order.hash_into(hasher);
        }
    }
}

/// Compact per-cell Ore/Gem resource tile (`2` bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OreCell {
    /// Remaining resource bails (`0` = empty, `1..=12` = harvestable).
    pub amount: u8,
    /// `true` for high-value Gems (`50` credits/bail), `false` for Ore (`25` credits/bail).
    pub is_gem: bool,
}

/// Deterministic map Ore & Gem grid supporting growth ticks and harvester extraction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OreGrid {
    width: u16,
    height: u16,
    cells: Vec<OreCell>,
}

impl OreGrid {
    pub const ORE_VALUE_PER_BAIL: i32 = 25;
    pub const GEM_VALUE_PER_BAIL: i32 = 50;
    pub const MAX_CELL_BAILS: u8 = 12;

    pub fn new(width: u16, height: u16) -> Self {
        let len = usize::from(width) * usize::from(height);
        Self {
            width,
            height,
            cells: vec![OreCell::default(); len],
        }
    }

    #[inline]
    fn idx(&self, cell: CellCoord) -> Option<usize> {
        if cell.x < 0
            || cell.y < 0
            || (cell.x as u16) >= self.width
            || (cell.y as u16) >= self.height
        {
            return None;
        }
        Some(usize::from(cell.y as u16) * usize::from(self.width) + usize::from(cell.x as u16))
    }

    pub fn set_ore(&mut self, cell: CellCoord, amount: u8, is_gem: bool) {
        if let Some(i) = self.idx(cell) {
            self.cells[i] = OreCell {
                amount: amount.min(Self::MAX_CELL_BAILS),
                is_gem,
            };
        }
    }

    pub fn get(&self, cell: CellCoord) -> OreCell {
        self.idx(cell).map_or(OreCell::default(), |i| self.cells[i])
    }

    /// Extracts up to `bails` from `cell`, returning mined credits.
    pub fn harvest(&mut self, cell: CellCoord, bails: u8) -> i32 {
        let Some(i) = self.idx(cell) else {
            return 0;
        };
        let slot = &mut self.cells[i];
        let taken = slot.amount.min(bails);
        slot.amount -= taken;
        let unit_val = if slot.is_gem {
            Self::GEM_VALUE_PER_BAIL
        } else {
            Self::ORE_VALUE_PER_BAIL
        };
        i32::from(taken) * unit_val
    }

    /// Deterministic Westwood-style periodic ore regeneration & adjacent cell spread.
    pub fn step_growth(&mut self, tick: u32) {
        if tick == 0 || !tick.is_multiple_of(300) {
            return;
        }
        let w = usize::from(self.width);
        let h = usize::from(self.height);
        let mut spreads: Vec<(usize, bool)> = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let cell = self.cells[i];
                if cell.amount > 0 && cell.amount < Self::MAX_CELL_BAILS {
                    self.cells[i].amount += 1;
                } else if cell.amount == Self::MAX_CELL_BAILS {
                    let nb_x = (x + 1).min(w.saturating_sub(1));
                    let nb_i = y * w + nb_x;
                    if self.cells[nb_i].amount == 0 {
                        spreads.push((nb_i, cell.is_gem));
                    }
                }
            }
        }
        for (idx, is_gem) in spreads {
            if self.cells[idx].amount == 0 {
                self.cells[idx] = OreCell { amount: 1, is_gem };
            }
        }
    }

    /// Finds the nearest non-empty ore/gem cell to `origin` deterministically.
    pub fn find_nearest_ore(&self, origin: CellCoord) -> Option<CellCoord> {
        let mut best: Option<(u32, CellCoord)> = None;
        let w = usize::from(self.width);
        let h = usize::from(self.height);
        for y in 0..h {
            for x in 0..w {
                if self.cells[y * w + x].amount == 0 {
                    continue;
                }
                let c = CellCoord::new(x as i16, y as i16);
                let dist = origin.manhattan_distance(c);
                let better = match best {
                    None => true,
                    Some((bd, bc)) => dist < bd || (dist == bd && (c.y, c.x) < (bc.y, bc.x)),
                };
                if better {
                    best = Some((dist, c));
                }
            }
        }
        best.map(|(_, c)| c)
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&self.width.to_le_bytes());
        hasher.update(&self.height.to_le_bytes());
        for c in &self.cells {
            hasher.update(&[c.amount, u8::from(c.is_gem)]);
        }
    }
}

/// Finite state machine for Ore Miners, War Miners, and Chrono Miners.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HarvesterPhase {
    #[default]
    Seeking = 0,
    Harvesting = 1,
    Returning = 2,
    Unloading = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HarvesterState {
    pub phase: HarvesterPhase,
    pub load_credits: i32,
    pub max_load_credits: i32,
    pub is_chrono: bool,
    pub refinery_id: GenerationalId,
    pub target_ore: Option<CellCoord>,
    pub work_ticks: u16,
}

impl HarvesterState {
    pub const fn new(is_chrono: bool, refinery_id: GenerationalId) -> Self {
        Self {
            phase: HarvesterPhase::Seeking,
            load_credits: 0,
            max_load_credits: 500,
            is_chrono,
            refinery_id,
            target_ore: None,
            work_ticks: 0,
        }
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&[self.phase as u8, u8::from(self.is_chrono)]);
        hasher.update(&self.load_credits.to_le_bytes());
        hasher.update(&self.max_load_credits.to_le_bytes());
        hasher.update(&self.refinery_id.to_u64().to_le_bytes());
        match self.target_ore {
            Some(c) => {
                hasher.update(&[1]);
                hasher.update(&c.x.to_le_bytes());
                hasher.update(&c.y.to_le_bytes());
            }
            None => hasher.update(&[0]),
        }
        hasher.update(&self.work_ticks.to_le_bytes());
    }
}

/// Goodie crate effect taxonomy (matching RA2/YR/MO `[Powerups]` + Lua `ModCrateDef`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CrateEffectKind {
    Money(i32),
    Heal,
    Veteran,
    Firepower,
    Speed,
    Armor,
    RevealMap,
    BonusUnit(String),
    Custom(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrateItem {
    pub id: u32,
    pub cell: CellCoord,
    pub kind: CrateEffectKind,
}

impl CrateItem {
    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&self.id.to_le_bytes());
        hasher.update(&self.cell.x.to_le_bytes());
        hasher.update(&self.cell.y.to_le_bytes());
        match &self.kind {
            CrateEffectKind::Money(v) => {
                hasher.update(&[0]);
                hasher.update(&v.to_le_bytes());
            }
            CrateEffectKind::Heal => hasher.update(&[1]),
            CrateEffectKind::Veteran => hasher.update(&[2]),
            CrateEffectKind::Firepower => hasher.update(&[3]),
            CrateEffectKind::Speed => hasher.update(&[4]),
            CrateEffectKind::Armor => hasher.update(&[5]),
            CrateEffectKind::RevealMap => hasher.update(&[6]),
            CrateEffectKind::BonusUnit(s) => {
                hasher.update(&[7]);
                hasher.update(s.as_bytes());
            }
            CrateEffectKind::Custom(s) => {
                hasher.update(&[8]);
                hasher.update(s.as_bytes());
            }
        }
    }
}

/// Compact map-sized bitboard for per-house shroud (explored) and fog-of-war (currently visible).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VisibilityBitboard {
    width: u16,
    height: u16,
    words: Vec<u64>,
}

impl VisibilityBitboard {
    pub fn new(width: u16, height: u16) -> Self {
        let bits = usize::from(width) * usize::from(height);
        Self {
            width,
            height,
            words: vec![0u64; bits.div_ceil(64)],
        }
    }

    pub fn clear(&mut self) {
        self.words.fill(0);
    }

    pub fn reveal_all(&mut self) {
        self.words.fill(u64::MAX);
    }

    #[inline]
    pub fn is_set(&self, cell: CellCoord) -> bool {
        if cell.x < 0
            || cell.y < 0
            || (cell.x as u16) >= self.width
            || (cell.y as u16) >= self.height
        {
            return false;
        }
        let bit = usize::from(cell.y as u16) * usize::from(self.width) + usize::from(cell.x as u16);
        ((self.words[bit >> 6] >> (bit & 63)) & 1) != 0
    }

    #[inline]
    pub fn set(&mut self, cell: CellCoord) {
        if cell.x < 0
            || cell.y < 0
            || (cell.x as u16) >= self.width
            || (cell.y as u16) >= self.height
        {
            return;
        }
        let bit = usize::from(cell.y as u16) * usize::from(self.width) + usize::from(cell.x as u16);
        self.words[bit >> 6] |= 1u64 << (bit & 63);
    }

    /// Reveals a circular integer radius (`sight_cells`) around `center`.
    pub fn reveal_circle(&mut self, center: CellCoord, sight_cells: i32) {
        let r = sight_cells.clamp(0, 32);
        let r2 = r * r;
        let min_x = (i32::from(center.x) - r).max(0);
        let max_x = (i32::from(center.x) + r).min(i32::from(self.width) - 1);
        let min_y = (i32::from(center.y) - r).max(0);
        let max_y = (i32::from(center.y) + r).min(i32::from(self.height) - 1);
        for y in min_y..=max_y {
            let dy = y - i32::from(center.y);
            for x in min_x..=max_x {
                let dx = x - i32::from(center.x);
                if dx * dx + dy * dy <= r2 {
                    self.set(CellCoord::new(x as i16, y as i16));
                }
            }
        }
    }

    pub fn count_revealed(&self) -> u32 {
        self.words.iter().map(|w| w.count_ones()).sum()
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&self.width.to_le_bytes());
        hasher.update(&self.height.to_le_bytes());
        hasher.update(bytemuck::cast_slice(&self.words));
    }
}

/// Complete economic, tech-tree, power, production, and visibility state for one house.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HouseEconomy {
    pub house_id: u8,
    pub country_id: String,
    pub side_id: String,
    pub is_ai: bool,
    pub credits: i32,
    pub power_output: i32,
    pub power_drain: i32,
    pub low_power: bool,
    pub radar_online: bool,
    pub has_radar_building: bool,
    pub queues: [ProductionQueue; ProductionQueueKind::COUNT],
    /// Live counts of owned structures/units keyed by lowercase techno ID (for prerequisites).
    pub owned_counts: BTreeMap<String, u32>,
    /// Tech IDs unlocked via Mental Omega / Ares Reverse Engineering.
    pub reverse_engineered: BTreeSet<String>,
    pub rally_point: Option<CellCoord>,
    pub shroud_explored: VisibilityBitboard,
    pub fog_visible: VisibilityBitboard,
    pub total_earned: i64,
    pub total_spent: i64,
    pub units_killed: u32,
    pub units_lost: u32,
    /// Temporary Ares `Battery` bonus power output ticks.
    pub bonus_power_output: i32,
    pub bonus_power_ticks: u16,
}

impl HouseEconomy {
    pub fn new(
        house_id: u8,
        country_id: impl Into<String>,
        side_id: impl Into<String>,
        starting_credits: i32,
        map_w: u16,
        map_h: u16,
        is_ai: bool,
    ) -> Self {
        Self {
            house_id,
            country_id: country_id.into(),
            side_id: side_id.into(),
            is_ai,
            credits: starting_credits,
            power_output: 0,
            power_drain: 0,
            low_power: false,
            radar_online: false,
            has_radar_building: false,
            queues: core::array::from_fn(|_| ProductionQueue::default()),
            owned_counts: BTreeMap::new(),
            reverse_engineered: BTreeSet::new(),
            rally_point: None,
            shroud_explored: VisibilityBitboard::new(map_w, map_h),
            fog_visible: VisibilityBitboard::new(map_w, map_h),
            total_earned: i64::from(starting_credits),
            total_spent: 0,
            units_killed: 0,
            units_lost: 0,
            bonus_power_output: 0,
            bonus_power_ticks: 0,
        }
    }

    pub fn add_credits(&mut self, amount: i32) {
        if amount > 0 {
            self.credits = self.credits.saturating_add(amount);
            self.total_earned += i64::from(amount);
        }
    }

    /// Recomputes `low_power` and `radar_online` flags from current power grid totals.
    pub fn refresh_power_state(&mut self) {
        let effective_output = self.power_output.saturating_add(self.bonus_power_output);
        self.low_power = self.power_drain > effective_output;
        self.radar_online = self.has_radar_building && !self.low_power;
    }

    /// Checks whether this house satisfies ownership, prerequisites, reverse-engineering,
    /// and build-limit rules to produce `techno`.
    pub fn can_produce(&self, techno: &TechnoRules) -> bool {
        if techno.tech_level < 0 {
            return false;
        }
        let norm_id = techno.id.to_ascii_lowercase();
        if techno.build_limit > 0 {
            let current = self.owned_counts.get(&norm_id).copied().unwrap_or(0);
            if current >= techno.build_limit as u32 {
                return false;
            }
        }
        if !techno.forbidden_houses.is_empty()
            && techno
                .forbidden_houses
                .iter()
                .any(|h| h.eq_ignore_ascii_case(&self.country_id))
        {
            return false;
        }

        // Reverse-engineered tech bypasses native country ownership restriction.
        let unlocked_by_re = self.reverse_engineered.contains(&norm_id);
        if !unlocked_by_re && !techno.owners.is_empty() {
            let allowed = techno.owners.iter().any(|o| {
                o.eq_ignore_ascii_case(&self.country_id) || o.eq_ignore_ascii_case(&self.side_id)
            });
            if !allowed {
                return false;
            }
        }

        for req in &techno.prerequisites {
            let req_low = req.to_ascii_lowercase();
            // Support generic Westwood prerequisite aliases ("POWER", "PROC", "BARRACKS", "FACTORY", "RADAR", "TECH").
            let satisfied = if self.owned_counts.get(&req_low).copied().unwrap_or(0) > 0 {
                true
            } else {
                match req_low.as_str() {
                    "power" => self.power_output > 0,
                    "proc" => self
                        .owned_counts
                        .keys()
                        .any(|k| k.contains("ref") || k.contains("proc")),
                    "barracks" => self
                        .owned_counts
                        .keys()
                        .any(|k| k.contains("pile") || k.contains("hand") || k.contains("barr")),
                    "factory" => self.owned_counts.keys().any(|k| k.contains("weap")),
                    "radar" => self.has_radar_building,
                    _ => false,
                }
            };
            if !satisfied {
                return false;
            }
        }
        true
    }

    /// Counts owned live production facilities accelerating `queue_kind` (minimum `1`).
    pub fn factory_count_for(&self, queue_kind: ProductionQueueKind, rules: &RulesRegistry) -> u32 {
        let mut total = 0u32;
        for (id_low, &count) in &self.owned_counts {
            if count == 0 {
                continue;
            }
            let Some(tr) = rules.techno(id_low) else {
                continue;
            };
            if tr.category != TechnoCategory::Building {
                continue;
            }
            let matches = match queue_kind {
                ProductionQueueKind::Building | ProductionQueueKind::Defense => {
                    tr.construction_yard
                }
                ProductionQueueKind::Infantry => tr
                    .factory
                    .as_deref()
                    .is_some_and(|f| f.eq_ignore_ascii_case("InfantryType")),
                ProductionQueueKind::Vehicle => {
                    tr.factory
                        .as_deref()
                        .is_some_and(|f| f.eq_ignore_ascii_case("UnitType"))
                        && !id_low.contains("yard")
                }
                ProductionQueueKind::Aircraft => tr
                    .factory
                    .as_deref()
                    .is_some_and(|f| f.eq_ignore_ascii_case("AircraftType")),
                ProductionQueueKind::Naval => id_low.contains("yard"),
            };
            if matches {
                total = total.saturating_add(count);
            }
        }
        total.max(1)
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&[
            self.house_id,
            u8::from(self.is_ai),
            u8::from(self.low_power),
            u8::from(self.radar_online),
            u8::from(self.has_radar_building),
        ]);
        hasher.update(self.country_id.as_bytes());
        hasher.update(self.side_id.as_bytes());
        hasher.update(&self.credits.to_le_bytes());
        hasher.update(&self.power_output.to_le_bytes());
        hasher.update(&self.power_drain.to_le_bytes());
        for q in &self.queues {
            q.hash_into(hasher);
        }
        hasher.update(&(self.owned_counts.len() as u32).to_le_bytes());
        for (k, &v) in &self.owned_counts {
            hasher.update(k.as_bytes());
            hasher.update(&v.to_le_bytes());
        }
        hasher.update(&(self.reverse_engineered.len() as u32).to_le_bytes());
        for k in &self.reverse_engineered {
            hasher.update(k.as_bytes());
        }
        self.shroud_explored.hash_into(hasher);
        self.fog_visible.hash_into(hasher);
        hasher.update(&self.total_earned.to_le_bytes());
        hasher.update(&self.total_spent.to_le_bytes());
        hasher.update(&self.units_killed.to_le_bytes());
        hasher.update(&self.units_lost.to_le_bytes());
        hasher.update(&self.bonus_power_output.to_le_bytes());
        hasher.update(&self.bonus_power_ticks.to_le_bytes());
    }
}

/// Validates building placement foundation bounds, passability, and adjacency to friendly base.
pub fn can_place_building_at(
    grid: &PassabilityGrid,
    origin: CellCoord,
    w: u8,
    h: u8,
    friendly_building_centers: &[CellCoord],
    max_build_radius_cells: u32,
) -> bool {
    if w == 0 || h == 0 {
        return false;
    }
    for dy in 0..i16::from(h) {
        for dx in 0..i16::from(w) {
            let c = CellCoord::new(origin.x + dx, origin.y + dy);
            if !grid.in_bounds(c) || !grid.is_passable(c, ra_path::MovementZone::Ground, false) {
                return false;
            }
        }
    }
    if friendly_building_centers.is_empty() {
        return true;
    }
    let center = CellCoord::new(origin.x + i16::from(w / 2), origin.y + i16::from(h / 2));
    friendly_building_centers
        .iter()
        .any(|&b| b.manhattan_distance(center) <= max_build_radius_cells)
}

/// Deterministic Skirmish AI state per AI-controlled house (zero faction hardcoding!).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiSkirmishDirector {
    pub house_id: u8,
    pub decision_interval_ticks: u32,
    pub attack_wave_threshold: usize,
    pub waves_launched: u32,
    /// Credit reserve floor preserved for buildings/repairs before queuing extra combat units.
    pub min_credit_reserve: i32,
    /// Standing mobile combat unit cap to keep skirmish armies paced and realistic.
    pub max_combat_units: usize,
    /// Cooldown ticks remaining before the AI starts another combat unit order.
    pub train_cooldown_ticks: u32,
    /// Cooldown ticks remaining before dispatching the next attack wave.
    pub wave_cooldown_ticks: u32,
}

impl AiSkirmishDirector {
    pub const fn new(house_id: u8) -> Self {
        Self {
            house_id,
            decision_interval_ticks: 60,
            attack_wave_threshold: 4,
            waves_launched: 0,
            min_credit_reserve: 1000,
            max_combat_units: 18,
            train_cooldown_ticks: 0,
            wave_cooldown_ticks: 180,
        }
    }

    /// Selects the best buildable structure for the AI's current economic stage purely from `RulesRegistry`.
    pub fn pick_next_building<'a>(
        &self,
        house: &HouseEconomy,
        rules: &'a RulesRegistry,
    ) -> Option<&'a TechnoRules> {
        // 1. Need positive power margin -> build a power plant.
        if house.power_output <= house.power_drain + 50 {
            if let Some(pp) = rules
                .building_ids
                .iter()
                .filter_map(|id| rules.techno(id))
                .find(|t| t.power > 0 && house.can_produce(t))
            {
                return Some(pp);
            }
        }
        // 2. Need refinery if none owned.
        let has_refinery = rules
            .building_ids
            .iter()
            .filter_map(|id| rules.techno(id))
            .any(|t| {
                t.refinery
                    && house
                        .owned_counts
                        .get(&t.id.to_ascii_lowercase())
                        .copied()
                        .unwrap_or(0)
                        > 0
            });
        if !has_refinery {
            if let Some(refb) = rules
                .building_ids
                .iter()
                .filter_map(|id| rules.techno(id))
                .find(|t| t.refinery && house.can_produce(t))
            {
                return Some(refb);
            }
        }
        // 3. Need barracks or war factory.
        let has_inf_fac = rules
            .building_ids
            .iter()
            .filter_map(|id| rules.techno(id))
            .any(|t| {
                t.factory
                    .as_deref()
                    .is_some_and(|f| f.eq_ignore_ascii_case("InfantryType"))
                    && house
                        .owned_counts
                        .get(&t.id.to_ascii_lowercase())
                        .copied()
                        .unwrap_or(0)
                        > 0
            });
        if !has_inf_fac {
            if let Some(bar) = rules
                .building_ids
                .iter()
                .filter_map(|id| rules.techno(id))
                .find(|t| {
                    t.factory
                        .as_deref()
                        .is_some_and(|f| f.eq_ignore_ascii_case("InfantryType"))
                        && house.can_produce(t)
                })
            {
                return Some(bar);
            }
        }
        let has_veh_fac = rules
            .building_ids
            .iter()
            .filter_map(|id| rules.techno(id))
            .any(|t| {
                t.factory
                    .as_deref()
                    .is_some_and(|f| f.eq_ignore_ascii_case("UnitType"))
                    && house
                        .owned_counts
                        .get(&t.id.to_ascii_lowercase())
                        .copied()
                        .unwrap_or(0)
                        > 0
            });
        if !has_veh_fac {
            if let Some(wf) = rules
                .building_ids
                .iter()
                .filter_map(|id| rules.techno(id))
                .find(|t| {
                    t.factory
                        .as_deref()
                        .is_some_and(|f| f.eq_ignore_ascii_case("UnitType"))
                        && house.can_produce(t)
                })
            {
                return Some(wf);
            }
        }
        None
    }

    /// Selects a combat infantry or vehicle unit the AI can currently afford and produce.
    pub fn pick_next_combat_unit<'a>(
        &self,
        house: &HouseEconomy,
        rules: &'a RulesRegistry,
        prefer_vehicle: bool,
    ) -> Option<&'a TechnoRules> {
        let lists: [&[String]; 2] = if prefer_vehicle {
            [&rules.vehicle_ids, &rules.infantry_ids]
        } else {
            [&rules.infantry_ids, &rules.vehicle_ids]
        };
        for list in lists {
            if let Some(unit) = list.iter().filter_map(|id| rules.techno(id)).find(|t| {
                t.primary.is_some() && !t.harvester && t.deploy_to.is_none() && house.can_produce(t)
            }) {
                return Some(unit);
            }
        }
        None
    }

    pub fn hash_into(&self, hasher: &mut Blake3Hasher) {
        hasher.update(&[self.house_id]);
        hasher.update(&self.decision_interval_ticks.to_le_bytes());
        hasher.update(&(self.attack_wave_threshold as u32).to_le_bytes());
        hasher.update(&self.waves_launched.to_le_bytes());
        hasher.update(&self.min_credit_reserve.to_le_bytes());
        hasher.update(&(self.max_combat_units as u32).to_le_bytes());
        hasher.update(&self.train_cooldown_ticks.to_le_bytes());
        hasher.update(&self.wave_cooldown_ticks.to_le_bytes());
    }
}

/// Converts a building origin cell + `(w, h)` footprint to its world lepton center.
#[inline]
pub const fn building_center_coord(origin: CellCoord, w: u8, h: u8) -> CoordStruct {
    let x = (origin.x as i32) * LEPTONS_PER_CELL + (w as i32) * (LEPTONS_PER_CELL / 2);
    let y = (origin.y as i32) * LEPTONS_PER_CELL + (h as i32) * (LEPTONS_PER_CELL / 2);
    CoordStruct::new(x, y, 0)
}
