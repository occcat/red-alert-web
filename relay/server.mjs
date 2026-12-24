import http from 'node:http';
import net from 'node:net';
import dgram from 'node:dgram';
import { createHash, createHmac, randomBytes } from 'node:crypto';
import { pathToFileURL } from 'node:url';
import { Rooms, PROTOCOL } from './rooms.mjs';

const WS_GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11';
const LIMIT = 8192;
export const MAX_DATAGRAM = 1232;

const safeJson = (text) => {
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
};
const accessToken = () => randomBytes(24).toString('base64url');

/**
 * Pure Node.js RFC 6455 WebSocket server frame encoder (unmasked server-to-client frames).
 */
export function encodeWsFrame(opcode, payloadBuf) {
  const payload = Buffer.isBuffer(payloadBuf) ? payloadBuf : Buffer.from(payloadBuf, 'utf8');
  const len = payload.length;
  let header;
  if (len < 126) {
    header = Buffer.alloc(2);
    header[0] = 0x80 | (opcode & 0x0f);
    header[1] = len;
  } else if (len <= 0xffff) {
    header = Buffer.alloc(4);
    header[0] = 0x80 | (opcode & 0x0f);
    header[1] = 126;
    header.writeUInt16BE(len, 2);
  } else {
    header = Buffer.alloc(10);
    header[0] = 0x80 | (opcode & 0x0f);
    header[1] = 127;
    header.writeBigUInt64BE(BigInt(len), 2);
  }
  return Buffer.concat([header, payload]);
}

/**
 * Computes RFC 6455 `Sec-WebSocket-Accept` handshake digest using `node:crypto`.
 */
export function computeWsAccept(clientKey) {
  return createHash('sha1').update(clientKey + WS_GUID).digest('base64');
}

/**
 * Incremental RFC 6455 server-side frame parser validating mandatory client masking,
 * RSV bits, fragmentation reassembly, and payload size caps.
 */
export class WsFrameDecoder {
  buffer = Buffer.alloc(0);
  fragOpcode = null;
  fragChunks = [];
  fragBytes = 0;

  constructor({ maxPayload = LIMIT } = {}) {
    this.maxPayload = maxPayload;
  }

  push(chunk) {
    this.buffer = this.buffer.length ? Buffer.concat([this.buffer, chunk]) : Buffer.from(chunk);
    const frames = [];

    while (this.buffer.length >= 2) {
      const b0 = this.buffer[0];
      const b1 = this.buffer[1];
      const fin = (b0 & 0x80) !== 0;
      const rsv = b0 & 0x70;
      const opcode = b0 & 0x0f;
      const masked = (b1 & 0x80) !== 0;
      let len = b1 & 0x7f;
      let offset = 2;

      if (rsv !== 0 || !masked) {
        return { error: 'protocol', frames };
      }

      if (len === 126) {
        if (this.buffer.length < 4) break;
        len = this.buffer.readUInt16BE(2);
        offset = 4;
      } else if (len === 127) {
        if (this.buffer.length < 10) break;
        const bigLen = this.buffer.readBigUInt64BE(2);
        if (bigLen > BigInt(this.maxPayload)) return { error: 'too_large', frames };
        len = Number(bigLen);
        offset = 10;
      }

      if (len > this.maxPayload) {
        return { error: 'too_large', frames };
      }
      if (this.buffer.length < offset + 4 + len) break;

      const mask = this.buffer.subarray(offset, offset + 4);
      const data = Buffer.allocUnsafe(len);
      const rawStart = offset + 4;
      for (let i = 0; i < len; i++) {
        data[i] = this.buffer[rawStart + i] ^ mask[i & 3];
      }
      this.buffer = this.buffer.subarray(rawStart + len);

      // Control frames (Close 0x8, Ping 0x9, Pong 0xA)
      if (opcode >= 0x8) {
        if (!fin || len > 125) return { error: 'protocol', frames };
        frames.push({ opcode, payload: data });
        continue;
      }

      if (opcode !== 0x0) {
        if (this.fragOpcode !== null) return { error: 'protocol', frames };
        if (fin) {
          frames.push({ opcode, payload: data });
        } else {
          this.fragOpcode = opcode;
          this.fragChunks = [data];
          this.fragBytes = data.length;
        }
      } else {
        if (this.fragOpcode === null) return { error: 'protocol', frames };
        this.fragBytes += data.length;
        if (this.fragBytes > this.maxPayload) return { error: 'too_large', frames };
        this.fragChunks.push(data);
        if (fin) {
          frames.push({
            opcode: this.fragOpcode,
            payload: Buffer.concat(this.fragChunks),
          });
          this.fragOpcode = null;
          this.fragChunks = [];
          this.fragBytes = 0;
        }
      }
    }

    return { error: null, frames };
  }
}

