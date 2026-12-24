"""Unit tests for M9a authentic asset packager upgrades in `tools/build_assets.py`.

Covers:
- Precomputed global MIX filename hash table & expanded Westwood/YR/MO sub-MIX dictionary
- Two-pass INI + `audio.idx` dynamic filename harvester (including NewTheater swaps & TileSets)
- Westwood MIX precedence order (`ra2.mix` < `expand02.mix` < `ra2md.mix` < `expandmo99.mix` < loose)
- Pure-Python `audio.idx` + `audio.bag` & IMA ADPCM WAV (`tag=0x11`) -> 16-bit PCM WAV extraction
- `RA2PACK1` binary boot bundle encoding/decoding (Raw + RFC 8878 Zstd RLE/Raw)
- `--boot-only` CLI mode, manifest `boot_pack` metadata, and curated boot bundle selection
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

from tools import build_assets  # noqa: E402


def _make_plain_mix(files: list[tuple[str, bytes]], include_lmd: bool = False) -> bytes:
    items = list(files)
    if include_lmd:
        header = bytearray(52)
        magic = b"XCC by Olaf van der Spek\x1a\x04\x17\x27\x10\x19\x80\x00"
        header[: len(magic)] = magic
        struct.pack_into("<I", header, 48, len(files))
        lmd = bytes(header) + b"".join(n.encode("ascii") + b"\x00" for n, _ in files)
        items.append(("local mix database.dat", lmd))
    hashed = sorted(((build_assets.mix_crc32(n), d) for n, d in items), key=lambda x: x[0])
    body = bytearray()
    index = bytearray()
    for fid, data in hashed:
        index.extend(struct.pack("<III", fid, len(body), len(data)))
        body.extend(data)
    return struct.pack("<IHI", 0, len(hashed), len(body)) + bytes(index) + bytes(body)


def _make_synthetic_audio_idx_bag(clips: list[tuple[str, int, int, bytes]]) -> tuple[bytes, bytes]:
    """Builds a valid Westwood `"GABA"` v2 `audio.idx` + `audio.bag` pair."""
    idx = bytearray(b"GABA")
    idx.extend(struct.pack("<II", 2, len(clips)))
    bag = bytearray()
    for name, sample_rate, flags, payload in clips:
        offset = len(bag)
        bag.extend(payload)
        name_b = name.encode("ascii")[:16].ljust(16, b"\x00")
        chunk_size = 512 if (flags & 0x08) else 0
        idx.extend(name_b)
        idx.extend(struct.pack("<IIIII", offset, len(payload), sample_rate, flags, chunk_size))
    return bytes(idx), bytes(bag)


def _make_synthetic_ima_adpcm_block(block_size: int = 512) -> bytes:
    out = bytearray()
    out.extend(struct.pack("<hBB", 0, 12, 0))
    for i in range(block_size - 4):
        lo = (i & 3)
        hi = (((i + 1) & 3) | 8) << 4
        out.append(lo | hi)
    return bytes(out)


def _make_ima_adpcm_wav(sample_rate: int = 22050, blocks: int = 2, block_align: int = 512) -> bytes:
    data = b"".join(_make_synthetic_ima_adpcm_block(block_align) for _ in range(blocks))
    fmt_body = struct.pack("<HHIIHHHH", 0x0011, 1, sample_rate, sample_rate // 2, block_align, 4, 2, 1017)
    riff_size = 4 + (8 + len(fmt_body)) + (8 + len(data))
    return (
        b"RIFF"
        + struct.pack("<I", riff_size)
        + b"WAVE"
        + b"fmt "
        + struct.pack("<I", len(fmt_body))
        + fmt_body
        + b"data"
        + struct.pack("<I", len(data))
        + data
    )


class TestAuthenticAssetPackager(unittest.TestCase):
    def test_precomputed_hash_table_and_expanded_submix_names(self) -> None:
        id_map = build_assets._BASE_MIX_ID_MAP
        for expected in (
            "isotemmd.mix",
            "isosnomd.mix",
            "cameomd.mix",
            "conqmd.mix",
            "expandmo99.mix",
            "ecache01.mix",
            "sidec03md.mix",
            "temperatmo.ini",
            "desertmd.ini",
            "isotem.pal",
            "unittem.pal",
            "cameo.pal",
            "anim.pal",
            "modunititem.pal",
            "stringtable00.csf",
            "stringtable11.csf",
        ):
            self.assertEqual(
                id_map.get(build_assets.mix_crc32(expected)),
                expected,
                f"precomputed hash table missing {expected}",
            )

    def test_two_pass_ini_filename_harvester_resolves_unknown_mix_entries(self) -> None:
        rules_ini = (
            b"[BuildingTypes]\n0=GACNST\n1=GAPOWR\n"
            b"[InfantryTypes]\n0=E1\n"
            b"[VehicleTypes]\n0=MTNK\n"
            b"[MTNK]\nImage=GTNK\nTechLevel=2\n"
            b"[E1]\nImage=GI\nTechLevel=1\n"
            b"[GACNST]\nTechLevel=1\n"
            b"[GAPOWR]\nTechLevel=1\n"
        )
        art_ini = (
            b"[GACNST]\nNewTheater=yes\nActiveAnim=GACNST_A\nBuildup=GACNSTMK\n"
            b"[GAPOWR]\nCameo=POWRICON\nNewTheater=yes\n"
            b"[GI]\nCameoPCX=giicon.pcx\n"
            b"[GTNK]\nVoxel=yes\nCameo=GTNKICON\n"
        )
        temperat_ini = b"[TileSet0001]\nFileName=clear\nTilesInSet=4\n"

        # Notice include_lmd=False -> every non-core asset is initially unknown_<8hex>.bin!
        mix_bytes = _make_plain_mix(
            [
                ("rules.ini", rules_ini),
                ("art.ini", art_ini),
                ("temperat.ini", temperat_ini),
                ("ggcnst.shp", b"SHP-GGCNST"),
                ("ggcnst_a.shp", b"SHP-GGCNST-A"),
                ("gacnstmk.shp", b"SHP-GACNSTMK"),
                ("gi.shp", b"SHP-GI"),
                ("giicon.pcx", b"PCX-GI-ICON"),
                ("gtnk.vxl", b"VXL-GTNK"),
                ("gtnk.hva", b"HVA-GTNK"),
                ("gtnktur.vxl", b"VXL-GTNKTUR"),
                ("gtnkbarl.vxl", b"VXL-GTNKBARL"),
                ("gtnkicon.shp", b"SHP-GTNKICON"),
                ("powricon.shp", b"SHP-POWRICON"),
                ("clear01.tem", b"TMP-CLEAR01"),
                ("tib01.tem", b"SHP-TIB01"),
            ],
            include_lmd=False,
        )

        with tempfile.TemporaryDirectory(prefix="ra_harvest_test_") as tmp:
            ed_dir = pathlib.Path(tmp) / "ra2-vanilla"
            ed_dir.mkdir()
            (ed_dir / "ra2.mix").write_bytes(mix_bytes)
            assets, poison = build_assets.scan_edition_directory(ed_dir, edition_slug="ra2")
            self.assertEqual(poison, 0)
            unresolved = [k for k in assets if k.startswith("unknown_")]
            self.assertEqual(unresolved, [], f"expected zero unresolved entries, got {unresolved}")
            for expected in (
                "ggcnst.shp",
                "ggcnst_a.shp",
                "gacnstmk.shp",
                "gi.shp",
                "giicon.pcx",
                "gtnk.vxl",
                "gtnk.hva",
                "gtnktur.vxl",
                "gtnkbarl.vxl",
                "gtnkicon.shp",
                "powricon.shp",
                "clear01.tem",
                "tib01.tem",
            ):
                self.assertIn(expected, assets)

    def test_mix_priority_order_expansion_overrides_base(self) -> None:
        with tempfile.TemporaryDirectory(prefix="ra_prio_test_") as tmp:
            ed_dir = pathlib.Path(tmp) / "mental-omega"
            ed_dir.mkdir()
            # Base ra2.mix has LMD, higher-priority expandmo99.mix does NOT have LMD!
            (ed_dir / "ra2.mix").write_bytes(
                _make_plain_mix([("rules.ini", b"[General]\nV=BASE\n"), ("gi.shp", b"BASE_GI")], include_lmd=True)
            )
            (ed_dir / "expandmo99.mix").write_bytes(
                _make_plain_mix([("rules.ini", b"[General]\nV=MO99\n"), ("gi.shp", b"MO99_GI")], include_lmd=False)
            )
            assets, _ = build_assets.scan_edition_directory(ed_dir, edition_slug="mo")
            self.assertEqual(assets["rules.ini"][0], b"[General]\nV=MO99\n")
            self.assertEqual(assets["gi.shp"][0], b"MO99_GI")

    def test_audio_idx_bag_and_ima_adpcm_wav_extraction(self) -> None:
        adpcm_block = _make_synthetic_ima_adpcm_block(512) * 2
        pcm_raw = struct.pack("<16h", *([1000, -1000] * 8))
        idx_bytes, bag_bytes = _make_synthetic_audio_idx_bag(
            [
                ("uplace", 22050, 0x0C, adpcm_block),  # mono IMA ADPCM
                ("igisea", 22050, 0x06, pcm_raw),      # mono 16-bit PCM
                ("igimoa", 22050, 0x0C, adpcm_block),
                ("vgriatta", 22050, 0x0C, adpcm_block),
                ("gexp01a", 22050, 0x0C, adpcm_block),
            ]
        )
        eva_ini = (
            b"[EVA_BattleControlOnline]\nAllied=ceva120\n"
            b"[EVA_UnitReady]\nAllied=ceva062\n"
            b"[EVA_ConstructionComplete]\nAllied=ceva048\n"
        )
        sound_ini = (
            b"[PlaceBuilding]\nSounds=uplace\n"
            b"[GISelect]\nSounds=$igisea\n"
            b"[GIMove]\nSounds=$igimoa\n"
            b"[GrizzlyTankAttack]\nSounds=vgriatta\n"
            b"[BuildingDie]\nSounds=gexp01a\n"
        )
        ima_wav = _make_ima_adpcm_wav(22050, blocks=2)
        mix_bytes = _make_plain_mix(
            [
                ("eva.ini", eva_ini),
                ("sound.ini", sound_ini),
                ("audio.idx", idx_bytes),
                ("audio.bag", bag_bytes),
                ("ceva120.wav", ima_wav),
                ("ceva062.wav", ima_wav),
                ("ceva048.wav", ima_wav),
            ],
            include_lmd=False,
        )

        with tempfile.TemporaryDirectory(prefix="ra_audio_test_") as tmp:
            ed_dir = pathlib.Path(tmp) / "ra2-vanilla"
            ed_dir.mkdir()
            (ed_dir / "ra2.mix").write_bytes(mix_bytes)
            assets, _ = build_assets.scan_edition_directory(ed_dir, edition_slug="ra2")
            for wav_path in (
                "audio/eva_online.wav",
                "audio/eva_unit_ready.wav",
                "audio/eva_construction.wav",
                "audio/click.wav",
                "audio/select.wav",
                "audio/move.wav",
                "audio/cannon.wav",
                "audio/explode.wav",
            ):
                self.assertIn(wav_path, assets, f"missing extracted clip {wav_path}")
                wav = assets[wav_path][0]
                self.assertEqual(wav[:4], b"RIFF")
                self.assertEqual(wav[8:12], b"WAVE")
                tag, ch, sr, _br, _align, bps = struct.unpack_from("<HHIIHH", wav, 20)
                self.assertEqual(tag, 1, f"{wav_path} must be decoded to uncompressed PCM tag=1")
                self.assertEqual(ch, 1)
                self.assertEqual(sr, 22050)
                self.assertEqual(bps, 16)
                self.assertGreater(len(wav), 44)

    def test_ra2pack1_binary_encoding_roundtrip(self) -> None:
        entries = [
            ("rules.ini", b"[General]\nName=RA2\n"),
            ("ggcnst.shp", b"SHP0" + (b"\x00" * 512) + b"TAIL"),
            ("unittem.pal", bytes(range(256)) * 3),
        ]
        packed = build_assets.build_ra2pack_bundle(entries, compress_mode="zstd")
        self.assertEqual(packed[:8], b"RA2PACK1")
        self.assertEqual(struct.unpack_from("<I", packed, 8)[0], 3)

        decoded = build_assets.parse_ra2pack_bundle(packed)
        self.assertEqual(len(decoded), 3)
        by_path = {p: (codec, raw) for p, codec, raw in decoded}
        self.assertEqual(by_path["rules.ini"][1], entries[0][1])
        self.assertEqual(by_path["ggcnst.shp"][1], entries[1][1])
        self.assertEqual(by_path["ggcnst.shp"][0], 1, "zero-padded SHP should compress with Zstd RLE")
        self.assertEqual(by_path["unittem.pal"][1], entries[2][1])

    def test_boot_only_cli_and_manifest_contract(self) -> None:
        with tempfile.TemporaryDirectory(prefix="ra_boot_only_test_") as tmp:
            root = pathlib.Path(tmp)
            resources = root / "resources"
            dist = root / "dist"

            pal = bytes(range(256)) * 3
            ra2_dir = resources / "ra2-vanilla"
            ra2_dir.mkdir(parents=True)
            (ra2_dir / "ra2.mix").write_bytes(
                _make_plain_mix(
                    [
                        ("rules.ini", b"[BuildingTypes]\n0=GACNST\n[VehicleTypes]\n0=MTNK\n[MTNK]\nImage=GTNK\nTechLevel=1\n"),
                        ("art.ini", b"[GACNST]\nNewTheater=yes\n[GTNK]\nVoxel=yes\nCameo=GTNKICON\n"),
                        ("unittem.pal", pal),
                        ("isotem.pal", pal),
                        ("cameo.pal", pal),
                        ("ggcnst.shp", b"SHP" + b"\x00" * 128),
                        ("gtnk.vxl", b"VXL" + b"\x00" * 128),
                        ("gtnkicon.shp", b"ICO" + b"\x00" * 64),
                        ("clear01.tem", b"TMP" + b"\x00" * 64),
                        ("tib01.tem", b"TIB" + b"\x00" * 64),
                        ("ra2.csf", b" FSC" + b"\x00" * 32),
                    ],
                    include_lmd=False,
                )
            )
            # Ensure empty directories exist for other editions so report tracks all 4
            for d in ("republic-of-china", "yuris-revenge", "mental-omega"):
                (resources / d).mkdir(parents=True)

            rc = build_assets.main(
                [
                    "--resources",
                    str(resources),
                    "--dist",
                    str(dist),
                    "--boot-only",
                ]
            )
            self.assertEqual(rc, 0)
            self.assertFalse((dist / "cas").exists(), "--boot-only must skip dist/cas/")

            ra2_pack = dist / "packs" / "ra2_boot.pack"
            self.assertTrue(ra2_pack.is_file())
            parsed = build_assets.parse_ra2pack_bundle(ra2_pack.read_bytes())
            packed_paths = {p for p, _, _ in parsed}
            for must_have in (
                "rules.ini",
                "art.ini",
                "unittem.pal",
                "isotem.pal",
                "cameo.pal",
                "ggcnst.shp",
                "gtnk.vxl",
                "gtnkicon.shp",
                "clear01.tem",
                "tib01.tem",
                "ra2.csf",
            ):
                self.assertIn(must_have, packed_paths)

            manifest = json.loads((dist / "manifests" / "ra2.json").read_text(encoding="utf-8"))
            self.assertEqual(manifest["schema"], "ra2.edition.v1")
            self.assertEqual(manifest["boot_pack"], "packs/ra2_boot.pack")
            self.assertEqual(manifest["boot_pack_blake3"], build_assets.blake3_hex(ra2_pack.read_bytes()))
            self.assertEqual(manifest["boot_pack_entries"], len(parsed))
            self.assertIn("ggcnst.shp", manifest["entries"])

            report = json.loads((dist / "asset_report.json").read_text(encoding="utf-8"))
            self.assertTrue(report["boot_only"])
            self.assertEqual(len(report["editions"]), 4)


if __name__ == "__main__":
    unittest.main()
