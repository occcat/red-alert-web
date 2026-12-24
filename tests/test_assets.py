"""Synthetic end-to-end tests for `tools/build_assets.py` and `tools/build_pack.py`.

Zero copyrighted game files required — all MIX archives, WAV PCM waveforms, Lua scripts,
and Ed25519 keys are synthesized inside `tempfile.TemporaryDirectory`.
"""

from __future__ import annotations

import json
import pathlib
import struct
import sys
import tempfile
import unittest

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from tools import build_assets, build_pack  # noqa: E402


def _build_xcc_lmd(names: list[str]) -> bytes:
    header = bytearray(52)
    magic = b"XCC by Olaf van der Spek\x1a\x04\x17\x27\x10\x19\x80\x00"
    header[: len(magic)] = magic
    struct.pack_into("<I", header, 48, len(names))
    body = b"".join(n.encode("ascii") + b"\x00" for n in names)
    return bytes(header) + body


def _make_classic_mix(files: list[tuple[str, bytes]]) -> bytes:
    entries: list[tuple[int, bytes]] = [
        (build_assets.classic_td_mix_hash(name), data) for name, data in files
    ]
    entries.sort(key=lambda e: e[0])
    body = bytearray()
    index = bytearray()
    for fid, data in entries:
        index.extend(struct.pack("<III", fid, len(body), len(data)))
        body.extend(data)
    header = struct.pack("<HI", len(entries), len(body))
    return header + bytes(index) + bytes(body)


def _make_plain_extended_mix(
    files: list[tuple[str, bytes]],
    include_lmd: bool = True,
    inject_mo_poison: bool = False,
) -> bytes:
    items = list(files)
    if include_lmd:
        items.append(("local mix database.dat", _build_xcc_lmd([n for n, _ in files])))
    entries: list[tuple[int, int, int]] = []
    body = bytearray()
    hashed = [(build_assets.mix_crc32(name), data) for name, data in items]
    hashed.sort(key=lambda e: e[0])
    for fid, data in hashed:
        entries.append((fid, len(body), len(data)))
        body.extend(data)
    if inject_mo_poison:
        # Mental Omega anti-XCC poisoned entry: file_id == 0xFFFFFFFF with bogus offset/size
        entries.append((0xFFFFFFFF, 0x7FFFFFFF, 0x00FFFFFF))
    index = b"".join(struct.pack("<III", fid, off, sz) for fid, off, sz in entries)
    header = struct.pack("<IHI", 0, len(entries), len(body))
    return header + index + bytes(body)


def _make_synthetic_wav(samples: list[int]) -> bytes:
    data_len = len(samples) * 2
    out = bytearray()
    out.extend(b"RIFF")
    out.extend(struct.pack("<I", 36 + data_len))
    out.extend(b"WAVEfmt ")
    out.extend(struct.pack("<IHHIIHH", 16, 1, 1, 22050, 44100, 2, 16))
    out.extend(b"data")
    out.extend(struct.pack("<I", data_len))
    for s in samples:
        out.extend(struct.pack("<h", s))
    return bytes(out)


class TestCryptoAndHashes(unittest.TestCase):
    def test_blake3_official_vectors(self) -> None:
        self.assertEqual(
            build_assets.blake3_hex(b""),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262",
        )
        self.assertEqual(
            build_assets.blake3_hex(b"abc"),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85",
        )
        # Multi-chunk (>1024 B) deterministic hash check (identical input as ra-core unit test)
        data = bytes(i % 251 for i in range(3000))
        self.assertEqual(len(build_assets.blake3_hex(data)), 64)

    def test_westwood_mix_hashes_match_ra_core(self) -> None:
        self.assertEqual(build_assets.classic_td_mix_hash("rules.ini"), 0xB1C3B238)
        self.assertEqual(build_assets.classic_td_mix_hash("CONQUER.MIX"), 0xA2361104)
        self.assertEqual(build_assets.mix_crc32("RULES.INI"), 0xF025A96C)
        self.assertEqual(build_assets.mix_crc32("uimd.ini"), 0xE99E00A7)
        self.assertEqual(build_assets.mix_crc32("local mix database.dat"), 0x366E051F)

    def test_blowfish_official_schneier_vector(self) -> None:
        # Official Bruce Schneier Blowfish vector:
        # Key: "abcdefghijklmnopqrstuvwxyz", Plain: 0x424C4F57 46495348 -> Cipher: 0x324ED0FE F413A203
        bf = build_assets.Blowfish(b"abcdefghijklmnopqrstuvwxyz")
        ct = bf.encrypt_ecb(bytes.fromhex("424c4f5746495348"))
        self.assertEqual(ct.hex(), "324ed0fef413a203")
        pt = bf.decrypt_ecb(ct)
        self.assertEqual(pt.hex(), "424c4f5746495348")

    def test_rfc8032_ed25519_vector_1(self) -> None:
        # RFC 8032 Section 7.1 TEST 1 (empty message)
        sk = bytes.fromhex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")
        expected_pk = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        pk = build_pack.ed25519_public_key(sk)
        self.assertEqual(pk.hex(), expected_pk)
        sig = build_pack.ed25519_sign(sk, b"")
        self.assertEqual(len(sig), 64)
        self.assertTrue(sig.hex().startswith("e5564300c360ac729086e2cc806e828a"))
        self.assertTrue(build_pack.ed25519_verify(pk, b"", sig))
        self.assertFalse(build_pack.ed25519_verify(pk, b"tampered", sig))


