//! Compact `.rarpl` deterministic binary replay archive format with `RARPL\x01` header,
//! delta-tick non-empty `NetCommand` stream, and 300-tick keyframe byte-offset index for
//! instant timeline scrubbing.

use std::collections::BTreeMap;

use ra_core::EditionId;
use serde::{Deserialize, Serialize};

use crate::codec::{
    decode_command, decode_uleb128, encode_command, encode_uleb128, CodecError,
    MAX_COMMANDS_PER_PACKET,
};
use crate::command::NetCommand;

/// Exact 6-byte magic header for `.rarpl` replay archives (`RARPL\x01`).
pub const RARPL_MAGIC: [u8; 6] = *b"RARPL\x01";
/// Keyframe index interval in simulation ticks (`300` ticks).
pub const KEYFRAME_INTERVAL_TICKS: u32 = 300;
/// Maximum player slots stored in a replay header.
pub const MAX_REPLAY_PLAYERS: usize = 8;
/// Maximum mod pack hashes stored in a replay header.
pub const MAX_REPLAY_MOD_PACKS: usize = 64;
/// Maximum player name length in UTF-8 bytes.
pub const MAX_PLAYER_NAME_BYTES: usize = 64;

/// Metadata for a single player or AI slot inside a `.rarpl` replay header.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayPlayerSlot {
    pub slot: u8,
    pub name: String,
    pub side: u8,
    pub team: u8,
    pub color: u8,
    pub is_ai: bool,
}

/// Compact `.rarpl` header pinning edition, map/rules/mod hashes, `WestwoodRng` seed, and players.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayHeader {
    pub edition: EditionId,
    pub map_hash: [u8; 32],
    pub rules_hash: [u8; 32],
    pub mod_pack_hashes: Vec<[u8; 32]>,
    pub rng_seed: u32,
    pub total_ticks: u32,
    pub players: Vec<ReplayPlayerSlot>,
}

/// One non-empty player command bundle recorded at `tick`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayTurn {
    pub tick: u32,
    pub sender_slot: u8,
    pub commands: Vec<NetCommand>,
}

/// 300-tick timeline scrub index entry pointing directly into the delta-tick command stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyframeIndexEntry {
    /// Keyframe tick (`0, 300, 600, ...`).
    pub tick: u32,
    /// Exact byte offset inside the encoded delta-tick command stream.
    pub stream_byte_offset: u32,
    /// Tick of the turn immediately preceding `stream_byte_offset` so delta decoding resumes in `O(1)`.
    pub base_tick: u32,
    /// Folded 64-bit BLAKE3 state checksum at `tick` (`0` if unrecorded).
    pub folded_state_hash: u64,
}

/// Deterministic `.rarpl` replay archive supporting compact binary serialization and
/// `O(1)` 300-tick keyframe timeline scrubbing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayArchive {
    pub header: ReplayHeader,
    /// Non-empty turns ordered monotonically by `(tick, sender_slot)`.
    pub turns: Vec<ReplayTurn>,
    /// 300-tick keyframe index populated during `encode_bytes` / `decode_bytes`.
    pub keyframes: Vec<KeyframeIndexEntry>,
    /// Optional per-keyframe folded BLAKE3 checkpoint hashes keyed by tick.
    keyframe_hashes: BTreeMap<u32, u64>,
}

impl ReplayArchive {
    /// Creates an empty `.rarpl` archive with canonically sorted mod pack hashes.
    pub fn new(mut header: ReplayHeader) -> Self {
        header.mod_pack_hashes.sort_unstable();
        Self {
            header,
            turns: Vec::new(),
            keyframes: Vec::new(),
            keyframe_hashes: BTreeMap::new(),
        }
    }

    /// Appends a non-empty player command turn. Empty turns are omitted for KB-scale compactness.
    pub fn record_turn(&mut self, tick: u32, sender_slot: u8, commands: Vec<NetCommand>) {
        if tick > self.header.total_ticks {
            self.header.total_ticks = tick;
        }
        let non_empty: Vec<NetCommand> = commands
            .into_iter()
            .filter(|c| !matches!(c, NetCommand::Empty))
            .collect();
        if non_empty.is_empty() {
            return;
        }
        self.turns.push(ReplayTurn {
            tick,
            sender_slot,
            commands: non_empty,
        });
    }

    /// Records a folded 64-bit BLAKE3 checkpoint hash for a keyframe tick.
    pub fn record_keyframe_hash(&mut self, tick: u32, folded_state_hash: u64) {
        if tick > self.header.total_ticks {
            self.header.total_ticks = tick;
        }
        self.keyframe_hashes.insert(tick, folded_state_hash);
    }

