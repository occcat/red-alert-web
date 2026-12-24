//! Compact lossless binary codec (`encode_packet` / `decode_packet`) featuring
//! sorted delta-encoded `GenerationalId` run-length LEB128 compression (`16–48 B`
//! typical `MegaMission` squad packets) and strict untrusted-input bounds.

use ra_core::{CellCoord, CoordStruct, GenerationalId};

use crate::command::{
    BuildingOpKind, EventType, NetCommand, NetPacket, ProduceAction, SessionControlKind,
    UnitOrderKind, WaypointOpKind,
};

/// Wire magic prefix byte (`'R'`).
pub const PACKET_MAGIC: u8 = 0x52;
/// Wire protocol version.
pub const PROTOCOL_VERSION: u8 = 1;
/// Hard ceiling on commands per packet (anti-DoS guard).
pub const MAX_COMMANDS_PER_PACKET: usize = 128;
/// Hard ceiling on selected units per command (anti-DoS guard).
pub const MAX_UNITS_PER_COMMAND: usize = 4096;
/// Hard ceiling on chat text bytes per message.
pub const MAX_CHAT_BYTES: usize = 256;
/// Hard ceiling on custom extension payload bytes.
pub const MAX_CUSTOM_PAYLOAD_BYTES: usize = 1024;

/// Binary serialization / deserialization error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecError {
    UnexpectedEof,
    InvalidMagic,
    UnsupportedVersion(u8),
    InvalidEventTag(u8),
    InvalidVarint,
    InvalidUtf8,
    LimitExceeded,
    TrailingBytes,
}

