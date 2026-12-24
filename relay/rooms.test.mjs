import test from 'node:test';
import assert from 'node:assert/strict';
import net from 'node:net';
import dgram from 'node:dgram';
import { randomBytes } from 'node:crypto';
import { EventEmitter, once } from 'node:events';

import {
  Rooms,
  PROTOCOL,
  RARPL_MAGIC,
  KEYFRAME_INTERVAL_TICKS,
  EDITIONS,
} from './rooms.mjs';
import {
  listen,
  OrderedUdpChannel,
  WsFrameDecoder,
  MAX_DATAGRAM,
} from './server.mjs';

const HASH_RULES = 'a'.repeat(64);
const HASH_MAP = 'b'.repeat(64);
const MOD_A = '1'.repeat(64);
const MOD_B = '2'.repeat(64);

const BASE_MANIFEST = {
  edition: 'yr',
  rulesHash: HASH_RULES,
  mapHash: HASH_MAP,
  modPackHashes: [MOD_A, MOD_B],
};

function makeHarness(count, options = {}) {
  let time = 0;
  const rooms = new Rooms({ now: () => time, tickIntervalMs: 10, ...options });
  const fresh = (name = '指挥官') => {
    const events = [];
    const peer = {
      events,
      send: (m) => events.push(m),
      last: (type) => events.findLast((e) => e.type === type),
      post: (m) => rooms.receive(peer, m),
    };
    peer.name = name;
    return peer;
  };
  const team = Array.from({ length: count }, (_, i) => fresh(`玩家${i + 1}`));
  team[0].post({
    v: PROTOCOL,
    type: 'create',
    name: team[0].name,
    manifest: BASE_MANIFEST,
    config: { maxPlayers: 8, delay: 3, speed: 1, bots: [] },
  });
  const { code } = team[0].last('seat');
  const room = rooms.rooms.get(code);
  for (const p of team.slice(1)) {
    p.post({ v: PROTOCOL, type: 'join', code, name: p.name, manifest: BASE_MANIFEST });
  }
  const start = () => {
    for (const p of team) p.post({ type: 'ready', ready: true });
    team[0].post({ type: 'start' });
    const prep = team[0].last('prepare');
    const g = { game: prep.game, epoch: prep.epoch };
    for (const p of team) p.post({ ...g, type: 'check', tick: 0, foldedHash: '0000000000000001' });
    return g;
  };
  return {
    rooms,
    room,
    code,
    team,
    fresh,
    start,
    tick: (ms) => {
      time += ms;
      rooms.tick();
    },
  };
}

test('enforces 2..=8 player slots and strict EditionId + sorted Mod manifest hashes', () => {
  const { rooms, room, code, team, fresh } = makeHarness(8);
  assert.equal(room.members.length, 8);

  // 9th player rejected (max 8 slots).
  const ninth = fresh('第九人');
  ninth.post({ v: PROTOCOL, type: 'join', code, name: ninth.name, manifest: BASE_MANIFEST });
  assert.equal(ninth.last('error')?.code, 'ROOM_FULL');

  // Remove one player so slot 8 opens for manifest mismatch checks.
  team[7].post({ type: 'leave' });
  assert.equal(room.members.length, 7);

  // Wrong edition rejected.
  const wrongEd = fresh('错版');
  wrongEd.post({
    v: PROTOCOL,
    type: 'join',
    code,
    name: wrongEd.name,
    manifest: { ...BASE_MANIFEST, edition: 'mo' },
  });
  assert.equal(wrongEd.last('error')?.code, 'MANIFEST_MISMATCH');

  // Wrong Mod pack root hash rejected.
  const wrongMod = fresh('错Mod');
  wrongMod.post({
    v: PROTOCOL,
    type: 'join',
    code,
    name: wrongMod.name,
    manifest: { ...BASE_MANIFEST, modPackHashes: [MOD_A, 'f'.repeat(64)] },
  });
  assert.equal(wrongMod.last('error')?.code, 'MANIFEST_MISMATCH');

  // Reversed Mod pack array with identical hashes succeeds after canonical sorting!
  const reordered = fresh('乱序Mod');
  reordered.post({
    v: PROTOCOL,
    type: 'join',
    code,
    name: reordered.name,
    manifest: { ...BASE_MANIFEST, modPackHashes: [MOD_B, MOD_A] },
  });
  assert.equal(reordered.last('seat')?.code, code);
  assert.equal(room.members.length, 8);
  assert.equal(rooms.rooms.size, 1);
});