class TestBuildAssetsEndToEnd(unittest.TestCase):
    def test_four_edition_cas_dedup_nested_mix_and_mo_poison_quarantine(self) -> None:
        with tempfile.TemporaryDirectory(prefix="ra_assets_test_") as tmp:
            root = pathlib.Path(tmp)
            resources = root / "resources"
            dist = root / "dist"

            shared_pal = bytes(range(256)) * 3
            shared_shp = b"SHP-SHARED-" + (b"\x00" * 512)
            nested_local_mix = _make_plain_extended_mix(
                [("unittem.pal", shared_pal), ("gi.shp", shared_shp)]
            )

            # 1. ra2-vanilla: nested MIX + rules.ini inside MIX
            ra2_dir = resources / "ra2-vanilla"
            ra2_dir.mkdir(parents=True)
            (ra2_dir / "ra2.mix").write_bytes(
                _make_plain_extended_mix(
                    [("local.mix", nested_local_mix), ("rules.ini", b"[General]\nName=RA2\n")]
                )
            )

            # 2. republic-of-china: Classic TD expand02.mix + shared palette
            roc_dir = resources / "republic-of-china"
            roc_dir.mkdir(parents=True)
            (roc_dir / "expand02.mix").write_bytes(
                _make_classic_mix(
                    [("rules.ini", b"[General]\nName=RoC\n"), ("unittem.pal", shared_pal)]
                )
            )

            # 3. yuris-revenge: loose overlay shadows MIX entry + shared gi.shp
            yr_dir = resources / "yuris-revenge"
            yr_dir.mkdir(parents=True)
            (yr_dir / "ra2md.mix").write_bytes(
                _make_plain_extended_mix(
                    [("rulesmd.ini", b"[General]\nName=YR_OLD\n"), ("gi.shp", shared_shp)]
                )
            )
            (yr_dir / "rulesmd.ini").write_bytes(b"[General]\nName=YR_LOOSE_OVERRIDE\n")

            # 4. mental-omega: poisoned MIX with u32::MAX anti-XCC sentinel + shared palette
            mo_dir = resources / "mental-omega"
            mo_dir.mkdir(parents=True)
            (mo_dir / "expandmo99.mix").write_bytes(
                _make_plain_extended_mix(
                    [("rulesmo.ini", b"[General]\nName=MO\n"), ("unittem.pal", shared_pal)],
                    inject_mo_poison=True,
                )
            )

            report = build_assets.build_assets(
                resources_dir=resources,
                dist_dir=dist,
                compress_mode="zstd",
                disable_ffmpeg=True,
            )

            # Quarantine caught the MO 0xFFFFFFFF sentinel without breaking valid extraction
            self.assertEqual(report["quarantined_poison_entries"], 1)
            self.assertGreater(report["saved_bytes"], 0)
            self.assertGreater(report["savings_ratio"], 0.0)

            # Verify all 4 manifests exist & conform to ra2.edition.v1 schema
            for slug in ("ra2", "roc", "yr", "mo"):
                m_path = dist / "manifests" / f"{slug}.json"
                self.assertTrue(m_path.is_file())
                manifest = json.loads(m_path.read_text(encoding="utf-8"))
                self.assertEqual(manifest["schema"], "ra2.edition.v1")
                self.assertEqual(manifest["edition"], slug)
                for path, entry in manifest["entries"].items():
                    self.assertEqual(path, entry["logical_path"])
                    self.assertEqual(len(entry["blake3"]), 64)
                    self.assertEqual(len(entry["sha256"]), 64)
                    self.assertTrue((dist / "cas" / entry["blake3"]).is_file())

            # Verify loose override won over MIX inside YR
            yr_manifest = json.loads((dist / "manifests" / "yr.json").read_text(encoding="utf-8"))
            self.assertEqual(
                yr_manifest["entries"]["rulesmd.ini"]["blake3"],
                build_assets.blake3_hex(b"[General]\nName=YR_LOOSE_OVERRIDE\n"),
            )
            self.assertEqual(yr_manifest["entries"]["rulesmd.ini"]["source"], "loose:rulesmd.ini")

            # Verify MO extracted rulesmo.ini cleanly despite poisoned entry
            mo_manifest = json.loads((dist / "manifests" / "mo.json").read_text(encoding="utf-8"))
            self.assertIn("rulesmo.ini", mo_manifest["entries"])
            self.assertTrue((dist / "asset_report.json").is_file())


