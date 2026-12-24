'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const REPO_ROOT = path.resolve(__dirname, '..');

function resolveQaWasmPath() {
  const candidates = [];
  if (process.env.RA_QA_WASM) {
    candidates.push(process.env.RA_QA_WASM);
  }
  if (process.env.CARGO_TARGET_DIR) {
    candidates.push(path.join(process.env.CARGO_TARGET_DIR, 'qa', 'ra_qa.wasm'));
  }
  candidates.push(path.join(REPO_ROOT, 'target', 'qa', 'ra_qa.wasm'));
  candidates.push(path.join(REPO_ROOT, 'dist', 'ra_web.wasm'));

  for (const p of candidates) {
    if (p && fs.existsSync(p)) {
      return p;
    }
  }
  throw new Error(
    `Could not locate compiled ra_qa.wasm / ra_web.wasm. Checked: ${candidates.join(', ')}`
  );
}

class WasmHarness {
  constructor(instance) {
    this.exports = instance.exports;
    this.memory = instance.exports.memory;
  }

  allocUtf8(str) {
    const bytes = Buffer.from(String(str), 'utf8');
    const ptr = this.exports.ra_alloc(bytes.length);
    assert.ok(ptr > 0, 'ra_alloc must return non-null pointer');
    new Uint8Array(this.memory.buffer, ptr, bytes.length).set(bytes);
    return { ptr, len: bytes.length };
  }

  allocBytes(buf) {
    const u8 = new Uint8Array(buf);
    const ptr = this.exports.ra_alloc(u8.length);
    assert.ok(ptr > 0, 'ra_alloc must return non-null pointer');
    new Uint8Array(this.memory.buffer, ptr, u8.length).set(u8);
    return { ptr, len: u8.length };
  }

  free(handle) {
    if (handle && handle.ptr && handle.len) {
      this.exports.ra_dealloc(handle.ptr, handle.len);
    }
  }

  readUtf8(ptr, len) {
    if (!ptr || !len) return '';
    return Buffer.from(new Uint8Array(this.memory.buffer, ptr, len)).toString('utf8');
  }

  stateJson() {
    const len = this.exports.ra_state_json_len();
    const ptr = this.exports.ra_state_json_ptr();
    return JSON.parse(this.readUtf8(ptr, len));
  }

  codexJson() {
    const len = this.exports.ra_codex_json_len();
    const ptr = this.exports.ra_codex_json_ptr();
    return JSON.parse(this.readUtf8(ptr, len));
  }

  worldHashHex() {
    const len = this.exports.ra_world_hash_hex_len ? this.exports.ra_world_hash_hex_len() : 64;
    const ptr = this.exports.ra_world_hash_hex_ptr();
    return this.readUtf8(ptr, len);
  }

  lastError() {
    const len = this.exports.ra_last_error_len();
    const ptr = this.exports.ra_last_error_ptr();
    return this.readUtf8(ptr, len);
  }

  vfsWrite(logicalPath, bytes) {
    const p = this.allocUtf8(logicalPath);
    const d = this.allocBytes(bytes);
    try {
      return this.exports.ra_vfs_write(p.ptr, p.len, d.ptr, d.len);
    } finally {
      this.free(p);
      this.free(d);
    }
  }

  evalLuaMod(name, source) {
    const n = this.allocUtf8(name);
    const c = this.allocUtf8(source);
    try {
      return this.exports.ra_eval_lua_mod(n.ptr, n.len, c.ptr, c.len);
    } finally {
      this.free(n);
      this.free(c);
    }
  }

  mountPackJson(jsonStr) {
    const j = this.allocUtf8(jsonStr);
    try {
      return this.exports.ra_mount_pack_json(j.ptr, j.len);
    } finally {
      this.free(j);
    }
  }
}

let compiledModulePromise = null;
async function getCompiledModule() {
  if (!compiledModulePromise) {
    const wasmPath = resolveQaWasmPath();
    const bytes = fs.readFileSync(wasmPath);
    compiledModulePromise = WebAssembly.compile(bytes);
  }
  return compiledModulePromise;
}

