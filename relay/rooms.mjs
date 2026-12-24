import { randomBytes, randomInt } from 'node:crypto';

export const PROTOCOL = 1;
export const RARPL_MAGIC = Buffer.from('RARPL\x01', 'latin1');
export const KEYFRAME_INTERVAL_TICKS = 300;

export const EDITIONS = Object.freeze({
  ra2: 0,
  roc: 1,
  yr: 2,
  mo: 3,
});

const token = () => randomBytes(24).toString('base64url');
const isInt = (n, lo, hi) => Number.isInteger(n) && n >= lo && n <= hi;
const isHex64 = (s) => typeof s === 'string' && /^[a-f0-9]{64}$/.test(s);
const isHex16 = (s) => typeof s === 'string' && /^[a-f0-9]{1,16}$/.test(s);
const validName = (s) =>
  typeof s === 'string' && s.trim().length > 0 && s.length <= 32 && !/[\x00-\x1f\x7f]/.test(s);
const validPayload = (s) =>
  typeof s === 'string' && s.length <= 2048 && /^[A-Za-z0-9+/]*={0,2}$/.test(s);

function encodeUleb128(value) {
  let v = BigInt(value);
  const bytes = [];
  do {
    let b = Number(v & 0x7fn);
    v >>= 7n;
    if (v !== 0n) b |= 0x80;
    bytes.push(b);
  } while (v !== 0n);
  return Buffer.from(bytes);
}

/**
 * Validates and canonicalizes a room manifest (`edition`, `rulesHash`, `mapHash`, sorted `modPackHashes`).
 */
export function normalizeManifest(raw) {
  if (!raw || typeof raw !== 'object') return null;
  if (!(raw.edition in EDITIONS)) return null;
  if (!isHex64(raw.rulesHash) || !isHex64(raw.mapHash)) return null;
  const modList = raw.modPackHashes ?? [];
  if (!Array.isArray(modList) || modList.length > 64) return null;
  const cleaned = [];
  for (const h of modList) {
    if (!isHex64(h)) return null;
    cleaned.push(h);
  }
  cleaned.sort();
  const unique = [];
  for (const h of cleaned) {
    if (unique[unique.length - 1] !== h) unique.push(h);
  }
  return {
    edition: raw.edition,
    rulesHash: raw.rulesHash,
    mapHash: raw.mapHash,
    modPackHashes: unique,
  };
}

/**
 * Returns `null` when manifests match exactly, or a human-readable mismatch reason.
 */
export function compareManifests(expected, actual) {
  if (expected.edition !== actual.edition) {
    return `版本不一致（房间为 ${expected.edition}，客户端为 ${actual.edition}）`;
  }
  if (expected.rulesHash !== actual.rulesHash) {
    return '规则哈希（rulesHash）不一致';
  }
  if (expected.mapHash !== actual.mapHash) {
    return '地图哈希（mapHash）不一致';
  }
  if (expected.modPackHashes.length !== actual.modPackHashes.length) {
    return '已挂载 Mod 包数量不一致';
  }
  for (let i = 0; i < expected.modPackHashes.length; i++) {
    if (expected.modPackHashes[i] !== actual.modPackHashes[i]) {
      return `Mod 包根哈希不一致（索引 ${i}）`;
    }
  }
  return null;
}

function normalizeConfig(value) {
  if (!value || typeof value !== 'object') return null;
  const maxPlayers = value.maxPlayers ?? 8;
  const delay = value.delay ?? 2;
  const speed = value.speed ?? 1;
  const bots = value.bots ?? [];
  if (
    !isInt(maxPlayers, 2, 8) ||
    !isInt(delay, 1, 8) ||
    !isInt(speed, 1, 6) ||
    !Array.isArray(bots) ||
    bots.length > maxPlayers - 1
  ) {
    return null;
  }
  const cleanBots = [];
  for (const bot of bots) {
    if (
      !bot ||
      !isInt(bot.side ?? 0, 0, 15) ||
      !isInt(bot.team ?? 1, 1, 8) ||
      !isInt(bot.color ?? 0, 0, 15)
    ) {
      return null;
    }
    cleanBots.push({
      name: validName(bot.name) ? bot.name.trim() : `AI-${cleanBots.length + 1}`,
      side: bot.side ?? 0,
      team: bot.team ?? 1,
      color: bot.color ?? 0,
    });
  }
  return { maxPlayers, delay, speed, bots: cleanBots };
}