test('ordered turn aggregation, disconnect pause, ticket rotation, replay catch-up, and desync detection', () => {
  const { rooms, room, team: [a, b], fresh, start, tick } = makeHarness(2);
  const g = start();
  assert.equal(room.phase, 'playing');

  // Tick 1: both peers submit binary command payloads + matching folded BLAKE3 hashes.
  const cmdA = Buffer.from([1, 2, 3, 4]).toString('base64');
  const cmdB = Buffer.from([5, 6]).toString('base64');
  b.post({ ...g, type: 'turn', tick: 1, payload: cmdB, foldedHash: 'deadbeef00000001' });
  tick(20);
  assert.equal(room.game.tick, 0); // waits for A

  a.post({ ...g, type: 'turn', tick: 1, payload: cmdA, foldedHash: 'deadbeef00000001' });
  tick(20);
  assert.equal(room.game.tick, 1);
  assert.deepEqual(a.last('turn').entries, [
    { slot: 0, payload: cmdA },
    { slot: 1, payload: cmdB },
  ]);

  // Mid-match disconnect pauses immediately without aborting inside grace window.
  const oldTicket = b.last('seat').ticket;
  rooms.detach(b);
  assert.equal(room.phase, 'paused');
  assert.equal(a.last('paused')?.slot, 1);
  tick(15000);
  assert.equal(room.phase, 'paused');

  // Reconnect with wrong manifest rejected even with valid ticket!
  const bNew = fresh('玩家2重连');
  bNew.post({
    v: PROTOCOL,
    type: 'resume',
    ticket: oldTicket,
    manifest: { ...BASE_MANIFEST, edition: 'ra2' },
  });
  assert.equal(bNew.last('error')?.code, 'MANIFEST_MISMATCH');

  // Reconnect with valid manifest rotates ticket, bumps epoch, and enters sync phase.
  bNew.post({
    v: PROTOCOL,
    type: 'resume',
    ticket: oldTicket,
    manifest: BASE_MANIFEST,
  });
  assert.equal(bNew.last('seat')?.slot, 1);
  assert(!rooms.tickets.has(oldTicket));
  assert.equal(room.phase, 'sync');

  const g2 = { game: g.game, epoch: g.epoch + 1 };
  // Stale epoch turn from A is fenced off and ignored.
  a.post({ ...g, type: 'turn', tick: 2, payload: cmdA });
  assert.equal(room.game.pending.size, 0);

  // Reconnecting client catches up full command history from tick 1.
  bNew.post({ ...g2, type: 'replay', from: 1 });
  const hist = bNew.last('history');
  assert.equal(hist.totalTicks, 1);
  assert.deepEqual(hist.turns, [
    { tick: 1, slot: 0, payload: cmdA },
    { tick: 1, slot: 1, payload: cmdB },
  ]);

  // Both peers verify sync checkpoint and resume match seamlessly.
  for (const p of [a, bNew]) {
    p.post({ ...g2, type: 'check', tick: 1, foldedHash: 'deadbeef00000001' });
  }
  assert.equal(room.phase, 'playing');
  assert.equal(bNew.last('go')?.tick, 1);

  // Tick 2: 1-bit folded hash divergence halts match immediately!
  a.post({ ...g2, type: 'turn', tick: 2, payload: '', foldedHash: '00000000000000aa' });
  bNew.post({ ...g2, type: 'turn', tick: 2, payload: '', foldedHash: '00000000000000ab' });
  tick(20);
  assert.equal(room.phase, 'lobby');
  assert.equal(a.last('ended')?.code, 'DESYNC_DETECTED');
});