    /// Binary-searches for the latest keyframe at or before `target_tick` for instant scrubbing.
    pub fn seek_keyframe_for_tick(&self, target_tick: u32) -> Option<&KeyframeIndexEntry> {
        if self.keyframes.is_empty() {
            return None;
        }
        match self
            .keyframes
            .binary_search_by_key(&target_tick, |kf| kf.tick)
        {
            Ok(idx) => Some(&self.keyframes[idx]),
            Err(0) => Some(&self.keyframes[0]),
            Err(idx) => Some(&self.keyframes[idx - 1]),
        }
    }

    /// Encodes the full `.rarpl` binary archive, computing exact 300-tick keyframe stream offsets.
    pub fn encode_bytes(&self) -> Result<Vec<u8>, CodecError> {
        if self.header.players.len() > MAX_REPLAY_PLAYERS
            || self.header.mod_pack_hashes.len() > MAX_REPLAY_MOD_PACKS
        {
            return Err(CodecError::LimitExceeded);
        }

        let mut mod_hashes = self.header.mod_pack_hashes.clone();
        mod_hashes.sort_unstable();

        // Sort turns monotonically without mutating self.
        let mut sorted_turns = self.turns.clone();
        sorted_turns.sort_by_key(|t| (t.tick, t.sender_slot));
        let last_turn_tick = sorted_turns.last().map_or(0, |t| t.tick);
        let total_ticks = self.header.total_ticks.max(last_turn_tick);

        // Encode delta-tick non-empty command stream while recording 300-tick keyframe offsets!
        let mut stream = Vec::with_capacity(sorted_turns.len() * 24);
        let mut keyframes = Vec::new();
        let max_kf_tick = (total_ticks / KEYFRAME_INTERVAL_TICKS) * KEYFRAME_INTERVAL_TICKS;
        let mut next_kf_tick = 0u32;
        let mut prev_tick = 0u32;

        for turn in &sorted_turns {
            while next_kf_tick <= turn.tick && next_kf_tick <= max_kf_tick {
                keyframes.push(KeyframeIndexEntry {
                    tick: next_kf_tick,
                    stream_byte_offset: stream.len() as u32,
                    base_tick: prev_tick,
                    folded_state_hash: self
                        .keyframe_hashes
                        .get(&next_kf_tick)
                        .copied()
                        .unwrap_or(0),
                });
                next_kf_tick = next_kf_tick.saturating_add(KEYFRAME_INTERVAL_TICKS);
            }

            let delta_tick = turn.tick.saturating_sub(prev_tick);
            encode_uleb128(delta_tick as u64, &mut stream);
            stream.push(turn.sender_slot);

            let mut payload = Vec::with_capacity(32);
            if turn.commands.len() > MAX_COMMANDS_PER_PACKET {
                return Err(CodecError::LimitExceeded);
            }
            encode_uleb128(turn.commands.len() as u64, &mut payload);
            for cmd in &turn.commands {
                encode_command(cmd, &mut payload)?;
            }
            encode_uleb128(payload.len() as u64, &mut stream);
            stream.extend_from_slice(&payload);
            prev_tick = turn.tick;
        }

        while next_kf_tick <= max_kf_tick {
            keyframes.push(KeyframeIndexEntry {
                tick: next_kf_tick,
                stream_byte_offset: stream.len() as u32,
                base_tick: prev_tick,
                folded_state_hash: self
                    .keyframe_hashes
                    .get(&next_kf_tick)
                    .copied()
                    .unwrap_or(0),
            });
            if next_kf_tick == max_kf_tick {
                break;
            }
            next_kf_tick = next_kf_tick.saturating_add(KEYFRAME_INTERVAL_TICKS);
        }

        let mut out = Vec::with_capacity(128 + stream.len() + keyframes.len() * 20);
        out.extend_from_slice(&RARPL_MAGIC);
        out.push(self.header.edition as u8);
        out.extend_from_slice(&self.header.map_hash);
        out.extend_from_slice(&self.header.rules_hash);
        out.extend_from_slice(&self.header.rng_seed.to_le_bytes());
        out.extend_from_slice(&total_ticks.to_le_bytes());
        out.extend_from_slice(&(mod_hashes.len() as u16).to_le_bytes());
        for h in &mod_hashes {
            out.extend_from_slice(h);
        }

        out.push(self.header.players.len() as u8);
        for p in &self.header.players {
            let name_bytes = p.name.as_bytes();
            if name_bytes.len() > MAX_PLAYER_NAME_BYTES {
                return Err(CodecError::LimitExceeded);
            }
            out.push(p.slot);
            out.push(p.side);
            out.push(p.team);
            out.push(p.color);
            out.push(u8::from(p.is_ai));
            out.push(name_bytes.len() as u8);
            out.extend_from_slice(name_bytes);
        }

        out.extend_from_slice(&(stream.len() as u32).to_le_bytes());
        out.extend_from_slice(&stream);

        let keyframe_table_offset = out.len() as u32;
        out.extend_from_slice(&(keyframes.len() as u32).to_le_bytes());
        for kf in &keyframes {
            out.extend_from_slice(&kf.tick.to_le_bytes());
            out.extend_from_slice(&kf.stream_byte_offset.to_le_bytes());
            out.extend_from_slice(&kf.base_tick.to_le_bytes());
            out.extend_from_slice(&kf.folded_state_hash.to_le_bytes());
        }
        out.extend_from_slice(&keyframe_table_offset.to_le_bytes());
        Ok(out)
    }