function reject(peer, error, code = 'INVALID_REQUEST') {
  peer.send({ type: 'error', code, error });
}

function broadcast(room, message) {
  for (const member of room.members) {
    member.peer?.send(message);
  }
}

function broadcastWithSlot(room, message) {
  room.members.forEach((member, slot) => {
    member.peer?.send({ ...message, slot });
  });
}

function publishRoom(room) {
  broadcastWithSlot(room, {
    type: 'room',
    code: room.code,
    manifest: room.manifest,
    config: room.config,
    phase: room.phase,
    players: room.members.map((m, slot) => ({
      slot,
      name: m.name,
      side: m.side,
      team: m.team,
      color: m.color,
      ready: m.ready,
      connected: Boolean(m.peer),
    })),
  });
}

function parseHashU64(hex) {
  if (typeof hex === 'bigint') return hex & 0xffffffffffffffffn;
  if (typeof hex === 'number' && Number.isSafeInteger(hex) && hex >= 0) return BigInt(hex);
  if (isHex16(hex)) return BigInt('0x' + hex);
  return 0n;
}

/**
 * Encodes a room's authoritative match command timeline into a binary `.rarpl` (`RARPL\x01`) buffer
 * wire-compatible with `crates/ra-net/src/replay.rs`.
 */
export function buildRarplBuffer({ manifest, rngSeed, totalTicks, players, history, keyframeHashes }) {
  const sortedTurns = [...history].sort((a, b) => a.tick - b.tick || a.slot - b.slot);
  const lastTurnTick = sortedTurns.length ? sortedTurns[sortedTurns.length - 1].tick : 0;
  const finalTicks = Math.max(totalTicks >>> 0, lastTurnTick >>> 0);

  const streamChunks = [];
  let streamLen = 0;
  const keyframes = [];
  const maxKfTick = Math.floor(finalTicks / KEYFRAME_INTERVAL_TICKS) * KEYFRAME_INTERVAL_TICKS;
  let nextKfTick = 0;
  let prevTick = 0;

  for (const entry of sortedTurns) {
    while (nextKfTick <= entry.tick && nextKfTick <= maxKfTick) {
      keyframes.push({
        tick: nextKfTick,
        streamByteOffset: streamLen,
        baseTick: prevTick,
        foldedStateHash: keyframeHashes?.get(nextKfTick) ?? 0n,
      });
      nextKfTick += KEYFRAME_INTERVAL_TICKS;
    }

    const deltaTick = Math.max(0, entry.tick - prevTick);
    const payloadBuf = Buffer.isBuffer(entry.payloadBuf)
      ? entry.payloadBuf
      : Buffer.from(entry.payload || '', 'base64');
    if (payloadBuf.length === 0) continue;

    const record = Buffer.concat([
      encodeUleb128(deltaTick),
      Buffer.from([entry.slot & 0xff]),
      encodeUleb128(payloadBuf.length),
      payloadBuf,
    ]);
    streamChunks.push(record);
    streamLen += record.length;
    prevTick = entry.tick;
  }

  while (nextKfTick <= maxKfTick) {
    keyframes.push({
      tick: nextKfTick,
      streamByteOffset: streamLen,
      baseTick: prevTick,
      foldedStateHash: keyframeHashes?.get(nextKfTick) ?? 0n,
    });
    if (nextKfTick === maxKfTick) break;
    nextKfTick += KEYFRAME_INTERVAL_TICKS;
  }

  const parts = [];
  parts.push(RARPL_MAGIC);
  parts.push(Buffer.from([EDITIONS[manifest.edition]]));
  parts.push(Buffer.from(manifest.mapHash, 'hex'));
  parts.push(Buffer.from(manifest.rulesHash, 'hex'));

  const headerNums = Buffer.alloc(10);
  headerNums.writeUInt32LE(rngSeed >>> 0, 0);
  headerNums.writeUInt32LE(finalTicks >>> 0, 4);
  headerNums.writeUInt16LE(manifest.modPackHashes.length, 8);
  parts.push(headerNums);

  for (const h of manifest.modPackHashes) {
    parts.push(Buffer.from(h, 'hex'));
  }

  parts.push(Buffer.from([players.length & 0xff]));
  for (const p of players) {
    const nameBuf = Buffer.from(p.name, 'utf8').subarray(0, 64);
    const meta = Buffer.from([
      p.slot & 0xff,
      (p.side ?? 0) & 0xff,
      (p.team ?? 1) & 0xff,
      (p.color ?? 0) & 0xff,
      p.isAi ? 1 : 0,
      nameBuf.length & 0xff,
    ]);
    parts.push(meta, nameBuf);
  }

  const streamLenBuf = Buffer.alloc(4);
  streamLenBuf.writeUInt32LE(streamLen >>> 0, 0);
  parts.push(streamLenBuf);
  if (streamChunks.length) parts.push(Buffer.concat(streamChunks));

  const headerAndStream = Buffer.concat(parts);
  const keyframeTableOffset = headerAndStream.length;

  const kfBuf = Buffer.alloc(4 + keyframes.length * 20 + 4);
  kfBuf.writeUInt32LE(keyframes.length >>> 0, 0);
  let off = 4;
  for (const kf of keyframes) {
    kfBuf.writeUInt32LE(kf.tick >>> 0, off);
    kfBuf.writeUInt32LE(kf.streamByteOffset >>> 0, off + 4);
    kfBuf.writeUInt32LE(kf.baseTick >>> 0, off + 8);
    kfBuf.writeBigUInt64LE(kf.foldedStateHash & 0xffffffffffffffffn, off + 12);
    off += 20;
  }
  kfBuf.writeUInt32LE(keyframeTableOffset >>> 0, off);

  return Buffer.concat([headerAndStream, kfBuf]);
}