test('exports valid RARPL\\x01 binary replay with 300-tick keyframe offsets', () => {
  const { rooms, room, code, team: [a, b], start, tick } = makeHarness(2);
  const g = start();

  // Advance 320 ticks with sparse non-empty turns at ticks 5 and 310 + keyframe hash at tick 300.
  const p5 = Buffer.from([0x01, 0x0b, 0x01, 0x0c, 0x01]).toString('base64');
  const p310 = Buffer.from([0x01, 0x01, 0x00, 0x01]).toString('base64');

  for (let t = 1; t <= 320; t++) {
    const hashHex = (0x1000n + BigInt(t)).toString(16).padStart(16, '0');
    a.post({ ...g, type: 'turn', tick: t, payload: t === 5 ? p5 : '', foldedHash: hashHex });
    b.post({ ...g, type: 'turn', tick: t, payload: t === 310 ? p310 : '', foldedHash: hashHex });
    tick(15);
  }
  assert.equal(room.game.tick, 320);

  // Request export in-band AND via rooms.exportRarpl(code).
  a.post({ type: 'export_replay' });
  const exportedMsg = a.last('replay_export');
  assert.ok(exportedMsg?.rarplBase64);
  const buf = rooms.exportRarpl(code);
  assert.deepEqual(Buffer.from(exportedMsg.rarplBase64, 'base64'), buf);

  // Verify exact RARPL\x01 binary layout!
  assert.deepEqual(buf.subarray(0, 6), RARPL_MAGIC);
  assert.equal(buf[6], EDITIONS.yr);
  assert.equal(buf.subarray(7, 39).toString('hex'), HASH_MAP);
  assert.equal(buf.subarray(39, 71).toString('hex'), HASH_RULES);
  assert.equal(buf.readUInt32LE(75), 320); // total_ticks
  assert.equal(buf.readUInt16LE(79), 2); // 2 sorted mod pack hashes

  // Jump straight to footer keyframe table offset and verify 300-tick keyframes (tick 0 & tick 300)!
  const kfOffset = buf.readUInt32LE(buf.length - 4);
  const kfCount = buf.readUInt32LE(kfOffset);
  assert.equal(kfCount, 2);
  const kf0Tick = buf.readUInt32LE(kfOffset + 4);
  const kf1Tick = buf.readUInt32LE(kfOffset + 24);
  const kf1StreamOff = buf.readUInt32LE(kfOffset + 28);
  const kf1BaseTick = buf.readUInt32LE(kfOffset + 32);
  const kf1Hash = buf.readBigUInt64LE(kfOffset + 36);
  assert.equal(kf0Tick, 0);
  assert.equal(kf1Tick, KEYFRAME_INTERVAL_TICKS);
  assert.ok(kf1StreamOff > 0);
  assert.equal(kf1BaseTick, 5); // turn immediately before tick 300 was tick 5!
  assert.equal(kf1Hash, 0x1000n + 300n);
});

test('OrderedUdpChannel repairs drops, duplicates, and reordering without replaying', () => {
  const packets = [];
  const delivered = [];
  const sender = new OrderedUdpChannel(
    'cookie-1',
    (s) => packets.push(JSON.parse(s)),
    assert.fail,
    assert.fail,
  );
  const receiver = new OrderedUdpChannel(
    'cookie-1',
    (s) => sender.receive(JSON.parse(s)),
    (d) => delivered.push(d),
    assert.fail,
  );

  for (const n of [1, 2, 3]) sender.send(n);
  receiver.receive(packets[2]); // out-of-order seq 3
  receiver.receive(packets[2]); // duplicate seq 3
  receiver.receive(packets[0]); // seq 1 delivered immediately
  assert.deepEqual(delivered, [1]);

  sender.tick(Date.now() + 250); // retransmits missing seq 2
  receiver.receive(packets[3]);
  assert.deepEqual(delivered, [1, 2, 3]);
  assert.equal(sender.pending.size, 0);
});