async function createFreshHarness() {
  const mod = await getCompiledModule();
  const instance = await WebAssembly.instantiate(mod, {});
  return new WasmHarness(instance);
}

test('Wasm module has zero external JS imports and ABI v100', async () => {
  const mod = await getCompiledModule();
  const imports = WebAssembly.Module.imports(mod);
  assert.equal(imports.length, 0, `Expected 0 Wasm imports, got: ${JSON.stringify(imports)}`);

  const h = await createFreshHarness();
  assert.equal(h.exports.ra_wasm_abi_version(), 100);
});

test('4-edition hot switching, 120-tick skirmish & campaign, rendering, radar, and audio PCM', async () => {
  const h = await createFreshHarness();
  h.exports.ra_init(0, 320, 200);

  const checks = [
    [0, 'ra2', 'MTNK', '美国大兵', '基洛夫', 'Kirov'],
    [1, 'roc', 'PLA', '解放军', '天启', 'APOC'],
    [2, 'yr', 'MIND', '尤里', '心灵控制', 'Yuri'],
    [3, 'mo', 'FOEHNTNK', '焚风', '光棱', 'Prism'],
  ];

  for (const [editionId, slug, expectedUnit, zhA, zhB, enQuery] of checks) {
    assert.equal(h.exports.ra_switch_edition(editionId), editionId);
    const state = h.stateJson();
    assert.equal(state.edition, slug);
    const codex = h.codexJson();
    const ids = new Set(codex.entries.map((e) => e.id));
    assert.ok(ids.has(expectedUnit), `Edition ${slug} codex missing expected unit ${expectedUnit}`);
    assert.ok(
      codex.entries.some((e) => e.display_name.includes(zhA)),
      `Edition ${slug} codex missing Chinese label containing "${zhA}"`
    );
    assert.ok(
      codex.entries.some((e) => e.display_name.includes(zhB)),
      `Edition ${slug} codex missing Chinese label containing "${zhB}"`
    );
    assert.ok(
      codex.entries.some(
        (e) =>
          e.id.toLowerCase().includes(enQuery.toLowerCase()) ||
          e.display_name.toLowerCase().includes(enQuery.toLowerCase())
      ),
      `Edition ${slug} codex missing English search match "${enQuery}"`
    );
  }

  // Skirmish 60 ticks + Campaign 60 ticks = 120 ticks total.
  h.exports.ra_start_skirmish(0, 0);
  h.exports.ra_ui_command(0, 2, 0); // queue infantry
  h.exports.ra_ui_command(4, 13, 0); // attack-move towards enemy base
  const tickSkirmish = h.exports.ra_tick(60);
  assert.equal(tickSkirmish, 60);

  const fbPtr = h.exports.ra_render_rgba(32768);
  const fbLen = h.exports.ra_framebuffer_len();
  assert.equal(fbLen, 320 * 200 * 4);
  const rgba = new Uint8Array(h.memory.buffer, fbPtr, fbLen);
  let litPixels = 0;
  for (let i = 0; i < rgba.length; i += 4) {
    if (rgba[i] > 20 || rgba[i + 1] > 20 || rgba[i + 2] > 20) {
      litPixels += 1;
    }
  }
  assert.ok(litPixels > 1000, `Expected rich battlefield pixels, got ${litPixels}`);
  assert.ok(h.exports.ra_sprite_instances_count() > 0, 'Expected non-empty GPU SpriteInstance batch');

  const radarPtr = h.exports.ra_radar_rgba_ptr();
  const radarSize = h.exports.ra_radar_size();
  assert.equal(radarSize, 128);
  const radar = new Uint8Array(h.memory.buffer, radarPtr, radarSize * radarSize * 4);
  assert.ok(radar.some((b) => b > 30), 'Expected non-empty isometric radar minimap');

  const pcmPtr = h.exports.ra_audio_mix_f32(128);
  assert.ok(pcmPtr > 0);
  const pcm = new Float32Array(h.memory.buffer, pcmPtr, 256);
  for (let i = 0; i < pcm.length; i += 1) {
    assert.ok(Number.isFinite(pcm[i]), `Audio sample ${i} must be finite`);
  }

  // Campaign launch with transpiled Lua 5.4 triggers + 60 more ticks.
  h.exports.ra_start_campaign(0);
  assert.equal(h.exports.ra_tick(60), 60);
  const campState = h.stateJson();
  assert.equal(campState.mode, 'campaign');
  assert.ok(campState.active_triggers >= 3, 'Expected active campaign triggers');
});