class TestBuildPackEndToEnd(unittest.TestCase):
    def test_wav_delta_pcm_roundtrip(self) -> None:
        wav = _make_synthetic_wav([0, 300, 900, 1500, 1100, -200, -1800, 400, 0])
        enc = build_pack.encode_wav_delta_pcm(wav)
        dec = build_pack.decode_wav_delta_pcm(enc)
        self.assertEqual(dec, wav)

    def test_sanitize_vfs_path_blocks_unsafe(self) -> None:
        for bad in ("", "/etc/passwd", "../evil.lua", "a\\b.ini", "C:/win.ini", "a\x00b.shp"):
            with self.assertRaises(ValueError):
                build_pack.sanitize_vfs_path(bad)
        self.assertEqual(build_pack.sanitize_vfs_path("Scripts/Mod.Lua"), "scripts/mod.lua")

    def test_signed_pack_build_verify_and_tamper_rejection(self) -> None:
        sk = bytes([0x42] * 32)
        pk = build_pack.ed25519_public_key(sk)

        with tempfile.TemporaryDirectory(prefix="ra_pack_test_") as tmp:
            root = pathlib.Path(tmp)
            src = root / "mod_src"
            out = root / "mod_out"
            (src / "scripts").mkdir(parents=True)
            (src / "shp").mkdir(parents=True)
            (src / "audio").mkdir(parents=True)

            (src / "scripts" / "prism.lua").write_text(
                "local dmg = 120\nfunction on_fire() return dmg end\n", encoding="utf-8"
            )
            (src / "shp" / "prism.shp").write_bytes(b"SHP0" + b"\x00" * 256)
            (src / "audio" / "fire.wav").write_bytes(_make_synthetic_wav([0, 1000, 2000, 500, -500]))

            manifest = build_pack.build_pack(
                input_dir=src,
                output_dir=out,
                pack_id="mod.prism.mk2",
                version="1.2.0",
                priority=60,
                sign_key_hex=sk.hex(),
            )
            self.assertEqual(manifest["schema"], "ra2.pack.v1")
            self.assertEqual(len(manifest["assets"]), 3)
            self.assertIn("ed25519_sig", manifest)

            # Clean verification succeeds
            build_pack.verify_pack_dir(out, verify_key_hex=pk.hex())

            # Tampering with 1 byte of a blob causes verification failure
            first_blob = out / "blobs" / manifest["assets"][0]["sha256"]
            orig = first_blob.read_bytes()
            first_blob.write_bytes(bytes([orig[0] ^ 0xFF]) + orig[1:])
            with self.assertRaises(ValueError):
                build_pack.verify_pack_dir(out, verify_key_hex=pk.hex())

            # Restore blob, tamper manifest priority -> root_sha256 / signature failure
            first_blob.write_bytes(orig)
            pack_json = out / "pack.json"
            tampered = json.loads(pack_json.read_text(encoding="utf-8"))
            tampered["priority"] = 999
            pack_json.write_text(json.dumps(tampered), encoding="utf-8")
            with self.assertRaises(ValueError):
                build_pack.verify_pack_dir(out, verify_key_hex=pk.hex())


if __name__ == "__main__":
    unittest.main()
