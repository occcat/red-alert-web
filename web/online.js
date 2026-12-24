'use strict';
/**
 * Red Alert Web — Browser Multiplayer Room Client (`relay/server.mjs` protocol v1).
 *
 * Features:
 * - WebSocket (`/ws`) primary transport with automatic HTTP `/session` polling fallback
 * - 4-edition + rules/map/mod-pack BLAKE3 manifest guard check before entering room
 * - Real-time RTT meter & Adaptive Lockstep (`<=60ms`, 1-2t) / Predictive Rollback (`>60ms`, 8t) badge
 * - Private reconnect `ticket` persistence + `history` turn catch-up
 * - One-click `.rarpl` deterministic replay download
 */
(function (global) {
  const PROTOCOL_VERSION = 1;
  const STORAGE_KEY = 'ra-web-online-session-v1';

  function normalizeBaseUrl(rawUrl) {
    const trimmed = String(rawUrl || '').trim().replace(/\/+$/, '');
    if (trimmed) {
      return trimmed;
    }
    if (global.location && global.location.hostname) {
      const proto = global.location.protocol === 'https:' ? 'https:' : 'http:';
      return `${proto}//${global.location.hostname}:18866`;
    }
    return 'http://127.0.0.1:18866';
  }

  function toWsUrl(httpBase) {
    if (httpBase.startsWith('ws://') || httpBase.startsWith('wss://')) {
      return httpBase.endsWith('/ws') ? httpBase : `${httpBase}/ws`;
    }
    const wsBase = httpBase.replace(/^http:/i, 'ws:').replace(/^https:/i, 'wss:');
    return `${wsBase}/ws`;
  }

  function toHttpUrl(rawBase) {
    return rawBase.replace(/^ws:/i, 'http:').replace(/^wss:/i, 'https:').replace(/\/ws$/i, '');
  }

  function decodeBase64ToBytes(b64) {
    if (typeof atob === 'function') {
      const bin = atob(b64);
      const out = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i += 1) {
        out[i] = bin.charCodeAt(i);
      }
      return out;
    }
    if (typeof Buffer !== 'undefined') {
      return new Uint8Array(Buffer.from(b64, 'base64'));
    }
    return new Uint8Array(0);
  }

  class OnlineRoomClient {
    constructor() {
      this.relayBase = normalizeBaseUrl('');
      this.transport = 'disconnected'; // 'ws' | 'http' | 'disconnected'
      this.ws = null;
      this.httpToken = null;
      this.httpAck = 0;
      this.pollTimer = null;
      this.pingTimer = null;
      this.room = null;
      this.seat = null;
      this.rttMs = 0;
      this.syncMode = 'crisp_lockstep';
      this.statusText = '未连接联机中继';
      this.lastError = '';
      this.historyCount = 0;
      this.listeners = [];
    }

    subscribe(fn) {
      this.listeners.push(fn);
      fn(this.snapshot());
    }

    _notify() {
      const snap = this.snapshot();
      for (const fn of this.listeners) {
        try {
          fn(snap);
        } catch (_err) {
          // Ignore listener exceptions.
        }
      }
    }

    snapshot() {
      return {
        relayBase: this.relayBase,
        transport: this.transport,
        connected: this.transport !== 'disconnected',
        rttMs: Math.round(this.rttMs),
        syncMode: this.syncMode,
        syncLabel: this.rttMs > 60 ? '8帧预测回滚 (>60ms)' : '流畅锁步 (≤60ms, 1-2t)',
        room: this.room,
        seat: this.seat,
        statusText: this.statusText,
        lastError: this.lastError,
        historyCount: this.historyCount,
      };
    }

    currentManifest() {
      const engine = global.RaEngine;
      const state = engine && typeof engine.getState === 'function' ? engine.getState() : null;
      const zero64 = '0'.repeat(64);
      if (!state) {
        return {
          edition: 'ra2',
          rulesHash: zero64,
          mapHash: zero64,
          modPackHashes: [],
        };
      }
      return {
        edition: state.edition || 'ra2',
        rulesHash: state.rules_hash || zero64,
        mapHash: state.map_hash || zero64,
        modPackHashes: Array.isArray(state.mounted_pack_hashes) ? state.mounted_pack_hashes : [],
      };
    }

    async connect(relayUrl) {
      this.disconnect(false);
      this.relayBase = normalizeBaseUrl(relayUrl);
      this.lastError = '';
      this.statusText = `正在连接 ${this.relayBase}...`;
      this._notify();

      const wsOk = await this._connectWebSocket();
      if (wsOk) {
        this.transport = 'ws';
        this.statusText = '已通过 WebSocket 连接联机中继';
        this._startPingLoop();
        this._notify();
        return 'ws';
      }

      const httpOk = await this._connectHttpFallback();
      if (httpOk) {
        this.transport = 'http';
        this.statusText = '已自动回退至 HTTP 长轮询中继';
        this._startPingLoop();
        this._notify();
        return 'http';
      }

      this.transport = 'disconnected';
      this.lastError = `无法连接中继服务器 ${this.relayBase}（请确认 relay/server.mjs 已启动）`;
      this.statusText = '联机中继离线';
      this._notify();
      return null;
    }

    _connectWebSocket() {
      if (typeof WebSocket === 'undefined') {
        return Promise.resolve(false);
      }
      return new Promise((resolve) => {
        let settled = false;
        const wsUrl = toWsUrl(this.relayBase);
        let socket;
        try {
          socket = new WebSocket(wsUrl);
        } catch (_err) {
          resolve(false);
          return;
        }
        const timer = setTimeout(() => {
          if (!settled) {
            settled = true;
            try {
              socket.close();
            } catch (_e) {}
            resolve(false);
          }
        }, 2500);

        socket.onopen = () => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          this.ws = socket;
          resolve(true);
        };
        socket.onerror = () => {
          if (!settled) {
            settled = true;
            clearTimeout(timer);
            resolve(false);
          }
        };
        socket.onclose = () => {
          if (this.ws === socket) {
            this.ws = null;
            this.transport = 'disconnected';
            this.statusText = 'WebSocket 连接已断开（可用凭证一键断线重连）';
            this._stopTimers();
            this._notify();
          }
        };
        socket.onmessage = (ev) => {
          try {
            const msg = JSON.parse(String(ev.data));
            this._handleMessage(msg);
          } catch (_err) {
            // Ignore malformed relay packet.
          }
        };
      });
    }

    async _connectHttpFallback() {
      const httpBase = toHttpUrl(this.relayBase);
      try {
        const res = await fetch(`${httpBase}/session`, { method: 'POST' });
        if (!res.ok) {
          return false;
        }
        const body = await res.json();
        if (!body || !body.token) {
          return false;
        }
        this.httpToken = body.token;
        this.httpAck = 0;
        this.pollTimer = setInterval(() => {
          this._httpExchange([]).catch(() => {});
        }, 350);
        return true;
      } catch (_err) {
        return false;
      }
    }

    async _httpExchange(commands) {
      if (!this.httpToken) return;
      const httpBase = toHttpUrl(this.relayBase);
      const res = await fetch(`${httpBase}/session`, {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          Authorization: `Bearer ${this.httpToken}`,
        },
        body: JSON.stringify({ ack: this.httpAck, commands }),
      });
      if (!res.ok) {
        if (res.status === 401) {
          this.disconnect(false);
        }
        return;
      }
      const data = await res.json();
      const events = Array.isArray(data.events) ? data.events : [];
      for (const item of events) {
        if (typeof item.id === 'number' && item.id > this.httpAck) {
          this.httpAck = item.id;
        }
        if (item.data) {
          this._handleMessage(item.data);
        }
      }
    }

    send(payload) {
      if (this.transport === 'ws' && this.ws && this.ws.readyState === WebSocket.OPEN) {
        this.ws.send(JSON.stringify(payload));
        return true;
      }
      if (this.transport === 'http' && this.httpToken) {
        this._httpExchange([payload]).catch(() => {});
        return true;
      }
      return false;
    }

    async createRoom(playerName, relayUrl) {
      if (this.transport === 'disconnected') {
        const ok = await this.connect(relayUrl || this.relayBase);
        if (!ok) return false;
      }
      this.lastError = '';
      this.send({
        v: PROTOCOL_VERSION,
        type: 'create',
        name: String(playerName || '指挥官').slice(0, 24),
        manifest: this.currentManifest(),
      });
      return true;
    }

    async joinRoom(code, playerName, relayUrl) {
      if (this.transport === 'disconnected') {
        const ok = await this.connect(relayUrl || this.relayBase);
        if (!ok) return false;
      }
      this.lastError = '';
      this.send({
        v: PROTOCOL_VERSION,
        type: 'join',
        code: String(code || '').trim().toUpperCase(),
        name: String(playerName || '盟友指挥官').slice(0, 24),
        manifest: this.currentManifest(),
      });
      return true;
    }

    async resumeSavedRoom(relayUrl) {
      const saved = this._loadSavedSeat();
      if (!saved || !saved.code || !saved.ticket) {
        this.lastError = '没有可恢复的断线重连房间凭证';
        this._notify();
        return false;
      }
      if (this.transport === 'disconnected') {
        const ok = await this.connect(relayUrl || this.relayBase);
        if (!ok) return false;
      }
      this.send({
        v: PROTOCOL_VERSION,
        type: 'resume',
        code: saved.code,
        ticket: saved.ticket,
        manifest: this.currentManifest(),
      });
      return true;
    }

    toggleReady(ready) {
      this.send({ type: 'ready', ready: Boolean(ready) });
    }

    startMatch() {
      this.send({ type: 'start' });
    }

    leaveRoom() {
      this.send({ type: 'leave' });
      this.room = null;
      this.seat = null;
      this._clearSavedSeat();
      this._notify();
    }

    requestReplayExport() {
      if (this.transport !== 'disconnected' && this.room) {
        this.send({ type: 'export_replay' });
        return true;
      }
      if (this.room && this.room.code) {
        const url = `${toHttpUrl(this.relayBase)}/rooms/${encodeURIComponent(this.room.code)}/replay.rarpl`;
        this._triggerBrowserDownloadUrl(url, `ra2-room-${this.room.code}.rarpl`);
        return true;
      }
      return false;
    }

    disconnect(clearSeat = true) {
      this._stopTimers();
      if (this.ws) {
        try {
          this.ws.close();
        } catch (_err) {}
        this.ws = null;
      }
      if (this.httpToken) {
        const token = this.httpToken;
        this.httpToken = null;
        fetch(`${toHttpUrl(this.relayBase)}/session`, {
          method: 'DELETE',
          headers: { Authorization: `Bearer ${token}` },
        }).catch(() => {});
      }
      this.transport = 'disconnected';
      if (clearSeat) {
        this.room = null;
        this.seat = null;
        this._clearSavedSeat();
      }
      this.statusText = '未连接联机中继';
      this._notify();
    }

    _startPingLoop() {
      this._stopTimers();
      const sendPing = () => {
        this.send({ type: 'ping', time: Date.now() });
      };
      sendPing();
      this.pingTimer = setInterval(sendPing, 2000);
    }

    _stopTimers() {
      if (this.pingTimer) {
        clearInterval(this.pingTimer);
        this.pingTimer = null;
      }
      if (this.pollTimer) {
        clearInterval(this.pollTimer);
        this.pollTimer = null;
      }
    }

    _handleMessage(msg) {
      if (!msg || typeof msg !== 'object') return;
      switch (msg.type) {
        case 'pong': {
          const sample = Math.max(1, Date.now() - Number(msg.time || Date.now()));
          this.rttMs = this.rttMs === 0 ? sample : this.rttMs * 0.7 + sample * 0.3;
          this.syncMode = this.rttMs > 60 ? 'predictive_rollback_8t' : 'crisp_lockstep';
          if (global.RaEngine && typeof global.RaEngine.updateOnlineRtt === 'function') {
            global.RaEngine.updateOnlineRtt(Math.round(this.rttMs));
          }
          break;
        }
        case 'seat': {
          this.seat = {
            code: msg.code,
            slot: msg.slot,
            ticket: msg.ticket,
            manifest: msg.manifest,
          };
          this._saveSeat(this.seat);
          this.statusText = `已入座房间 ${msg.code}（席位 #${Number(msg.slot) + 1}）`;
          this.lastError = '';
          break;
        }
        case 'room': {
          this.room = msg.room || msg;
          break;
        }
        case 'prepare': {
          const playerCount = this.room && Array.isArray(this.room.players) ? this.room.players.length : 2;
          const slot = this.seat ? this.seat.slot : 0;
          if (global.RaEngine && typeof global.RaEngine.onlineBegin === 'function') {
            global.RaEngine.onlineBegin(slot, playerCount, Math.round(this.rttMs));
          }
          this.statusText = `房间 ${this.seat ? this.seat.code : ''} 同步开局中...`;
          break;
        }
        case 'go': {
          this.statusText = `联机对战进行中（${this.rttMs > 60 ? '8帧回滚模式' : '1-2t 流畅锁步'}）`;
          break;
        }
        case 'history': {
          const frames = Array.isArray(msg.frames) ? msg.frames : [];
          this.historyCount += frames.length;
          this.statusText = `断线追帧完成（已补齐 ${this.historyCount} 回合权威历史）`;
          break;
        }
        case 'paused': {
          this.statusText = `联机暂停：${msg.reason || '等待断线玩家重连'}`;
          break;
        }
        case 'ended': {
          this.statusText = '联机对局已结束，可一键导出 .rarpl 录像';
          break;
        }
        case 'replay_export': {
          if (msg.rarplBase64) {
            const bytes = decodeBase64ToBytes(msg.rarplBase64);
            const code = (this.seat && this.seat.code) || 'match';
            this._triggerBrowserDownloadBytes(bytes, `ra2-room-${code}.rarpl`);
            this.statusText = `已导出 .rarpl 确定性录像（${bytes.byteLength} B）`;
          }
          break;
        }
        case 'left': {
          this.room = null;
          this.seat = null;
          this._clearSavedSeat();
          this.statusText = '已离开联机房间';
          break;
        }
        case 'error': {
          if (msg.code === 'MANIFEST_MISMATCH') {
            this.lastError = `版本/规则/Mod 清单哈希不匹配，拒绝入房：${msg.message || ''}`;
          } else {
            this.lastError = `${msg.code || 'ERROR'}: ${msg.message || '未知联机错误'}`;
          }
          break;
        }
        default:
          break;
      }
      this._notify();
    }

    _saveSeat(seat) {
      try {
        if (global.sessionStorage) {
          global.sessionStorage.setItem(STORAGE_KEY, JSON.stringify(seat));
        }
      } catch (_err) {}
    }

    _loadSavedSeat() {
      try {
        if (global.sessionStorage) {
          const raw = global.sessionStorage.getItem(STORAGE_KEY);
          return raw ? JSON.parse(raw) : null;
        }
      } catch (_err) {}
      return null;
    }

    _clearSavedSeat() {
      try {
        if (global.sessionStorage) {
          global.sessionStorage.removeItem(STORAGE_KEY);
        }
      } catch (_err) {}
    }

    _triggerBrowserDownloadBytes(bytes, filename) {
      if (typeof Blob === 'undefined' || typeof document === 'undefined') return;
      const blob = new Blob([bytes], { type: 'application/octet-stream' });
      const url = URL.createObjectURL(blob);
      this._triggerBrowserDownloadUrl(url, filename);
      setTimeout(() => URL.revokeObjectURL(url), 5000);
    }

    _triggerBrowserDownloadUrl(url, filename) {
      if (typeof document === 'undefined') return;
      const a = document.createElement('a');
      a.href = url;
      a.download = filename;
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
    }
  }

  const online = new OnlineRoomClient();
  global.RaOnline = online;
  if (typeof module !== 'undefined' && module.exports) {
    module.exports = online;
  }
})(typeof window !== 'undefined' ? window : globalThis);