function endMatch(room, reason, code = 'MATCH_ENDED', result = null) {
  if (room.game) {
    room.lastReplay = buildRarplBuffer({
      manifest: room.manifest,
      rngSeed: room.game.seed,
      totalTicks: room.game.tick,
      players: room.game.players,
      history: room.game.history,
      keyframeHashes: room.game.keyframeHashes,
    });
  }
  room.game = null;
  room.phase = 'lobby';
  for (const m of room.members) m.ready = false;
  broadcast(room, { type: 'ended', code, reason, result });
  publishRoom(room);
}

/**
 * Authoritative lockstep room coordinator owning turn ordering, edition/mod manifest enforcement,
 * disconnect-pause / reconnect-replay recovery, and `.rarpl` replay export.
 */
export class Rooms {
  rooms = new Map();
  tickets = new Map();

  constructor({
    now = Date.now,
    grace = 45000,
    maxRooms = 128,
    maxTicks = 216000,
    tickIntervalMs = 33,
    syncTimeoutMs = 90000,
    turnTimeoutMs = 20000,
  } = {}) {
    this.now = now;
    this.grace = grace;
    this.maxRooms = maxRooms;
    this.maxTicks = maxTicks;
    this.tickIntervalMs = tickIntervalMs;
    this.syncTimeoutMs = syncTimeoutMs;
    this.turnTimeoutMs = turnTimeoutMs;
  }

  healthSnapshot(peerCount = 0) {
    let activeMatches = 0;
    for (const room of this.rooms.values()) {
      if (room.game) activeMatches++;
    }
    return {
      ok: true,
      protocol: PROTOCOL,
      rooms: this.rooms.size,
      activeMatches,
      peers: peerCount,
    };
  }

