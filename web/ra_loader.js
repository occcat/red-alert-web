'use strict';
/**
 * Red Alert Web — Zero-Dependency Browser Runtime Loader (WebGL2 + Canvas2D fallback,
 * inline-Blob 128-frame AudioWorklet + ScriptProcessor fallback, IndexedDB `ra-cas-v1`
 * persistent CAS cache with incremental edition diffing, HTML5 `<video>` FMV hook,
 * and live Lua 5.4 hot-reload / remote pack mounting).
 */
(function (global) {
  const EDITION_TO_ID = Object.freeze({ ra2: 0, roc: 1, yr: 2, mo: 3 });
  const ID_TO_EDITION = Object.freeze(['ra2', 'roc', 'yr', 'mo']);
  const EXPECTED_ABI_VERSION = 100;
  const CAS_DB_NAME = 'ra-cas-v1';
  const CAS_DB_VERSION = 1;

  const KEYBIND_PRESETS = Object.freeze({
    westwood: {
      id: 'westwood',
      label: '经典 Westwood',
      attackMove: 'KeyA',
      deploy: 'KeyD',
      stop: 'KeyS',
      home: 'KeyH',
      selectAll: 'KeyQ',
      pause: 'F1',
      step: 'F2',
      debug: 'F10',
    },
    grid: {
      id: 'grid',
      label: '现代 WASD 镜头',
      attackMove: 'KeyQ',
      deploy: 'KeyF',
      stop: 'KeyX',
      home: 'KeyH',
      selectAll: 'KeyE',
      pause: 'F1',
      step: 'F2',
      debug: 'F10',
    },
    laptop: {
      id: 'laptop',
      label: '笔记本触控',
      attackMove: 'KeyX',
      deploy: 'KeyZ',
      stop: 'KeyC',
      home: 'KeyH',
      selectAll: 'KeyV',
      pause: 'F1',
      step: 'F2',
      debug: 'F10',
    },
  });

  const CODE_TO_VK = Object.freeze({
    Escape: 27,
    Space: 32,
    ArrowLeft: 37,
    ArrowUp: 38,
    ArrowRight: 39,
    ArrowDown: 40,
    Digit0: 48,
    Digit1: 49,
    Digit2: 50,
    Digit3: 51,
    Digit4: 52,
    Digit5: 53,
    Digit6: 54,
    Digit7: 55,
    Digit8: 56,
    Digit9: 57,
    KeyA: 65,
    KeyC: 67,
    KeyD: 68,
    KeyE: 69,
    KeyF: 70,
    KeyH: 72,
    KeyQ: 81,
    KeyR: 82,
    KeyS: 83,
    KeyV: 86,
    KeyW: 87,
    KeyX: 88,
    KeyZ: 90,
    F1: 112,
    F2: 113,
    F9: 120,
    F10: 121,
  });

  const PAN_KEYCODES = new Set([37, 38, 39, 40, 65, 68, 83, 87]);

  /**
   * Maps client viewport coordinates onto internal canvas pixel coordinates `[0..canvasW-1] × [0..canvasH-1]`
   * while accurately compensating for CSS `object-fit: contain` letterboxing or pillarboxing.
   */
  function mapContainCoords(rect, canvasW, canvasH, clientX, clientY) {
    const boxLeft = Number(rect && rect.left) || 0;
    const boxTop = Number(rect && rect.top) || 0;
    const boxW = Math.max(1, Number(rect && rect.width) || 1);
    const boxH = Math.max(1, Number(rect && rect.height) || 1);
    const cw = Math.max(1, Number(canvasW) || 1);
    const ch = Math.max(1, Number(canvasH) || 1);

    const boxAspect = boxW / boxH;
    const canvasAspect = cw / ch;

    let drawWidth;
    let drawHeight;
    let drawLeft;
    let drawTop;

    if (boxAspect > canvasAspect) {
      drawHeight = boxH;
      drawWidth = boxH * canvasAspect;
      drawLeft = boxLeft + (boxW - drawWidth) * 0.5;
      drawTop = boxTop;
    } else {
      drawWidth = boxW;
      drawHeight = boxW / canvasAspect;
      drawLeft = boxLeft;
      drawTop = boxTop + (boxH - drawHeight) * 0.5;
    }

    const relX = (clientX - drawLeft) / drawWidth;
    const relY = (clientY - drawTop) / drawHeight;
    const inBounds =
      clientX >= drawLeft &&
      clientX <= drawLeft + drawWidth &&
      clientY >= drawTop &&
      clientY <= drawTop + drawHeight;

    const x = Math.max(0, Math.min(cw - 1, Math.round(relX * cw)));
    const y = Math.max(0, Math.min(ch - 1, Math.round(relY * ch)));

    return {
      x,
      y,
      inBounds,
      drawLeft,
      drawTop,
      drawWidth,
      drawHeight,
    };
  }

  /**
   * Computes an even-pixel internal viewport resolution matching container aspect ratio,
   * clamped to `[640..1600] × [360..1080]` so dynamic Wasm viewports fill the container
   * with zero black bars.
   */
  function computeOptimalViewportSize(containerW, containerH) {
    const minW = 640;
    const maxW = 1600;
    const minH = 360;
    const maxH = 1080;
    let w = Math.max(1, Number(containerW) || 960);
    let h = Math.max(1, Number(containerH) || 540);
    if (w > maxW || h > maxH) {
      const scale = Math.min(maxW / w, maxH / h);
      w *= scale;
      h *= scale;
    }
    if (w < minW || h < minH) {
      const scale = Math.max(minW / w, minH / h);
      w *= scale;
      h *= scale;
    }
    return {
      width: Math.max(minW, Math.min(maxW, Math.round(w / 2) * 2)),
      height: Math.max(minH, Math.min(maxH, Math.round(h / 2) * 2)),
    };
  }

  const textEncoder = typeof TextEncoder !== 'undefined' ? new TextEncoder() : null;
  const textDecoder = typeof TextDecoder !== 'undefined' ? new TextDecoder('utf-8') : null;

  function encodeUtf8(str) {
    if (textEncoder) {
      return textEncoder.encode(String(str));
    }
    const s = String(str);
    const out = new Uint8Array(s.length);
    for (let i = 0; i < s.length; i += 1) {
      out[i] = s.charCodeAt(i) & 0xff;
    }
    return out;
  }

  function decodeUtf8(bytes) {
    if (textDecoder) {
      return textDecoder.decode(bytes);
    }
    let out = '';
    for (let i = 0; i < bytes.length; i += 1) {
      out += String.fromCharCode(bytes[i]);
    }
    return out;
  }

  function bytesToHex(buf) {
    const view = new Uint8Array(buf);
    let hex = '';
    for (let i = 0; i < view.length; i += 1) {
      hex += view[i].toString(16).padStart(2, '0');
    }
    return hex;
  }

  async function sha256HexOptional(bytes) {
    if (global.crypto && global.crypto.subtle && typeof global.crypto.subtle.digest === 'function') {
      const copy = new Uint8Array(bytes.byteLength);
      copy.set(bytes);
      const digest = await global.crypto.subtle.digest('SHA-256', copy.buffer);
      return bytesToHex(digest);
    }
    return null;
  }

  function hasRa2PackMagic(bytes) {
    if (!bytes || bytes.byteLength < 12) return false;
    return (
      bytes[0] === 0x52 && // R
      bytes[1] === 0x41 && // A
      bytes[2] === 0x32 && // 2
      bytes[3] === 0x50 && // P
      bytes[4] === 0x41 && // A
      bytes[5] === 0x43 && // C
      bytes[6] === 0x4b && // K
      bytes[7] === 0x31    // 1
    );
  }

  /**
   * Pure-JS RFC 8878 Zstd RLE + Raw block decoder used only as a fallback when
   * `ra_vfs_mount_bundle` is not exported by an older Wasm binary.
   * Returns `null` if a Huffman/FSE compressed block is encountered.
   */
  function decompressZstdRleRaw(frame) {
    if (!frame || frame.byteLength < 8) return null;
    if (frame[0] !== 0x28 || frame[1] !== 0xb5 || frame[2] !== 0x2f || frame[3] !== 0xfd) {
      return null;
    }
    const fhd = frame[4];
    const fcsFlag = (fhd >> 6) & 0x03;
    const singleSeg = (fhd >> 5) & 0x01;
    let pos = 5;
    if (!singleSeg) pos += 1;
    const fcsSizes = [singleSeg ? 1 : 0, 2, 4, 8];
    pos += fcsSizes[fcsFlag];
    const chunks = [];
    let totalLen = 0;
    while (pos + 3 <= frame.byteLength) {
      const hdr = frame[pos] | (frame[pos + 1] << 8) | (frame[pos + 2] << 16);
      pos += 3;
      const isLast = hdr & 1;
      const btype = (hdr >> 1) & 0x03;
      const bsize = hdr >>> 3;
      if (btype === 0) {
        if (pos + bsize > frame.byteLength) return null;
        chunks.push(frame.subarray(pos, pos + bsize));
        totalLen += bsize;
        pos += bsize;
      } else if (btype === 1) {
        if (pos + 1 > frame.byteLength) return null;
        const fill = new Uint8Array(bsize);
        fill.fill(frame[pos]);
        chunks.push(fill);
        totalLen += bsize;
        pos += 1;
      } else {
        // Compressed FSE/Huffman block requires native Rust `ruzstd` (`ra_vfs_mount_bundle`).
        return null;
      }
      if (isLast) break;
    }
    const out = new Uint8Array(totalLen);
    let offset = 0;
    for (const c of chunks) {
      out.set(c, offset);
      offset += c.byteLength;
    }
    return out;
  }

  /**
   * Parses an `RA2PACK1` binary boot bundle into `{ logicalPath, codec, bytes, rawBytes }[]`.
   */
  function parseRa2PackBundle(input) {
    const u8 = input instanceof Uint8Array ? input : new Uint8Array(input);
    if (!hasRa2PackMagic(u8)) {
      throw new Error('无效的 RA2PACK1 资源包头');
    }
    const view = new DataView(u8.buffer, u8.byteOffset, u8.byteLength);
    const count = view.getUint32(8, true);
    let pos = 12;
    const entries = [];
    for (let i = 0; i < count; i += 1) {
      if (pos + 2 > u8.byteLength) {
        throw new Error(`RA2PACK1 条目 #${i} 路径长度截断`);
      }
      const pathLen = view.getUint16(pos, true);
      pos += 2;
      if (pos + pathLen + 5 > u8.byteLength) {
        throw new Error(`RA2PACK1 条目 #${i} 头部截断`);
      }
      const logicalPath = decodeUtf8(u8.subarray(pos, pos + pathLen));
      pos += pathLen;
      const codec = u8[pos];
      const storedLen = view.getUint32(pos + 1, true);
      pos += 5;
      if (pos + storedLen > u8.byteLength) {
        throw new Error(`RA2PACK1 条目 ${logicalPath} 数据截断`);
      }
      const payload = u8.subarray(pos, pos + storedLen);
      pos += storedLen;
      let rawBytes = null;
      if (codec === 0) {
        rawBytes = payload;
      } else if (codec === 1) {
        rawBytes = decompressZstdRleRaw(payload);
      }
      entries.push({ logicalPath, codec, payload, rawBytes });
    }
    return entries;
  }

  function resolveRelativeUrl(baseUrl, relPath) {
    if (!relPath) return null;
    if (/^(https?:)?\//.test(relPath)) return relPath;
    const cleanRel = String(relPath).replace(/^\.\//, '');
    if (!baseUrl || baseUrl === '.') return cleanRel;
    return `${String(baseUrl).replace(/\/$/, '')}/${cleanRel}`;
  }

  /**
   * Persistent IndexedDB CAS store (`ra-cas-v1`) with automatic in-memory fallback.
   */
  class CasStore {
    constructor() {
      this.memoryBlobs = new Map();
      this.dbPromise = null;
    }

    open() {
      if (this.dbPromise) {
        return this.dbPromise;
      }
      if (typeof indexedDB === 'undefined') {
        this.dbPromise = Promise.resolve(null);
        return this.dbPromise;
      }
      this.dbPromise = new Promise((resolve) => {
        try {
          const req = indexedDB.open(CAS_DB_NAME, CAS_DB_VERSION);
          req.onupgradeneeded = () => {
            const db = req.result;
            if (!db.objectStoreNames.contains('blobs')) {
              db.createObjectStore('blobs');
            }
            if (!db.objectStoreNames.contains('manifests')) {
              db.createObjectStore('manifests');
            }
          };
          req.onsuccess = () => resolve(req.result);
          req.onerror = () => resolve(null);
        } catch (_err) {
          resolve(null);
        }
      });
      return this.dbPromise;
    }

    async getBlob(sha256) {
      if (this.memoryBlobs.has(sha256)) {
        return this.memoryBlobs.get(sha256);
      }
      const db = await this.open();
      if (!db) {
        return null;
      }
      return new Promise((resolve) => {
        try {
          const tx = db.transaction('blobs', 'readonly');
          const req = tx.objectStore('blobs').get(sha256);
          req.onsuccess = () => {
            const val = req.result;
            if (val instanceof Uint8Array) {
              this.memoryBlobs.set(sha256, val);
              resolve(val);
            } else if (val instanceof ArrayBuffer) {
              const u8 = new Uint8Array(val);
              this.memoryBlobs.set(sha256, u8);
              resolve(u8);
            } else {
              resolve(null);
            }
          };
          req.onerror = () => resolve(null);
        } catch (_err) {
          resolve(null);
        }
      });
    }

    async putBlob(sha256, bytes) {
      const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
      this.memoryBlobs.set(sha256, u8);
      const db = await this.open();
      if (!db) {
        return;
      }
      await new Promise((resolve) => {
        try {
          const tx = db.transaction('blobs', 'readwrite');
          tx.objectStore('blobs').put(u8, sha256);
          tx.oncomplete = () => resolve();
          tx.onerror = () => resolve();
        } catch (_err) {
          resolve();
        }
      });
    }
  }

  /**
   * Hardware-accelerated WebGL2 RGBA8 texture presenter with seamless Canvas2D fallback.
   */
  class FramePresenter {
    constructor(canvas, width, height) {
      this.canvas = canvas;
      this.width = width;
      this.height = height;
      this.canvas.width = width;
      this.canvas.height = height;
      this.backend = 'none';
      this.gl = null;
      this.texture = null;
      this.ctx2d = null;
      this.imageData = null;
      this._init();
    }

    _init() {
      const gl = this.canvas.getContext('webgl2', {
        alpha: false,
        antialias: false,
        depth: false,
        stencil: false,
        premultipliedAlpha: false,
        preserveDrawingBuffer: false,
      });
      if (gl) {
        const ok = this._initWebGL2(gl);
        if (ok) {
          this.gl = gl;
          this.backend = 'webgl2';
          return;
        }
      }
      const ctx = this.canvas.getContext('2d', { alpha: false });
      if (ctx) {
        ctx.imageSmoothingEnabled = false;
        this.ctx2d = ctx;
        this.imageData = ctx.createImageData(this.width, this.height);
        this.backend = 'canvas2d';
      }
    }

    _initWebGL2(gl) {
      const vsSource = `#version 300 es
        const vec2 POS[4] = vec2[4](
          vec2(-1.0,  1.0),
          vec2( 1.0,  1.0),
          vec2(-1.0, -1.0),
          vec2( 1.0, -1.0)
        );
        const vec2 UV[4] = vec2[4](
          vec2(0.0, 0.0),
          vec2(1.0, 0.0),
          vec2(0.0, 1.0),
          vec2(1.0, 1.0)
        );
        out vec2 vUv;
        void main() {
          vUv = UV[gl_VertexID];
          gl_Position = vec4(POS[gl_VertexID], 0.0, 1.0);
        }
      `;
      const fsSource = `#version 300 es
        precision mediump float;
        uniform sampler2D uFrame;
        in vec2 vUv;
        out vec4 oColor;
        void main() {
          oColor = texture(uFrame, vUv);
        }
      `;
      const compile = (type, src) => {
        const shader = gl.createShader(type);
        if (!shader) return null;
        gl.shaderSource(shader, src);
        gl.compileShader(shader);
        if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
          gl.deleteShader(shader);
          return null;
        }
        return shader;
      };
      const vs = compile(gl.VERTEX_SHADER, vsSource);
      const fs = compile(gl.FRAGMENT_SHADER, fsSource);
      if (!vs || !fs) {
        return false;
      }
      const prog = gl.createProgram();
      if (!prog) {
        return false;
      }
      gl.attachShader(prog, vs);
      gl.attachShader(prog, fs);
      gl.linkProgram(prog);
      gl.deleteShader(vs);
      gl.deleteShader(fs);
      if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
        gl.deleteProgram(prog);
        return false;
      }
      const tex = gl.createTexture();
      if (!tex) {
        gl.deleteProgram(prog);
        return false;
      }
      gl.useProgram(prog);
      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, tex);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
      gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
      gl.texImage2D(
        gl.TEXTURE_2D,
        0,
        gl.RGBA8,
        this.width,
        this.height,
        0,
        gl.RGBA,
        gl.UNSIGNED_BYTE,
        null
      );
      gl.viewport(0, 0, this.width, this.height);
      const loc = gl.getUniformLocation(prog, 'uFrame');
      if (loc) {
        gl.uniform1i(loc, 0);
      }
      this.program = prog;
      this.texture = tex;
      return true;
    }

    resize(width, height) {
      const w = Math.max(2, (width | 0) & ~1);
      const h = Math.max(2, (height | 0) & ~1);
      if (
        this.width === w &&
        this.height === h &&
        this.canvas.width === w &&
        this.canvas.height === h
      ) {
        return;
      }
      this.width = w;
      this.height = h;
      this.canvas.width = w;
      this.canvas.height = h;
      if (this.gl && this.texture) {
        const gl = this.gl;
        gl.bindTexture(gl.TEXTURE_2D, this.texture);
        gl.texImage2D(
          gl.TEXTURE_2D,
          0,
          gl.RGBA8,
          this.width,
          this.height,
          0,
          gl.RGBA,
          gl.UNSIGNED_BYTE,
          null
        );
        gl.viewport(0, 0, this.width, this.height);
      } else if (this.ctx2d) {
        this.ctx2d.imageSmoothingEnabled = false;
        this.imageData = this.ctx2d.createImageData(this.width, this.height);
      }
    }

    present(rgbaBytes) {
      const expectedLen = this.width * this.height * 4;
      if (!rgbaBytes || rgbaBytes.byteLength !== expectedLen) {
        return;
      }
      if (this.gl && this.texture) {
        const gl = this.gl;
        gl.bindTexture(gl.TEXTURE_2D, this.texture);
        gl.texSubImage2D(
          gl.TEXTURE_2D,
          0,
          0,
          0,
          this.width,
          this.height,
          gl.RGBA,
          gl.UNSIGNED_BYTE,
          rgbaBytes
        );
        gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      } else if (this.ctx2d && this.imageData) {
        this.imageData.data.set(rgbaBytes);
        this.ctx2d.putImageData(this.imageData, 0, 0);
      }
    }
  }

  /**
   * Inline-Blob 128-frame AudioWorklet stereo PCM driver with ScriptProcessorNode fallback.
   */
  class AudioDriver {
    constructor(pullPcmFn) {
      this.pullPcmFn = pullPcmFn;
      this.ctx = null;
      this.gainNode = null;
      this.workletNode = null;
      this.scriptNode = null;
      this.mode = 'idle';
      this.volume = 0.8;
      this.muted = false;
      this.pumpTimer = null;
    }

    async ensureStarted() {
      if (this.ctx) {
        if (this.ctx.state === 'suspended') {
          await this.ctx.resume().catch(() => {});
        }
        return this.mode;
      }
      const AudioCtx = global.AudioContext || global.webkitAudioContext;
      if (!AudioCtx) {
        this.mode = 'unavailable';
        return this.mode;
      }
      try {
        this.ctx = new AudioCtx({ sampleRate: 44100 });
      } catch (_err) {
        this.ctx = new AudioCtx();
      }
      this.gainNode = this.ctx.createGain();
      this.gainNode.gain.value = this.muted ? 0 : this.volume;
      this.gainNode.connect(this.ctx.destination);

      if (this.ctx.audioWorklet && typeof Blob !== 'undefined' && typeof URL !== 'undefined') {
        try {
          const workletSrc = `
            class RaPcmProcessor extends AudioWorkletProcessor {
              constructor() {
                super();
                this.ringL = new Float32Array(16384);
                this.ringR = new Float32Array(16384);
                this.readIdx = 0;
                this.writeIdx = 0;
                this.mask = 16383;
                this.port.onmessage = (ev) => {
                  const buf = ev.data;
                  if (!(buf instanceof Float32Array)) return;
                  const frames = buf.length >> 1;
                  for (let i = 0; i < frames; i += 1) {
                    const next = (this.writeIdx + 1) & this.mask;
                    if (next === this.readIdx) break;
                    this.ringL[this.writeIdx] = buf[i * 2];
                    this.ringR[this.writeIdx] = buf[i * 2 + 1];
                    this.writeIdx = next;
                  }
                };
              }
              process(_inputs, outputs) {
                const out = outputs[0];
                if (!out || out.length === 0) return true;
                const chL = out[0];
                const chR = out[1] || out[0];
                for (let i = 0; i < chL.length; i += 1) {
                  if (this.readIdx !== this.writeIdx) {
                    chL[i] = this.ringL[this.readIdx];
                    chR[i] = this.ringR[this.readIdx];
                    this.readIdx = (this.readIdx + 1) & this.mask;
                  } else {
                    chL[i] = 0;
                    chR[i] = 0;
                  }
                }
                return true;
              }
            }
            registerProcessor('ra-pcm-processor', RaPcmProcessor);
          `;
          const blob = new Blob([workletSrc], { type: 'application/javascript' });
          const blobUrl = URL.createObjectURL(blob);
          await this.ctx.audioWorklet.addModule(blobUrl);
          URL.revokeObjectURL(blobUrl);

          this.workletNode = new AudioWorkletNode(this.ctx, 'ra-pcm-processor', {
            numberOfInputs: 0,
            numberOfOutputs: 1,
            outputChannelCount: [2],
          });
          this.workletNode.connect(this.gainNode);
          this.mode = 'audioworklet';
          this._startPump();
          if (this.ctx.state === 'suspended') {
            await this.ctx.resume().catch(() => {});
          }
          return this.mode;
        } catch (_err) {
          // Fall through cleanly to ScriptProcessorNode.
        }
      }

      if (typeof this.ctx.createScriptProcessor === 'function') {
        const sp = this.ctx.createScriptProcessor(512, 0, 2);
        sp.onaudioprocess = (ev) => {
          const outL = ev.outputBuffer.getChannelData(0);
          const outR = ev.outputBuffer.getChannelData(1);
          const interleaved = this.pullPcmFn(outL.length);
          if (!interleaved) {
            outL.fill(0);
            outR.fill(0);
            return;
          }
          for (let i = 0; i < outL.length; i += 1) {
            outL[i] = interleaved[i * 2] || 0;
            outR[i] = interleaved[i * 2 + 1] || 0;
          }
        };
        sp.connect(this.gainNode);
        this.scriptNode = sp;
        this.mode = 'scriptprocessor';
      }
      return this.mode;
    }

    _startPump() {
      if (this.pumpTimer) {
        clearInterval(this.pumpTimer);
      }
      // Feed 512 stereo frames (~11.6 ms @ 44.1 kHz, exact 4x128 worklet quanta).
      this.pumpTimer = setInterval(() => {
        if (!this.workletNode || !this.ctx || this.ctx.state !== 'running') {
          return;
        }
        const chunk = this.pullPcmFn(512);
        if (chunk && chunk.length > 0) {
          const copy = new Float32Array(chunk.length);
          copy.set(chunk);
          this.workletNode.port.postMessage(copy, [copy.buffer]);
        }
      }, 11);
    }

    setVolume(v) {
      this.volume = Math.max(0, Math.min(1, Number(v) || 0));
      if (this.gainNode) {
        this.gainNode.gain.value = this.muted ? 0 : this.volume;
      }
    }

    setMuted(m) {
      this.muted = Boolean(m);
      if (this.gainNode) {
        this.gainNode.gain.value = this.muted ? 0 : this.volume;
      }
    }

    async setSinkId(deviceId) {
      if (!this.ctx || typeof this.ctx.setSinkId !== 'function') {
        return false;
      }
      try {
        await this.ctx.setSinkId(deviceId);
        return true;
      } catch (_err) {
        return false;
      }
    }
  }

  /**
   * Main browser runtime wrapper around `ra_web.wasm`.
   */
  class RaEngineRuntime {
    constructor() {
      this.exports = null;
      this.memory = null;
      this.presenter = null;
      this.radarCtx = null;
      this.radarImage = null;
      this.audio = null;
      this.cas = new CasStore();
      this.mountedHashByPath = new Map();
      this.cameoUrlCache = new Map();
      this._cameoCanvas = null;
      this._cameoCtx = null;
      this._cameoImageData = null;
      this.lastBootPackEntries = 0;
      this.assetBaseUrl = null;
      this.edition = 'ra2';
      this.width = 960;
      this.height = 540;
      this.keybindPreset = KEYBIND_PRESETS.grid;
      this.rafId = null;
      this.lastFrameMs = 0;
      this.accumulatorMs = 0;
      this.fpsEma = 60;
      this.lastHudEmitMs = 0;
      this.lastState = null;
      this.lastCodex = null;
      this.listeners = { state: [], codex: [], log: [] };
      this.videoEl = null;
      this.cutsceneContainer = null;
      this.pausedByCutscene = false;
      this._heldKeyCodes = new Set();
      this._dragging = false;
      this._pendingHover = null;
      this._hoverRafId = null;
      this._resizeObserver = null;
      this._resizeRafId = null;
    }

    on(eventName, fn) {
      if (this.listeners[eventName]) {
        this.listeners[eventName].push(fn);
      }
    }

    _emit(eventName, payload) {
      const list = this.listeners[eventName];
      if (!list) return;
      for (const fn of list) {
        try {
          fn(payload);
        } catch (_err) {
          // Keep render loop resilient against UI listener exceptions.
        }
      }
    }

    async boot(options = {}) {
      const wasmUrl = options.wasmUrl || 'ra_web.wasm';
      this.width = options.width || 960;
      this.height = options.height || 540;
      const isHttpBrowser =
        typeof fetch === 'function' &&
        Boolean(
          global.location &&
            typeof global.location.protocol === 'string' &&
            /^https?:/.test(global.location.protocol)
        );
      this.assetBaseUrl =
        options.assetBaseUrl !== undefined ? options.assetBaseUrl : isHttpBrowser ? '.' : null;
      this.edition = this._resolveInitialEdition(options.edition);

      const response = await fetch(wasmUrl);
      if (!response.ok) {
        throw new Error(`无法加载 ${wasmUrl}（HTTP ${response.status}）`);
      }
      const bytes = await response.arrayBuffer();
      const compiled = await WebAssembly.compile(bytes);
      const imports = WebAssembly.Module.imports(compiled);
      if (imports.length !== 0) {
        throw new Error(`Wasm 契约异常：期望 0 外部导入，实际 ${imports.length}`);
      }
      const instance = await WebAssembly.instantiate(compiled, {});
      this.exports = instance.exports;
      this.memory = instance.exports.memory;

      const abi = this.exports.ra_wasm_abi_version();
      if (abi !== EXPECTED_ABI_VERSION) {
        throw new Error(`Wasm ABI 版本不匹配：期望 ${EXPECTED_ABI_VERSION}，实际 ${abi}`);
      }

      const editionId = EDITION_TO_ID[this.edition] ?? 0;
      this.exports.ra_init(editionId, this.width, this.height);

      if (options.canvas) {
        this.presenter = new FramePresenter(options.canvas, this.width, this.height);
        this._bindViewportResize(options.canvas);
        this._bindCanvasInput(options.canvas);
      }
      if (options.radarCanvas) {
        const rSize = this.exports.ra_radar_size ? this.exports.ra_radar_size() : 128;
        options.radarCanvas.width = rSize;
        options.radarCanvas.height = rSize;
        this.radarCtx = options.radarCanvas.getContext('2d', { alpha: false });
        if (this.radarCtx) {
          this.radarCtx.imageSmoothingEnabled = false;
          this.radarImage = this.radarCtx.createImageData(rSize, rSize);
        }
        this._bindRadarInput(options.radarCanvas);
      }
      if (options.videoEl) {
        this.videoEl = options.videoEl;
        this.cutsceneContainer = options.cutsceneContainer || options.videoEl.parentElement;
      }

      this.audio = new AudioDriver((frames) => this._pullAudioPcm(frames));
      this._bindKeyboardInput();

      // Auto-mount edition boot bundle before frame 0 so real RA2/RoC/YR/MO assets render immediately.
      let bootMountInfo = null;
      if (this.assetBaseUrl || options.manifestUrl || options.bootPackUrl) {
        try {
          bootMountInfo = await this.mountEdition(
            this.edition,
            options.manifestUrl,
            options.bootPackUrl
          );
        } catch (err) {
          this._emit('log', `启动资源包挂载回退为内置规则：${err && err.message ? err.message : err}`);
        }
      }

      if (!bootMountInfo) {
        // Render frame 0 immediately so the canvas & radar are live on first paint.
        this.renderNow(0);
        this.refreshSnapshots(true);
      }
      this._startLoop();

      return {
        abiVersion: abi,
        edition: this.edition,
        renderBackend: this.presenter ? this.presenter.backend : 'headless',
        wasmBytes: bytes.byteLength,
        bootPackEntries: bootMountInfo ? bootMountInfo.bootPackEntries : 0,
      };
    }

    _resolveInitialEdition(override) {
      if (override && Object.prototype.hasOwnProperty.call(EDITION_TO_ID, override)) {
        return override;
      }
      try {
        const params = new URLSearchParams(global.location ? global.location.search : '');
        const q = (params.get('edition') || '').toLowerCase();
        if (Object.prototype.hasOwnProperty.call(EDITION_TO_ID, q)) {
          return q;
        }
      } catch (_err) {
        // Ignore non-browser environments.
      }
      return 'ra2';
    }

    _allocCopyBytes(bytes) {
      const len = bytes.byteLength;
      if (len === 0) {
        return { ptr: 0, len: 0 };
      }
      const ptr = this.exports.ra_alloc(len);
      if (!ptr) {
        throw new Error('Wasm linear memory allocation failed');
      }
      new Uint8Array(this.memory.buffer, ptr, len).set(bytes);
      return { ptr, len };
    }

    _free(buf) {
      if (buf && buf.ptr && buf.len) {
        this.exports.ra_dealloc(buf.ptr, buf.len);
      }
    }

    _readUtf8(ptr, len) {
      if (!ptr || !len) return '';
      const slice = new Uint8Array(this.memory.buffer, ptr, len);
      return decodeUtf8(slice);
    }

    getLastError() {
      if (!this.exports || !this.exports.ra_last_error_len) return '';
      const len = this.exports.ra_last_error_len();
      if (!len) return '';
      const ptr = this.exports.ra_last_error_ptr();
      return this._readUtf8(ptr, len);
    }

    vfsWrite(logicalPath, bytes) {
      const pBytes = encodeUtf8(logicalPath);
      const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
      const pBuf = this._allocCopyBytes(pBytes);
      const dBuf = this._allocCopyBytes(u8);
      try {
        return this.exports.ra_vfs_write(pBuf.ptr, pBuf.len, dBuf.ptr, dBuf.len) === 1;
      } finally {
        this._free(pBuf);
        this._free(dBuf);
      }
    }

    vfsUnlink(logicalPath) {
      const pBytes = encodeUtf8(logicalPath);
      const pBuf = this._allocCopyBytes(pBytes);
      try {
        return this.exports.ra_vfs_unlink(pBuf.ptr, pBuf.len) === 1;
      } finally {
        this._free(pBuf);
      }
    }

    /**
     * Mounts an `RA2PACK1` binary boot bundle into Wasm VFS.
     * Uses native `ra_vfs_mount_bundle` (single-call Rust `ruzstd` decompression) when exported,
     * falling back cleanly to a pure-JS `RA2PACK1` parser + `ra_vfs_write` on older Wasm binaries.
     */
    mountBootBundle(packBytes) {
      if (!this.exports) return 0;
      const u8 = packBytes instanceof Uint8Array ? packBytes : new Uint8Array(packBytes);
      if (!hasRa2PackMagic(u8)) {
        return 0;
      }
      this.cameoUrlCache.clear();
      if (typeof this.exports.ra_vfs_mount_bundle === 'function') {
        const buf = this._allocCopyBytes(u8);
        try {
          const mounted = this.exports.ra_vfs_mount_bundle(buf.ptr, buf.len) >>> 0;
          this.lastBootPackEntries = mounted;
          return mounted;
        } finally {
          this._free(buf);
        }
      }

      // Pure-JS fallback parser for older Wasm binaries without `ra_vfs_mount_bundle`.
      const parsed = parseRa2PackBundle(u8);
      let written = 0;
      for (const entry of parsed) {
        if (!entry.rawBytes) continue;
        if (this.vfsWrite(entry.logicalPath, entry.rawBytes)) {
          written += 1;
        }
      }
      if (written > 0 && typeof this.exports.ra_vfs_reload_assets === 'function') {
        this.exports.ra_vfs_reload_assets();
      }
      this.lastBootPackEntries = written;
      return written;
    }

    /**
     * Extracts a `60×48` RGBA8 Westwood cameo icon from Wasm as a cached `data:image/png` URL.
     * Returns `null` gracefully if the Wasm binary does not export `ra_cameo_rgba_ptr` or no cameo exists.
     */
    getCameoDataUrl(technoOrSwId) {
      if (!technoOrSwId || !this.exports || typeof this.exports.ra_cameo_rgba_ptr !== 'function') {
        return null;
      }
      const id = String(technoOrSwId);
      const cacheKey = `${this.edition}:${id}`;
      if (this.cameoUrlCache.has(cacheKey)) {
        return this.cameoUrlCache.get(cacheKey);
      }
      const idBuf = this._allocCopyBytes(encodeUtf8(id));
      let ptr = 0;
      try {
        ptr = this.exports.ra_cameo_rgba_ptr(idBuf.ptr, idBuf.len);
      } finally {
        this._free(idBuf);
      }
      if (!ptr) {
        this.cameoUrlCache.set(cacheKey, null);
        return null;
      }
      const w = typeof this.exports.ra_cameo_width === 'function' ? this.exports.ra_cameo_width() : 60;
      const h = typeof this.exports.ra_cameo_height === 'function' ? this.exports.ra_cameo_height() : 48;
      if (!w || !h) {
        this.cameoUrlCache.set(cacheKey, null);
        return null;
      }
      const doc = global.document;
      if (!doc || typeof doc.createElement !== 'function') {
        return null;
      }
      if (!this._cameoCanvas || this._cameoCanvas.width !== w || this._cameoCanvas.height !== h) {
        this._cameoCanvas = doc.createElement('canvas');
        this._cameoCanvas.width = w;
        this._cameoCanvas.height = h;
        this._cameoCtx = this._cameoCanvas.getContext('2d');
        this._cameoImageData = this._cameoCtx ? this._cameoCtx.createImageData(w, h) : null;
      }
      if (!this._cameoCtx || !this._cameoImageData) {
        return null;
      }
      const rgba = new Uint8Array(this.memory.buffer, ptr, w * h * 4);
      this._cameoImageData.data.set(rgba);
      this._cameoCtx.putImageData(this._cameoImageData, 0, 0);
      const dataUrl = this._cameoCanvas.toDataURL('image/png');
      this.cameoUrlCache.set(cacheKey, dataUrl);
      return dataUrl;
    }

    /**
     * Switches between `ra2 | roc | yr | mo` with single-request `RA2PACK1` boot pack caching
     * (version-keyed in IndexedDB `ra-cas-v1` by `boot_pack_blake3`) plus incremental CAS manifest
     * diffing supporting both `ra2.edition.v1` (`manifest.entries`) and legacy `manifest.assets`.
     */
    async mountEdition(slug, manifestUrl, bootPackUrl) {
      const normalized = String(slug || 'ra2').toLowerCase();
      if (!Object.prototype.hasOwnProperty.call(EDITION_TO_ID, normalized)) {
        throw new Error(`不支持的版本标识: ${slug}`);
      }
      const t0 = performance.now();
      let deltaFetched = 0;
      let cacheHits = 0;
      let skippedShared = 0;
      let bootPackEntries = 0;
      let mountedViaBootPack = false;

      this.cameoUrlCache.clear();

      const resolvedManifestUrl =
        manifestUrl ||
        (this.assetBaseUrl
          ? resolveRelativeUrl(this.assetBaseUrl, `manifests/${normalized}.json`)
          : null);

      let manifest = null;
      if (resolvedManifestUrl && typeof fetch === 'function') {
        try {
          const res = await fetch(resolvedManifestUrl, { cache: 'no-cache' });
          if (res && res.ok) {
            manifest = await res.json();
          }
        } catch (err) {
          this._emit('log', `可选资源清单回退：${err && err.message ? err.message : err}`);
        }
      }

      // 1. Prefer single-request binary `RA2PACK1` boot bundle with hash-versioned IndexedDB cache.
      const manifestBaseDir = resolvedManifestUrl ? resolvedManifestUrl.replace(/\/[^/]*$/, '') : '';
      let resolvedBootPackUrl = bootPackUrl || null;
      if (!resolvedBootPackUrl && manifest && manifest.boot_pack) {
        resolvedBootPackUrl = this.assetBaseUrl
          ? resolveRelativeUrl(this.assetBaseUrl, manifest.boot_pack)
          : resolveRelativeUrl(`${manifestBaseDir}/..`, manifest.boot_pack);
      } else if (!resolvedBootPackUrl && this.assetBaseUrl && !manifestUrl) {
        resolvedBootPackUrl = resolveRelativeUrl(this.assetBaseUrl, `packs/${normalized}_boot.pack`);
      }

      const bootPackHash =
        (manifest && (manifest.boot_pack_blake3 || manifest.boot_pack_sha256)) || null;
      if (resolvedBootPackUrl && typeof fetch === 'function') {
        try {
          const cacheKey = bootPackHash ? `bootpack:${normalized}:${bootPackHash}` : null;
          let packBytes = cacheKey ? await this.cas.getBlob(cacheKey) : null;
          if (packBytes && hasRa2PackMagic(packBytes)) {
            cacheHits += 1;
          } else {
            const pRes = await fetch(resolvedBootPackUrl, { cache: 'no-cache' });
            if (pRes && pRes.ok) {
              packBytes = new Uint8Array(await pRes.arrayBuffer());
              if (hasRa2PackMagic(packBytes)) {
                deltaFetched += 1;
                if (cacheKey) {
                  await this.cas.putBlob(cacheKey, packBytes);
                }
              } else {
                packBytes = null;
              }
            } else {
              packBytes = null;
            }
          }
          if (packBytes) {
            bootPackEntries = this.mountBootBundle(packBytes);
            mountedViaBootPack = bootPackEntries > 0;
          }
        } catch (err) {
          this._emit('log', `快速启动包加载回退：${err && err.message ? err.message : err}`);
        }
      }

      // 2. Fallback to entry-by-entry incremental CAS manifest diffing (`ra2.edition.v1` or legacy).
      if (!mountedViaBootPack && manifest && typeof fetch === 'function') {
        try {
          const isEditionV1 =
            manifest.entries && typeof manifest.entries === 'object' && !Array.isArray(manifest.entries);
          const entries = isEditionV1
            ? Object.values(manifest.entries)
            : Array.isArray(manifest.assets)
              ? manifest.assets
              : [];
          const nextPaths = new Set();
          const defaultRoot = isEditionV1 ? `${manifestBaseDir}/../cas` : `${manifestBaseDir}/../blobs`;
          const blobRoot = manifest.blobBaseUrl || defaultRoot;

          for (const entry of entries) {
            const p = entry.logical_path || entry.path;
            const blobKey = isEditionV1 ? entry.blake3 || entry.sha256 : entry.sha256;
            if (!p || !blobKey) continue;
            nextPaths.add(p);
            if (this.mountedHashByPath.get(p) === blobKey) {
              skippedShared += 1;
              continue;
            }
            let blobBytes = await this.cas.getBlob(blobKey);
            if (blobBytes) {
              cacheHits += 1;
            } else {
              const bRes = await fetch(`${blobRoot}/${blobKey}`);
              if (!bRes || !bRes.ok) continue;
              blobBytes = new Uint8Array(await bRes.arrayBuffer());
              const isRaw = !entry.codec || entry.codec === 'raw';
              if (isRaw && entry.sha256) {
                const digest = await sha256HexOptional(blobBytes);
                if (digest && digest !== entry.sha256.toLowerCase()) {
                  throw new Error(`CAS 摘要校验失败: ${p}`);
                }
              }
              await this.cas.putBlob(blobKey, blobBytes);
              deltaFetched += 1;
            }
            let writeBytes = blobBytes;
            if (entry.codec === 'zstd') {
              const decoded = decompressZstdRleRaw(blobBytes);
              if (decoded) {
                writeBytes = decoded;
              }
            }
            if (this.vfsWrite(p, writeBytes)) {
              this.mountedHashByPath.set(p, blobKey);
            }
          }

          // Unlink paths removed in the target edition.
          for (const oldPath of Array.from(this.mountedHashByPath.keys())) {
            if (!nextPaths.has(oldPath)) {
              this.vfsUnlink(oldPath);
              this.mountedHashByPath.delete(oldPath);
            }
          }
          if (entries.length > 0 && typeof this.exports.ra_vfs_reload_assets === 'function') {
            this.exports.ra_vfs_reload_assets();
          }
        } catch (err) {
          this._emit('log', `可选资源清单回退为内置规则包：${err && err.message ? err.message : err}`);
        }
      }

      // Switch edition AFTER mounting the target edition's pack so `load_edition_data`,
      // `apply_edition_theme`, `populate_audio_bank`, and `start_skirmish(0, 0)` run on real assets!
      const id = EDITION_TO_ID[normalized];
      const activeId = this.exports.ra_switch_edition(id);
      this.edition = ID_TO_EDITION[activeId] || normalized;
      this.cameoUrlCache.clear();

      // Keep URL query parameter synchronized (?edition=ra2|roc|yr|mo).
      try {
        if (global.history && global.location) {
          const url = new URL(global.location.href);
          url.searchParams.set('edition', this.edition);
          global.history.replaceState(null, '', url.toString());
        }
      } catch (_err) {
        // Ignore in sandboxed iframes.
      }

      this.renderNow(0);
      this.refreshSnapshots(true);
      const elapsedMs = Number((performance.now() - t0).toFixed(2));
      return {
        edition: this.edition,
        deltaFetched,
        cacheHits,
        skippedShared,
        bootPackEntries,
        mountedViaBootPack,
        elapsedMs,
      };
    }

    startSkirmish(factionIdx = 0, mapIdx = 0) {
      this._unlockAudio();
      this.exports.ra_start_skirmish(factionIdx >>> 0, mapIdx >>> 0);
      this.renderNow(0);
      this.refreshSnapshots(true);
    }

    startCampaign(missionIdx = 0) {
      this._unlockAudio();
      this.exports.ra_start_campaign(missionIdx >>> 0);
      this.renderNow(0);
      this.refreshSnapshots(true);
    }

    uiCommand(cmdKind, arg0 = 0, arg1 = 0) {
      this._unlockAudio();
      const res = this.exports.ra_ui_command(cmdKind >>> 0, arg0 >>> 0, arg1 >>> 0);
      this.renderNow(0);
      this.refreshSnapshots(false);
      return res;
    }

    /**
     * Live tick-boundary Lua 5.4 hot-reload (`<1 ms` transactional swap in `ra-lua`).
     */
    evalLuaMod(name, source) {
      this._unlockAudio();
      const t0 = performance.now();
      const nBuf = this._allocCopyBytes(encodeUtf8(name || 'live_mod.lua'));
      const cBuf = this._allocCopyBytes(encodeUtf8(source || ''));
      let ok = false;
      try {
        ok = this.exports.ra_eval_lua_mod(nBuf.ptr, nBuf.len, cBuf.ptr, cBuf.len) === 1;
      } finally {
        this._free(nBuf);
        this._free(cBuf);
      }
      const elapsedMs = Number((performance.now() - t0).toFixed(3));
      const error = ok ? '' : this.getLastError();
      if (ok) this.cameoUrlCache.clear();
      this.refreshSnapshots(true);
      return {
        ok,
        elapsedMs,
        error,
        state: this.lastState,
        codex: this.lastCodex,
      };
    }

    /**
     * Fetches a remote CAS `pack.json` manifest, resolves missing blobs via IndexedDB `ra-cas-v1`,
     * stages them in Wasm VFS, and validates through all 4 security layers in `ra-cas` + `ra-lua`.
     */
    async mountRemotePack(manifestUrl) {
      const t0 = performance.now();
      const res = await fetch(manifestUrl);
      if (!res.ok) {
        throw new Error(`无法获取远端包清单（HTTP ${res.status}）`);
      }
      const rawText = await res.text();
      const parsed = JSON.parse(rawText);
      const manifest = parsed.manifest || parsed;
      const baseUrl = manifestUrl.replace(/\/[^/]*$/, '');
      const assets = Array.isArray(manifest.assets) ? manifest.assets : [];

      for (const asset of assets) {
        const sha = asset.sha256;
        if (!sha) continue;
        if (parsed.blobs_base64 && parsed.blobs_base64[sha]) {
          continue;
        }
        let blobBytes = await this.cas.getBlob(sha);
        if (!blobBytes) {
          const blobRes = await fetch(`${baseUrl}/blobs/${sha}`);
          if (blobRes.ok) {
            blobBytes = new Uint8Array(await blobRes.arrayBuffer());
            await this.cas.putBlob(sha, blobBytes);
          }
        }
        if (blobBytes) {
          this.vfsWrite(`blobs/${sha}`, blobBytes);
        }
      }

      const jsonBuf = this._allocCopyBytes(encodeUtf8(rawText));
      let count = 0;
      try {
        count = this.exports.ra_mount_pack_json(jsonBuf.ptr, jsonBuf.len);
      } finally {
        this._free(jsonBuf);
      }
      const elapsedMs = Number((performance.now() - t0).toFixed(2));
      const ok = count > 0;
      const error = ok ? '' : this.getLastError();
      if (ok) this.cameoUrlCache.clear();
      this.refreshSnapshots(true);
      return {
        ok,
        mountedAssets: count,
        packId: manifest.pack_id || 'remote-pack',
        elapsedMs,
        error,
      };
    }

    mountInlinePackJson(jsonString) {
      const jsonBuf = this._allocCopyBytes(encodeUtf8(jsonString));
      let count = 0;
      try {
        count = this.exports.ra_mount_pack_json(jsonBuf.ptr, jsonBuf.len);
      } finally {
        this._free(jsonBuf);
      }
      const ok = count > 0;
      const error = ok ? '' : this.getLastError();
      if (ok) this.cameoUrlCache.clear();
      this.refreshSnapshots(true);
      return { ok, mountedAssets: count, error };
    }

    getState() {
      if (!this.exports) return null;
      const len = this.exports.ra_state_json_len();
      const ptr = this.exports.ra_state_json_ptr();
      if (!ptr || !len) return null;
      try {
        this.lastState = JSON.parse(this._readUtf8(ptr, len));
      } catch (_err) {
        // Keep last valid state on transient parse error.
      }
      return this.lastState;
    }

    getCodex() {
      if (!this.exports) return null;
      const len = this.exports.ra_codex_json_len();
      const ptr = this.exports.ra_codex_json_ptr();
      if (!ptr || !len) return null;
      try {
        this.lastCodex = JSON.parse(this._readUtf8(ptr, len));
      } catch (_err) {
        // Keep last valid codex.
      }
      return this.lastCodex;
    }

    getWorldHashHex() {
      if (!this.exports) return '';
      const len = this.exports.ra_world_hash_hex_len ? this.exports.ra_world_hash_hex_len() : 64;
      const ptr = this.exports.ra_world_hash_hex_ptr();
      return this._readUtf8(ptr, len);
    }

    getSpriteInstanceCount() {
      if (!this.exports || !this.exports.ra_sprite_instances_count) return 0;
      return this.exports.ra_sprite_instances_count();
    }

    onlineBegin(localSlot, playerCount, rttMs) {
      if (this.exports && this.exports.ra_online_begin) {
        this.exports.ra_online_begin(localSlot >>> 0, playerCount >>> 0, rttMs >>> 0);
        this.refreshSnapshots(false);
      }
    }

    updateOnlineRtt(rttMs) {
      if (this.exports && this.exports.ra_online_update_rtt) {
        this.exports.ra_online_update_rtt(rttMs >>> 0);
      }
    }

    setKeybindPreset(presetId) {
      if (KEYBIND_PRESETS[presetId]) {
        this.keybindPreset = KEYBIND_PRESETS[presetId];
      }
      return this.keybindPreset;
    }

    setAudioVolume(pct) {
      const clamped = Math.max(0, Math.min(100, Number(pct) || 0));
      if (this.audio) {
        this.audio.setVolume(clamped / 100);
      }
      if (this.exports) {
        this.exports.ra_ui_command(4, 8, clamped);
      }
    }

    toggleMute() {
      const muted = this.exports ? this.exports.ra_ui_command(4, 7, 0) === 1 : false;
      if (this.audio) {
        this.audio.setMuted(muted);
      }
      this.refreshSnapshots(false);
      return muted;
    }

    async listAudioOutputs() {
      if (!global.navigator || !global.navigator.mediaDevices || !global.navigator.mediaDevices.enumerateDevices) {
        return [];
      }
      try {
        const devices = await global.navigator.mediaDevices.enumerateDevices();
        return devices.filter((d) => d.kind === 'audiooutput');
      } catch (_err) {
        return [];
      }
    }

    async setAudioSink(deviceId) {
      if (!this.audio) return false;
      await this.audio.ensureStarted();
      return this.audio.setSinkId(deviceId);
    }

    playCutscene(url, title) {
      if (!this.videoEl || !this.cutsceneContainer) {
        return false;
      }
      this.cutsceneContainer.classList.add('open');
      this.videoEl.src = url;
      this.videoEl.dataset.title = title || '过场动画';
      if (this.lastState && !this.lastState.paused) {
        this.uiCommand(4, 4, 0);
        this.pausedByCutscene = true;
      }
      this.videoEl.play().catch(() => {});
      this.videoEl.onended = () => this.closeCutscene();
      return true;
    }

    closeCutscene() {
      if (this.videoEl) {
        this.videoEl.pause();
        this.videoEl.removeAttribute('src');
      }
      if (this.cutsceneContainer) {
        this.cutsceneContainer.classList.remove('open');
      }
      if (this.pausedByCutscene) {
        this.pausedByCutscene = false;
        this.uiCommand(4, 4, 0);
      }
    }

    refreshSnapshots(includeCodex) {
      const state = this.getState();
      if (state) {
        state.fps = Math.round(this.fpsEma);
        state.render_backend = this.presenter ? this.presenter.backend : 'headless';
        state.audio_mode = this.audio ? this.audio.mode : 'idle';
        if (this.presenter && this.presenter.canvas) {
          const canvas = this.presenter.canvas;
          const isPlacement = Boolean(state.placement_active);
          const isAttackMove = Boolean(state.attack_move_armed);
          if (canvas.classList) {
            canvas.classList.toggle('placement-active', isPlacement);
            canvas.classList.toggle('attack-move-armed', !isPlacement && isAttackMove);
          }
          if (canvas.style) {
            canvas.style.cursor = isPlacement ? 'cell' : isAttackMove ? 'crosshair' : '';
          }
        }
        this._emit('state', state);
      }
      if (includeCodex) {
        const codex = this.getCodex();
        if (codex) {
          this._emit('codex', codex);
        }
      }
    }

    renderNow(alphaQ16) {
      if (!this.exports) return;
      const fbPtr = this.exports.ra_render_rgba(alphaQ16 >>> 0);
      const fbLen = this.exports.ra_framebuffer_len();
      if (this.presenter && fbPtr && fbLen) {
        if (
          fbLen !== this.presenter.width * this.presenter.height * 4 &&
          typeof this.exports.ra_canvas_width === 'function' &&
          typeof this.exports.ra_canvas_height === 'function'
        ) {
          const actualW = this.exports.ra_canvas_width();
          const actualH = this.exports.ra_canvas_height();
          if (actualW > 0 && actualH > 0) {
            this.width = actualW;
            this.height = actualH;
            this.presenter.resize(actualW, actualH);
          }
        }
        const rgba = new Uint8Array(this.memory.buffer, fbPtr, fbLen);
        this.presenter.present(rgba);
      }
      if (this.radarCtx && this.radarImage) {
        const rPtr = this.exports.ra_radar_rgba_ptr();
        const rSize = this.exports.ra_radar_size ? this.exports.ra_radar_size() : 128;
        const rLen = rSize * rSize * 4;
        if (rPtr && rLen === this.radarImage.data.length) {
          const rBytes = new Uint8Array(this.memory.buffer, rPtr, rLen);
          this.radarImage.data.set(rBytes);
          this.radarCtx.putImageData(this.radarImage, 0, 0);
        }
      }
    }

    _pullAudioPcm(stereoFrames) {
      if (!this.exports || !this.exports.ra_audio_mix_f32) return null;
      const ptr = this.exports.ra_audio_mix_f32(stereoFrames >>> 0);
      if (!ptr) return null;
      return new Float32Array(this.memory.buffer, ptr, stereoFrames * 2);
    }

    _unlockAudio() {
      if (this.audio && this.audio.mode === 'idle') {
        this.audio.ensureStarted().catch(() => {});
      }
    }

    _startLoop() {
      if (this.rafId !== null || typeof requestAnimationFrame === 'undefined') {
        return;
      }
      this.lastFrameMs = performance.now();
      const stepFrame = (now) => {
        const dtMs = Math.min(100, Math.max(0, now - this.lastFrameMs));
        this.lastFrameMs = now;
        if (dtMs > 0.5) {
          this.fpsEma = this.fpsEma * 0.9 + (1000 / dtMs) * 0.1;
        }
        const hz = (this.lastState && this.lastState.game_speed_hz) || 30;
        const stepMs = 1000 / Math.max(10, hz);
        this.accumulatorMs += dtMs;
        let ticks = 0;
        while (this.accumulatorMs >= stepMs && ticks < 4) {
          this.accumulatorMs -= stepMs;
          ticks += 1;
        }
        if (ticks > 0) {
          this.exports.ra_tick(ticks);
        }
        const alphaQ16 = Math.floor(Math.max(0, Math.min(1, this.accumulatorMs / stepMs)) * 65535);
        this.renderNow(alphaQ16);

        if (now - this.lastHudEmitMs >= 110) {
          this.lastHudEmitMs = now;
          this.refreshSnapshots(false);
        }
        this.rafId = requestAnimationFrame(stepFrame);
      };
      this.rafId = requestAnimationFrame(stepFrame);
    }

    _canvasCoords(canvas, ev) {
      const rect = canvas.getBoundingClientRect();
      return mapContainCoords(rect, canvas.width, canvas.height, ev.clientX, ev.clientY);
    }

    _modsBitmask(ev) {
      return (ev.shiftKey ? 1 : 0) | (ev.ctrlKey || ev.metaKey ? 2 : 0) | (ev.altKey ? 4 : 0);
    }

    _applyViewportResize(containerW, containerH) {
      if (!this.exports || typeof this.exports.ra_resize_viewport !== 'function') {
        return;
      }
      if (!containerW || !containerH || containerW < 64 || containerH < 64) {
        return;
      }
      const opt = computeOptimalViewportSize(containerW, containerH);
      if (opt.width === this.width && opt.height === this.height) {
        return;
      }
      this.exports.ra_resize_viewport(opt.width >>> 0, opt.height >>> 0);
      const actualW =
        typeof this.exports.ra_canvas_width === 'function'
          ? this.exports.ra_canvas_width()
          : opt.width;
      const actualH =
        typeof this.exports.ra_canvas_height === 'function'
          ? this.exports.ra_canvas_height()
          : opt.height;
      if (actualW > 0 && actualH > 0) {
        this.width = actualW;
        this.height = actualH;
        if (this.presenter) {
          this.presenter.resize(actualW, actualH);
        }
        this.renderNow(0);
      }
    }

    _bindViewportResize(canvas) {
      if (!canvas || !this.exports || typeof this.exports.ra_resize_viewport !== 'function') {
        return;
      }
      const container = canvas.parentElement || canvas;
      const scheduleSync = (w, h) => {
        if (typeof requestAnimationFrame !== 'function') {
          this._applyViewportResize(w, h);
          return;
        }
        if (this._resizeRafId !== null) {
          cancelAnimationFrame(this._resizeRafId);
        }
        this._resizeRafId = requestAnimationFrame(() => {
          this._resizeRafId = null;
          this._applyViewportResize(w, h);
        });
      };

      if (typeof container.getBoundingClientRect === 'function') {
        const initRect = container.getBoundingClientRect();
        if (initRect && initRect.width >= 64 && initRect.height >= 64) {
          this._applyViewportResize(initRect.width, initRect.height);
        }
      }

      if (typeof ResizeObserver === 'function') {
        if (this._resizeObserver) {
          this._resizeObserver.disconnect();
        }
        this._resizeObserver = new ResizeObserver((entries) => {
          const entry = entries[entries.length - 1];
          if (!entry || !entry.contentRect) return;
          scheduleSync(entry.contentRect.width, entry.contentRect.height);
        });
        this._resizeObserver.observe(container);
      } else if (typeof global.addEventListener === 'function') {
        global.addEventListener('resize', () => {
          if (typeof container.getBoundingClientRect === 'function') {
            const rect = container.getBoundingClientRect();
            scheduleSync(rect.width, rect.height);
          }
        });
      }
    }

    _flushHoverPointer() {
      this._hoverRafId = null;
      const pending = this._pendingHover;
      this._pendingHover = null;
      if (!pending || !this.exports) return;
      this.exports.ra_input_pointer(0, 0, pending.x, pending.y, pending.mods);
    }

    _bindCanvasInput(canvas) {
      canvas.addEventListener('contextmenu', (ev) => ev.preventDefault());
      canvas.addEventListener('pointerdown', (ev) => {
        const mapped = this._canvasCoords(canvas, ev);
        if (!mapped.inBounds) {
          return;
        }
        this._unlockAudio();
        if (ev.button === 0 || ev.button === 1) {
          this._dragging = true;
          if (typeof canvas.setPointerCapture === 'function' && ev.pointerId !== undefined) {
            try {
              canvas.setPointerCapture(ev.pointerId);
            } catch (_err) {
              // Ignore synthetic events without active pointerId.
            }
          }
        }
        this.exports.ra_input_pointer(
          1,
          ev.button >>> 0,
          mapped.x,
          mapped.y,
          this._modsBitmask(ev)
        );
        this.renderNow(0);
        if (
          ev.button === 2 ||
          (this.lastState && (this.lastState.placement_active || this.lastState.attack_move_armed))
        ) {
          this.refreshSnapshots(false);
        }
      });
      canvas.addEventListener('pointermove', (ev) => {
        const mapped = this._canvasCoords(canvas, ev);
        const mods = this._modsBitmask(ev);
        if (ev.buttons !== 0) {
          this.exports.ra_input_pointer(0, ev.button >>> 0, mapped.x, mapped.y, mods);
          return;
        }
        if (!mapped.inBounds) {
          return;
        }
        if (this.lastState && this.lastState.placement_active) {
          this._pendingHover = null;
          if (this._hoverRafId !== null && typeof cancelAnimationFrame === 'function') {
            cancelAnimationFrame(this._hoverRafId);
            this._hoverRafId = null;
          }
          this.exports.ra_input_pointer(0, 0, mapped.x, mapped.y, mods);
          if (this.lastState.paused) {
            this.renderNow(0);
          }
          return;
        }
        if (typeof requestAnimationFrame !== 'function') {
          this.exports.ra_input_pointer(0, 0, mapped.x, mapped.y, mods);
          return;
        }
        this._pendingHover = { x: mapped.x, y: mapped.y, mods };
        if (this._hoverRafId === null) {
          this._hoverRafId = requestAnimationFrame(() => this._flushHoverPointer());
        }
      });
      canvas.addEventListener('pointerup', (ev) => {
        const mapped = this._canvasCoords(canvas, ev);
        const wasDragging = this._dragging;
        this._dragging = false;
        if (typeof canvas.releasePointerCapture === 'function' && ev.pointerId !== undefined) {
          try {
            canvas.releasePointerCapture(ev.pointerId);
          } catch (_err) {
            // Ignore when pointer was not captured.
          }
        }
        if (!wasDragging && !mapped.inBounds) {
          return;
        }
        this.exports.ra_input_pointer(
          2,
          ev.button >>> 0,
          mapped.x,
          mapped.y,
          this._modsBitmask(ev)
        );
        this.renderNow(0);
        this.refreshSnapshots(false);
      });
      canvas.addEventListener(
        'wheel',
        (ev) => {
          ev.preventDefault();
          const mapped = this._canvasCoords(canvas, ev);
          if (!mapped.inBounds) return;
          this.exports.ra_input_pointer(3, 0, 0, Math.round(ev.deltaY), this._modsBitmask(ev));
        },
        { passive: false }
      );
    }

    _bindRadarInput(radarCanvas) {
      const handleRadar = (ev) => {
        const mapped = this._canvasCoords(radarCanvas, ev);
        if (!mapped.inBounds) return;
        this._unlockAudio();
        this.exports.ra_input_pointer(4, 0, mapped.x, mapped.y, 0);
        this.renderNow(0);
      };
      radarCanvas.addEventListener('pointerdown', handleRadar);
      radarCanvas.addEventListener('pointermove', (ev) => {
        if ((ev.buttons & 1) !== 0) {
          handleRadar(ev);
        }
      });
    }

    _resolveKeyCode(ev) {
      if (ev && ev.code && Object.prototype.hasOwnProperty.call(CODE_TO_VK, ev.code)) {
        return CODE_TO_VK[ev.code];
      }
      return (ev && ev.keyCode) || 0;
    }

    sendKey(keyCode, pressed = true, mods = 0) {
      if (!this.exports || typeof this.exports.ra_input_key !== 'function') return;
      this.exports.ra_input_key(keyCode >>> 0, pressed ? 1 : 0, mods >>> 0);
      if (pressed) {
        this.renderNow(0);
        this.refreshSnapshots(false);
      }
    }

    _releaseHeldKeys() {
      if (!this.exports || typeof this.exports.ra_input_key !== 'function') {
        this._heldKeyCodes.clear();
        return;
      }
      for (const kc of this._heldKeyCodes) {
        this.exports.ra_input_key(kc >>> 0, 0, 0);
      }
      this.exports.ra_input_key(0, 0, 0);
      this._heldKeyCodes.clear();
    }

    _bindKeyboardInput() {
      if (typeof global.addEventListener !== 'function') return;
      global.addEventListener('keydown', (ev) => {
        const tag = ev.target && ev.target.tagName ? ev.target.tagName.toUpperCase() : '';
        if (
          tag === 'INPUT' ||
          tag === 'TEXTAREA' ||
          tag === 'SELECT' ||
          (ev.target && ev.target.isContentEditable)
        ) {
          return;
        }
        if (ev.code === 'Escape') {
          if (this.cutsceneContainer && this.cutsceneContainer.classList.contains('open')) {
            this.closeCutscene();
            return;
          }
          if (this.exports && typeof this.exports.ra_input_key === 'function') {
            this.exports.ra_input_key(27, 1, 0);
            this.renderNow(0);
            this.refreshSnapshots(false);
          }
          return;
        }
        const preset = this.keybindPreset;
        if (ev.code === preset.pause) {
          ev.preventDefault();
          if (!ev.repeat) this.uiCommand(4, 4, 0);
          return;
        }
        if (ev.code === preset.step) {
          ev.preventDefault();
          this.uiCommand(4, 5, 0);
          return;
        }
        if (ev.code === preset.debug) {
          ev.preventDefault();
          if (!ev.repeat) this.uiCommand(4, 3, 0);
          return;
        }
        if (ev.code === preset.deploy) {
          if (!ev.repeat) this.uiCommand(4, 10, 0);
          return;
        }
        if (ev.code === preset.stop) {
          if (!ev.repeat) this.uiCommand(4, 11, 0);
          return;
        }
        if (ev.code === preset.selectAll) {
          if (!ev.repeat) this.uiCommand(4, 12, 0);
          return;
        }
        if (ev.code === preset.home) {
          ev.preventDefault();
          if (!ev.repeat) this.uiCommand(4, 14, 0);
          return;
        }
        if (ev.code === preset.attackMove && !ev.ctrlKey && !ev.metaKey) {
          if (!ev.repeat && this.exports && typeof this.exports.ra_input_key === 'function') {
            if (ev.code === 'KeyQ') {
              this.exports.ra_input_key(81, 1, 0);
              if (
                typeof this.exports.ra_resize_viewport !== 'function' &&
                this.lastState &&
                this.lastState.selected_count > 0
              ) {
                this.exports.ra_input_key(65, 1, 4);
              }
            } else {
              this.exports.ra_input_key(65, 1, 4);
            }
            this.refreshSnapshots(false);
          }
          return;
        }
        const keyCode = this._resolveKeyCode(ev);
        if (keyCode && this.exports && typeof this.exports.ra_input_key === 'function') {
          if (keyCode >= 37 && keyCode <= 40) {
            ev.preventDefault();
          }
          this._heldKeyCodes.add(keyCode);
          this.exports.ra_input_key(keyCode >>> 0, 1, this._modsBitmask(ev));
        }
      });

      global.addEventListener('keyup', (ev) => {
        const keyCode = this._resolveKeyCode(ev);
        if (!keyCode) return;
        const wasHeld = this._heldKeyCodes.delete(keyCode);
        if (
          (wasHeld || PAN_KEYCODES.has(keyCode)) &&
          this.exports &&
          typeof this.exports.ra_input_key === 'function'
        ) {
          this.exports.ra_input_key(keyCode >>> 0, 0, this._modsBitmask(ev));
        }
      });

      global.addEventListener('blur', () => this._releaseHeldKeys());
      if (global.document && typeof global.document.addEventListener === 'function') {
        global.document.addEventListener('visibilitychange', () => {
          if (global.document.hidden) {
            this._releaseHeldKeys();
          }
        });
      }
    }
  }

  const runtime = new RaEngineRuntime();

  // Expose both `RaEngine` and standard `Module` hooks (`evalLuaMod`, `mountRemotePack`, `mountEdition`).
  const moduleFacade = {
    runtime,
    EDITIONS: EDITION_TO_ID,
    KEYBIND_PRESETS,
    mapContainCoords,
    computeOptimalViewportSize,
    boot: (opts) => runtime.boot(opts),
    mountEdition: (slug, url, bootPackUrl) => runtime.mountEdition(slug, url, bootPackUrl),
    mountBootBundle: (bytes) => runtime.mountBootBundle(bytes),
    parseRa2Pack: parseRa2PackBundle,
    getCameoDataUrl: (id) => runtime.getCameoDataUrl(id),
    evalLuaMod: (name, src) => runtime.evalLuaMod(name, src),
    mountRemotePack: (url) => runtime.mountRemotePack(url),
    mountInlinePackJson: (jsonStr) => runtime.mountInlinePackJson(jsonStr),
    startSkirmish: (f, m) => runtime.startSkirmish(f, m),
    startCampaign: (m) => runtime.startCampaign(m),
    uiCommand: (k, a, b) => runtime.uiCommand(k, a, b),
    sendKey: (code, pressed, mods) => runtime.sendKey(code, pressed, mods),
    getState: () => runtime.getState(),
    getCodex: () => runtime.getCodex(),
    getWorldHashHex: () => runtime.getWorldHashHex(),
    getSpriteInstanceCount: () => runtime.getSpriteInstanceCount(),
    onlineBegin: (slot, count, rtt) => runtime.onlineBegin(slot, count, rtt),
    updateOnlineRtt: (rtt) => runtime.updateOnlineRtt(rtt),
    setKeybindPreset: (id) => runtime.setKeybindPreset(id),
    setAudioVolume: (pct) => runtime.setAudioVolume(pct),
    toggleMute: () => runtime.toggleMute(),
    listAudioOutputs: () => runtime.listAudioOutputs(),
    setAudioSink: (id) => runtime.setAudioSink(id),
    playCutscene: (url, title) => runtime.playCutscene(url, title),
    closeCutscene: () => runtime.closeCutscene(),
    on: (ev, fn) => runtime.on(ev, fn),
  };

  global.RaEngine = moduleFacade;
  global.Module = Object.assign(global.Module || {}, moduleFacade);

  if (typeof module !== 'undefined' && module.exports) {
    module.exports = moduleFacade;
  }
})(typeof window !== 'undefined' ? window : globalThis);