    /// Decodes a complete `.rarpl` binary archive.
    pub fn decode_bytes(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut cursor = 0usize;
        let (header, stream_start, stream_len) =
            Self::decode_header_and_bounds(bytes, &mut cursor)?;
        let stream_end = stream_start
            .checked_add(stream_len)
            .ok_or(CodecError::LimitExceeded)?;
        if stream_end > bytes.len() {
            return Err(CodecError::UnexpectedEof);
        }

        let turns = Self::decode_stream_slice(&bytes[stream_start..stream_end], 0)?;
        cursor = stream_end;

        let kf_count = read_u32(bytes, &mut cursor)? as usize;
        if kf_count > 1_000_000 {
            return Err(CodecError::LimitExceeded);
        }
        let mut keyframes = Vec::with_capacity(kf_count);
        let mut keyframe_hashes = BTreeMap::new();
        for _ in 0..kf_count {
            let tick = read_u32(bytes, &mut cursor)?;
            let stream_byte_offset = read_u32(bytes, &mut cursor)?;
            let base_tick = read_u32(bytes, &mut cursor)?;
            let folded_state_hash = read_u64(bytes, &mut cursor)?;
            if folded_state_hash != 0 {
                keyframe_hashes.insert(tick, folded_state_hash);
            }
            keyframes.push(KeyframeIndexEntry {
                tick,
                stream_byte_offset,
                base_tick,
                folded_state_hash,
            });
        }

        let _footer_offset = read_u32(bytes, &mut cursor)?;
        if cursor != bytes.len() {
            return Err(CodecError::TrailingBytes);
        }

        Ok(Self {
            header,
            turns,
            keyframes,
            keyframe_hashes,
        })
    }

    /// Instant timeline scrubbing: jumps straight to `keyframe.stream_byte_offset` inside the
    /// raw `.rarpl` bytes and decodes only turns from that 300-tick boundary onward!
    pub fn decode_turns_from_keyframe(
        bytes: &[u8],
        keyframe: &KeyframeIndexEntry,
    ) -> Result<Vec<ReplayTurn>, CodecError> {
        let mut cursor = 0usize;
        let (_header, stream_start, stream_len) =
            Self::decode_header_and_bounds(bytes, &mut cursor)?;
        let off = keyframe.stream_byte_offset as usize;
        if off > stream_len {
            return Err(CodecError::UnexpectedEof);
        }
        let start = stream_start
            .checked_add(off)
            .ok_or(CodecError::LimitExceeded)?;
        let end = stream_start
            .checked_add(stream_len)
            .ok_or(CodecError::LimitExceeded)?;
        if end > bytes.len() {
            return Err(CodecError::UnexpectedEof);
        }
        Self::decode_stream_slice(&bytes[start..end], keyframe.base_tick)
    }