test('Live Lua 5.4 hot-reload mid-match and 4-layer CAS pack mount security', async () => {
  const h = await createFreshHarness();
  h.exports.ra_init(3, 320, 200);
  h.exports.ra_tick(15);

  const rocLua = fs.readFileSync(
    path.join(REPO_ROOT, 'mods', 'roc_china_showcase', 'china_units.lua'),
    'utf8'
  );
  const foehnLua = fs.readFileSync(
    path.join(REPO_ROOT, 'mods', 'foehn_vanguard_showcase', 'prism_titan.lua'),
    'utf8'
  );

  assert.equal(h.evalLuaMod('china_units.lua', rocLua), 1, h.lastError());
  assert.equal(h.evalLuaMod('prism_titan.lua', foehnLua), 1, h.lastError());

  const codex = h.codexJson();
  const unitIds = new Set(codex.entries.map((e) => e.id));
  const swIds = new Set(codex.entries.filter((e) => e.kind === 'SuperWeapon').map((s) => s.id));
  assert.ok(unitIds.has('ROC_PLA_GUARD'));
  assert.ok(unitIds.has('FOEHN_PRISM_TITAN'));
  assert.ok(swIds.has('FOEHN_TEMPEST_SURGE'));

  // Malformed Lua must roll back cleanly and report error.
  const stateBefore = h.stateJson();
  assert.equal(h.evalLuaMod('broken.lua', 'function broken('), 0);
  assert.ok(h.lastError().length > 0);
  assert.equal(h.stateJson().hot_reload_gen, stateBefore.hot_reload_gen);

  // Valid CAS pack mount with blob staged in VFS.
  const luaPayload = Buffer.from(
    'ra.define_crate({ id = "WASM_CAS_CRATE", display_name = "Wasm CAS Crate", weight = 7 })',
    'utf8'
  );
  const sha = crypto.createHash('sha256').update(luaPayload).digest('hex');
  assert.equal(h.vfsWrite(`blobs/${sha}`, luaPayload), 1);

  const rootInput =
    `ra2.pack.v1\nwasm-contract-pack\n1.0.0\n15\n` +
    `scripts/wasm_cas.lua|lua|${sha}|${luaPayload.length}|${luaPayload.length}\n`;
  const rootSha = crypto.createHash('sha256').update(rootInput).digest('hex');

  const manifest = {
    schema: 'ra2.pack.v1',
    pack_id: 'wasm-contract-pack',
    version: '1.0.0',
    priority: 15,
    assets: [
      {
        logical_path: 'scripts/wasm_cas.lua',
        codec: 'lua',
        sha256: sha,
        compressed_bytes: luaPayload.length,
        raw_bytes: luaPayload.length,
      },
    ],
    root_sha256: rootSha,
  };

  assert.equal(h.mountPackJson(JSON.stringify(manifest)), 1, h.lastError());

  // Path traversal must be rejected at Layer 1.
  const evilManifest = JSON.parse(JSON.stringify(manifest));
  evilManifest.assets[0].logical_path = '../escape.lua';
  assert.equal(h.mountPackJson(JSON.stringify(evilManifest)), 0);
  assert.ok(h.lastError().length > 0);
});