/**
 * Reliable ordered JSON channel over UDP with selective ACK and bounded retransmission.
 */
export class OrderedUdpChannel {
  pending = new Map();
  reorder = new Map();
  sent = 0;
  received = 0;

  constructor(id, write, deliver, close) {
    this.id = id;
    this.write = write;
    this.deliver = deliver;
    this.close = close;
  }

  send(data) {
    const packet = JSON.stringify({ id: this.id, seq: ++this.sent, data });
    if (Buffer.byteLength(packet) > MAX_DATAGRAM || this.pending.size >= 96) {
      return this.close();
    }
    this.pending.set(this.sent, { packet, last: Date.now(), tries: 1 });
    this.write(packet);
  }

  receive(message) {
    if (message?.id !== this.id) return;
    if (Number.isSafeInteger(message.ack)) {
      this.pending.delete(message.ack);
      return;
    }
    const { seq, data } = message;
    if (!Number.isSafeInteger(seq) || seq < 1 || seq > this.received + 96 || !data) return;
    this.write(JSON.stringify({ id: this.id, ack: seq }));
    if (seq <= this.received || this.reorder.has(seq)) return;
    this.reorder.set(seq, data);
    while (this.reorder.has(this.received + 1)) {
      const next = this.reorder.get(++this.received);
      this.reorder.delete(this.received);
      this.deliver(next);
    }
  }

  tick(now) {
    for (const pkt of this.pending.values()) {
      if (now - pkt.last < Math.min(1000, pkt.tries * 100)) continue;
      if (pkt.tries >= 12) return this.close();
      pkt.tries += 1;
      pkt.last = now;
      this.write(pkt.packet);
    }
  }
}

/**
 * Starts the zero-dependency multi-protocol relay (HTTP + RFC 6455 WebSocket + TCP + UDP).
 */
