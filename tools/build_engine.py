#!/usr/bin/env python3
"""Pure-Rust cross-platform build orchestrator for Red Alert Web (Wasm, QA, and 64-bit Desktop)."""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

from console import use_utf8_output

ROOT = Path(__file__).resolve().parents[1]
WASM_TARGET = "wasm32-unknown-unknown"
WASM_OPT_FLAGS = [
    "-Oz",
    "--enable-bulk-memory",
    "--enable-sign-ext",
    "--enable-mutable-globals",
    "--enable-nontrapping-float-to-int",
]

QA_CJS_TEMPLATE = r"""'use strict';
// Auto-generated pure-Rust headless QA Wasm loader (CommonJS, zero dependencies).
const fs = require('node:fs');
const path = require('node:path');

const compiledCache = new Map();

async function createModule(opts = {}) {
  const wasmPath = opts.wasmPath || path.join(__dirname, 'ra_qa.wasm');
  let compiled;
  if (opts.wasmBinary) {
    compiled = await WebAssembly.compile(opts.wasmBinary);
  } else {
    compiled = compiledCache.get(wasmPath);
    if (!compiled) {
      compiled = await WebAssembly.compile(fs.readFileSync(wasmPath));
      compiledCache.set(wasmPath, compiled);
    }
  }
  const importObject = opts.importObject || {
    env: {
      js_now_ms() { return performance.now(); },
      js_log(_level, _ptr, _len) {},
    },
  };
  const instance = await WebAssembly.instantiate(compiled, importObject);
  return {
    exports: instance.exports,
    memory: instance.exports.memory,
  };
}

createModule.createModule = createModule;
module.exports = createModule;
"""


def cargo_target_dir() -> Path:
    env_dir = os.environ.get("CARGO_TARGET_DIR")
    if env_dir:
        return Path(env_dir)
    return ROOT / "target"


def run_cmd(cmd: list[str], cwd: Path = ROOT) -> None:
    print("+", " ".join(str(c) for c in cmd), flush=True)
    subprocess.run(cmd, cwd=str(cwd), check=True)


def ensure_cargo() -> str:
    cargo = shutil.which("cargo")
    if not cargo:
        sys.exit("找不到 cargo，请先安装 Rust 工具链并添加 wasm32-unknown-unknown 目标。")
    return cargo


def maybe_wasm_opt(wasm_path: Path, enable_opt: bool) -> None:
    if not enable_opt:
        return
    wasm_opt = shutil.which("wasm-opt")
    if not wasm_opt:
        print("[INFO] wasm-opt not found in PATH; skipping binaryen size pass.", flush=True)
        return
    tmp_out = wasm_path.with_suffix(".opt.wasm")
    run_cmd([wasm_opt, *WASM_OPT_FLAGS, str(wasm_path), "-o", str(tmp_out)])
    tmp_out.replace(wasm_path)


def build_web(cargo: str, release: bool, use_wasm_opt: bool, dist_dir: Path) -> None:
    cmd = [cargo, "build", "-p", "ra-wasm", "--target", WASM_TARGET]
    if release:
        cmd.append("--release")
    run_cmd(cmd)

    profile = "release" if release else "debug"
    wasm_src = cargo_target_dir() / WASM_TARGET / profile / "ra_wasm.wasm"
    if not wasm_src.is_file():
        sys.exit(f"未找到编译产物 {wasm_src}")

    dist_dir.mkdir(parents=True, exist_ok=True)
    wasm_dst = dist_dir / "ra_web.wasm"
    shutil.copyfile(wasm_src, wasm_dst)
    maybe_wasm_opt(wasm_dst, release and use_wasm_opt)

    copied_web = []
    web_dir = ROOT / "web"
    for filename in ("index.html", "ra_loader.js", "online.js"):
        src = web_dir / filename
        if src.is_file():
            shutil.copyfile(src, dist_dir / filename)
            copied_web.append(filename)

    extra = f" + {', '.join(copied_web)}" if copied_web else " (web/ shell not yet present)"
    print(f"[WEB] ra_web.wasm ({wasm_dst.stat().st_size / 1024:.1f} KiB){extra}", flush=True)