test('Bit-deterministic world_hash parity across two independent Wasm instances', async () => {
  const runMatch = async () => {
    const h = await createFreshHarness();
    h.exports.ra_init(1, 320, 200);
    h.exports.ra_start_skirmish(0, 0);
    h.exports.ra_ui_command(0, 2, 0);
    h.exports.ra_ui_command(4, 13, 0);
    h.exports.ra_tick(120);
    const hash = h.worldHashHex();
    assert.match(hash, /^[0-9a-f]{64}$/);
    return hash;
  };

  const [hashA, hashB] = await Promise.all([runMatch(), runMatch()]);
  assert.equal(hashA, hashB);
});

test('Web shell assets (ra_loader.js, online.js, index.html) parse cleanly and expose expected contracts', () => {
  const loaderPath = path.join(REPO_ROOT, 'web', 'ra_loader.js');
  const onlinePath = path.join(REPO_ROOT, 'web', 'online.js');
  const indexPath = path.join(REPO_ROOT, 'web', 'index.html');

  const loaderSrc = fs.readFileSync(loaderPath, 'utf8');
  const onlineSrc = fs.readFileSync(onlinePath, 'utf8');
  const indexHtml = fs.readFileSync(indexPath, 'utf8');

  // Syntax validation via V8 Script compilation.
  assert.doesNotThrow(() => new vm.Script(loaderSrc, { filename: 'ra_loader.js' }));
  assert.doesNotThrow(() => new vm.Script(onlineSrc, { filename: 'online.js' }));

  // Load both UMD/IIFE bundles in isolated vm context to verify exported surfaces.
  const sandbox = {
    console,
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    TextEncoder,
    TextDecoder,
    URL,
    URLSearchParams,
    performance,
    window: {},
    module: { exports: {} },
  };
  sandbox.globalThis = sandbox;
  sandbox.window = sandbox;
  vm.createContext(sandbox);

  vm.runInContext(loaderSrc, sandbox);
  assert.equal(typeof sandbox.Module.mountEdition, 'function');
  assert.equal(typeof sandbox.Module.evalLuaMod, 'function');
  assert.equal(typeof sandbox.Module.mountRemotePack, 'function');
  assert.deepEqual(Object.keys(sandbox.RaEngine.KEYBIND_PRESETS), ['westwood', 'grid', 'laptop']);

  vm.runInContext(onlineSrc, sandbox);
  assert.equal(typeof sandbox.RaOnline.createRoom, 'function');
  assert.equal(typeof sandbox.RaOnline.joinRoom, 'function');
  assert.equal(typeof sandbox.RaOnline.resumeSavedRoom, 'function');
  assert.equal(typeof sandbox.RaOnline.requestReplayExport, 'function');

  // Verify HTML shell wiring & key tactical UI surfaces.
  for (const token of [
    'ra_loader.js',
    'online.js',
    'battleCanvas',
    'radarCanvas',
    'cutsceneVideo',
    'luaEditor',
    'codexSearch',
    'remotePackUrl',
    'data-edition="ra2"',
    'data-edition="roc"',
    'data-edition="yr"',
    'data-edition="mo"',
    'lastCameoSig',
    'lastSwSig',
    "assetBaseUrl: '.'",
    'getCameoDataUrl',
    'cameo-thumb',
  ]) {
    assert.ok(indexHtml.includes(token), `web/index.html missing expected token: ${token}`);
  }
});

function buildTestRa2Pack(entries) {
  const parts = [];
  const hdr = Buffer.alloc(12);
  hdr.write('RA2PACK1', 0, 'ascii');
  hdr.writeUInt32LE(entries.length, 8);
  parts.push(hdr);
  for (const e of entries) {
    const pBuf = Buffer.from(e.path, 'utf8');
    const meta1 = Buffer.alloc(2);
    meta1.writeUInt16LE(pBuf.length, 0);
    const meta2 = Buffer.alloc(5);
    meta2.writeUInt8(e.codec || 0, 0);
    meta2.writeUInt32LE(e.payload.length, 1);
    parts.push(meta1, pBuf, meta2, Buffer.from(e.payload));
  }
  return new Uint8Array(Buffer.concat(parts));
}