/// Encodes an unsigned `u64` using canonical LEB128 varint encoding.
#[inline]
pub fn encode_uleb128(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

/// Decodes an unsigned `u64` LEB128 varint from `input[*cursor..]`.
#[inline]
pub fn decode_uleb128(input: &[u8], cursor: &mut usize) -> Result<u64, CodecError> {
    let mut result = 0u64;
    let mut shift = 0u32;
    for _ in 0..10 {
        let b = read_u8(input, cursor)?;
        if shift == 63 && (b & 0xFE) != 0 {
            return Err(CodecError::InvalidVarint);
        }
        result |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
    Err(CodecError::InvalidVarint)
}

/// Zigzag-encodes a signed `i32` as LEB128.
#[inline]
pub fn encode_sleb128_i32(value: i32, out: &mut Vec<u8>) {
    let zz = ((value << 1) ^ (value >> 31)) as u32;
    encode_uleb128(zz as u64, out);
}

/// Decodes a zigzag LEB128 signed `i32`.
#[inline]
pub fn decode_sleb128_i32(input: &[u8], cursor: &mut usize) -> Result<i32, CodecError> {
    let zz = decode_uleb128(input, cursor)?;
    if zz > u32::MAX as u64 {
        return Err(CodecError::InvalidVarint);
    }
    let u = zz as u32;
    Ok(((u >> 1) as i32) ^ (-((u & 1) as i32)))
}

#[inline]
fn read_u8(input: &[u8], cursor: &mut usize) -> Result<u8, CodecError> {
    if *cursor >= input.len() {
        return Err(CodecError::UnexpectedEof);
    }
    let b = input[*cursor];
    *cursor += 1;
    Ok(b)
}

#[inline]
fn read_bytes<const N: usize>(input: &[u8], cursor: &mut usize) -> Result<[u8; N], CodecError> {
    if input.len().saturating_sub(*cursor) < N {
        return Err(CodecError::UnexpectedEof);
    }
    let mut out = [0u8; N];
    out.copy_from_slice(&input[*cursor..*cursor + N]);
    *cursor += N;
    Ok(out)
}

#[inline]
fn encode_gen_id(id: GenerationalId, out: &mut Vec<u8>) {
    encode_uleb128(id.generation as u64, out);
    encode_uleb128(id.index as u64, out);
}

#[inline]
fn decode_gen_id(input: &[u8], cursor: &mut usize) -> Result<GenerationalId, CodecError> {
    let gen = decode_uleb128(input, cursor)?;
    let idx = decode_uleb128(input, cursor)?;
    if gen > u32::MAX as u64 || idx > u32::MAX as u64 {
        return Err(CodecError::InvalidVarint);
    }
    Ok(GenerationalId::new(idx as u32, gen as u32))
}

/// Encodes a set of `GenerationalId`s via sorted delta + run-length LEB128 compression.
///
/// IDs are canonically sorted by `(generation, index)` and deduplicated, then collapsed
/// into contiguous runs `(delta_gen, delta_start_index, run_len - 1)`. A 32-tank squad
/// with consecutive IDs compresses from `256 B` down to `4 B`!
pub fn encode_unit_id_rle(units: &[GenerationalId], out: &mut Vec<u8>) -> Result<(), CodecError> {
    if units.len() > MAX_UNITS_PER_COMMAND {
        return Err(CodecError::LimitExceeded);
    }
    if units.is_empty() {
        out.push(0);
        return Ok(());
    }

    let mut sorted = units.to_vec();
    NetCommand::canonicalize_units(&mut sorted);

    // Group into contiguous (generation, start_index, len) runs.
    let mut runs: Vec<(u32, u32, u32)> = Vec::new();
    for id in sorted {
        if let Some(last) = runs.last_mut() {
            let expected_next = last.1.checked_add(last.2);
            if last.0 == id.generation && expected_next == Some(id.index) {
                last.2 += 1;
                continue;
            }
        }
        runs.push((id.generation, id.index, 1));
    }

    encode_uleb128(runs.len() as u64, out);
    let mut prev_gen = 0u32;
    let mut prev_end_idx = 0u32;
    let mut first_in_gen = true;

    for (gen, start_idx, len) in runs {
        let delta_gen = gen.wrapping_sub(prev_gen);
        encode_uleb128(delta_gen as u64, out);
        if delta_gen != 0 || first_in_gen {
            encode_uleb128(start_idx as u64, out);
            first_in_gen = false;
        } else {
            // Same generation: encode gap after previous run's end index.
            let delta_idx = start_idx.wrapping_sub(prev_end_idx);
            encode_uleb128(delta_idx as u64, out);
        }
        encode_uleb128((len - 1) as u64, out);
        prev_gen = gen;
        prev_end_idx = start_idx.wrapping_add(len);
    }
    Ok(())
}

/// Decodes a sorted delta run-length LEB128 `GenerationalId` list.
pub fn decode_unit_id_rle(
    input: &[u8],
    cursor: &mut usize,
) -> Result<Vec<GenerationalId>, CodecError> {
    let run_count = decode_uleb128(input, cursor)? as usize;
    if run_count > MAX_UNITS_PER_COMMAND {
        return Err(CodecError::LimitExceeded);
    }
    if run_count == 0 {
        return Ok(Vec::new());
    }

    let mut units = Vec::with_capacity(run_count);
    let mut prev_gen = 0u32;
    let mut prev_end_idx = 0u32;
    let mut first = true;

    for _ in 0..run_count {
        let delta_gen = decode_uleb128(input, cursor)?;
        let idx_val = decode_uleb128(input, cursor)?;
        let len_minus_one = decode_uleb128(input, cursor)?;
        if delta_gen > u32::MAX as u64
            || idx_val > u32::MAX as u64
            || len_minus_one >= MAX_UNITS_PER_COMMAND as u64
        {
            return Err(CodecError::LimitExceeded);
        }
        let gen = prev_gen
            .checked_add(delta_gen as u32)
            .ok_or(CodecError::InvalidVarint)?;
        let start_idx = if delta_gen != 0 || first {
            idx_val as u32
        } else {
            prev_end_idx
                .checked_add(idx_val as u32)
                .ok_or(CodecError::InvalidVarint)?
        };
        first = false;
        let run_len = (len_minus_one as usize) + 1;
        if units.len().saturating_add(run_len) > MAX_UNITS_PER_COMMAND {
            return Err(CodecError::LimitExceeded);
        }
        for offset in 0..run_len {
            let idx = start_idx
                .checked_add(offset as u32)
                .ok_or(CodecError::InvalidVarint)?;
            units.push(GenerationalId::new(idx, gen));
        }
        prev_gen = gen;
        prev_end_idx = start_idx.wrapping_add(run_len as u32);
    }
    Ok(units)
}

/// Encodes a single [`NetCommand`] into `out`.
pub fn encode_command(cmd: &NetCommand, out: &mut Vec<u8>) -> Result<(), CodecError> {
    out.push(cmd.event_type() as u8);
    match cmd {
        NetCommand::Empty => {}
        NetCommand::MegaMission {
            units,
            mission,
            target,
            dest,
            follow,
            queued,
        } => {
            let flags = if target.is_some() { 1 } else { 0 }
                | if follow.is_some() { 2 } else { 0 }
                | if *queued { 4 } else { 0 };
            out.push(flags);
            out.push(*mission);
            encode_sleb128_i32(dest.x, out);
            encode_sleb128_i32(dest.y, out);
            encode_sleb128_i32(dest.z, out);
            if let Some(t) = target {
                encode_gen_id(*t, out);
            }
            if let Some(f) = follow {
                encode_gen_id(*f, out);
            }
            encode_unit_id_rle(units, out)?;
        }
        NetCommand::UnitOrder { units, .. } => {
            encode_unit_id_rle(units, out)?;
        }
        NetCommand::Produce {
            factory_queue,
            rtti_type,
            count,
            ..
        } => {
            out.push(*factory_queue);
            encode_uleb128(*rtti_type as u64, out);
            out.push(*count);
        }
        NetCommand::BuildingOp {
            building,
            cell,
            rtti_type,
            ..
        } => {
            out.push(if building.is_some() { 1 } else { 0 });
            if let Some(b) = building {
                encode_gen_id(*b, out);
            }
            encode_sleb128_i32(cell.x as i32, out);
            encode_sleb128_i32(cell.y as i32, out);
            encode_uleb128(*rtti_type as u64, out);
        }
        NetCommand::FireSuperWeapon {
            sw_index,
            target_cell,
            secondary_cell,
            ..
        } => {
            out.push(if secondary_cell.is_some() { 1 } else { 0 });
            encode_uleb128(*sw_index as u64, out);
            encode_sleb128_i32(target_cell.x as i32, out);
            encode_sleb128_i32(target_cell.y as i32, out);
            if let Some(sec) = secondary_cell {
                encode_sleb128_i32(sec.x as i32, out);
                encode_sleb128_i32(sec.y as i32, out);
            }
        }
        NetCommand::AllianceOp {
            target_house,
            allied,
        } => {
            out.push(*target_house);
            out.push(u8::from(*allied));
        }
        NetCommand::WaypointOp {
            path_id,
            node_index,
            cell,
            units,
            ..
        } => {
            encode_uleb128(*path_id as u64, out);
            encode_uleb128(*node_index as u64, out);
            encode_sleb128_i32(cell.x as i32, out);
            encode_sleb128_i32(cell.y as i32, out);
            encode_unit_id_rle(units, out)?;
        }
        NetCommand::SessionControl { arg0, arg1, .. } => {
            encode_uleb128(*arg0 as u64, out);
            encode_uleb128(*arg1 as u64, out);
        }
        NetCommand::ChatMessage { scope, text } => {
            let bytes = text.as_bytes();
            if bytes.len() > MAX_CHAT_BYTES {
                return Err(CodecError::LimitExceeded);
            }
            out.push(*scope);
            encode_uleb128(bytes.len() as u64, out);
            out.extend_from_slice(bytes);
        }
        NetCommand::DevHotReloadLua {
            script_path_hash,
            content_blake3,
            revision,
        } => {
            out.extend_from_slice(&script_path_hash.to_le_bytes());
            out.extend_from_slice(content_blake3);
            encode_uleb128(*revision as u64, out);
        }
        NetCommand::MountPackAck {
            pack_hash,
            accepted,
        } => {
            out.extend_from_slice(pack_hash);
            out.push(u8::from(*accepted));
        }
        NetCommand::FrameSync {
            tick,
            folded_blake3_64,
        } => {
            encode_uleb128(*tick as u64, out);
            out.extend_from_slice(&folded_blake3_64.to_le_bytes());
        }
        NetCommand::CustomExtension { tag, payload } => {
            if payload.len() > MAX_CUSTOM_PAYLOAD_BYTES {
                return Err(CodecError::LimitExceeded);
            }
            encode_uleb128(*tag as u64, out);
            encode_uleb128(payload.len() as u64, out);
            out.extend_from_slice(payload);
        }
    }
    Ok(())
}

/// Decodes a single [`NetCommand`] starting at `input[*cursor..]`.
pub fn decode_command(input: &[u8], cursor: &mut usize) -> Result<NetCommand, CodecError> {
    let raw_tag = read_u8(input, cursor)?;
    let ev = EventType::from_u8(raw_tag).ok_or(CodecError::InvalidEventTag(raw_tag))?;

    if ev == EventType::Empty {
        return Ok(NetCommand::Empty);
    }
    if ev == EventType::MegaMission {
        let flags = read_u8(input, cursor)?;
        let mission = read_u8(input, cursor)?;
        let x = decode_sleb128_i32(input, cursor)?;
        let y = decode_sleb128_i32(input, cursor)?;
        let z = decode_sleb128_i32(input, cursor)?;
        let target = if (flags & 1) != 0 {
            Some(decode_gen_id(input, cursor)?)
        } else {
            None
        };
        let follow = if (flags & 2) != 0 {
            Some(decode_gen_id(input, cursor)?)
        } else {
            None
        };
        let units = decode_unit_id_rle(input, cursor)?;
        return Ok(NetCommand::MegaMission {
            units,
            mission,
            target,
            dest: CoordStruct::new(x, y, z),
            follow,
            queued: (flags & 4) != 0,
        });
    }
    if let Some(kind) = UnitOrderKind::from_event_type(ev) {
        let units = decode_unit_id_rle(input, cursor)?;
        return Ok(NetCommand::UnitOrder { kind, units });
    }
    if let Some(action) = ProduceAction::from_event_type(ev) {
        let factory_queue = read_u8(input, cursor)?;
        let rtti = decode_uleb128(input, cursor)?;
        if rtti > u16::MAX as u64 {
            return Err(CodecError::InvalidVarint);
        }
        let count = read_u8(input, cursor)?;
        return Ok(NetCommand::Produce {
            action,
            factory_queue,
            rtti_type: rtti as u16,
            count,
        });
    }
    if let Some(op) = BuildingOpKind::from_event_type(ev) {
        let has_bld = read_u8(input, cursor)?;
        let building = if has_bld != 0 {
            Some(decode_gen_id(input, cursor)?)
        } else {
            None
        };
        let cx = decode_sleb128_i32(input, cursor)?;
        let cy = decode_sleb128_i32(input, cursor)?;
        let rtti = decode_uleb128(input, cursor)?;
        if cx < i16::MIN as i32
            || cx > i16::MAX as i32
            || cy < i16::MIN as i32
            || cy > i16::MAX as i32
            || rtti > u16::MAX as u64
        {
            return Err(CodecError::InvalidVarint);
        }
        return Ok(NetCommand::BuildingOp {
            op,
            building,
            cell: CellCoord::new(cx as i16, cy as i16),
            rtti_type: rtti as u16,
        });
    }
    if ev == EventType::SpecialPlace || ev == EventType::Special {
        let has_sec = read_u8(input, cursor)?;
        let sw_idx = decode_uleb128(input, cursor)?;
        let cx = decode_sleb128_i32(input, cursor)?;
        let cy = decode_sleb128_i32(input, cursor)?;
        if sw_idx > u16::MAX as u64
            || cx < i16::MIN as i32
            || cx > i16::MAX as i32
            || cy < i16::MIN as i32
            || cy > i16::MAX as i32
        {
            return Err(CodecError::InvalidVarint);
        }
        let secondary_cell = if has_sec != 0 {
            let sx = decode_sleb128_i32(input, cursor)?;
            let sy = decode_sleb128_i32(input, cursor)?;
            if sx < i16::MIN as i32
                || sx > i16::MAX as i32
                || sy < i16::MIN as i32
                || sy > i16::MAX as i32
            {
                return Err(CodecError::InvalidVarint);
            }
            Some(CellCoord::new(sx as i16, sy as i16))
        } else {
            None
        };
        return Ok(NetCommand::FireSuperWeapon {
            targeted: ev == EventType::SpecialPlace,
            sw_index: sw_idx as u16,
            target_cell: CellCoord::new(cx as i16, cy as i16),
            secondary_cell,
        });
    }
    if ev == EventType::Alley {
        let target_house = read_u8(input, cursor)?;
        let allied = read_u8(input, cursor)? != 0;
        return Ok(NetCommand::AllianceOp {
            target_house,
            allied,
        });
    }
    if let Some(op) = WaypointOpKind::from_event_type(ev) {
        let path_id = decode_uleb128(input, cursor)?;
        let node_index = decode_uleb128(input, cursor)?;
        let cx = decode_sleb128_i32(input, cursor)?;
        let cy = decode_sleb128_i32(input, cursor)?;
        if path_id > u16::MAX as u64
            || node_index > u16::MAX as u64
            || cx < i16::MIN as i32
            || cx > i16::MAX as i32
            || cy < i16::MIN as i32
            || cy > i16::MAX as i32
        {
            return Err(CodecError::InvalidVarint);
        }
        let units = decode_unit_id_rle(input, cursor)?;
        return Ok(NetCommand::WaypointOp {
            op,
            path_id: path_id as u16,
            node_index: node_index as u16,
            cell: CellCoord::new(cx as i16, cy as i16),
            units,
        });
    }
    if let Some(kind) = SessionControlKind::from_event_type(ev) {
        let arg0 = decode_uleb128(input, cursor)?;
        let arg1 = decode_uleb128(input, cursor)?;
        if arg0 > u32::MAX as u64 || arg1 > u32::MAX as u64 {
            return Err(CodecError::InvalidVarint);
        }
        return Ok(NetCommand::SessionControl {
            kind,
            arg0: arg0 as u32,
            arg1: arg1 as u32,
        });
    }
    if ev == EventType::Message {
        let scope = read_u8(input, cursor)?;
        let len = decode_uleb128(input, cursor)? as usize;
        if len > MAX_CHAT_BYTES {
            return Err(CodecError::LimitExceeded);
        }
        if input.len().saturating_sub(*cursor) < len {
            return Err(CodecError::UnexpectedEof);
        }
        let slice = &input[*cursor..*cursor + len];
        *cursor += len;
        let text = core::str::from_utf8(slice)
            .map_err(|_| CodecError::InvalidUtf8)?
            .to_owned();
        return Ok(NetCommand::ChatMessage { scope, text });
    }
    if ev == EventType::DevHotReloadLua {
        let script_path_hash = u64::from_le_bytes(read_bytes::<8>(input, cursor)?);
        let content_blake3 = read_bytes::<32>(input, cursor)?;
        let rev = decode_uleb128(input, cursor)?;
        if rev > u32::MAX as u64 {
            return Err(CodecError::InvalidVarint);
        }
        return Ok(NetCommand::DevHotReloadLua {
            script_path_hash,
            content_blake3,
            revision: rev as u32,
        });
    }
    if ev == EventType::MountPackAck {
        let pack_hash = read_bytes::<32>(input, cursor)?;
        let accepted = read_u8(input, cursor)? != 0;
        return Ok(NetCommand::MountPackAck {
            pack_hash,
            accepted,
        });
    }
    if ev == EventType::FrameSync {
        let tick = decode_uleb128(input, cursor)?;
        if tick > u32::MAX as u64 {
            return Err(CodecError::InvalidVarint);
        }
        let folded_blake3_64 = u64::from_le_bytes(read_bytes::<8>(input, cursor)?);
        return Ok(NetCommand::FrameSync {
            tick: tick as u32,
            folded_blake3_64,
        });
    }
    if ev == EventType::CustomExtension {
        let tag = decode_uleb128(input, cursor)?;
        let len = decode_uleb128(input, cursor)? as usize;
        if tag > u32::MAX as u64 || len > MAX_CUSTOM_PAYLOAD_BYTES {
            return Err(CodecError::LimitExceeded);
        }
        if input.len().saturating_sub(*cursor) < len {
            return Err(CodecError::UnexpectedEof);
        }
        let payload = input[*cursor..*cursor + len].to_vec();
        *cursor += len;
        return Ok(NetCommand::CustomExtension {
            tag: tag as u32,
            payload,
        });
    }

    Err(CodecError::InvalidEventTag(raw_tag))
}

/// Encodes a complete [`NetPacket`] into compact binary wire format.
pub fn encode_packet(packet: &NetPacket) -> Result<Vec<u8>, CodecError> {
    if packet.commands.len() > MAX_COMMANDS_PER_PACKET {
        return Err(CodecError::LimitExceeded);
    }
    let mut out = Vec::with_capacity(48);
    out.push(PACKET_MAGIC);
    out.push(packet.protocol_version);
    out.push(packet.sender_slot);
    encode_uleb128(packet.turn_tick as u64, &mut out);
    encode_uleb128(packet.commands.len() as u64, &mut out);
    for cmd in &packet.commands {
        encode_command(cmd, &mut out)?;
    }
    Ok(out)
}

/// Decodes a binary [`NetPacket`] strictly rejecting truncation, invalid tags, or trailing junk.
pub fn decode_packet(bytes: &[u8]) -> Result<NetPacket, CodecError> {
    let mut cursor = 0usize;
    let magic = read_u8(bytes, &mut cursor)?;
    if magic != PACKET_MAGIC {
        return Err(CodecError::InvalidMagic);
    }
    let protocol_version = read_u8(bytes, &mut cursor)?;
    if protocol_version != PROTOCOL_VERSION {
        return Err(CodecError::UnsupportedVersion(protocol_version));
    }
    let sender_slot = read_u8(bytes, &mut cursor)?;
    let tick = decode_uleb128(bytes, &mut cursor)?;
    if tick > u32::MAX as u64 {
        return Err(CodecError::InvalidVarint);
    }
    let count = decode_uleb128(bytes, &mut cursor)? as usize;
    if count > MAX_COMMANDS_PER_PACKET {
        return Err(CodecError::LimitExceeded);
    }
    let mut commands = Vec::with_capacity(count);
    for _ in 0..count {
        commands.push(decode_command(bytes, &mut cursor)?);
    }
    if cursor != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok(NetPacket {
        protocol_version,
        sender_slot,
        turn_tick: tick as u32,
        commands,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::WESTWOOD_EVENT_COUNT;

    #[test]
    fn mega_mission_rle_leb128_averages_16_to_48_bytes() {
        // 32 contiguous tanks moving to cell (120, 88)
        let units: Vec<GenerationalId> = (100..132).map(|i| GenerationalId::new(i, 1)).collect();
        let pkt = NetPacket {
            protocol_version: PROTOCOL_VERSION,
            sender_slot: 0,
            turn_tick: 1200,
            commands: vec![NetCommand::MegaMission {
                units: units.clone(),
                mission: 3,
                target: None,
                dest: CoordStruct::new(120 * 256, 88 * 256, 0),
                follow: None,
                queued: false,
            }],
        };
        let wire = match encode_packet(&pkt) {
            Ok(w) => w,
            Err(e) => panic!("encode failed: {e:?}"),
        };
        assert!(
            (16..=48).contains(&wire.len()),
            "contiguous 32-tank MegaMission should be 16..=48 B, got {} B",
            wire.len()
        );
        let decoded = match decode_packet(&wire) {
            Ok(p) => p,
            Err(e) => panic!("decode failed: {e:?}"),
        };
        assert_eq!(decoded, pkt);

        // Scattered 18-tank mixed-generation squad attack-move with target
        let mut scattered = Vec::new();
        for i in [10, 11, 12, 45, 46, 99, 100, 101, 102] {
            scattered.push(GenerationalId::new(i, 1));
        }
        for i in [5, 6, 7, 30, 31, 32, 60, 61, 62] {
            scattered.push(GenerationalId::new(i, 2));
        }
        let pkt2 = NetPacket {
            protocol_version: PROTOCOL_VERSION,
            sender_slot: 1,
            turn_tick: 4500,
            commands: vec![NetCommand::MegaMission {
                units: scattered,
                mission: 5,
                target: Some(GenerationalId::new(777, 3)),
                dest: CoordStruct::new(64 * 256, 190 * 256, 416),
                follow: None,
                queued: true,
            }],
        };
        let wire2 = match encode_packet(&pkt2) {
            Ok(w) => w,
            Err(e) => panic!("encode failed: {e:?}"),
        };
        assert!(
            (16..=48).contains(&wire2.len()),
            "scattered 18-tank MegaMission should be 16..=48 B, got {} B",
            wire2.len()
        );
        let decoded2 = match decode_packet(&wire2) {
            Ok(p) => p,
            Err(e) => panic!("decode failed: {e:?}"),
        };
        assert_eq!(decoded2, pkt2);
    }

    #[test]
    fn all_47_westwood_event_classes_and_extensions_roundtrip_losslessly() {
        let mut all_cmds = Vec::new();
        for raw in 0..50u8 {
            let Some(ev) = EventType::from_u8(raw) else {
                panic!("missing EventType for {raw}");
            };
            let cmd = match ev {
                EventType::Empty => NetCommand::Empty,
                EventType::Alley => NetCommand::AllianceOp {
                    target_house: 3,
                    allied: true,
                },
                EventType::MegaMission => NetCommand::MegaMission {
                    units: vec![GenerationalId::new(1, 1), GenerationalId::new(2, 1)],
                    mission: 2,
                    target: Some(GenerationalId::new(9, 1)),
                    dest: CoordStruct::new(512, 768, 104),
                    follow: Some(GenerationalId::new(5, 2)),
                    queued: true,
                },
                EventType::SpecialPlace => NetCommand::FireSuperWeapon {
                    targeted: true,
                    sw_index: 4,
                    target_cell: CellCoord::new(40, 50),
                    secondary_cell: Some(CellCoord::new(80, 90)),
                },
                EventType::Special => NetCommand::FireSuperWeapon {
                    targeted: false,
                    sw_index: 1,
                    target_cell: CellCoord::ZERO,
                    secondary_cell: None,
                },
                EventType::FrameSync => NetCommand::FrameSync {
                    tick: 900,
                    folded_blake3_64: 0xDEAD_BEEF_CAFE_BABE,
                },
                EventType::Message => NetCommand::ChatMessage {
                    scope: 1,
                    text: "Kirov reporting!".to_owned(),
                },
                EventType::DevHotReloadLua => NetCommand::DevHotReloadLua {
                    script_path_hash: 0x1122_3344_5566_7788,
                    content_blake3: [0xAB; 32],
                    revision: 7,
                },
                EventType::MountPackAck => NetCommand::MountPackAck {
                    pack_hash: [0xCD; 32],
                    accepted: true,
                },
                EventType::CustomExtension => NetCommand::CustomExtension {
                    tag: 42,
                    payload: vec![1, 2, 3, 4],
                },
                other => {
                    if let Some(kind) = UnitOrderKind::from_event_type(other) {
                        NetCommand::UnitOrder {
                            kind,
                            units: vec![GenerationalId::new(10, 1)],
                        }
                    } else if let Some(action) = ProduceAction::from_event_type(other) {
                        NetCommand::Produce {
                            action,
                            factory_queue: 2,
                            rtti_type: 19,
                            count: 5,
                        }
                    } else if let Some(op) = BuildingOpKind::from_event_type(other) {
                        NetCommand::BuildingOp {
                            op,
                            building: Some(GenerationalId::new(3, 1)),
                            cell: CellCoord::new(12, 34),
                            rtti_type: 8,
                        }
                    } else if let Some(op) = WaypointOpKind::from_event_type(other) {
                        NetCommand::WaypointOp {
                            op,
                            path_id: 2,
                            node_index: 1,
                            cell: CellCoord::new(7, 8),
                            units: vec![GenerationalId::new(4, 1)],
                        }
                    } else if let Some(kind) = SessionControlKind::from_event_type(other) {
                        NetCommand::SessionControl {
                            kind,
                            arg0: raw as u32,
                            arg1: 99,
                        }
                    } else {
                        panic!("unmapped EventType {other:?}");
                    }
                }
            };
            assert_eq!(cmd.event_type(), ev);
            all_cmds.push(cmd);
        }

        assert_eq!(
            all_cmds
                .iter()
                .filter(|c| c.event_type().is_westwood_core())
                .count(),
            WESTWOOD_EVENT_COUNT
        );

        let pkt = NetPacket {
            protocol_version: PROTOCOL_VERSION,
            sender_slot: 2,
            turn_tick: 12345,
            commands: all_cmds,
        };
        let wire = match encode_packet(&pkt) {
            Ok(w) => w,
            Err(e) => panic!("encode failed: {e:?}"),
        };
        let decoded = match decode_packet(&wire) {
            Ok(p) => p,
            Err(e) => panic!("decode failed: {e:?}"),
        };
        assert_eq!(decoded, pkt);

        // Truncated packet cleanly fails with UnexpectedEof instead of panicking.
        assert_eq!(
            decode_packet(&wire[..wire.len() - 1]),
            Err(CodecError::UnexpectedEof)
        );
    }
}