  exportRarpl(code) {
    const room = this.rooms.get(code);
    if (!room) return null;
    if (room.game) {
      return buildRarplBuffer({
        manifest: room.manifest,
        rngSeed: room.game.seed,
        totalTicks: room.game.tick,
        players: room.game.players,
        history: room.game.history,
        keyframeHashes: room.game.keyframeHashes,
      });
    }
    return room.lastReplay ?? null;
  }

  detach(peer) {
    const member = peer.member;
    if (!member || member.peer !== peer) return;
    peer.member = null;
    member.peer = null;
    member.until = this.now() + this.grace;
    const room = member.room;
    if (room.game) {
      room.phase = 'paused';
      const slot = room.members.indexOf(member);
      broadcast(room, {
        type: 'paused',
        slot,
        name: member.name,
        graceMs: this.grace,
        tick: room.game.tick,
      });
    }
    publishRoom(room);
  }

  remove(member) {
    const room = member.room;
    this.tickets.delete(member.ticket);
    if (member.peer) {
      member.peer.member = null;
      member.peer.send({ type: 'left' });
    }
    const idx = room.members.indexOf(member);
    if (idx !== -1) room.members.splice(idx, 1);
    if (!room.members.length) {
      this.rooms.delete(room.code);
      return;
    }
    if (room.game) {
      endMatch(room, '玩家已离开，本局已中止并回到准备区', 'PLAYER_LEFT');
    } else {
      for (const m of room.members) m.ready = false;
      publishRoom(room);
    }
  }

  seat(peer, member) {
    // Rotate private reconnect ticket on every fresh connection or resume.
    if (member.ticket) this.tickets.delete(member.ticket);
    if (member.peer && member.peer !== peer) {
      member.peer.member = null;
      member.peer.send({ type: 'left' });
    }
    member.ticket = token();
    member.until = Infinity;
    this.tickets.set(member.ticket, member);
    member.peer = peer;
    peer.member = member;

    const room = member.room;
    const slot = room.members.indexOf(member);
    peer.send({
      type: 'seat',
      ticket: member.ticket,
      code: room.code,
      slot,
      manifest: room.manifest,
    });

    if (room.game && room.members.every((m) => Boolean(m.peer))) {
      this.prepare(room);
    } else {
      publishRoom(room);
    }
  }

  prepare(room) {
    const g = room.game;
    // Monotonic epoch fences off in-flight packets from before disconnect/pause.
    g.epoch += 1;
    g.pending = new Map();
    g.replayed = new Map();
    g.barrier = { tick: g.tick, votes: new Map() };
    g.activity = this.now();
    room.phase = 'sync';
    publishRoom(room);
    broadcastWithSlot(room, {
      type: 'prepare',
      game: g.id,
      epoch: g.epoch,
      seed: g.seed,
      tick: g.tick,
      config: room.config,
      manifest: room.manifest,
      players: g.players,
    });
  }