def build_qa(cargo: str, release: bool, use_wasm_opt: bool, qa_dir: Path) -> None:
    cmd = [cargo, "build", "-p", "ra-wasm", "--target", WASM_TARGET, "--features", "qa"]
    if release:
        cmd.append("--release")
    run_cmd(cmd)

    profile = "release" if release else "debug"
    wasm_src = cargo_target_dir() / WASM_TARGET / profile / "ra_wasm.wasm"
    if not wasm_src.is_file():
        sys.exit(f"未找到 QA 编译产物 {wasm_src}")

    qa_dir.mkdir(parents=True, exist_ok=True)
    qa_wasm = qa_dir / "ra_qa.wasm"
    shutil.copyfile(wasm_src, qa_wasm)
    maybe_wasm_opt(qa_wasm, release and use_wasm_opt)
    (qa_dir / "qa.cjs").write_text(QA_CJS_TEMPLATE, encoding="utf-8")
    print(f"[QA] {qa_wasm} ({qa_wasm.stat().st_size / 1024:.1f} KiB) + qa.cjs", flush=True)


def build_desktop(cargo: str, release: bool, check_only: bool, with_gui: bool) -> None:
    subcmd = "check" if check_only else "build"
    cmd = [cargo, subcmd, "-p", "ra-desktop"]
    if with_gui:
        cmd.extend(["--features", "gui"])
    if release:
        cmd.append("--release")
    run_cmd(cmd)
    label = "DESKTOP-CHECK" if check_only else "DESKTOP"
    mode = "gui" if with_gui else "headless"
    print(f"[{label}] ra-desktop ({'release' if release else 'debug'}, {mode}) OK", flush=True)


def main(argv: list[str] | None = None) -> None:
    use_utf8_output()
    t0 = time.monotonic()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--release",
        action="store_true",
        help="Build optimized release binaries (default unless --debug).",
    )
    parser.add_argument(
        "--debug",
        action="store_true",
        help="Build fast unoptimized debug binaries.",
    )
    parser.add_argument(
        "--no-wasm-opt",
        action="store_true",
        help="Skip optional binaryen wasm-opt -Oz optimization pass.",
    )
    parser.add_argument(
        "--no-web",
        action="store_true",
        help="Skip building Web dist/ra_web.wasm artifacts.",
    )
    parser.add_argument(
        "--qa",
        action="store_true",
        help="Build headless QA Wasm + CommonJS shim into target/qa/.",
    )
    parser.add_argument(
        "--desktop",
        action="store_true",
        help="Build 64-bit native ra-desktop binary.",
    )
    parser.add_argument(
        "--desktop-check",
        action="store_true",
        help="Run cargo check on 64-bit native ra-desktop.",
    )
    parser.add_argument(
        "--desktop-gui",
        action="store_true",
        help="Enable optional winit/wgpu/cpal/notify gui feature for ra-desktop.",
    )
    parser.add_argument(
        "--dist",
        type=Path,
        default=ROOT / "dist",
        help="Output directory for Web artifacts.",
    )
    parser.add_argument(
        "--qa-dir",
        type=Path,
        default=None,
        help="Output directory for QA artifacts (defaults to <CARGO_TARGET_DIR>/qa).",
    )
    args = parser.parse_args(argv)

    release = True if args.release else (not args.debug)
    qa_dir = args.qa_dir if args.qa_dir is not None else (cargo_target_dir() / "qa")

    cargo = ensure_cargo()
    if not (ROOT / "Cargo.toml").is_file():
        sys.exit("未找到工作区 Cargo.toml，请在纯 Rust 引擎工作区根目录运行。")

    if not args.no_web:
        build_web(cargo, release=release, use_wasm_opt=not args.no_wasm_opt, dist_dir=args.dist)
    if args.qa:
        build_qa(cargo, release=release, use_wasm_opt=not args.no_wasm_opt, qa_dir=qa_dir)
    if args.desktop:
        build_desktop(cargo, release=release, check_only=False, with_gui=args.desktop_gui)
    elif args.desktop_check:
        build_desktop(cargo, release=release, check_only=True, with_gui=args.desktop_gui)

    print(f"[DONE] Built in {time.monotonic() - t0:.2f}s", flush=True)


if __name__ == "__main__":
    main()