test('WsFrameDecoder handles masked frames, >125B lengths, and fragmented text frames', () => {
  const makeClientFrame = (fin, opcode, buf) => {
    const mask = Buffer.from([0x12, 0x34, 0x56, 0x78]);
    const masked = Buffer.alloc(buf.length);
    for (let i = 0; i < buf.length; i++) masked[i] = buf[i] ^ mask[i & 3];
    const head =
      buf.length < 126
        ? Buffer.from([(fin ? 0x80 : 0) | opcode, 0x80 | buf.length])
        : Buffer.from([(fin ? 0x80 : 0) | opcode, 0x80 | 126, buf.length >> 8, buf.length & 0xff]);
    return Buffer.concat([head, mask, masked]);
  };

  const dec = new WsFrameDecoder();
  const big = 'x'.repeat(200);
  const r1 = dec.push(makeClientFrame(true, 0x1, Buffer.from(big)));
  assert.equal(r1.error, null);
  assert.equal(r1.frames.length, 1);
  assert.equal(r1.frames[0].payload.toString('utf8'), big);

  // Fragmented message across two frames
  const r2 = dec.push(makeClientFrame(false, 0x1, Buffer.from('hello ')));
  assert.equal(r2.frames.length, 0);
  const r3 = dec.push(makeClientFrame(true, 0x0, Buffer.from('world')));
  assert.equal(r3.frames.length, 1);
  assert.equal(r3.frames[0].payload.toString('utf8'), 'hello world');
});

async function openClient(t, transport, ports) {
  const events = new EventEmitter();
  const queue = [];
  const push = (msg) => {
    queue.push(msg);
    events.emit('msg');
  };

  let sendFn;
  let closeFn;

  if (transport === 'ws') {
    const ws = new WebSocket(`ws://127.0.0.1:${ports.port}/ws`);
    await new Promise((resolve, reject) => {
      ws.addEventListener('open', resolve, { once: true });
      ws.addEventListener('error', reject, { once: true });
    });
    ws.addEventListener('message', (ev) => push(JSON.parse(String(ev.data))));
    sendFn = (obj) => ws.send(JSON.stringify(obj));
    closeFn = () => ws.close();
  } else if (transport === 'tcp') {
    const sock = net.createConnection({ host: '127.0.0.1', port: ports.tcpPort });
    sock.setNoDelay(true);
    sock.setEncoding('utf8');
    await once(sock, 'connect');
    let buf = '';
    sock.on('data', (chunk) => {
      buf += chunk;
      const lines = buf.split('\n');
      buf = lines.pop();
      for (const line of lines) if (line) push(JSON.parse(line));
    });
    sendFn = (obj) => sock.write(JSON.stringify(obj) + '\n');
    closeFn = () => sock.destroy();
  } else if (transport === 'udp') {
    const sock = dgram.createSocket('udp4');
    const nonce = randomBytes(18).toString('base64url');
    await new Promise((resolve) => sock.connect(ports.udpPort, '127.0.0.1', resolve));
    let id = null;
    let channel = null;
    const write = (str) => sock.send(str);
    const sendHandshake = () =>
      write(JSON.stringify(id ? { open: nonce, id } : { hello: nonce, pad: '.'.repeat(48) }));
    const opened = new Promise((resolve) => {
      sock.on('message', (pkt) => {
        if (pkt.length > MAX_DATAGRAM) return;
        const msg = JSON.parse(pkt.toString('utf8'));
        if (channel) return channel.receive(msg);
        if (msg.nonce === nonce && typeof msg.challenge === 'string') {
          id = msg.challenge;
          sendHandshake();
        } else if (id && msg.accepted === id) {
          channel = new OrderedUdpChannel(id, write, push, () => sock.close());
          resolve();
        }
      });
    });
    sendHandshake();
    const hsTimer = setInterval(() => {
      if (!channel) sendHandshake();
    }, 50);
    await opened;
    clearInterval(hsTimer);
    const tickTimer = setInterval(() => channel.tick(Date.now()), 20);
    sendFn = (obj) => channel.send(obj);
    closeFn = () => {
      clearInterval(tickTimer);
      try {
        sock.send(JSON.stringify({ id, bye: true }));
      } catch {
        // ignore
      }
      sock.close();
    };
  } else if (transport === 'http') {
    const url = `http://127.0.0.1:${ports.port}/session`;
    const created = await fetch(url, { method: 'POST' }).then((r) => r.json());
    const headers = {
      'content-type': 'application/json',
      authorization: `Bearer ${created.token}`,
    };
    let ack = 0;
    let stopped = false;
    let inFlight = false;
    const out = [];
    const poll = async () => {
      if (stopped || inFlight) return;
      inFlight = true;
      try {
        const res = await fetch(url, {
          method: 'POST',
          headers,
          body: JSON.stringify({ ack, commands: out.splice(0, 8) }),
        });
        if (!res.ok) return;
        const data = await res.json();
        for (const item of data.events) {
          ack = item.id;
          push(item.data);
        }
      } finally {
        inFlight = false;
        if (out.length && !stopped) queueMicrotask(poll);
      }
    };
    const timer = setInterval(poll, 12);
    sendFn = (obj) => {
      out.push(obj);
      poll();
    };
    closeFn = () => {
      stopped = true;
      clearInterval(timer);
      fetch(url, { method: 'DELETE', headers }).catch(() => {});
    };
  }

  t.after(() => closeFn());
  return {
    send: sendFn,
    async next(type) {
      const signal = AbortSignal.timeout(4000);
      while (!queue.some((m) => m.type === type)) {
        await once(events, 'msg', { signal }).catch(() =>
          assert.fail(`${transport} timed out waiting for ${type}; last=${JSON.stringify(queue.slice(-1))}`),
        );
      }
      const idx = queue.findIndex((m) => m.type === type);
      return queue.splice(idx, 1)[0];
    },
  };
}