  handleVote(room, member, msg) {
    const g = room.game;
    const hashStr = typeof msg.foldedHash === 'string' ? msg.foldedHash.toLowerCase() : null;
    if (!isHex16(hashStr)) return reject(member.peer, '无效状态哈希', 'INVALID_HASH');

    if (msg.type === 'finish') {
      if (
        room.phase !== 'playing' ||
        !isInt(msg.result, -1, 8) ||
        !isInt(msg.tick, Math.max(0, g.tick - room.config.delay), g.tick)
      ) {
        return;
      }
      if (!g.barrier?.votes.size) {
        g.barrier = { tick: msg.tick, votes: new Map() };
      }
    }

    if (room.phase === 'paused' || !g.barrier || g.barrier.tick !== msg.tick) return;
    if (g.barrier.votes.has(member)) return;

    const vote = {
      foldedHash: hashStr,
      result: msg.type === 'finish' ? msg.result : null,
    };
    g.barrier.votes.set(member, vote);
    if (g.barrier.votes.size < room.members.length) return;

    for (const v of g.barrier.votes.values()) {
      if (v.foldedHash !== vote.foldedHash || v.result !== vote.result) {
        return endMatch(
          room,
          `第 ${g.barrier.tick} 帧折叠 BLAKE3 哈希不一致，已中止对局`,
          'DESYNC_DETECTED',
        );
      }
    }

    if (g.barrier.tick % KEYFRAME_INTERVAL_TICKS === 0) {
      g.keyframeHashes.set(g.barrier.tick, parseHashU64(vote.foldedHash));
    }

    if (vote.result !== null) {
      return endMatch(room, '对局正常结束', 'MATCH_FINISHED', vote.result);
    }

    g.barrier = null;
    g.activity = this.now();
    if (room.phase === 'sync') {
      room.phase = 'playing';
      publishRoom(room);
      broadcast(room, { type: 'go', game: g.id, epoch: g.epoch, tick: g.tick });
    }
    g.nextAt = this.now() + this.tickIntervalMs;
  }

