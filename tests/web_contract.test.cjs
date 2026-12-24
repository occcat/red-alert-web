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
  ]) {
    assert.ok(indexHtml.includes(token), `web/index.html missing expected token: ${token}`);
  }
});