    fn decode_header_and_bounds(
        bytes: &[u8],
        cursor: &mut usize,
    ) -> Result<(ReplayHeader, usize, usize), CodecError> {
        let magic = read_exact::<6>(bytes, cursor)?;
        if magic != RARPL_MAGIC {
            return Err(CodecError::InvalidMagic);
        }
        let ed_raw = read_u8(bytes, cursor)?;
        let edition = match ed_raw {
            0 => EditionId::Ra2,
            1 => EditionId::Roc,
            2 => EditionId::Yr,
            3 => EditionId::Mo,
            _ => return Err(CodecError::InvalidEventTag(ed_raw)),
        };
        let map_hash = read_exact::<32>(bytes, cursor)?;
        let rules_hash = read_exact::<32>(bytes, cursor)?;
        let rng_seed = read_u32(bytes, cursor)?;
        let total_ticks = read_u32(bytes, cursor)?;
        let mod_count = read_u16(bytes, cursor)? as usize;
        if mod_count > MAX_REPLAY_MOD_PACKS {
            return Err(CodecError::LimitExceeded);
        }
        let mut mod_pack_hashes = Vec::with_capacity(mod_count);
        for _ in 0..mod_count {
            mod_pack_hashes.push(read_exact::<32>(bytes, cursor)?);
        }

        let player_count = read_u8(bytes, cursor)? as usize;
        if player_count > MAX_REPLAY_PLAYERS {
            return Err(CodecError::LimitExceeded);
        }
        let mut players = Vec::with_capacity(player_count);
        for _ in 0..player_count {
            let slot = read_u8(bytes, cursor)?;
            let side = read_u8(bytes, cursor)?;
            let team = read_u8(bytes, cursor)?;
            let color = read_u8(bytes, cursor)?;
            let is_ai = read_u8(bytes, cursor)? != 0;
            let name_len = read_u8(bytes, cursor)? as usize;
            if name_len > MAX_PLAYER_NAME_BYTES {
                return Err(CodecError::LimitExceeded);
            }
            if bytes.len().saturating_sub(*cursor) < name_len {
                return Err(CodecError::UnexpectedEof);
            }
            let name = core::str::from_utf8(&bytes[*cursor..*cursor + name_len])
                .map_err(|_| CodecError::InvalidUtf8)?
                .to_owned();
            *cursor += name_len;
            players.push(ReplayPlayerSlot {
                slot,
                name,
                side,
                team,
                color,
                is_ai,
            });
        }

        let stream_len = read_u32(bytes, cursor)? as usize;
        let stream_start = *cursor;
        let header = ReplayHeader {
            edition,
            map_hash,
            rules_hash,
            mod_pack_hashes,
            rng_seed,
            total_ticks,
            players,
        };
        Ok((header, stream_start, stream_len))
    }

    fn decode_stream_slice(
        stream: &[u8],
        initial_tick: u32,
    ) -> Result<Vec<ReplayTurn>, CodecError> {
        let mut cursor = 0usize;
        let mut cur_tick = initial_tick;
        let mut turns = Vec::new();
        while cursor < stream.len() {
            let delta_tick = decode_uleb128(stream, &mut cursor)?;
            if delta_tick > u32::MAX as u64 {
                return Err(CodecError::InvalidVarint);
            }
            cur_tick = cur_tick
                .checked_add(delta_tick as u32)
                .ok_or(CodecError::InvalidVarint)?;
            let sender_slot = read_u8(stream, &mut cursor)?;
            let payload_len = decode_uleb128(stream, &mut cursor)? as usize;
            if stream.len().saturating_sub(cursor) < payload_len {
                return Err(CodecError::UnexpectedEof);
            }
            let payload = &stream[cursor..cursor + payload_len];
            cursor += payload_len;

            let mut pcur = 0usize;
            let cmd_count = decode_uleb128(payload, &mut pcur)? as usize;
            if cmd_count > MAX_COMMANDS_PER_PACKET {
                return Err(CodecError::LimitExceeded);
            }
            let mut commands = Vec::with_capacity(cmd_count);
            for _ in 0..cmd_count {
                commands.push(decode_command(payload, &mut pcur)?);
            }
            if pcur != payload.len() {
                return Err(CodecError::TrailingBytes);
            }
            turns.push(ReplayTurn {
                tick: cur_tick,
                sender_slot,
                commands,
            });
        }
        Ok(turns)
    }
}

fn read_u8(input: &[u8], cursor: &mut usize) -> Result<u8, CodecError> {
    if *cursor >= input.len() {
        return Err(CodecError::UnexpectedEof);
    }
    let b = input[*cursor];
    *cursor += 1;
    Ok(b)
}

fn read_exact<const N: usize>(input: &[u8], cursor: &mut usize) -> Result<[u8; N], CodecError> {
    if input.len().saturating_sub(*cursor) < N {
        return Err(CodecError::UnexpectedEof);
    }
    let mut out = [0u8; N];
    out.copy_from_slice(&input[*cursor..*cursor + N]);
    *cursor += N;
    Ok(out)
}

fn read_u16(input: &[u8], cursor: &mut usize) -> Result<u16, CodecError> {
    Ok(u16::from_le_bytes(read_exact::<2>(input, cursor)?))
}

fn read_u32(input: &[u8], cursor: &mut usize) -> Result<u32, CodecError> {
    Ok(u32::from_le_bytes(read_exact::<4>(input, cursor)?))
}

