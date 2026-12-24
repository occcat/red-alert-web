#!/usr/bin/env python3
"""Ed25519-signed remote mod/asset pack builder for Red Alert Web (`ra2.pack.v1`).

Packages custom Lua scripts, SHP/VXL sprites/voxels, WAV audio (1st-order Delta-PCM + Zstd),
and INI overlays into `<output_dir>/pack.json` and `<output_dir>/blobs/<sha256>`, using
canonical `root_sha256` and RFC 8032 Ed25519 signatures matching `crates/ra-cas`.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import secrets
import struct
import zlib
from typing import Any

try:
    from tools.build_assets import blake3_hex, compress_zstd_pure
    from tools.console import use_utf8_output
except ImportError:
    from build_assets import blake3_hex, compress_zstd_pure
    from console import use_utf8_output

try:
    import zstandard as zstd  # type: ignore
except ImportError:
    zstd = None

PACK_MANIFEST_SCHEMA = "ra2.pack.v1"

# =============================================================================
# Zero-dependency pure-Python RFC 8032 Ed25519 (Curve25519 twisted Edwards)
# =============================================================================

_ED_P = 2**255 - 19
_ED_L = 2**252 + 27742317777372353535851937790883648493
_ED_D = (-121665 * pow(121666, _ED_P - 2, _ED_P)) % _ED_P
_ED_I = pow(2, (_ED_P - 1) // 4, _ED_P)


def _ed_xrecover(y: int) -> int:
    xx = (y * y - 1) * pow(_ED_D * y * y + 1, _ED_P - 2, _ED_P) % _ED_P
    x = pow(xx, (_ED_P + 3) // 8, _ED_P)
    if (x * x - xx) % _ED_P != 0:
        x = (x * _ED_I) % _ED_P
    if x % 2 != 0:
        x = _ED_P - x
    return x


_ED_BY = (4 * pow(5, _ED_P - 2, _ED_P)) % _ED_P
_ED_BX = _ed_xrecover(_ED_BY)
_ED_B = (_ED_BX % _ED_P, _ED_BY % _ED_P, 1, (_ED_BX * _ED_BY) % _ED_P)
_ED_NEUTRAL = (0, 1, 1, 0)


def _ed_point_add(p1: tuple[int, int, int, int], p2: tuple[int, int, int, int]) -> tuple[int, int, int, int]:
    x1, y1, z1, t1 = p1
    x2, y2, z2, t2 = p2
    a = ((y1 - x1) * (y2 - x2)) % _ED_P
    b = ((y1 + x1) * (y2 + x2)) % _ED_P
    c = (2 * _ED_D * t1 * t2) % _ED_P
    d = (2 * z1 * z2) % _ED_P
    e = (b - a) % _ED_P
    f = (d - c) % _ED_P
    g = (d + c) % _ED_P
    h = (b + a) % _ED_P
    return ((e * f) % _ED_P, (g * h) % _ED_P, (f * g) % _ED_P, (e * h) % _ED_P)


def _ed_point_mul(s: int, pt: tuple[int, int, int, int]) -> tuple[int, int, int, int]:
    q = _ED_NEUTRAL
    while s > 0:
        if s & 1:
            q = _ed_point_add(q, pt)
        pt = _ed_point_add(pt, pt)
        s >>= 1
    return q


def _ed_encode_point(pt: tuple[int, int, int, int]) -> bytes:
    x, y, z, _ = pt
    zi = pow(z, _ED_P - 2, _ED_P)
    x = (x * zi) % _ED_P
    y = (y * zi) % _ED_P
    enc = y | ((x & 1) << 255)
    return enc.to_bytes(32, "little")


def _ed_decode_point(data: bytes) -> tuple[int, int, int, int] | None:
    if len(data) != 32:
        return None
    y = int.from_bytes(data, "little")
    sign = (y >> 255) & 1
    y &= (1 << 255) - 1
    if y >= _ED_P:
        return None
    xx = (y * y - 1) * pow(_ED_D * y * y + 1, _ED_P - 2, _ED_P) % _ED_P
    x = pow(xx, (_ED_P + 3) // 8, _ED_P)
    if (x * x - xx) % _ED_P != 0:
        x = (x * _ED_I) % _ED_P
        if (x * x - xx) % _ED_P != 0:
            return None
    if x == 0 and sign == 1:
        return None
    if (x & 1) != sign:
        x = _ED_P - x
    return (x, y, 1, (x * y) % _ED_P)


def _ed_clamp_scalar(prefix32: bytes) -> int:
    a = bytearray(prefix32)
    a[0] &= 248
    a[31] &= 127
    a[31] |= 64
    return int.from_bytes(a, "little")


def ed25519_public_key(secret_key: bytes) -> bytes:
    """Derives the 32-byte RFC 8032 Ed25519 public key from a 32-byte seed."""
    if len(secret_key) != 32:
        raise ValueError("Ed25519 secret key seed must be 32 bytes")
    h = hashlib.sha512(secret_key).digest()
    a = _ed_clamp_scalar(h[:32])
    return _ed_encode_point(_ed_point_mul(a, _ED_B))


def ed25519_sign(secret_key: bytes, message: bytes) -> bytes:
    """Signs `message` with a 32-byte RFC 8032 Ed25519 secret key seed (64-byte signature)."""
    if len(secret_key) != 32:
        raise ValueError("Ed25519 secret key seed must be 32 bytes")
    h = hashlib.sha512(secret_key).digest()
    a = _ed_clamp_scalar(h[:32])
    prefix = h[32:]
    pk = _ed_encode_point(_ed_point_mul(a, _ED_B))

    r = int.from_bytes(hashlib.sha512(prefix + message).digest(), "little") % _ED_L
    r_enc = _ed_encode_point(_ed_point_mul(r, _ED_B))
    k = int.from_bytes(hashlib.sha512(r_enc + pk + message).digest(), "little") % _ED_L
    s = (r + k * a) % _ED_L
    return r_enc + s.to_bytes(32, "little")


def ed25519_verify(public_key: bytes, message: bytes, signature: bytes) -> bool:
    """Verifies a 64-byte RFC 8032 Ed25519 signature against `public_key` and `message`."""
    if len(public_key) != 32 or len(signature) != 64:
        return False
    a_pt = _ed_decode_point(public_key)
    r_pt = _ed_decode_point(signature[:32])
    s = int.from_bytes(signature[32:], "little")
    if a_pt is None or r_pt is None or s >= _ED_L:
        return False
    k = int.from_bytes(hashlib.sha512(signature[:32] + public_key + message).digest(), "little") % _ED_L
    lhs = _ed_point_mul(s, _ED_B)
    rhs = _ed_point_add(r_pt, _ed_point_mul(k, a_pt))
    return _ed_encode_point(lhs) == _ed_encode_point(rhs)


# =============================================================================
# Layer-1 Path Guard, WAV Delta-PCM, and Pack Manifest Builder (`ra2.pack.v1`)
# =============================================================================

def sanitize_vfs_path(raw: str) -> str:
    """Strict POSIX path sanitizer matching `ra_core::sanitize_vfs_path`."""
    if not raw:
        raise ValueError("VFS path must not be empty")
    if raw.startswith("/"):
        raise ValueError(f"absolute path rejected: {raw!r}")
    if "\\" in raw:
        raise ValueError(f"backslash rejected: {raw!r}")
    if ":" in raw:
        raise ValueError(f"drive prefix rejected: {raw!r}")
    if any(ord(c) < 0x20 or ord(c) == 0x7F for c in raw):
        raise ValueError(f"control character rejected: {raw!r}")

    segs: list[str] = []
    for seg in raw.split("/"):
        if not seg or seg in (".", ".."):
            raise ValueError(f"traversal or empty segment rejected: {raw!r}")
        segs.append(seg.lower())
    return "/".join(segs)


def encode_wav_delta_pcm(wav: bytes) -> bytes:
    """Lossless 1st-order WAV Delta-PCM matching `ra_formats::audio::encode_wav_delta_pcm`."""
    if len(wav) < 44 or wav[:4] != b"RIFF" or wav[8:12] != b"WAVE":
        return wav
    buf = bytearray(wav)
    off = 12
    bits = 16
    while off + 8 <= len(buf):
        cid = bytes(buf[off : off + 4])
        size = struct.unpack_from("<I", buf, off + 4)[0]
        off += 8
        end = min(off + size, len(buf))
        if cid == b"fmt " and end - off >= 16:
            bits = struct.unpack_from("<H", buf, off + 14)[0]
        elif cid == b"data":
            if bits == 16:
                prev = 0
                for p in range(off, end - 1, 2):
                    v = struct.unpack_from("<h", buf, p)[0]
                    d = ((v - prev + 0x8000) & 0xFFFF) - 0x8000
                    prev = v
                    struct.pack_into("<h", buf, p, d)
            elif bits == 8:
                prev = 0
                for p in range(off, end):
                    v = buf[p]
                    buf[p] = (v - prev) & 0xFF
                    prev = v
            break
        off = end + (size & 1)
    return bytes(buf)


def decode_wav_delta_pcm(wav: bytes) -> bytes:
    """Inverse 1st-order WAV Delta-PCM matching `ra_formats::audio::decode_wav_delta_pcm`."""
    if len(wav) < 44 or wav[:4] != b"RIFF" or wav[8:12] != b"WAVE":
        return wav
    buf = bytearray(wav)
    off = 12
    bits = 16
    while off + 8 <= len(buf):
        cid = bytes(buf[off : off + 4])
        size = struct.unpack_from("<I", buf, off + 4)[0]
        off += 8
        end = min(off + size, len(buf))
        if cid == b"fmt " and end - off >= 16:
            bits = struct.unpack_from("<H", buf, off + 14)[0]
        elif cid == b"data":
            if bits == 16:
                acc = 0
                for p in range(off, end - 1, 2):
                    d = struct.unpack_from("<h", buf, p)[0]
                    acc = ((acc + d + 0x8000) & 0xFFFF) - 0x8000
                    struct.pack_into("<h", buf, p, acc)
            elif bits == 8:
                acc = 0
                for p in range(off, end):
                    acc = (acc + buf[p]) & 0xFF
                    buf[p] = acc
            break
        off = end + (size & 1)
    return bytes(buf)


def _zstd_compress(raw: bytes) -> bytes:
    if zstd is not None:
        return zstd.ZstdCompressor(level=6).compress(raw)
    return compress_zstd_pure(raw)


def encode_pack_asset(
    logical_path: str,
    raw: bytes,
    force_codec: str | None = None,
) -> tuple[str, bytes, int]:
    """Encodes a pack asset into `(codec, wire_bytes, raw_bytes_cap)` matching `ra-cas`."""
    if force_codec == "raw":
        codec = "lua" if logical_path.endswith(".lua") else "raw"
        return codec, raw, len(raw)
    if force_codec == "zlib":
        if logical_path.endswith(".lua"):
            return "lua", raw, len(raw)
        return "zlib", zlib.compress(raw, level=9), len(raw)

    if logical_path.endswith(".lua"):
        return "lua", raw, len(raw)
    if logical_path.endswith(".shp"):
        return "zstd_shp", _zstd_compress(raw), len(raw)
    if logical_path.endswith(".vxl"):
        return "zstd_vxl", _zstd_compress(raw), len(raw)
    if logical_path.endswith(".wav"):
        dpcm = encode_wav_delta_pcm(raw)
        return "dpcm_zstd_wav", _zstd_compress(dpcm), len(dpcm)
    return "zstd", _zstd_compress(raw), len(raw)


def compute_root_sha256(
    pack_id: str,
    version: str,
    priority: int,
    assets: list[dict[str, Any]],
    schema: str = PACK_MANIFEST_SCHEMA,
) -> str:
    """Computes canonical `root_sha256` matching `ra_cas::PackManifest::compute_root_sha256`."""
    h = hashlib.sha256()
    h.update(f"{schema}\n{pack_id}\n{version}\n{priority}\n".encode("utf-8"))
    rows: list[tuple[str, str]] = []
    seen: set[str] = set()
    for a in assets:
        clean = sanitize_vfs_path(a["logical_path"])
        if clean in seen:
            raise ValueError(f"duplicate logical_path {clean!r}")
        seen.add(clean)
        row = (
            f"{clean}|{a['codec']}|{a['sha256'].lower()}|"
            f"{a['compressed_bytes']}|{a['raw_bytes']}\n"
        )
        rows.append((clean, row))
    rows.sort(key=lambda item: item[0])
    for _, row in rows:
        h.update(row.encode("utf-8"))
    return h.hexdigest()


def build_pack(
    input_dir: pathlib.Path,
    output_dir: pathlib.Path,
    pack_id: str,
    version: str = "1.0.0",
    priority: int = 50,
    sign_key_hex: str | None = None,
    force_codec: str | None = None,
) -> dict[str, Any]:
    """Packages `input_dir` into `<output_dir>/pack.json` and `<output_dir>/blobs/<sha256>`."""
    if not pack_id.strip():
        raise ValueError("pack_id must not be empty")
    blobs_dir = output_dir / "blobs"
    blobs_dir.mkdir(parents=True, exist_ok=True)

    assets: list[dict[str, Any]] = []
    files = sorted(p for p in input_dir.rglob("*") if p.is_file() and not p.name.startswith("."))
    for fp in files:
        rel = fp.relative_to(input_dir).as_posix()
        logical_path = sanitize_vfs_path(rel)
        raw = fp.read_bytes()
        codec, wire, raw_cap = encode_pack_asset(logical_path, raw, force_codec=force_codec)
        wire_sha = hashlib.sha256(wire).hexdigest()
        wire_b3 = blake3_hex(wire)
        raw_sha = hashlib.sha256(raw).hexdigest()
        (blobs_dir / wire_sha).write_bytes(wire)
        assets.append(
            {
                "logical_path": logical_path,
                "codec": codec,
                "sha256": wire_sha,
                "blake3": wire_b3,
                "raw_sha256": raw_sha,
                "compressed_bytes": len(wire),
                "raw_bytes": raw_cap,
            }
        )

    assets.sort(key=lambda e: e["logical_path"])
    root_sha = compute_root_sha256(pack_id, version, priority, assets)
    manifest: dict[str, Any] = {
        "schema": PACK_MANIFEST_SCHEMA,
        "pack_id": pack_id,
        "version": version,
        "priority": priority,
        "assets": assets,
        "root_sha256": root_sha,
    }
    if sign_key_hex is not None:
        sk = bytes.fromhex(sign_key_hex)
        sig = ed25519_sign(sk, root_sha.encode("ascii"))
        manifest["ed25519_sig"] = sig.hex()

    (output_dir / "pack.json").write_text(
        json.dumps(manifest, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    return manifest


def verify_pack_dir(pack_dir: pathlib.Path, verify_key_hex: str | None = None) -> None:
    """Verifies `pack.json` schema, paths, `root_sha256`, Ed25519 signature, and every blob."""
    manifest_path = pack_dir / "pack.json"
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if manifest.get("schema") != PACK_MANIFEST_SCHEMA:
        raise ValueError(f"invalid schema: {manifest.get('schema')!r}")

    computed = compute_root_sha256(
        manifest["pack_id"],
        manifest["version"],
        int(manifest["priority"]),
        manifest["assets"],
        schema=manifest["schema"],
    )
    expected_root = str(manifest.get("root_sha256", "")).lower()
    if computed != expected_root:
        raise ValueError(f"root_sha256 mismatch: expected {expected_root}, got {computed}")

    if verify_key_hex is not None:
        sig_hex = manifest.get("ed25519_sig")
        if not sig_hex:
            raise ValueError("missing ed25519_sig")
        pk = bytes.fromhex(verify_key_hex)
        sig = bytes.fromhex(sig_hex)
        if not ed25519_verify(pk, computed.encode("ascii"), sig):
            raise ValueError("Ed25519 signature verification failed")

    blobs_dir = pack_dir / "blobs"
    for entry in manifest["assets"]:
        sanitize_vfs_path(entry["logical_path"])
        blob_path = blobs_dir / entry["sha256"]
        if not blob_path.is_file():
            raise ValueError(f"missing blob {entry['sha256']} for {entry['logical_path']}")
        wire = blob_path.read_bytes()
        if hashlib.sha256(wire).hexdigest() != entry["sha256"].lower():
            raise ValueError(f"blob sha256 mismatch for {entry['logical_path']}")
        if "blake3" in entry and blake3_hex(wire) != entry["blake3"].lower():
            raise ValueError(f"blob blake3 mismatch for {entry['logical_path']}")


def main(argv: list[str] | None = None) -> int:
    use_utf8_output()
    parser = argparse.ArgumentParser(
        description="Build or verify an Ed25519-signed Red Alert Web mod/asset pack (`ra2.pack.v1`)."
    )
    parser.add_argument("--gen-key", action="store_true", help="Generate a new Ed25519 keypair (hex) and exit")
    parser.add_argument("input_dir", nargs="?", type=pathlib.Path, help="Source mod directory (or pack dir with --verify-only)")
    parser.add_argument("output_dir", nargs="?", type=pathlib.Path, help="Destination pack directory")
    parser.add_argument("--pack-id", default="", help="Unique pack identifier, e.g. mod.apocalypse.v1")
    parser.add_argument("--version", default="1.0.0", help="Pack version string")
    parser.add_argument("--priority", type=int, default=50, help="VFS overlay priority (default: 50)")
    parser.add_argument("--sign-key-hex", default=None, help="32-byte Ed25519 private key seed (64 hex chars)")
    parser.add_argument("--verify-key-hex", default=None, help="32-byte Ed25519 public key (64 hex chars)")
    parser.add_argument("--codec", choices=("auto", "zlib", "raw"), default="auto", help="Override asset codec")
    parser.add_argument("--verify-only", action="store_true", help="Verify an existing pack directory")
    args = parser.parse_args(argv)

    if args.gen_key:
        seed = secrets.token_bytes(32)
        pk = ed25519_public_key(seed)
        print(json.dumps({"secret_key_hex": seed.hex(), "public_key_hex": pk.hex()}, indent=2))
        return 0

    if args.verify_only:
        if args.input_dir is None:
            parser.error("--verify-only requires input_dir pointing to the built pack directory")
        verify_pack_dir(args.input_dir, verify_key_hex=args.verify_key_hex)
        print(f"[build_pack] verified {args.input_dir / 'pack.json'} OK")
        return 0

    if args.input_dir is None or args.output_dir is None or not args.pack_id:
        parser.error("building a pack requires input_dir, output_dir, and --pack-id")

    force = None if args.codec == "auto" else args.codec
    manifest = build_pack(
        input_dir=args.input_dir,
        output_dir=args.output_dir,
        pack_id=args.pack_id,
        version=args.version,
        priority=args.priority,
        sign_key_hex=args.sign_key_hex,
        force_codec=force,
    )
    if args.verify_key_hex:
        verify_pack_dir(args.output_dir, verify_key_hex=args.verify_key_hex)
    print(
        f"[build_pack] pack_id={manifest['pack_id']} assets={len(manifest['assets'])} "
        f"root_sha256={manifest['root_sha256'][:16]}... signed={'ed25519_sig' in manifest}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