function encodePureZstdRleFrame(byteVal, count) {
  // Single-segment 4-byte FCS + 1 RLE block (is_last=1, type=1, size=count)
  const hdr = 1 | (1 << 1) | (count << 3);
  const out = Buffer.alloc(4 + 1 + 4 + 3 + 1);
  out.set([0x28, 0xb5, 0x2f, 0xfd], 0);
  out[4] = 0xa0;
  out.writeUInt32LE(count, 5);
  out[9] = hdr & 0xff;
  out[10] = (hdr >> 8) & 0xff;
  out[11] = (hdr >> 16) & 0xff;
  out[12] = byteVal & 0xff;
  return out;
}

test('RA2PACK1 JS loader parser, ra_vfs_mount_bundle fallback, ra2.edition.v1 manifests, and cameo bridge', async () => {
  const loaderPath = path.join(REPO_ROOT, 'web', 'ra_loader.js');
  const loaderSrc = fs.readFileSync(loaderPath, 'utf8');

  const packBytes = buildTestRa2Pack([
    { path: 'rules.ini', codec: 0, payload: Buffer.from('[General]\nName=PackTest\n', 'utf8') },
    { path: 'unittem.pal', codec: 1, payload: encodePureZstdRleFrame(0x2a, 768) },
  ]);

  const fetchLog = [];
  const rawBlob = Buffer.from('[General]\nName=EditionV1\n', 'utf8');
  const rawBlobSha = crypto.createHash('sha256').update(rawBlob).digest('hex');

  const sandbox = {
    console,
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    TextEncoder,
    TextDecoder,
    URL,
    URLSearchParams,
    performance,
    window: {},
    module: { exports: {} },
    document: {
      createElement: () => ({
        width: 60,
        height: 48,
        getContext: () => ({
          createImageData: (w, h) => ({ data: new Uint8ClampedArray(w * h * 4) }),
          putImageData: () => {},
        }),
        toDataURL: () => 'data:image/png;base64,iVBORw0KGgo=',
      }),
    },
    fetch: async (url) => {
      fetchLog.push(String(url));
      if (String(url).endsWith('/manifests/ra2.json')) {
        return {
          ok: true,
          json: async () => ({
            schema: 'ra2.edition.v1',
            edition: 'ra2',
            boot_pack: 'packs/ra2_boot.pack',
            boot_pack_blake3: 'a'.repeat(64),
            entries: {},
          }),
        };
      }
      if (String(url).endsWith('packs/ra2_boot.pack')) {
        return {
          ok: true,
          arrayBuffer: async () => packBytes.buffer.slice(packBytes.byteOffset, packBytes.byteOffset + packBytes.byteLength),
        };
      }
      if (String(url).endsWith('/manifests/yr.json')) {
        return {
          ok: true,
          json: async () => ({
            schema: 'ra2.edition.v1',
            edition: 'yr',
            entries: {
              'rulesmd.ini': {
                logical_path: 'rulesmd.ini',
                blake3: 'b'.repeat(64),
                sha256: rawBlobSha,
                codec: 'raw',
              },
            },
          }),
        };
      }
      if (String(url).endsWith(`/cas/${'b'.repeat(64)}`)) {
        return {
          ok: true,
          arrayBuffer: async () => rawBlob.buffer.slice(rawBlob.byteOffset, rawBlob.byteOffset + rawBlob.byteLength),
        };
      }
      return { ok: false, status: 404 };
    },
  };
  sandbox.globalThis = sandbox;
  sandbox.window = sandbox;
  vm.createContext(sandbox);
  vm.runInContext(loaderSrc, sandbox);

  // 1. Verify RA2PACK1 pure-JS parser decodes both raw (codec=0) and Zstd RLE (codec=1)
  const parsed = sandbox.RaEngine.parseRa2Pack(packBytes);
  assert.equal(parsed.length, 2);
  assert.equal(parsed[0].logicalPath, 'rules.ini');
  assert.equal(Buffer.from(parsed[0].rawBytes).toString('utf8'), '[General]\nName=PackTest\n');
  assert.equal(parsed[1].logicalPath, 'unittem.pal');
  assert.equal(parsed[1].rawBytes.length, 768);
  assert.equal(parsed[1].rawBytes[0], 0x2a);
  assert.equal(parsed[1].rawBytes[767], 0x2a);

  // 2. Wire real Wasm instance into runtime to verify JS fallback mount & optional cameo detection
  const mod = await getCompiledModule();
  const inst = await WebAssembly.instantiate(mod, {});
  const rt = sandbox.RaEngine.runtime;
  rt.exports = inst.exports;
  rt.memory = inst.exports.memory;
  rt.exports.ra_init(0, 320, 200);
  rt.assetBaseUrl = 'http://127.0.0.1:18770';

  // Mount RA2 via boot_pack (works whether ra_vfs_mount_bundle is exported or via JS fallback!)
  const resRa2 = await sandbox.RaEngine.mountEdition('ra2');
  assert.equal(resRa2.edition, 'ra2');
  assert.equal(resRa2.mountedViaBootPack, true);
  assert.equal(resRa2.bootPackEntries, 2);
  assert.equal(resRa2.deltaFetched, 1);

  // Second mount of identical boot_pack_blake3 hits CasStore cache with zero extra pack fetch
  const resRa2Cached = await sandbox.RaEngine.mountEdition('ra2');
  assert.equal(resRa2Cached.cacheHits, 1);
  assert.equal(resRa2Cached.deltaFetched, 0);

  // Mount YR via ra2.edition.v1 `entries` object map (resolving ../cas/<blake3>)
  const resYr = await sandbox.RaEngine.mountEdition('yr');
  assert.equal(resYr.edition, 'yr');
  assert.equal(resYr.mountedViaBootPack, false);
  assert.equal(resYr.deltaFetched, 1);
  assert.ok(fetchLog.some((u) => u.endsWith(`/cas/${'b'.repeat(64)}`)));

  // 3. Verify optional `ra_cameo_rgba_ptr` bridge graceful absence + active rendering & caching
  if (typeof rt.exports.ra_cameo_rgba_ptr !== 'function') {
    assert.equal(sandbox.RaEngine.getCameoDataUrl('MTNK'), null);
  }
  const origExports = rt.exports;
  let cameoCalls = 0;
  const fakePtr = origExports.ra_alloc(60 * 48 * 4);
  rt.exports = Object.assign(Object.create(null), origExports, {
    ra_cameo_rgba_ptr: () => {
      cameoCalls += 1;
      return fakePtr;
    },
    ra_cameo_width: () => 60,
    ra_cameo_height: () => 48,
  });
  const url1 = sandbox.RaEngine.getCameoDataUrl('MTNK');
  const url2 = sandbox.RaEngine.getCameoDataUrl('MTNK');
  assert.equal(url1, 'data:image/png;base64,iVBORw0KGgo=');
  assert.equal(url2, url1);
  assert.equal(cameoCalls, 1, 'getCameoDataUrl must cache per edition:id');
  origExports.ra_dealloc(fakePtr, 60 * 48 * 4);
  rt.exports = origExports;

  // 4. Verify native `ra_vfs_mount_bundle` fast-path invocation when exported
  let bundleCalls = 0;
  rt.exports = Object.assign(Object.create(null), origExports, {
    ra_vfs_mount_bundle: (_ptr, len) => {
      bundleCalls += 1;
      assert.equal(len, packBytes.byteLength);
      return 42;
    },
  });
  assert.equal(sandbox.RaEngine.mountBootBundle(packBytes), 42);
  assert.equal(bundleCalls, 1);
  rt.exports = origExports;
});