fn read_u64(input: &[u8], cursor: &mut usize) -> Result<u64, CodecError> {
    Ok(u64::from_le_bytes(read_exact::<8>(input, cursor)?))
}

#[cfg(test)]
mod tests {
    use ra_core::{CellCoord, CoordStruct, GenerationalId};

    use super::*;
    use crate::command::ProduceAction;

    #[test]
    fn rarpl_roundtrip_and_300tick_keyframe_timeline_scrubbing() {
        let header = ReplayHeader {
            edition: EditionId::Mo,
            map_hash: [0x12; 32],
            rules_hash: [0x34; 32],
            mod_pack_hashes: vec![[0x77; 32], [0x55; 32]],
            rng_seed: 0x1337_C0DE,
            total_ticks: 950,
            players: vec![
                ReplayPlayerSlot {
                    slot: 0,
                    name: "指挥官A".to_owned(),
                    side: 0,
                    team: 1,
                    color: 2,
                    is_ai: false,
                },
                ReplayPlayerSlot {
                    slot: 1,
                    name: "YuriAI".to_owned(),
                    side: 2,
                    team: 2,
                    color: 5,
                    is_ai: true,
                },
            ],
        };

        let mut archive = ReplayArchive::new(header);
        archive.record_keyframe_hash(0, 0xAAAA_0000);
        archive.record_keyframe_hash(300, 0xAAAA_0300);
        archive.record_keyframe_hash(600, 0xAAAA_0600);
        archive.record_keyframe_hash(900, 0xAAAA_0900);

        // Record sparse non-empty turns across 0..=950 ticks (empty turns skipped).
        archive.record_turn(15, 0, vec![NetCommand::Empty]);
        archive.record_turn(
            42,
            0,
            vec![NetCommand::Produce {
                action: ProduceAction::Start,
                factory_queue: 1,
                rtti_type: 12,
                count: 3,
            }],
        );
        archive.record_turn(
            310,
            1,
            vec![NetCommand::MegaMission {
                units: (1..=16).map(|i| GenerationalId::new(i, 1)).collect(),
                mission: 3,
                target: None,
                dest: CoordStruct::new(40 * 256, 60 * 256, 0),
                follow: None,
                queued: false,
            }],
        );
        archive.record_turn(
            680,
            0,
            vec![NetCommand::FireSuperWeapon {
                targeted: true,
                sw_index: 2,
                target_cell: CellCoord::new(90, 90),
                secondary_cell: None,
            }],
        );
        archive.record_turn(
            925,
            1,
            vec![NetCommand::AllianceOp {
                target_house: 0,
                allied: false,
            }],
        );

        let bytes = match archive.encode_bytes() {
            Ok(b) => b,
            Err(e) => panic!("encode rarpl failed: {e:?}"),
        };
        assert_eq!(&bytes[0..6], &RARPL_MAGIC);
        // Entire 950-tick replay stays super compact (< 512 B!).
        assert!(
            bytes.len() < 512,
            "expected KB-scale replay, got {}",
            bytes.len()
        );

        let decoded = match ReplayArchive::decode_bytes(&bytes) {
            Ok(a) => a,
            Err(e) => panic!("decode rarpl failed: {e:?}"),
        };
        assert_eq!(decoded.header.edition, EditionId::Mo);
        assert_eq!(decoded.header.rng_seed, 0x1337_C0DE);
        assert_eq!(decoded.header.mod_pack_hashes, vec![[0x55; 32], [0x77; 32]]);
        assert_eq!(decoded.turns.len(), 4);
        assert_eq!(decoded.keyframes.len(), 4); // 0, 300, 600, 900
        assert_eq!(decoded.keyframes[2].tick, 600);
        assert_eq!(decoded.keyframes[2].folded_state_hash, 0xAAAA_0600);

        // Instant timeline scrub to tick 650 jumps straight to keyframe 600 and decodes only ticks 680 & 925!
        let Some(kf600) = decoded.seek_keyframe_for_tick(650) else {
            panic!("missing keyframe for tick 650");
        };
        assert_eq!(kf600.tick, 600);
        let tail_turns = match ReplayArchive::decode_turns_from_keyframe(&bytes, kf600) {
            Ok(t) => t,
            Err(e) => panic!("scrub decode failed: {e:?}"),
        };
        assert_eq!(tail_turns.len(), 2);
        assert_eq!(tail_turns[0].tick, 680);
        assert_eq!(tail_turns[1].tick, 925);
        assert_eq!(tail_turns, decoded.turns[2..]);
    }
}