  receive(peer, msg) {
    if (!msg || typeof msg.type !== 'string') return reject(peer, '无效消息');
    if (msg.type === 'ping') {
      return peer.send({
        type: 'pong',
        time: isInt(msg.time, 0, 0xffffffff) ? msg.time : 0,
      });
    }

    const member = peer.member;
    if (!member) {
      if (msg.v !== PROTOCOL) {
        return reject(peer, '联机协议版本不匹配，请更新客户端', 'PROTOCOL_MISMATCH');
      }

      if (msg.type === 'resume') {
        const old = this.tickets.get(msg.ticket);
        if (!old || (!old.peer && old.until <= this.now())) {
          return reject(peer, '重连凭据无效或已过期', 'TICKET_EXPIRED');
        }
        const manifest = normalizeManifest(msg.manifest);
        if (!manifest) return reject(peer, '无效客户端清单', 'INVALID_MANIFEST');
        const mismatch = compareManifests(old.room.manifest, manifest);
        if (mismatch) return reject(peer, mismatch, 'MANIFEST_MISMATCH');
        return this.seat(peer, old);
      }

      let room = typeof msg.code === 'string' ? this.rooms.get(msg.code) : undefined;
      if (msg.type === 'lookup') {
        if (!room) return reject(peer, '找不到该房间', 'ROOM_NOT_FOUND');
        return peer.send({
          type: 'found',
          code: room.code,
          manifest: room.manifest,
          players: room.members.length,
          maxPlayers: room.config.maxPlayers,
          phase: room.phase,
        });
      }

      const manifest = normalizeManifest(msg.manifest);
      if (!validName(msg.name) || !manifest) {
        return reject(peer, '请检查玩家昵称与版本/Mod 清单', 'INVALID_MANIFEST');
      }

      if (msg.type === 'create') {
        const config = normalizeConfig(msg.config ?? {});
        if (!config) return reject(peer, '房间配置无效', 'INVALID_CONFIG');
        if (this.rooms.size >= this.maxRooms) {
          return reject(peer, '服务器房间已满，请稍后重试', 'CAPACITY_FULL');
        }
        let code;
        do {
          code = String(randomInt(100000, 1000000));
        } while (this.rooms.has(code));
        room = {
          code,
          manifest,
          config,
          phase: 'lobby',
          members: [],
          game: null,
          lastReplay: null,
        };
        this.rooms.set(code, room);
      } else if (msg.type === 'join') {
        if (!room) return reject(peer, '找不到该房间', 'ROOM_NOT_FOUND');
        const mismatch = compareManifests(room.manifest, manifest);
        if (mismatch) return reject(peer, mismatch, 'MANIFEST_MISMATCH');
        if (room.game) return reject(peer, '房间正在对局中', 'MATCH_IN_PROGRESS');
        if (room.members.length + room.config.bots.length >= room.config.maxPlayers) {
          return reject(peer, '房间已满（最多 8 个席位）', 'ROOM_FULL');
        }
      } else {
        return reject(peer, '不支持的未入房指令');
      }

      const newMember = {
        room,
        name: msg.name.trim(),
        side: isInt(msg.side ?? 0, 0, 15) ? (msg.side ?? 0) : 0,
        team: isInt(msg.team ?? room.members.length + 1, 1, 8)
          ? (msg.team ?? room.members.length + 1)
          : room.members.length + 1,
        color: isInt(msg.color ?? room.members.length, 0, 15)
          ? (msg.color ?? room.members.length)
          : room.members.length,
        ready: false,
        peer: null,
        ticket: null,
        until: Infinity,
      };
      for (const existing of room.members) existing.ready = false;
      room.members.push(newMember);
      return this.seat(peer, newMember);
    }

    const room = member.room;
    const isHost = room.members[0] === member;

    if (msg.type === 'leave') return this.remove(member);
    if (msg.type === 'export_replay') {
      const buf = this.exportRarpl(room.code);
      if (!buf) return reject(peer, '尚无可供导出的录像数据', 'NO_REPLAY');
      return peer.send({
        type: 'replay_export',
        code: room.code,
        ticks: room.game ? room.game.tick : 0,
        rarplBase64: buf.toString('base64'),
      });
    }

    if (!room.game) {
      if (msg.type === 'select') {
        if (
          !isInt(msg.side ?? member.side, 0, 15) ||
          !isInt(msg.team ?? member.team, 1, 8) ||
          !isInt(msg.color ?? member.color, 0, 15)
        ) {
          return reject(peer, '阵营、队伍或颜色参数无效');
        }
        member.side = msg.side ?? member.side;
        member.team = msg.team ?? member.team;
        member.color = msg.color ?? member.color;
        member.ready = false;
      } else if (msg.type === 'ready') {
        member.ready = msg.ready === true;
      } else if (msg.type === 'config' && isHost) {
        const config = normalizeConfig(msg.config);
        if (!config || room.members.length + config.bots.length > config.maxPlayers) {
          return reject(peer, '请检查玩家上限、延迟与电脑席位配置', 'INVALID_CONFIG');
        }
        room.config = config;
        for (const m of room.members) m.ready = false;
      } else if (msg.type === 'start' && isHost) {
        if (room.members.length < 2 || !room.members.every((m) => Boolean(m.peer) && m.ready)) {
          return reject(peer, '至少需要 2 名已连接且已准备的玩家才能开局', 'NOT_READY');
        }
        const players = [
          ...room.members.map((m, slot) => ({
            slot,
            name: m.name,
            side: m.side,
            team: m.team,
            color: m.color,
            isAi: false,
          })),
          ...room.config.bots.map((b, i) => ({
            slot: room.members.length + i,
            name: b.name,
            side: b.side,
            team: b.team,
            color: b.color,
            isAi: true,
          })),
        ];
        room.game = {
          id: token().slice(0, 12),
          seed: randomInt(1, 0x7fffffff),
          players,
          tick: 0,
          epoch: 0,
          history: [],
          keyframeHashes: new Map(),
          pending: new Map(),
          replayed: new Map(),
          barrier: null,
          activity: this.now(),
          nextAt: 0,
        };
        return this.prepare(room);
      } else {
        return reject(peer, '当前房间状态不支持该操作');
      }
      return publishRoom(room);
    }

    const g = room.game;
    if (msg.game !== g.id || msg.epoch !== g.epoch) return;
    if (msg.type === 'abort') return endMatch(room, '对局已由玩家取消', 'ABORTED');

    if (msg.type === 'replay' && room.phase === 'sync' && isInt(msg.from, 0, g.tick)) {
      const limit = isInt(msg.limit, 1, 256) ? msg.limit : 128;
      const slice = g.history.filter((h) => h.tick >= msg.from).slice(0, limit);
      const lastIncludedTick = slice.length ? slice[slice.length - 1].tick : g.tick;
      if (msg.from >= (g.replayed.get(member) ?? 0)) {
        g.activity = this.now();
        g.replayed.set(member, msg.from);
      }
      return peer.send({
        type: 'history',
        game: g.id,
        epoch: g.epoch,
        from: msg.from,
        to: lastIncludedTick,
        totalTicks: g.tick,
        turns: slice.map(({ tick, slot, payload }) => ({ tick, slot, payload })),
      });
    }

    if (msg.type === 'check' || msg.type === 'finish') {
      return this.handleVote(room, member, msg);
    }

    if (room.phase !== 'playing' || msg.type !== 'turn') return;
    if (!isInt(msg.tick, g.tick + 1, g.tick + room.config.delay)) return;
    const payload = msg.payload ?? '';
    if (!validPayload(payload)) return reject(peer, '非法指令负载格式', 'INVALID_PAYLOAD');
    const foldedHash =
      msg.foldedHash !== undefined && msg.foldedHash !== null
        ? String(msg.foldedHash).toLowerCase()
        : null;
    if (foldedHash !== null && !isHex16(foldedHash)) {
      return reject(peer, '无效折叠 BLAKE3 哈希', 'INVALID_HASH');
    }

    let bucket = g.pending.get(msg.tick);
    if (!bucket) {
      bucket = new Map();
      g.pending.set(msg.tick, bucket);
    }
    if (!bucket.has(member)) {
      bucket.set(member, { payload, foldedHash });
    }
  }