test('mapContainCoords compensates letterbox/pillarbox/exact-match containers with 0-pixel error', () => {
  const loaderPath = path.join(REPO_ROOT, 'web', 'ra_loader.js');
  const loaderSrc = fs.readFileSync(loaderPath, 'utf8');

  const listeners = new Map();
  const sandbox = {
    console,
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    TextEncoder,
    TextDecoder,
    URL,
    URLSearchParams,
    performance,
    window: {},
    module: { exports: {} },
    addEventListener: (type, fn) => {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
  };
  sandbox.globalThis = sandbox;
  sandbox.window = sandbox;
  vm.createContext(sandbox);
  vm.runInContext(loaderSrc, sandbox);

  const { mapContainCoords, computeOptimalViewportSize } = sandbox.RaEngine;
  assert.equal(typeof mapContainCoords, 'function');
  assert.equal(typeof computeOptimalViewportSize, 'function');

  // 1. Exact reported bug case: letterboxed 744x882 container holding 960x540 canvas (~231.75px top/bottom bars)
  const letterboxRect = { left: 0, top: 0, width: 744, height: 882 };
  const centerLb = mapContainCoords(letterboxRect, 960, 540, 372, 441);
  assert.equal(centerLb.drawLeft, 0);
  assert.equal(centerLb.drawWidth, 744);
  assert.equal(centerLb.drawHeight, 418.5);
  assert.equal(centerLb.drawTop, 231.75);
  assert.equal(centerLb.x, 480);
  assert.equal(centerLb.y, 270);
  assert.equal(centerLb.inBounds, true);

  // Round-trip grid check across the entire active battlefield image: 0-pixel error!
  for (const px of [0, 120, 240, 480, 720, 959]) {
    for (const py of [0, 60, 135, 270, 405, 539]) {
      const clientX = centerLb.drawLeft + (px / 960) * centerLb.drawWidth;
      const clientY = centerLb.drawTop + (py / 540) * centerLb.drawHeight;
      const res = mapContainCoords(letterboxRect, 960, 540, clientX, clientY);
      assert.equal(res.x, px, `letterbox X mismatch for (${px}, ${py})`);
      assert.equal(res.y, py, `letterbox Y mismatch for (${px}, ${py})`);
      assert.equal(res.inBounds, true);
    }
  }

  // Clicks inside the top and bottom black bars report inBounds=false and clamp cleanly to [0, 539]
  const topBar = mapContainCoords(letterboxRect, 960, 540, 372, 100);
  assert.equal(topBar.inBounds, false);
  assert.equal(topBar.x, 480);
  assert.equal(topBar.y, 0);

  const bottomBar = mapContainCoords(letterboxRect, 960, 540, 372, 800);
  assert.equal(bottomBar.inBounds, false);
  assert.equal(bottomBar.x, 480);
  assert.equal(bottomBar.y, 539);

  // Non-zero container origin (e.g. below top telemetry bar) preserves exact offset compensation
  const offsetLb = mapContainCoords({ left: 120, top: 42, width: 744, height: 882 }, 960, 540, 120 + 186, 42 + 231.75 + 418.5 * 0.25);
  assert.equal(offsetLb.drawLeft, 120);
  assert.equal(offsetLb.drawTop, 273.75);
  assert.equal(offsetLb.x, 240);
  assert.equal(offsetLb.y, 135);
  assert.equal(offsetLb.inBounds, true);

  // 2. Pillarboxed 1600x540 container holding 960x540 canvas (320px left/right bars)
  const pillarRect = { left: 10, top: 20, width: 1600, height: 540 };
  const pillarCenter = mapContainCoords(pillarRect, 960, 540, 810, 290);
  assert.equal(pillarCenter.drawLeft, 330);
  assert.equal(pillarCenter.drawTop, 20);
  assert.equal(pillarCenter.drawWidth, 960);
  assert.equal(pillarCenter.drawHeight, 540);
  assert.equal(pillarCenter.x, 480);
  assert.equal(pillarCenter.y, 270);
  assert.equal(pillarCenter.inBounds, true);

  const pillarLeftBar = mapContainCoords(pillarRect, 960, 540, 100, 290);
  assert.equal(pillarLeftBar.inBounds, false);
  assert.equal(pillarLeftBar.x, 0);
  assert.equal(pillarLeftBar.y, 270);

  const pillarRightBar = mapContainCoords(pillarRect, 960, 540, 1500, 290);
  assert.equal(pillarRightBar.inBounds, false);
  assert.equal(pillarRightBar.x, 959);
  assert.equal(pillarRightBar.y, 270);

  // 3. Exact-match 960x540 container (0 bars)
  const exactRect = { left: 0, top: 42, width: 960, height: 540 };
  const exactPt = mapContainCoords(exactRect, 960, 540, 321, 42 + 198);
  assert.equal(exactPt.drawLeft, 0);
  assert.equal(exactPt.drawTop, 42);
  assert.equal(exactPt.drawWidth, 960);
  assert.equal(exactPt.drawHeight, 540);
  assert.equal(exactPt.x, 321);
  assert.equal(exactPt.y, 198);
  assert.equal(exactPt.inBounds, true);

  // 4. Optimal viewport resolution sizing (even-aligned, clamped [640..1600] x [360..1080])
  assert.deepEqual(Object.assign({}, computeOptimalViewportSize(1432, 899)), { width: 1432, height: 900 });
  assert.deepEqual(Object.assign({}, computeOptimalViewportSize(2400, 1200)), { width: 1600, height: 800 });
  assert.deepEqual(Object.assign({}, computeOptimalViewportSize(400, 300)), { width: 640, height: 480 });

  // 5. Default keybind preset is conflict-free WASD camera (`grid`), forwarding keydown/keyup & blur release
  const rt = sandbox.RaEngine.runtime;
  assert.equal(rt.keybindPreset.id, 'grid');
  assert.equal(rt.keybindPreset.attackMove, 'KeyQ');
  assert.equal(rt.keybindPreset.deploy, 'KeyF');
  assert.equal(rt.keybindPreset.stop, 'KeyX');

  const keyEvents = [];
  const pointerEvents = [];
  rt.exports = {
    ra_input_key: (code, pressed, mods) => keyEvents.push([code, pressed, mods]),
    ra_input_pointer: (kind, btn, x, y, mods) => pointerEvents.push([kind, btn, x, y, mods]),
    ra_ui_command: () => 1,
    ra_render_rgba: () => 0,
    ra_framebuffer_len: () => 0,
    ra_state_json_len: () => 0,
    ra_state_json_ptr: () => 0,
  };
  rt._bindKeyboardInput();

  // Hold 'W' (87) and 'S' (83) -> forwarded to Wasm without hijacking S for Stop; blur releases both + resets mask
  for (const fn of listeners.get('keydown')) {
    fn({ code: 'KeyW', keyCode: 87, preventDefault() {} });
    fn({ code: 'KeyS', keyCode: 83, preventDefault() {} });
    fn({ code: 'Escape', keyCode: 27, preventDefault() {} });
  }
  for (const fn of listeners.get('keyup')) {
    fn({ code: 'KeyW', keyCode: 87 });
  }
  for (const fn of listeners.get('blur')) {
    fn({});
  }
  assert.deepEqual(keyEvents, [
    [87, 1, 0],
    [83, 1, 0],
    [27, 1, 0],
    [87, 0, 0],
    [83, 0, 0],
    [0, 0, 0],
  ]);

  // Canvas pointer binding ignores letterbox pointerdown and forwards hover (buttons === 0)
  const canvasListeners = new Map();
  const fakeCanvas = {
    width: 960,
    height: 540,
    getBoundingClientRect: () => letterboxRect,
    addEventListener: (type, fn) => canvasListeners.set(type, fn),
  };
  rt.lastState = { placement_active: true };
  rt._bindCanvasInput(fakeCanvas);
  // Black bar right-click must NOT fire
  canvasListeners.get('pointerdown')({ button: 2, clientX: 372, clientY: 100 });
  assert.equal(pointerEvents.length, 0);
  // Active battlefield hover (buttons === 0) forwards immediately during placement_active
  canvasListeners.get('pointermove')({ button: 0, buttons: 0, clientX: 372, clientY: 441 });
  assert.deepEqual(pointerEvents, [[0, 0, 480, 270, 0]]);
});