test('live multi-protocol WebSocket, HTTP, TCP, and UDP 4-player lockstep match + /healthz + .rarpl HTTP download', async (t) => {
  const srv = await listen({ port: 0, tcpPort: 0, udpPort: 0, tickIntervalMs: 8 });
  t.after(() => srv.close());

  const health0 = await fetch(`http://127.0.0.1:${srv.port}/healthz`).then((r) => r.json());
  assert.equal(health0.ok, true);
  assert.equal(health0.protocol, PROTOCOL);
  assert.equal(health0.rooms, 0);

  const transports = ['ws', 'http', 'tcp', 'udp'];
  const clients = await Promise.all(transports.map((tr) => openClient(t, tr, srv)));

  clients[0].send({
    v: PROTOCOL,
    type: 'create',
    name: 'HostWS',
    manifest: BASE_MANIFEST,
    config: { maxPlayers: 4, delay: 3, speed: 1, bots: [] },
  });
  const { code } = await clients[0].next('seat');

  for (let i = 1; i < clients.length; i++) {
    clients[i].send({
      v: PROTOCOL,
      type: 'join',
      code,
      name: `Peer-${transports[i]}`,
      manifest: BASE_MANIFEST,
    });
    const seat = await clients[i].next('seat');
    assert.equal(seat.code, code);
  }

  for (const c of clients) c.send({ type: 'ready', ready: true });
  let roomMsg;
  do {
    roomMsg = await clients[0].next('room');
  } while (roomMsg.players.length !== 4 || roomMsg.players.some((p) => !p.ready));

  clients[0].send({ type: 'start' });
  const prep = await clients[0].next('prepare');
  const g = { game: prep.game, epoch: prep.epoch };
  for (const c of clients) c.send({ ...g, type: 'check', tick: 0, foldedHash: '0000000000000042' });
  await Promise.all(clients.map((c) => c.next('go')));

  // Run 4 authoritative lockstep ticks across all 4 transports simultaneously!
  for (let tick = 1; tick <= 4; tick++) {
    const h = (0x5500 + tick).toString(16).padStart(16, '0');
    clients.forEach((c, slot) => {
      c.send({
        ...g,
        type: 'turn',
        tick,
        payload: Buffer.from([tick, slot]).toString('base64'),
        foldedHash: h,
      });
    });
    for (const c of clients) {
      const turn = await c.next('turn');
      assert.equal(turn.tick, tick);
      assert.equal(turn.entries.length, 4);
    }
  }

  // Verify HTTP .rarpl binary download endpoint while match is active!
  const rarplRes = await fetch(`http://127.0.0.1:${srv.port}/rooms/${code}/replay.rarpl`);
  assert.equal(rarplRes.status, 200);
  const rarplBytes = Buffer.from(await rarplRes.arrayBuffer());
  assert.deepEqual(rarplBytes.subarray(0, 6), RARPL_MAGIC);
  assert.equal(rarplBytes.readUInt32LE(75), 4);

  // Cleanly leave and verify zero room/ticket leak.
  for (const c of clients) {
    c.send({ type: 'leave' });
    await c.next('left');
  }
  assert.equal(srv.rooms.rooms.size, 0);
  assert.equal(srv.rooms.tickets.size, 0);
});