  tick() {
    const now = this.now();
    for (const room of [...this.rooms.values()]) {
      for (const member of [...room.members]) {
        if (!member.peer && now >= member.until) {
          this.remove(member);
        }
      }
      if (!this.rooms.has(room.code)) continue;
      const g = room.game;
      if (!g || room.phase === 'paused') continue;

      const timeout = room.phase === 'sync' ? this.syncTimeoutMs : this.turnTimeoutMs;
      if (now - g.activity > timeout) {
        endMatch(room, '等待玩家同步超时，请重新准备', 'SYNC_TIMEOUT');
        continue;
      }

      if (room.phase !== 'playing' || g.barrier || now < g.nextAt) continue;

      const nextTick = g.tick + 1;
      const bucket = g.pending.get(nextTick);
      if (!bucket || bucket.size !== room.members.length) continue;

      if (g.tick >= this.maxTicks) {
        endMatch(room, '达到单局最大帧数上限', 'MAX_TICKS_REACHED');
        continue;
      }

      // Per-tick folded BLAKE3 verification across all peers reporting hashes.
      const entries = [];
      const hashes = [];
      let referenceHash = null;
      let desynced = false;

      room.members.forEach((member, slot) => {
        const item = bucket.get(member);
        if (item.payload.length > 0) {
          const payloadBuf = Buffer.from(item.payload, 'base64');
          g.history.push({ tick: nextTick, slot, payload: item.payload, payloadBuf });
          entries.push({ slot, payload: item.payload });
        }
        if (item.foldedHash !== null) {
          hashes.push({ slot, foldedHash: item.foldedHash });
          if (referenceHash === null) {
            referenceHash = item.foldedHash;
          } else if (referenceHash !== item.foldedHash) {
            desynced = true;
          }
        }
      });

      if (desynced) {
        endMatch(
          room,
          `第 ${nextTick} 帧检测到状态哈希分歧，对局已停止`,
          'DESYNC_DETECTED',
        );
        continue;
      }

      if (referenceHash !== null && nextTick % KEYFRAME_INTERVAL_TICKS === 0) {
        g.keyframeHashes.set(nextTick, parseHashU64(referenceHash));
      }

      g.pending.delete(nextTick);
      g.tick = nextTick;
      g.activity = now;
      g.nextAt = Math.max(now + 1, g.nextAt + this.tickIntervalMs);

      broadcast(room, {
        type: 'turn',
        game: g.id,
        epoch: g.epoch,
        tick: g.tick,
        entries,
        hashes,
      });
    }
  }
}