export async function listen({
  host = '127.0.0.1',
  port = 18866,
  tcpPort = 18867,
  udpPort = 18868,
  origins = [],
  maxPeers = 512,
  timeout = 15000,
  ...roomOptions
} = {}) {
  const rooms = new Rooms(roomOptions);
  const peers = new Set();
  const sessions = new Map();
  const udpPeers = new Map();

  const originAllowed = (origin) =>
    !origin ||
    origins.includes(origin) ||
    /^https?:\/\/(localhost|127\.0\.0\.1|\[::1\])(:\d+)?$/.test(origin);

  const createPeer = (write, end) => {
    const peer = {
      last: Date.now(),
      refilledAt: Date.now(),
      allowance: 240,
      send: (data) => {
        if (peers.has(peer)) write(data);
      },
      close: () => {
        if (!peers.delete(peer)) return;
        rooms.detach(peer);
        end();
      },
      receive: (data) => {
        if (!peers.has(peer)) return;
        const now = Date.now();
        peer.allowance = Math.min(240, peer.allowance + (now - peer.refilledAt) * 0.15) - 1;
        peer.last = peer.refilledAt = now;
        if (peer.allowance < 0 || !data || typeof data.type !== 'string') return peer.close();
        rooms.receive(peer, data);
      },
    };
    peers.add(peer);
    return peer;
  };

  // HTTP REST + Session Polling + .rarpl Replay Export + /healthz
  const api = http.createServer(async (req, res) => {
    const replyJson = (status, obj) => {
      res.writeHead(status, {
        'Content-Type': 'application/json; charset=utf-8',
        'Cache-Control': 'no-store',
      });
      res.end(JSON.stringify(obj));
    };

    if (!originAllowed(req.headers.origin)) return replyJson(403, { error: 'origin' });
    if (req.headers.origin) {
      res.setHeader('Access-Control-Allow-Origin', req.headers.origin);
      res.setHeader('Access-Control-Allow-Headers', 'Content-Type, Authorization');
      res.setHeader('Access-Control-Allow-Methods', 'GET, POST, DELETE, OPTIONS');
    }
    if (req.method === 'OPTIONS') return replyJson(204, {});

    if (req.method === 'GET' && req.url === '/healthz') {
      return replyJson(200, rooms.healthSnapshot(peers.size));
    }

    const replayMatch = req.method === 'GET' && req.url?.match(/^\/rooms\/(\d{6})\/replay\.rarpl$/);
    if (replayMatch) {
      const rarpl = rooms.exportRarpl(replayMatch[1]);
      if (!rarpl) return replyJson(404, { error: 'replay-not-found' });
      res.writeHead(200, {
        'Content-Type': 'application/octet-stream',
        'Content-Length': rarpl.length,
        'Cache-Control': 'no-store',
      });
      return res.end(rarpl);
    }

    if (req.method === 'POST' && req.url === '/session' && !req.headers.authorization) {
      if (peers.size >= maxPeers) return replyJson(503, { error: 'capacity' });
      const id = accessToken();
      const session = { cursor: 0, events: [] };
      session.peer = createPeer(
        (data) => {
          if (session.events.length >= 256) return session.peer.close();
          session.events.push({ id: ++session.cursor, data });
        },
        () => sessions.delete(id),
      );
      sessions.set(id, session);
      return replyJson(201, { token: id, protocol: PROTOCOL });
    }

    if (req.url !== '/session') return replyJson(404, { error: 'not-found' });
    const bearer = req.headers.authorization?.match(/^Bearer (\S+)$/)?.[1];
    const session = bearer ? sessions.get(bearer) : undefined;
    if (!session) return replyJson(401, { error: 'session' });

    if (req.method === 'DELETE') {
      session.peer.close();
      return replyJson(200, { ok: true });
    }
    if (req.method !== 'POST') return replyJson(405, { error: 'method' });

    const chunks = [];
    let bytes = 0;
    try {
      for await (const chunk of req) {
        bytes += chunk.length;
        if (bytes > LIMIT) return replyJson(413, { error: 'size' });
        chunks.push(chunk);
      }
    } catch {
      return;
    }

    const body = safeJson(Buffer.concat(chunks).toString('utf8'));
    if (
      !body ||
      !Number.isSafeInteger(body.ack) ||
      body.ack < 0 ||
      body.ack > session.cursor ||
      !Array.isArray(body.commands) ||
      body.commands.length > 16
    ) {
      return replyJson(400, { error: 'body' });
    }
    session.events = session.events.filter((e) => e.id > body.ack);
    if (!body.commands.length) session.peer.last = Date.now();
    for (const cmd of body.commands) session.peer.receive(cmd);
    return replyJson(200, { events: session.events.slice(0, 32) });
  });
  api.requestTimeout = 10000;
  api.headersTimeout = 8000;
  api.maxConnections = maxPeers * 2;

  // Pure Node.js RFC 6455 WebSocket upgrade on /ws (zero external packages)
  api.on('upgrade', (req, socket, head) => {
    const key = req.headers['sec-websocket-key'];
    const upgradeHdr = String(req.headers.upgrade || '').toLowerCase();
    const version = req.headers['sec-websocket-version'];
    if (
      req.url !== '/ws' ||
      upgradeHdr !== 'websocket' ||
      version !== '13' ||
      typeof key !== 'string' ||
      key.length < 16 ||
      !originAllowed(req.headers.origin) ||
      peers.size >= maxPeers
    ) {
      socket.write('HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n');
      return socket.destroy();
    }

    socket.setNoDelay(true);
    const accept = computeWsAccept(key);
    socket.write(
      'HTTP/1.1 101 Switching Protocols\r\n' +
        'Upgrade: websocket\r\n' +
        'Connection: Upgrade\r\n' +
        `Sec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );

    const decoder = new WsFrameDecoder({ maxPayload: LIMIT });
    const peer = createPeer(
      (message) => {
        if (socket.destroyed || socket.writableLength > 128 * 1024) return peer.close();
        socket.write(encodeWsFrame(0x1, JSON.stringify(message)));
      },
      () => {
        if (!socket.destroyed) {
          try {
            socket.write(encodeWsFrame(0x8, Buffer.alloc(0)));
          } catch {
            // ignore write error on closing socket
          }
          socket.destroy();
        }
      },
    );

    const handleChunk = (chunk) => {
      const { error, frames } = decoder.push(chunk);
      if (error) return peer.close();
      for (const frame of frames) {
        if (frame.opcode === 0x8) {
          return peer.close();
        }
        if (frame.opcode === 0x9) {
          peer.last = Date.now();
          if (!socket.destroyed) socket.write(encodeWsFrame(0x0a, frame.payload));
          continue;
        }
        if (frame.opcode === 0x0a) {
          peer.last = Date.now();
          continue;
        }
        if (frame.opcode === 0x1) {
          peer.receive(safeJson(frame.payload.toString('utf8')));
        } else {
          return peer.close();
        }
      }
    };

    socket.on('data', handleChunk);
    socket.on('error', peer.close);
    socket.on('close', peer.close);
    if (head && head.length) handleChunk(head);
  });

  // TCP NDJSON transport
  const tcp = net.createServer((socket) => {
    if (peers.size >= maxPeers) return socket.destroy();
    socket.setNoDelay(true);
    socket.setEncoding('utf8');
    const peer = createPeer(
      (data) => {
        if (socket.destroyed || socket.writableLength > 128 * 1024) return peer.close();
        socket.write(JSON.stringify(data) + '\n');
      },
      () => socket.destroy(),
    );
    let line = '';
    socket.on('data', (chunk) => {
      line += chunk;
      let idx;
      while ((idx = line.indexOf('\n')) !== -1) {
        const raw = line.slice(0, idx);
        line = line.slice(idx + 1);
        if (Buffer.byteLength(raw) > LIMIT) return peer.close();
        peer.receive(safeJson(raw));
      }
      if (Buffer.byteLength(line) > LIMIT) peer.close();
    });
    socket.on('error', peer.close);
    socket.on('close', peer.close);
  });

  // UDP transport with HMAC-SHA256 return-routability cookie handshake & OrderedUdpChannel
  const udp = dgram.createSocket('udp4');
  const secret = randomBytes(32);
  const cookieFor = (addrKey, nonce, minute) =>
    createHmac('sha256', secret)
      .update(`${addrKey}/${nonce}/${minute}`)
      .digest('base64url')
      .slice(0, 24);

  udp.on('message', (packet, remote) => {
    if (packet.length > MAX_DATAGRAM) return;
    const msg = safeJson(packet.toString('utf8'));
    if (!msg) return;
    const key = `${remote.address}:${remote.port}`;
    const write = (text) => udp.send(text, remote.port, remote.address, () => {});
    const minute = Math.floor(Date.now() / 60000);

    if (typeof msg.hello === 'string' && /^[\w-]{24}$/.test(msg.hello) && packet.length >= 80) {
      return write(JSON.stringify({ challenge: cookieFor(key, msg.hello, minute), nonce: msg.hello }));
    }

    if (
      typeof msg.open === 'string' &&
      /^[\w-]{24}$/.test(msg.open) &&
      (msg.id === cookieFor(key, msg.open, minute) ||
        msg.id === cookieFor(key, msg.open, minute - 1))
    ) {
      if (udpPeers.get(key)?.channel.id !== msg.id) {
        if (peers.size >= maxPeers) return;
        udpPeers.get(key)?.close();
        const peer = createPeer(
          (data) => peer.channel.send(data),
          () => udpPeers.delete(key),
        );
        peer.channel = new OrderedUdpChannel(msg.id, write, peer.receive, peer.close);
        udpPeers.set(key, peer);
      }
      return write(JSON.stringify({ accepted: msg.id }));
    }

    const peer = udpPeers.get(key);
    if (peer && peer.channel.id === msg.id) {
      if (msg.bye === true) return peer.close();
      peer.channel.receive(msg);
    }
  });

  const bindService = (service, fn) =>
    new Promise((resolve, reject) => {
      service.once('error', reject);
      fn(() => {
        service.off('error', reject);
        service.on('error', (err) => console.error(err.message));
        resolve();
      });
    });

  let timer;
  const close = async () => {
    clearInterval(timer);
    for (const peer of [...peers]) peer.close();
    api.closeAllConnections();
    await Promise.all(
      [api, tcp, udp].map(
        (svc) =>
          new Promise((resolve) => {
            try {
              svc.close(resolve);
            } catch {
              resolve();
            }
          }),
      ),
    );
  };

  try {
    await bindService(api, (ok) => api.listen(port, host, ok));
    await bindService(tcp, (ok) => tcp.listen(tcpPort, host, ok));
    await bindService(udp, (ok) => udp.bind(udpPort, host, ok));
  } catch (err) {
    await close();
    throw err;
  }

  timer = setInterval(() => {
    const now = Date.now();
    for (const peer of [...peers]) {
      if (now - peer.last > timeout) peer.close();
      else peer.channel?.tick(now);
    }
    rooms.tick();
  }, 6);

  return {
    rooms,
    close,
    port: api.address().port,
    tcpPort: tcp.address().port,
    udpPort: udp.address().port,
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const host = process.env.HOST || '127.0.0.1';
  const server = await listen({
    host,
    port: Number(process.env.PORT || 18866),
    tcpPort: Number(process.env.TCP_PORT || 18867),
    udpPort: Number(process.env.UDP_PORT || 18868),
    origins: (process.env.ALLOWED_ORIGINS || '').split(',').filter(Boolean),
  });
  console.log(
    `Red Alert Web Relay · HTTP/WS ${host}:${server.port} · TCP ${server.tcpPort} · UDP ${server.udpPort}`,
  );
  for (const sig of ['SIGINT', 'SIGTERM']) process.once(sig, () => server.close());
}
