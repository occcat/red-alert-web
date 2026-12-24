#!/usr/bin/env python3
"""Four-edition incremental CAS asset packager for Red Alert Web.

Scans `resources/` (or `RA_RESOURCES` / `--resources`) across:
- `ra2-vanilla`       -> `ra2` (v1.006)
- `republic-of-china` -> `roc` (v1.00)
- `yuris-revenge`     -> `yr`  (v1.001)
- `mental-omega`      -> `mo`  (v3.3.6)

Unpacks Classic TD, Extended Plain, and Extended Encrypted `.MIX` archives (with XCC LMD
filename recovery, recursive nested `.MIX` inspection, and mandatory Mental Omega `0xFFFFFFFF`
anti-XCC poisoned entry quarantine) plus loose file overlays into deduplicated content-addressed
blobs (`dist/cas/<blake3>`), optionally transcoding audio/FMV via offline FFmpeg, and emits
`dist/manifests/{ra2,roc,yr,mo}.json` (schema `ra2.edition.v1`) plus `dist/asset_report.json`.
"""

from __future__ import annotations

import argparse
import array
import hashlib
import json
import os
import pathlib
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from dataclasses import dataclass
from typing import Any

try:
    import blake3 as _native_blake3  # type: ignore
except ImportError:
    _native_blake3 = None

try:
    from tools.console import use_utf8_output
except ImportError:
    from console import use_utf8_output

try:
    import zstandard as zstd  # type: ignore
except ImportError:
    zstd = None

try:
    import imageio_ffmpeg  # type: ignore
except ImportError:
    imageio_ffmpeg = None

EDITION_MANIFEST_SCHEMA = "ra2.edition.v1"
RA2PACK_MAGIC = b"RA2PACK1"
DEFAULT_BOOT_MAX_RAW_BYTES = 28 * 1024 * 1024

EDITIONS: list[dict[str, Any]] = [
    {
        "slug": "ra2",
        "dir_name": "ra2-vanilla",
        "version": "1.006",
        "fallback_chain": ["ra2"],
    },
    {
        "slug": "roc",
        "dir_name": "republic-of-china",
        "version": "1.00",
        "fallback_chain": ["roc", "ra2"],
    },
    {
        "slug": "yr",
        "dir_name": "yuris-revenge",
        "version": "1.001",
        "fallback_chain": ["yr", "ra2"],
    },
    {
        "slug": "mo",
        "dir_name": "mental-omega",
        "version": "3.3.6",
        "fallback_chain": ["mo", "yr", "ra2"],
    },
]


def _build_known_ra2_filenames() -> tuple[str, ...]:
    names: list[str] = [
        "local mix database.dat",
        "pubkey.key",
        "mouse.sha",
        "mouse.shp",
        "grfxtxt.shp",
        "credits.txt",
        "creditsmd.txt",
        "modcd.ini",
        # Core INIs across RA2 / RoC / YR / MO
        "rules.ini",
        "rulesmd.ini",
        "rulesmo.ini",
        "art.ini",
        "artmd.ini",
        "artmo.ini",
        "sound.ini",
        "soundmd.ini",
        "soundmo.ini",
        "theme.ini",
        "thememd.ini",
        "thememo.ini",
        "ai.ini",
        "aimd.ini",
        "aimo.ini",
        "eva.ini",
        "evamd.ini",
        "evamo.ini",
        "battle.ini",
        "battlemd.ini",
        "battlemo.ini",
        "ui.ini",
        "uimd.ini",
        "uimo.ini",
        "keyboard.ini",
        "keyboardmd.ini",
        "mpmodes.ini",
        "mpmodesmd.ini",
        "mpmodesmo.ini",
        "mpmaps.ini",
        "mpmapsmd.ini",
        "ra2.ini",
        "ra2md.ini",
        "ra2mo.ini",
        # Stringtables
        "ra2.csf",
        "ra2md.csf",
        "ra2mo.csf",
        # Audio bags & indices
        "audio.idx",
        "audio.bag",
        "audiomd.idx",
        "audiomd.bag",
        # All Westwood / YR / MO sub-MIX archives
        "ra2.mix",
        "ra2md.mix",
        "language.mix",
        "langmd.mix",
        "local.mix",
        "localmd.mix",
        "conquer.mix",
        "conqmd.mix",
        "cache.mix",
        "cachemd.mix",
        "cameo.mix",
        "cameomd.mix",
        "audio.mix",
        "audiomd.mix",
        "generic.mix",
        "genermd.mix",
        "isogen.mix",
        "isogenmd.mix",
        "isotem.mix",
        "isotemp.mix",
        "isotemmd.mix",
        "isotempmd.mix",
        "isosno.mix",
        "isosnow.mix",
        "isosnomd.mix",
        "isosnowmd.mix",
        "isourb.mix",
        "isourbmd.mix",
        "isoubn.mix",
        "isoubnmd.mix",
        "isodes.mix",
        "isodesmd.mix",
        "isolun.mix",
        "isolunmd.mix",
        "tem.mix",
        "temperat.mix",
        "tempmd.mix",
        "temperatmd.mix",
        "sno.mix",
        "snow.mix",
        "snomd.mix",
        "snowmd.mix",
        "urb.mix",
        "urban.mix",
        "urbmd.mix",
        "urbanmd.mix",
        "ubn.mix",
        "urbann.mix",
        "ubnmd.mix",
        "urbannmd.mix",
        "des.mix",
        "desert.mix",
        "desmd.mix",
        "desertmd.mix",
        "lun.mix",
        "lunar.mix",
        "lunmd.mix",
        "lunarmd.mix",
        "load.mix",
        "loadmd.mix",
        "neutral.mix",
        "ntrlmd.mix",
        "sidec01.mix",
        "sidec02.mix",
        "sidec01md.mix",
        "sidec02md.mix",
        "sidec03md.mix",
        "multi.mix",
        "multimd.mix",
        "multimo.mix",
        "maps01.mix",
        "maps02.mix",
        "mapsmd03.mix",
        "mapsmo03.mix",
        "mov01.mix",
        "mov02.mix",
        "movmd03.mix",
        "movmo03.mix",
        "theme.mix",
        "thememd.mix",
        "thememo.mix",
        "marble.mix",
        "wdt.mix",
        # Palettes
        "isotem.pal",
        "isosno.pal",
        "isourb.pal",
        "isoubn.pal",
        "isodes.pal",
        "isolun.pal",
        "unittem.pal",
        "unitsno.pal",
        "uniturb.pal",
        "unitubn.pal",
        "unitdes.pal",
        "unitlun.pal",
        "temperat.pal",
        "snow.pal",
        "urban.pal",
        "newurban.pal",
        "desert.pal",
        "lunar.pal",
        "cameo.pal",
        "anim.pal",
        "lib.pal",
        "palette.pal",
        "city.pal",
        "mousepal.pal",
        "grfxtxt.pal",
        "sidebar.pal",
        "uibkgd.pal",
        "modunititem.pal",
        # Signature campaign maps
        "all01t.map",
        "sov01t.map",
        "all01umd.map",
        "sov01umd.map",
    ]
    for prefix in (
        "temperat",
        "snow",
        "urban",
        "urbann",
        "newurban",
        "desert",
        "lunar",
        "mapsel",
        "mission",
        "fsbkgd",
    ):
        for suffix in ("", "md", "mo"):
            names.append(f"{prefix}{suffix}.ini")
    for i in range(100):
        names.append(f"stringtable{i:02d}.csf")
    for s in ("", "md", "mo"):
        for i in range(100):
            names.append(f"expand{s}{i:02d}.mix")
        for i in range(30):
            names.append(f"ecache{s}{i:02d}.mix")
    return tuple(dict.fromkeys(names))


KNOWN_RA2_FILENAMES: tuple[str, ...] = _build_known_ra2_filenames()

AUDIO_EXTENSIONS = {".wav", ".aud", ".mp3", ".ogg"}
VIDEO_EXTENSIONS = {".bik", ".vqa"}

# =============================================================================
# Pure-Python BLAKE3-256 (bit-exact parity with crates/ra-core/src/hash.rs)
# =============================================================================

_B3_BLOCK_LEN = 64
_B3_CHUNK_LEN = 1024
_B3_CHUNK_START = 1 << 0
_B3_CHUNK_END = 1 << 1
_B3_PARENT = 1 << 2
_B3_ROOT = 1 << 3
_B3_IV = (
    0x6A09E667,
    0xBB67AE85,
    0x3C6EF372,
    0xA54FF53A,
    0x510E527F,
    0x9B05688C,
    0x1F83D9AB,
    0x5BE0CD19,
)
_B3_PERM = (2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8)
_MASK32 = 0xFFFFFFFF


def _rotr32(v: int, n: int) -> int:
    return ((v >> n) | ((v << (32 - n)) & _MASK32)) & _MASK32


def _b3_g(st: list[int], a: int, b: int, c: int, d: int, mx: int, my: int) -> None:
    st[a] = (st[a] + st[b] + mx) & _MASK32
    st[d] = _rotr32(st[d] ^ st[a], 16)
    st[c] = (st[c] + st[d]) & _MASK32
    st[b] = _rotr32(st[b] ^ st[c], 12)
    st[a] = (st[a] + st[b] + my) & _MASK32
    st[d] = _rotr32(st[d] ^ st[a], 8)
    st[c] = (st[c] + st[d]) & _MASK32
    st[b] = _rotr32(st[b] ^ st[c], 7)


def _b3_compress(
    cv: tuple[int, ...],
    block_words: list[int],
    counter: int,
    block_len: int,
    flags: int,
) -> list[int]:
    st = [
        cv[0],
        cv[1],
        cv[2],
        cv[3],
        cv[4],
        cv[5],
        cv[6],
        cv[7],
        _B3_IV[0],
        _B3_IV[1],
        _B3_IV[2],
        _B3_IV[3],
        counter & _MASK32,
        (counter >> 32) & _MASK32,
        block_len & _MASK32,
        flags & _MASK32,
    ]
    m = list(block_words)
    for r in range(7):
        _b3_g(st, 0, 4, 8, 12, m[0], m[1])
        _b3_g(st, 1, 5, 9, 13, m[2], m[3])
        _b3_g(st, 2, 6, 10, 14, m[4], m[5])
        _b3_g(st, 3, 7, 11, 15, m[6], m[7])
        _b3_g(st, 0, 5, 10, 15, m[8], m[9])
        _b3_g(st, 1, 6, 11, 12, m[10], m[11])
        _b3_g(st, 2, 7, 8, 13, m[12], m[13])
        _b3_g(st, 3, 4, 9, 14, m[14], m[15])
        if r < 6:
            m = [m[i] for i in _B3_PERM]
    for i in range(8):
        st[i] ^= st[i + 8]
        st[i + 8] ^= cv[i]
    return st


def _b3_words(block: bytes) -> list[int]:
    padded = block + b"\x00" * (_B3_BLOCK_LEN - len(block))
    return list(struct.unpack("<16I", padded))


def blake3_256(data: bytes) -> bytes:
    """Computes a standard 32-byte BLAKE3-256 digest matching `ra_core::blake3_256`."""
    if _native_blake3 is not None:
        return _native_blake3.blake3(data).digest()

    cv_stack: list[tuple[int, ...]] = []
    chunk_counter = 0
    pos = 0
    total_len = len(data)

    def chunk_output(chunk: bytes, idx: int) -> tuple[tuple[int, ...], list[int], int, int, int]:
        cv = _B3_IV
        blocks_compressed = 0
        offset = 0
        while len(chunk) - offset > _B3_BLOCK_LEN:
            blk = chunk[offset : offset + _B3_BLOCK_LEN]
            flag = _B3_CHUNK_START if blocks_compressed == 0 else 0
            cv = tuple(_b3_compress(cv, _b3_words(blk), idx, _B3_BLOCK_LEN, flag)[:8])
            blocks_compressed += 1
            offset += _B3_BLOCK_LEN
        tail = chunk[offset:]
        flag = (_B3_CHUNK_START if blocks_compressed == 0 else 0) | _B3_CHUNK_END
        return cv, _b3_words(tail), idx, len(tail), flag

    def parent_cv(left: tuple[int, ...], right: tuple[int, ...]) -> tuple[int, ...]:
        words = list(left) + list(right)
        return tuple(_b3_compress(_B3_IV, words, 0, _B3_BLOCK_LEN, _B3_PARENT)[:8])

    while total_len - pos > _B3_CHUNK_LEN:
        chunk = data[pos : pos + _B3_CHUNK_LEN]
        cv, words, idx, blen, flag = chunk_output(chunk, chunk_counter)
        new_cv = tuple(_b3_compress(cv, words, idx, blen, flag)[:8])
        chunk_counter += 1
        tc = chunk_counter
        while (tc & 1) == 0:
            new_cv = parent_cv(cv_stack.pop(), new_cv)
            tc >>= 1
        cv_stack.append(new_cv)
        pos += _B3_CHUNK_LEN

    cv, words, idx, blen, flag = chunk_output(data[pos:], chunk_counter)
    while cv_stack:
        right_cv = tuple(_b3_compress(cv, words, idx, blen, flag)[:8])
        left_cv = cv_stack.pop()
        cv = _B3_IV
        words = list(left_cv) + list(right_cv)
        idx = 0
        blen = _B3_BLOCK_LEN
        flag = _B3_PARENT

    root_words = _b3_compress(cv, words, idx, blen, flag | _B3_ROOT)[:8]
    return struct.pack("<8I", *root_words)


def blake3_hex(data: bytes) -> str:
    return blake3_256(data).hex()


# =============================================================================
# Westwood MIX hashing, RSA-319, Blowfish ECB, and 3-gen MIX unpacker
# =============================================================================

_WESTWOOD_RSA_MOD = (
    (0x51BCDA086D39FCE4 << 256)
    | (0x565160D651713FA2 << 192)
    | (0xE8AA54FA6682B04A << 128)
    | (0xABDD0E6AF8B0C1E6 << 64)
    | 0xD1FB4F3DAA437F15
)
_WESTWOOD_RSA_EXP = 0x10001

_BF_INIT_P = (
    0x243F6A88, 0x85A308D3, 0x13198A2E, 0x03707344, 0xA4093822, 0x299F31D0,
    0x082EFA98, 0xEC4E6C89, 0x452821E6, 0x38D01377, 0xBE5466CF, 0x34E90C6C,
    0xC0AC29B7, 0xC97C50DD, 0x3F84D5B5, 0xB5470917, 0x9216D5D9, 0x8979FB1B,
)

_BF_INIT_S = (
    (
        0xD1310BA6, 0x98DFB5AC, 0x2FFD72DB, 0xD01ADFB7, 0xB8E1AFED, 0x6A267E96, 0xBA7C9045, 0xF12C7F99,
        0x24A19947, 0xB3916CF7, 0x0801F2E2, 0x858EFC16, 0x636920D8, 0x71574E69, 0xA458FEA3, 0xF4933D7E,
        0x0D95748F, 0x728EB658, 0x718BCD58, 0x82154AEE, 0x7B54A41D, 0xC25A59B5, 0x9C30D539, 0x2AF26013,
        0xC5D1B023, 0x286085F0, 0xCA417918, 0xB8DB38EF, 0x8E79DCB0, 0x603A180E, 0x6C9E0E8B, 0xB01E8A3E,
        0xD71577C1, 0xBD314B27, 0x78AF2FDA, 0x55605C60, 0xE65525F3, 0xAA55AB94, 0x57489862, 0x63E81440,
        0x55CA396A, 0x2AAB10B6, 0xB4CC5C34, 0x1141E8CE, 0xA15486AF, 0x7C72E993, 0xB3EE1411, 0x636FBC2A,
        0x2BA9C55D, 0x741831F6, 0xCE5C3E16, 0x9B87931E, 0xAFD6BA33, 0x6C24CF5C, 0x7A325381, 0x28958677,
        0x3B8F4898, 0x6B4BB9AF, 0xC4BFE81B, 0x66282193, 0x61D809CC, 0xFB21A991, 0x487CAC60, 0x5DEC8032,
        0xEF845D5D, 0xE98575B1, 0xDC262302, 0xEB651B88, 0x23893E81, 0xD396ACC5, 0x0F6D6FF3, 0x83F44239,
        0x2E0B4482, 0xA4842004, 0x69C8F04A, 0x9E1F9B5E, 0x21C66842, 0xF6E96C9A, 0x670C9C61, 0xABD388F0,
        0x6A51A0D2, 0xD8542F68, 0x960FA728, 0xAB5133A3, 0x6EEF0B6C, 0x137A3BE4, 0xBA3BF050, 0x7EFB2A98,
        0xA1F1651D, 0x39AF0176, 0x66CA593E, 0x82430E88, 0x8CEE8619, 0x456F9FB4, 0x7D84A5C3, 0x3B8B5EBE,
        0xE06F75D8, 0x85C12073, 0x401A449F, 0x56C16AA6, 0x4ED3AA62, 0x363F7706, 0x1BFEDF72, 0x429B023D,
        0x37D0D724, 0xD00A1248, 0xDB0FEAD3, 0x49F1C09B, 0x075372C9, 0x80991B7B, 0x25D479D8, 0xF6E8DEF7,
        0xE3FE501A, 0xB6794C3B, 0x976CE0BD, 0x04C006BA, 0xC1A94FB6, 0x409F60C4, 0x5E5C9EC2, 0x196A2463,
        0x68FB6FAF, 0x3E6C53B5, 0x1339B2EB, 0x3B52EC6F, 0x6DFC511F, 0x9B30952C, 0xCC814544, 0xAF5EBD09,
        0xBEE3D004, 0xDE334AFD, 0x660F2807, 0x192E4BB3, 0xC0CBA857, 0x45C8740F, 0xD20B5F39, 0xB9D3FBDB,
        0x5579C0BD, 0x1A60320A, 0xD6A100C6, 0x402C7279, 0x679F25FE, 0xFB1FA3CC, 0x8EA5E9F8, 0xDB3222F8,
        0x3C7516DF, 0xFD616B15, 0x2F501EC8, 0xAD0552AB, 0x323DB5FA, 0xFD238760, 0x53317B48, 0x3E00DF82,
        0x9E5C57BB, 0xCA6F8CA0, 0x1A87562E, 0xDF1769DB, 0xD542A8F6, 0x287EFFC3, 0xAC6732C6, 0x8C4F5573,
        0x695B27B0, 0xBBCA58C8, 0xE1FFA35D, 0xB8F011A0, 0x10FA3D98, 0xFD2183B8, 0x4AFCB56C, 0x2DD1D35B,
        0x9A53E479, 0xB6F84565, 0xD28E49BC, 0x4BFB9790, 0xE1DDF2DA, 0xA4CB7E33, 0x62FB1341, 0xCEE4C6E8,
        0xEF20CADA, 0x36774C01, 0xD07E9EFE, 0x2BF11FB4, 0x95DBDA4D, 0xAE909198, 0xEAAD8E71, 0x6B93D5A0,
        0xD08ED1D0, 0xAFC725E0, 0x8E3C5B2F, 0x8E7594B7, 0x8FF6E2FB, 0xF2122B64, 0x8888B812, 0x900DF01C,
        0x4FAD5EA0, 0x688FC31C, 0xD1CFF191, 0xB3A8C1AD, 0x2F2F2218, 0xBE0E1777, 0xEA752DFE, 0x8B021FA1,
        0xE5A0CC0F, 0xB56F74E8, 0x18ACF3D6, 0xCE89E299, 0xB4A84FE0, 0xFD13E0B7, 0x7CC43B81, 0xD2ADA8D9,
        0x165FA266, 0x80957705, 0x93CC7314, 0x211A1477, 0xE6AD2065, 0x77B5FA86, 0xC75442F5, 0xFB9D35CF,
        0xEBCDAF0C, 0x7B3E89A0, 0xD6411BD3, 0xAE1E7E49, 0x00250E2D, 0x2071B35E, 0x226800BB, 0x57B8E0AF,
        0x2464369B, 0xF009B91E, 0x5563911D, 0x59DFA6AA, 0x78C14389, 0xD95A537F, 0x207D5BA2, 0x02E5B9C5,
        0x83260376, 0x6295CFA9, 0x11C81968, 0x4E734A41, 0xB3472DCA, 0x7B14A94A, 0x1B510052, 0x9A532915,
        0xD60F573F, 0xBC9BC6E4, 0x2B60A476, 0x81E67400, 0x08BA6FB5, 0x571BE91F, 0xF296EC6B, 0x2A0DD915,
        0xB6636521, 0xE7B9F9B6, 0xFF34052E, 0xC5855664, 0x53B02D5D, 0xA99F8FA1, 0x08BA4799, 0x6E85076A,
    ),
    (
        0x4B7A70E9, 0xB5B32944, 0xDB75092E, 0xC4192623, 0xAD6EA6B0, 0x49A7DF7D, 0x9CEE60B8, 0x8FEDB266,
        0xECAA8C71, 0x699A17FF, 0x5664526C, 0xC2B19EE1, 0x193602A5, 0x75094C29, 0xA0591340, 0xE4183A3E,
        0x3F54989A, 0x5B429D65, 0x6B8FE4D6, 0x99F73FD6, 0xA1D29C07, 0xEFE830F5, 0x4D2D38E6, 0xF0255DC1,
        0x4CDD2086, 0x8470EB26, 0x6382E9C6, 0x021ECC5E, 0x09686B3F, 0x3EBAEFC9, 0x3C971814, 0x6B6A70A1,
        0x687F3584, 0x52A0E286, 0xB79C5305, 0xAA500737, 0x3E07841C, 0x7FDEAE5C, 0x8E7D44EC, 0x5716F2B8,
        0xB03ADA37, 0xF0500C0D, 0xF01C1F04, 0x0200B3FF, 0xAE0CF51A, 0x3CB574B2, 0x25837A58, 0xDC0921BD,
        0xD19113F9, 0x7CA92FF6, 0x94324773, 0x22F54701, 0x3AE5E581, 0x37C2DADC, 0xC8B57634, 0x9AF3DDA7,
        0xA9446146, 0x0FD0030E, 0xECC8C73E, 0xA4751E41, 0xE238CD99, 0x3BEA0E2F, 0x3280BBA1, 0x183EB331,
        0x4E548B38, 0x4F6DB908, 0x6F420D03, 0xF60A04BF, 0x2CB81290, 0x24977C79, 0x5679B072, 0xBCAF89AF,
        0xDE9A771F, 0xD9930810, 0xB38BAE12, 0xDCCF3F2E, 0x5512721F, 0x2E6B7124, 0x501ADDE6, 0x9F84CD87,
        0x7A584718, 0x7408DA17, 0xBC9F9ABC, 0xE94B7D8C, 0xEC7AEC3A, 0xDB851DFA, 0x63094366, 0xC464C3D2,
        0xEF1C1847, 0x3215D908, 0xDD433B37, 0x24C2BA16, 0x12A14D43, 0x2A65C451, 0x50940002, 0x133AE4DD,
        0x71DFF89E, 0x10314E55, 0x81AC77D6, 0x5F11199B, 0x043556F1, 0xD7A3C76B, 0x3C11183B, 0x5924A509,
        0xF28FE6ED, 0x97F1FBFA, 0x9EBABF2C, 0x1E153C6E, 0x86E34570, 0xEAE96FB1, 0x860E5E0A, 0x5A3E2AB3,
        0x771FE71C, 0x4E3D06FA, 0x2965DCB9, 0x99E71D0F, 0x803E89D6, 0x5266C825, 0x2E4CC978, 0x9C10B36A,
        0xC6150EBA, 0x94E2EA78, 0xA5FC3C53, 0x1E0A2DF4, 0xF2F74EA7, 0x361D2B3D, 0x1939260F, 0x19C27960,
        0x5223A708, 0xF71312B6, 0xEBADFE6E, 0xEAC31F66, 0xE3BC4595, 0xA67BC883, 0xB17F37D1, 0x018CFF28,
        0xC332DDEF, 0xBE6C5AA5, 0x65582185, 0x68AB9802, 0xEECEA50F, 0xDB2F953B, 0x2AEF7DAD, 0x5B6E2F84,
        0x1521B628, 0x29076170, 0xECDD4775, 0x619F1510, 0x13CCA830, 0xEB61BD96, 0x0334FE1E, 0xAA0363CF,
        0xB5735C90, 0x4C70A239, 0xD59E9E0B, 0xCBAADE14, 0xEECC86BC, 0x60622CA7, 0x9CAB5CAB, 0xB2F3846E,
        0x648B1EAF, 0x19BDF0CA, 0xA02369B9, 0x655ABB50, 0x40685A32, 0x3C2AB4B3, 0x319EE9D5, 0xC021B8F7,
        0x9B540B19, 0x875FA099, 0x95F7997E, 0x623D7DA8, 0xF837889A, 0x97E32D77, 0x11ED935F, 0x16681281,
        0x0E358829, 0xC7E61FD6, 0x96DEDFA1, 0x7858BA99, 0x57F584A5, 0x1B227263, 0x9B83C3FF, 0x1AC24696,
        0xCDB30AEB, 0x532E3054, 0x8FD948E4, 0x6DBC3128, 0x58EBF2EF, 0x34C6FFEA, 0xFE28ED61, 0xEE7C3C73,
        0x5D4A14D9, 0xE864B7E3, 0x42105D14, 0x203E13E0, 0x45EEE2B6, 0xA3AAABEA, 0xDB6C4F15, 0xFACB4FD0,
        0xC742F442, 0xEF6ABBB5, 0x654F3B1D, 0x41CD2105, 0xD81E799E, 0x86854DC7, 0xE44B476A, 0x3D816250,
        0xCF62A1F2, 0x5B8D2646, 0xFC8883A0, 0xC1C7B6A3, 0x7F1524C3, 0x69CB7492, 0x47848A0B, 0x5692B285,
        0x095BBF00, 0xAD19489D, 0x1462B174, 0x23820E00, 0x58428D2A, 0x0C55F5EA, 0x1DADF43E, 0x233F7061,
        0x3372F092, 0x8D937E41, 0xD65FECF1, 0x6C223BDB, 0x7CDE3759, 0xCBEE7460, 0x4085F2A7, 0xCE77326E,
        0xA6078084, 0x19F8509E, 0xE8EFD855, 0x61D99735, 0xA969A7AA, 0xC50C06C2, 0x5A04ABFC, 0x800BCADC,
        0x9E447A2E, 0xC3453484, 0xFDD56705, 0x0E1E9EC9, 0xDB73DBD3, 0x105588CD, 0x675FDA79, 0xE3674340,
        0xC5C43465, 0x713E38D8, 0x3D28F89E, 0xF16DFF20, 0x153E21E7, 0x8FB03D4A, 0xE6E39F2B, 0xDB83ADF7,
    ),
    (
        0xE93D5A68, 0x948140F7, 0xF64C261C, 0x94692934, 0x411520F7, 0x7602D4F7, 0xBCF46B2E, 0xD4A20068,
        0xD4082471, 0x3320F46A, 0x43B7D4B7, 0x500061AF, 0x1E39F62E, 0x97244546, 0x14214F74, 0xBF8B8840,
        0x4D95FC1D, 0x96B591AF, 0x70F4DDD3, 0x66A02F45, 0xBFBC09EC, 0x03BD9785, 0x7FAC6DD0, 0x31CB8504,
        0x96EB27B3, 0x55FD3941, 0xDA2547E6, 0xABCA0A9A, 0x28507825, 0x530429F4, 0x0A2C86DA, 0xE9B66DFB,
        0x68DC1462, 0xD7486900, 0x680EC0A4, 0x27A18DEE, 0x4F3FFEA2, 0xE887AD8C, 0xB58CE006, 0x7AF4D6B6,
        0xAACE1E7C, 0xD3375FEC, 0xCE78A399, 0x406B2A42, 0x20FE9E35, 0xD9F385B9, 0xEE39D7AB, 0x3B124E8B,
        0x1DC9FAF7, 0x4B6D1856, 0x26A36631, 0xEAE397B2, 0x3A6EFA74, 0xDD5B4332, 0x6841E7F7, 0xCA7820FB,
        0xFB0AF54E, 0xD8FEB397, 0x454056AC, 0xBA489527, 0x55533A3A, 0x20838D87, 0xFE6BA9B7, 0xD096954B,
        0x55A867BC, 0xA1159A58, 0xCCA92963, 0x99E1DB33, 0xA62A4A56, 0x3F3125F9, 0x5EF47E1C, 0x9029317C,
        0xFDF8E802, 0x04272F70, 0x80BB155C, 0x05282CE3, 0x95C11548, 0xE4C66D22, 0x48C1133F, 0xC70F86DC,
        0x07F9C9EE, 0x41041F0F, 0x404779A4, 0x5D886E17, 0x325F51EB, 0xD59BC0D1, 0xF2BCC18F, 0x41113564,
        0x257B7834, 0x602A9C60, 0xDFF8E8A3, 0x1F636C1B, 0x0E12B4C2, 0x02E1329E, 0xAF664FD1, 0xCAD18115,
        0x6B2395E0, 0x333E92E1, 0x3B240B62, 0xEEBEB922, 0x85B2A20E, 0xE6BA0D99, 0xDE720C8C, 0x2DA2F728,
        0xD0127845, 0x95B794FD, 0x647D0862, 0xE7CCF5F0, 0x5449A36F, 0x877D48FA, 0xC39DFD27, 0xF33E8D1E,
        0x0A476341, 0x992EFF74, 0x3A6F6EAB, 0xF4F8FD37, 0xA812DC60, 0xA1EBDDF8, 0x991BE14C, 0xDB6E6B0D,
        0xC67B5510, 0x6D672C37, 0x2765D43B, 0xDCD0E804, 0xF1290DC7, 0xCC00FFA3, 0xB5390F92, 0x690FED0B,
        0x667B9FFB, 0xCEDB7D9C, 0xA091CF0B, 0xD9155EA3, 0xBB132F88, 0x515BAD24, 0x7B9479BF, 0x763BD6EB,
        0x37392EB3, 0xCC115979, 0x8026E297, 0xF42E312D, 0x6842ADA7, 0xC66A2B3B, 0x12754CCC, 0x782EF11C,
        0x6A124237, 0xB79251E7, 0x06A1BBE6, 0x4BFB6350, 0x1A6B1018, 0x11CAEDFA, 0x3D25BDD8, 0xE2E1C3C9,
        0x44421659, 0x0A121386, 0xD90CEC6E, 0xD5ABEA2A, 0x64AF674E, 0xDA86A85F, 0xBEBFE988, 0x64E4C3FE,
        0x9DBC8057, 0xF0F7C086, 0x60787BF8, 0x6003604D, 0xD1FD8346, 0xF6381FB0, 0x7745AE04, 0xD736FCCC,
        0x83426B33, 0xF01EAB71, 0xB0804187, 0x3C005E5F, 0x77A057BE, 0xBDE8AE24, 0x55464299, 0xBF582E61,
        0x4E58F48F, 0xF2DDFDA2, 0xF474EF38, 0x8789BDC2, 0x5366F9C3, 0xC8B38E74, 0xB475F255, 0x46FCD9B9,
        0x7AEB2661, 0x8B1DDF84, 0x846A0E79, 0x915F95E2, 0x466E598E, 0x20B45770, 0x8CD55591, 0xC902DE4C,
        0xB90BACE1, 0xBB8205D0, 0x11A86248, 0x7574A99E, 0xB77F19B6, 0xE0A9DC09, 0x662D09A1, 0xC4324633,
        0xE85A1F02, 0x09F0BE8C, 0x4A99A025, 0x1D6EFE10, 0x1AB93D1D, 0x0BA5A4DF, 0xA186F20F, 0x2868F169,
        0xDCB7DA83, 0x573906FE, 0xA1E2CE9B, 0x4FCD7F52, 0x50115E01, 0xA70683FA, 0xA002B5C4, 0x0DE6D027,
        0x9AF88C27, 0x773F8641, 0xC3604C06, 0x61A806B5, 0xF0177A28, 0xC0F586E0, 0x006058AA, 0x30DC7D62,
        0x11E69ED7, 0x2338EA63, 0x53C2DD94, 0xC2C21634, 0xBBCBEE56, 0x90BCB6DE, 0xEBFC7DA1, 0xCE591D76,
        0x6F05E409, 0x4B7C0188, 0x39720A3D, 0x7C927C24, 0x86E3725F, 0x724D9DB9, 0x1AC15BB4, 0xD39EB8FC,
        0xED545578, 0x08FCA5B5, 0xD83D7CD3, 0x4DAD0FC4, 0x1E50EF5E, 0xB161E6F8, 0xA28514D9, 0x6C51133C,
        0x6FD5C7E7, 0x56E14EC4, 0x362ABFCE, 0xDDC6C837, 0xD79A3234, 0x92638212, 0x670EFA8E, 0x406000E0,
    ),
    (
        0x3A39CE37, 0xD3FAF5CF, 0xABC27737, 0x5AC52D1B, 0x5CB0679E, 0x4FA33742, 0xD3822740, 0x99BC9BBE,
        0xD5118E9D, 0xBF0F7315, 0xD62D1C7E, 0xC700C47B, 0xB78C1B6B, 0x21A19045, 0xB26EB1BE, 0x6A366EB4,
        0x5748AB2F, 0xBC946E79, 0xC6A376D2, 0x6549C2C8, 0x530FF8EE, 0x468DDE7D, 0xD5730A1D, 0x4CD04DC6,
        0x2939BBDB, 0xA9BA4650, 0xAC9526E8, 0xBE5EE304, 0xA1FAD5F0, 0x6A2D519A, 0x63EF8CE2, 0x9A86EE22,
        0xC089C2B8, 0x43242EF6, 0xA51E03AA, 0x9CF2D0A4, 0x83C061BA, 0x9BE96A4D, 0x8FE51550, 0xBA645BD6,
        0x2826A2F9, 0xA73A3AE1, 0x4BA99586, 0xEF5562E9, 0xC72FEFD3, 0xF752F7DA, 0x3F046F69, 0x77FA0A59,
        0x80E4A915, 0x87B08601, 0x9B09E6AD, 0x3B3EE593, 0xE990FD5A, 0x9E34D797, 0x2CF0B7D9, 0x022B8B51,
        0x96D5AC3A, 0x017DA67D, 0xD1CF3ED6, 0x7C7D2D28, 0x1F9F25CF, 0xADF2B89B, 0x5AD6B472, 0x5A88F54C,
        0xE029AC71, 0xE019A5E6, 0x47B0ACFD, 0xED93FA9B, 0xE8D3C48D, 0x283B57CC, 0xF8D56629, 0x79132E28,
        0x785F0191, 0xED756055, 0xF7960E44, 0xE3D35E8C, 0x15056DD4, 0x88F46DBA, 0x03A16125, 0x0564F0BD,
        0xC3EB9E15, 0x3C9057A2, 0x97271AEC, 0xA93A072A, 0x1B3F6D9B, 0x1E6321F5, 0xF59C66FB, 0x26DCF319,
        0x7533D928, 0xB155FDF5, 0x03563482, 0x8ABA3CBB, 0x28517711, 0xC20AD9F8, 0xABCC5167, 0xCCAD925F,
        0x4DE81751, 0x3830DC8E, 0x379D5862, 0x9320F991, 0xEA7A90C2, 0xFB3E7BCE, 0x5121CE64, 0x774FBE32,
        0xA8B6E37E, 0xC3293D46, 0x48DE5369, 0x6413E680, 0xA2AE0810, 0xDD6DB224, 0x69852DFD, 0x09072166,
        0xB39A460A, 0x6445C0DD, 0x586CDECF, 0x1C20C8AE, 0x5BBEF7DD, 0x1B588D40, 0xCCD2017F, 0x6BB4E3BB,
        0xDDA26A7E, 0x3A59FF45, 0x3E350A44, 0xBCB4CDD5, 0x72EACEA8, 0xFA6484BB, 0x8D6612AE, 0xBF3C6F47,
        0xD29BE463, 0x542F5D9E, 0xAEC2771B, 0xF64E6370, 0x740E0D8D, 0xE75B1357, 0xF8721671, 0xAF537D5D,
        0x4040CB08, 0x4EB4E2CC, 0x34D2466A, 0x0115AF84, 0xE1B00428, 0x95983A1D, 0x06B89FB4, 0xCE6EA048,
        0x6F3F3B82, 0x3520AB82, 0x011A1D4B, 0x277227F8, 0x611560B1, 0xE7933FDC, 0xBB3A792B, 0x344525BD,
        0xA08839E1, 0x51CE794B, 0x2F32C9B7, 0xA01FBAC9, 0xE01CC87E, 0xBCC7D1F6, 0xCF0111C3, 0xA1E8AAC7,
        0x1A908749, 0xD44FBD9A, 0xD0DADECB, 0xD50ADA38, 0x0339C32A, 0xC6913667, 0x8DF9317C, 0xE0B12B4F,
        0xF79E59B7, 0x43F5BB3A, 0xF2D519FF, 0x27D9459C, 0xBF97222C, 0x15E6FC2A, 0x0F91FC71, 0x9B941525,
        0xFAE59361, 0xCEB69CEB, 0xC2A86459, 0x12BAA8D1, 0xB6C1075E, 0xE3056A0C, 0x10D25065, 0xCB03A442,
        0xE0EC6E0E, 0x1698DB3B, 0x4C98A0BE, 0x3278E964, 0x9F1F9532, 0xE0D392DF, 0xD3A0342B, 0x8971F21E,
        0x1B0A7441, 0x4BA3348C, 0xC5BE7120, 0xC37632D8, 0xDF359F8D, 0x9B992F2E, 0xE60B6F47, 0x0FE3F11D,
        0xE54CDA54, 0x1EDAD891, 0xCE6279CF, 0xCD3E7E6F, 0x1618B166, 0xFD2C1D05, 0x848FD2C5, 0xF6FB2299,
        0xF523F357, 0xA6327623, 0x93A83531, 0x56CCCD02, 0xACF08162, 0x5A75EBB5, 0x6E163697, 0x88D273CC,
        0xDE966292, 0x81B949D0, 0x4C50901B, 0x71C65614, 0xE6C6C7BD, 0x327A140A, 0x45E1D006, 0xC3F27B9A,
        0xC9AA53FD, 0x62A80F00, 0xBB25BFE2, 0x35BDD2F6, 0x71126905, 0xB2040222, 0xB6CBCF7C, 0xCD769C2B,
        0x53113EC0, 0x1640E3D3, 0x38ABBD60, 0x2547ADF0, 0xBA38209C, 0xF746CE76, 0x77AFA1C5, 0x20756060,
        0x85CBFE4E, 0x8AE88DD8, 0x7AAAF9B0, 0x4CF9AA7E, 0x1948C25C, 0x02FB8A8C, 0x01C36AE4, 0xD6EBE1F9,
        0x90D4F869, 0xA65CDEA0, 0x3F09252D, 0xC208E69F, 0xB74E6132, 0xCE77E25B, 0x578FDFE3, 0x3AC372E6,
    ),
)


class Blowfish:
    """Pure-Python Bruce Schneier Blowfish ECB cipher matching Westwood `Blowfish.dll`."""

    def __init__(self, key: bytes) -> None:
        if not (1 <= len(key) <= 56):
            raise ValueError(f"Blowfish key length {len(key)} out of 1..=56 range")
        self.p = list(_BF_INIT_P)
        self.s = [list(box) for box in _BF_INIT_S]
        kidx = 0
        klen = len(key)
        for i in range(18):
            word = 0
            for _ in range(4):
                word = ((word << 8) | key[kidx]) & _MASK32
                kidx = (kidx + 1) % klen
            self.p[i] ^= word
        l_val, r_val = 0, 0
        for i in range(0, 18, 2):
            l_val, r_val = self.encrypt_block(l_val, r_val)
            self.p[i] = l_val
            self.p[i + 1] = r_val
        for box in range(4):
            for i in range(0, 256, 2):
                l_val, r_val = self.encrypt_block(l_val, r_val)
                self.s[box][i] = l_val
                self.s[box][i + 1] = r_val

    def _f(self, x: int) -> int:
        a = (x >> 24) & 0xFF
        b = (x >> 16) & 0xFF
        c = (x >> 8) & 0xFF
        d = x & 0xFF
        return (((self.s[0][a] + self.s[1][b]) & _MASK32) ^ self.s[2][c]) + self.s[3][d] & _MASK32

    def encrypt_block(self, xl: int, xr: int) -> tuple[int, int]:
        for i in range(16):
            xl ^= self.p[i]
            xr ^= self._f(xl)
            xl, xr = xr, xl
        xl, xr = xr, xl
        xr ^= self.p[16]
        xl ^= self.p[17]
        return xl & _MASK32, xr & _MASK32

    def decrypt_block(self, xl: int, xr: int) -> tuple[int, int]:
        for i in range(17, 1, -1):
            xl ^= self.p[i]
            xr ^= self._f(xl)
            xl, xr = xr, xl
        xl, xr = xr, xl
        xr ^= self.p[1]
        xl ^= self.p[0]
        return xl & _MASK32, xr & _MASK32

    def decrypt_ecb(self, data: bytes) -> bytes:
        if len(data) % 8 != 0:
            raise ValueError("Blowfish ECB length must be multiple of 8")
        out = bytearray(len(data))
        for off in range(0, len(data), 8):
            xl, xr = struct.unpack_from(">II", data, off)
            dl, dr = self.decrypt_block(xl, xr)
            struct.pack_into(">II", out, off, dl, dr)
        return bytes(out)

    def encrypt_ecb(self, data: bytes) -> bytes:
        if len(data) % 8 != 0:
            raise ValueError("Blowfish ECB length must be multiple of 8")
        out = bytearray(len(data))
        for off in range(0, len(data), 8):
            xl, xr = struct.unpack_from(">II", data, off)
            el, er = self.encrypt_block(xl, xr)
            struct.pack_into(">II", out, off, el, er)
        return bytes(out)


def decrypt_westwood_keyblock(keyblock: bytes) -> bytes:
    """Decrypts an 80-byte Westwood RSA-319 keyblock into a 56-byte Blowfish key."""
    if len(keyblock) != 80:
        raise ValueError(f"expected 80-byte keyblock, got {len(keyblock)}")
    plain = bytearray(78)
    for idx in range(2):
        chunk = keyblock[idx * 40 : (idx + 1) * 40]
        c = int.from_bytes(chunk, "little")
        m = pow(c, _WESTWOOD_RSA_EXP, _WESTWOOD_RSA_MOD)
        m_bytes = m.to_bytes(40, "little")
        plain[idx * 39 : (idx + 1) * 39] = m_bytes[:39]
    return bytes(plain[:56])


def mix_crc32(filename: str) -> int:
    """Westwood TS/RA2/YR/MO custom-padded IEEE CRC-32 MIX filename hash."""
    raw = filename.encode("ascii", errors="ignore").upper()
    rem = len(raw) % 4
    if rem != 0:
        base_byte = raw[(len(raw) // 4) * 4]
        raw += bytes([rem]) + bytes([base_byte] * (3 - rem))
    return zlib.crc32(raw) & _MASK32


def classic_td_mix_hash(filename: str) -> int:
    """Westwood Classic TD/RA1/RoC rotating-add MIX filename hash."""
    raw = filename.encode("ascii", errors="ignore").upper()
    acc = 0
    for off in range(0, len(raw), 4):
        chunk = raw[off : off + 4]
        if len(chunk) < 4:
            chunk = chunk + b"\x00" * (4 - len(chunk))
        word = struct.unpack("<I", chunk)[0]
        acc = ((((acc << 1) | (acc >> 31)) & _MASK32) + word) & _MASK32
    return acc


def parse_xcc_local_database(data: bytes) -> list[str]:
    """Parses XCC `local mix database.dat` null-terminated filename table."""
    if len(data) < 52 or not data.startswith(b"XCC by Olaf van der Spek"):
        return []
    count = struct.unpack_from("<I", data, 48)[0]
    pos = 52
    names: list[str] = []
    for _ in range(count):
        if pos >= len(data):
            break
        end = data.find(b"\x00", pos)
        if end == -1:
            break
        try:
            name = data[pos:end].decode("latin1").strip()
            if name:
                names.append(name)
        except Exception:
            pass
        pos = end + 1
    return names


def _build_base_mix_id_map() -> dict[int, str]:
    mapping: dict[int, str] = {}
    for name in KNOWN_RA2_FILENAMES:
        low = name.lower()
        mapping[mix_crc32(name)] = low
        mapping.setdefault(classic_td_mix_hash(name), low)
    return mapping


_BASE_MIX_ID_MAP: dict[int, str] = _build_base_mix_id_map()
_LMD_IDS: frozenset[int] = frozenset(
    {
        mix_crc32("local mix database.dat"),
        classic_td_mix_hash("local mix database.dat"),
    }
)


def _submix_priority_key(name: str) -> tuple[int, str]:
    low = name.lower()
    if low in ("generic.mix", "isogen.mix", "genermd.mix", "isogenmd.mix"):
        return (10, low)
    if low.startswith(("iso", "tem", "sno", "urb", "ubn", "des", "lun")):
        return (20, low)
    if low in ("neutral.mix", "ntrlmd.mix", "load.mix", "loadmd.mix", "sidec01.mix", "sidec02.mix", "sidec01md.mix", "sidec02md.mix", "sidec03md.mix"):
        return (30, low)
    if low in ("conquer.mix", "conqmd.mix", "cameo.mix", "cameomd.mix", "audio.mix", "audiomd.mix"):
        return (40, low)
    if low in ("cache.mix", "cachemd.mix"):
        return (50, low)
    if low in ("local.mix", "localmd.mix"):
        return (60, low)
    return (35, low)


@dataclass
class MixUnpackResult:
    files: dict[str, bytes]
    quarantined_poison_entries: int = 0
    has_classic_header: bool = False


def unpack_mix_bytes(
    data: bytes,
    source_name: str = "archive.mix",
    depth: int = 0,
    max_depth: int = 4,
    extra_id_map: dict[int, str] | None = None,
) -> MixUnpackResult:
    """Unpacks a Classic TD, Extended Plain, or Extended Encrypted `.MIX` buffer.

    Uses the globally precomputed `_BASE_MIX_ID_MAP` for O(1) lookup, quarantines
    Mental Omega `0xFFFFFFFF` (`u32::MAX`) anti-XCC poisoned entries and any
    out-of-bounds index entries without aborting valid assets.
    """
    result = MixUnpackResult(files={}, quarantined_poison_entries=0, has_classic_header=False)
    if len(data) < 6 or depth > max_depth:
        return result

    first_u16 = struct.unpack_from("<H", data, 0)[0]
    raw_entries: list[tuple[int, int, int]] = []

    if first_u16 != 0:
        # Classic TD/RA1/RoC format (6-byte header)
        result.has_classic_header = True
        count = first_u16
        index_end = 6 + count * 12
        if index_end > len(data):
            return result
        body_start = index_end
        for i in range(count):
            fid, off, sz = struct.unpack_from("<III", data, 6 + i * 12)
            raw_entries.append((fid, off, sz))
    else:
        if len(data) < 10:
            return result
        flags = struct.unpack_from("<I", data, 0)[0]
        is_encrypted = (flags & 0x00020000) != 0
        if not is_encrypted:
            count = struct.unpack_from("<H", data, 4)[0]
            index_end = 10 + count * 12
            if index_end > len(data):
                return result
            body_start = index_end
            for i in range(count):
                fid, off, sz = struct.unpack_from("<III", data, 10 + i * 12)
                raw_entries.append((fid, off, sz))
        else:
            if len(data) < 4 + 80 + 8:
                return result
            keyblock = data[4:84]
            bf_key = decrypt_westwood_keyblock(keyblock)
            bf = Blowfish(bf_key)
            first_block = bf.decrypt_ecb(data[84:92])
            count = struct.unpack_from("<H", first_block, 0)[0]
            header_bytes_needed = 6 + count * 12
            padded_header_len = ((header_bytes_needed + 7) // 8) * 8
            if 84 + padded_header_len > len(data):
                return result
            decrypted_hdr = bf.decrypt_ecb(data[84 : 84 + padded_header_len])
            body_start = 84 + padded_header_len
            for i in range(count):
                fid, off, sz = struct.unpack_from("<III", decrypted_hdr, 6 + i * 12)
                raw_entries.append((fid, off, sz))

    body_len = len(data) - body_start
    valid_entries: list[tuple[int, int, int]] = []
    lmd_payloads: list[bytes] = []
    for fid, off, sz in raw_entries:
        # Mandatory Mental Omega u32::MAX (0xFFFFFFFF) anti-XCC poison sentinel quarantine!
        if fid == 0xFFFFFFFF or off > body_len or sz > body_len - off:
            result.quarantined_poison_entries += 1
            continue
        if fid in _LMD_IDS:
            lmd_payloads.append(data[body_start + off : body_start + off + sz])
        else:
            valid_entries.append((fid, off, sz))

    # Fast path: borrow global precomputed map unless LMD or extra_id_map adds entries
    if lmd_payloads or extra_id_map:
        id_to_name: dict[int, str] = dict(_BASE_MIX_ID_MAP)
        if extra_id_map:
            id_to_name.update(extra_id_map)
        for lmd_bytes in lmd_payloads:
            for discovered in parse_xcc_local_database(lmd_bytes):
                low = discovered.lower()
                id_to_name[mix_crc32(discovered)] = low
                if result.has_classic_header:
                    id_to_name.setdefault(classic_td_mix_hash(discovered), low)
    else:
        id_to_name = _BASE_MIX_ID_MAP

    nested_mixes: list[tuple[tuple[int, str], str, bytes]] = []
    direct_files: list[tuple[str, bytes]] = []
    for fid, off, sz in valid_entries:
        resolved = id_to_name.get(fid)
        if resolved is None:
            resolved = f"unknown_{fid:08x}.bin"
        payload = data[body_start + off : body_start + off + sz]
        if resolved.endswith(".mix") and depth < max_depth:
            nested_mixes.append((_submix_priority_key(resolved), resolved, payload))
        else:
            direct_files.append((resolved, payload))

    nested_mixes.sort(key=lambda item: item[0])
    for _, resolved, payload in nested_mixes:
        nested = unpack_mix_bytes(
            payload,
            source_name=f"{source_name}/{resolved}",
            depth=depth + 1,
            max_depth=max_depth,
            extra_id_map=extra_id_map,
        )
        result.quarantined_poison_entries += nested.quarantined_poison_entries
        result.has_classic_header = result.has_classic_header or nested.has_classic_header
        for n_name, n_bytes in nested.files.items():
            result.files[n_name] = n_bytes

    for resolved, payload in direct_files:
        result.files[resolved] = payload

    return result


# =============================================================================
# Compression (native zstandard / C-regex accelerated pure-Python RFC 8878 Zstd)
# =============================================================================

_ZERO_RUN_8 = b"\x00" * 8


def compress_zstd_pure(raw: bytes) -> bytes:
    """Pure-Python RFC 8878 Zstd frame encoder (RLE + Raw blocks) compatible with `ruzstd`.

    Uses C-accelerated `bytes.find` for dominant zero-runs (SHP/TMP/VXL transparent spans)
    so compressing 28 MiB takes milliseconds without native `zstandard`.
    """
    max_block = 128 * 1024
    out = bytearray(b"\x28\xb5\x2f\xfd")
    total = len(raw)
    if total <= 0xFFFFFFFF:
        out.append(0xA0)
        out.extend(struct.pack("<I", total))
    else:
        out.append(0xE0)
        out.extend(struct.pack("<Q", total))

    if not total:
        out.extend(b"\x01\x00\x00")
        return bytes(out)

    mv = memoryview(raw)
    pos = 0
    find = raw.find
    while pos < total:
        r_start = find(_ZERO_RUN_8, pos)
        if r_start == -1:
            while pos < total:
                end = min(total, pos + max_block)
                blk_len = end - pos
                is_last = 1 if end >= total else 0
                header = is_last | (blk_len << 3)
                out.extend((header & 0xFF, (header >> 8) & 0xFF, (header >> 16) & 0xFF))
                out.extend(mv[pos:end])
                pos = end
            break

        while pos < r_start:
            end = min(r_start, pos + max_block)
            blk_len = end - pos
            is_last = 1 if end >= total else 0
            header = is_last | (blk_len << 3)
            out.extend((header & 0xFF, (header >> 8) & 0xFF, (header >> 16) & 0xFF))
            out.extend(mv[pos:end])
            pos = end

        # Expand zero-run greedily in 64-byte / 8-byte C-slice strides
        r_end = r_start + 8
        while r_end + 64 <= total and raw[r_end : r_end + 64] == b"\x00" * 64:
            r_end += 64
        while r_end + 8 <= total and raw[r_end : r_end + 8] == _ZERO_RUN_8:
            r_end += 8
        while r_end < total and raw[r_end] == 0:
            r_end += 1

        while pos < r_end:
            end = min(r_end, pos + max_block)
            run = end - pos
            is_last = 1 if end >= total else 0
            header = is_last | 2 | (run << 3)
            out.extend((header & 0xFF, (header >> 8) & 0xFF, (header >> 16) & 0xFF, 0))
            pos = end
    return bytes(out)


def decompress_zstd_pure_rle_raw(frame: bytes) -> bytes:
    """Decodes an RFC 8878 Zstd frame composed of Raw / RLE blocks (or via `zstandard`)."""
    if zstd is not None:
        return zstd.ZstdDecompressor().decompress(frame)
    if len(frame) < 8 or frame[:4] != b"\x28\xb5\x2f\xfd":
        raise ValueError("invalid zstd magic")
    fhd = frame[4]
    fcs_flag = (fhd >> 6) & 0x03
    single_segment = (fhd >> 5) & 0x01
    pos = 5
    if not single_segment:
        pos += 1
    fcs_sizes = (1 if single_segment else 0, 2, 4, 8)
    pos += fcs_sizes[fcs_flag]
    out = bytearray()
    while pos + 3 <= len(frame):
        hdr = frame[pos] | (frame[pos + 1] << 8) | (frame[pos + 2] << 16)
        pos += 3
        is_last = hdr & 1
        btype = (hdr >> 1) & 0x03
        bsize = hdr >> 3
        if btype == 0:
            out.extend(frame[pos : pos + bsize])
            pos += bsize
        elif btype == 1:
            out.extend(bytes([frame[pos]]) * bsize)
            pos += 1
        else:
            raise ValueError("compressed zstd block requires native zstandard library")
        if is_last:
            break
    return bytes(out)


def compress_blob(raw: bytes, mode: str) -> tuple[str, bytes]:
    """Compresses a CAS blob according to `mode` (`none`, `zstd`, `zlib`)."""
    if mode == "none":
        return "raw", raw
    if mode == "zlib":
        return "zlib", zlib.compress(raw, level=6)
    if mode == "zstd":
        if zstd is not None:
            cctx = zstd.ZstdCompressor(level=6)
            return "zstd", cctx.compress(raw)
        return "zstd", compress_zstd_pure(raw)
    raise ValueError(f"unsupported compression mode: {mode}")


# =============================================================================
# Offline FFmpeg audio/video transcoding with graceful fallback
# =============================================================================

def resolve_ffmpeg_exe(disable_ffmpeg: bool = False) -> str | None:
    if disable_ffmpeg:
        return None
    if imageio_ffmpeg is not None:
        try:
            exe = imageio_ffmpeg.get_ffmpeg_exe()
            if exe and pathlib.Path(exe).exists():
                return str(exe)
        except Exception:
            pass
    return shutil.which("ffmpeg")


def transcode_media_bytes(
    logical_path: str,
    raw: bytes,
    ffmpeg_exe: str | None,
    audio_format: str,
    video_format: str,
) -> tuple[str, bytes, bool]:
    """Transcodes audio (`.wav`/`.mp3`/`.ogg`) or FMV (`.bik`/`.vqa`) when FFmpeg is available.

    Returns `(new_logical_path, output_bytes, did_transcode)`. Always falls back gracefully
    to the lossless raw bytes if FFmpeg is unavailable or cannot decode a synthetic stub.
    """
    if ffmpeg_exe is None:
        return logical_path, raw, False

    ext = pathlib.Path(logical_path).suffix.lower()
    if ext in AUDIO_EXTENSIONS and audio_format != "none":
        target_ext = ".opus" if audio_format == "opus" else ".mp3"
        codec_args = (
            ["-c:a", "libopus", "-b:a", "96k"]
            if audio_format == "opus"
            else ["-c:a", "libmp3lame", "-b:a", "128k"]
        )
    elif ext in VIDEO_EXTENSIONS and video_format != "none":
        target_ext = ".webm" if video_format == "webm" else ".mp4"
        codec_args = (
            ["-c:v", "libvpx-vp9", "-crf", "32", "-b:v", "0", "-c:a", "libopus"]
            if video_format == "webm"
            else ["-c:v", "libx264", "-crf", "24", "-c:a", "aac"]
        )
    else:
        return logical_path, raw, False

    with tempfile.TemporaryDirectory(prefix="ra_ffmpeg_") as tmp:
        in_path = pathlib.Path(tmp) / f"input{ext}"
        out_path = pathlib.Path(tmp) / f"output{target_ext}"
        in_path.write_bytes(raw)
        cmd = [ffmpeg_exe, "-y", "-hide_banner", "-loglevel", "error", "-i", str(in_path), *codec_args, str(out_path)]
        try:
            proc = subprocess.run(cmd, capture_output=True, timeout=120, check=False)
            if proc.returncode == 0 and out_path.exists() and out_path.stat().st_size > 0:
                new_path = str(pathlib.PurePosixPath(logical_path).with_suffix(target_ext))
                return new_path, out_path.read_bytes(), True
        except Exception:
            pass
    return logical_path, raw, False


def classify_media_kind(logical_path: str) -> str:
    ext = pathlib.Path(logical_path).suffix.lower()
    if ext in {".ini"}:
        return "ini"
    if ext in {".shp", ".pcx", ".tmp", ".tem", ".sno", ".urb", ".ubn", ".des", ".lun"}:
        return "sprite"
    if ext in {".vxl", ".hva"}:
        return "voxel"
    if ext in {".pal"}:
        return "palette"
    if ext in {".csf"}:
        return "locale"
    if ext in {".map", ".mpr", ".mmx", ".yro", ".yrm"}:
        return "map"
    if ext in {".wav", ".aud", ".mp3", ".ogg", ".opus", ".idx", ".bag"}:
        return "audio"
    if ext in {".bik", ".vqa", ".webm", ".mp4"}:
        return "video"
    return "other"


def sanitize_logical_path(raw: str) -> str:
    cleaned = raw.replace("\\", "/").strip("/")
    segments = []
    for seg in cleaned.split("/"):
        if not seg or seg in (".", "..") or ":" in seg:
            raise ValueError(f"unsafe logical path: {raw!r}")
        segments.append(seg.lower())
    if not segments:
        raise ValueError(f"empty logical path: {raw!r}")
    return "/".join(segments)


# =============================================================================
# Westwood `audio.idx` + `audio.bag` & IMA ADPCM WAV -> 16-bit PCM WAV Extractor
# (bit-exact parity with crates/ra-formats/src/audio.rs)
# =============================================================================

_IMA_INDEX_TABLE: tuple[int, ...] = (-1, -1, -1, -1, 2, 4, 6, 8)
_IMA_STEP_TABLE: tuple[int, ...] = (
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
)


@dataclass(frozen=True)
class AudioIdxEntry:
    name: str
    offset: int
    size: int
    sample_rate: int
    flags: int
    chunk_size: int


def parse_audio_idx(data: bytes) -> dict[str, AudioIdxEntry]:
    """Parses a Westwood RA2/YR `audio.idx` (`"GABA"` v2, 36-byte entries)."""
    entries: dict[str, AudioIdxEntry] = {}
    if len(data) < 12 or data[:4] != b"GABA":
        return entries
    ver, count = struct.unpack_from("<II", data, 4)
    if ver != 2 or 12 + count * 36 > len(data):
        return entries
    for i in range(count):
        base = 12 + i * 36
        name_raw = data[base : base + 16].split(b"\x00", 1)[0]
        name = name_raw.decode("latin1", errors="ignore").strip().lower()
        offset, size, sample_rate, flags, chunk_size = struct.unpack_from("<IIIII", data, base + 16)
        if name:
            entries[name] = AudioIdxEntry(
                name=name,
                offset=offset,
                size=size,
                sample_rate=sample_rate or 22050,
                flags=flags,
                chunk_size=chunk_size,
            )
    return entries


def decode_ima_adpcm_blocks(raw: bytes, channels: int, block_align: int) -> bytes:
    """Decodes mono/stereo IMA ADPCM blocks to little-endian signed 16-bit PCM bytes."""
    step_tbl = _IMA_STEP_TABLE
    idx_tbl = _IMA_INDEX_TABLE
    blk_sz = block_align if block_align > 4 else 512
    samples = array.array("h")
    total = len(raw)

    if channels == 1:
        for off in range(0, total, blk_sz):
            block = raw[off : off + blk_sz]
            if len(block) < 4:
                break
            pred = struct.unpack_from("<h", block, 0)[0]
            sidx = block[2]
            if sidx > 88:
                sidx = 88
            samples.append(pred)
            for b in block[4:]:
                # Low nibble
                nib = b & 0x0F
                mag = nib & 7
                step = step_tbl[sidx]
                delta = (step * mag) // 4 + (step >> 3)
                if nib & 8:
                    pred -= delta
                else:
                    pred += delta
                if pred > 32767:
                    pred = 32767
                elif pred < -32768:
                    pred = -32768
                sidx += idx_tbl[mag]
                if sidx < 0:
                    sidx = 0
                elif sidx > 88:
                    sidx = 88
                samples.append(pred)
                # High nibble
                nib = (b >> 4) & 0x0F
                mag = nib & 7
                step = step_tbl[sidx]
                delta = (step * mag) // 4 + (step >> 3)
                if nib & 8:
                    pred -= delta
                else:
                    pred += delta
                if pred > 32767:
                    pred = 32767
                elif pred < -32768:
                    pred = -32768
                sidx += idx_tbl[mag]
                if sidx < 0:
                    sidx = 0
                elif sidx > 88:
                    sidx = 88
                samples.append(pred)
    else:
        for off in range(0, total, blk_sz):
            block = raw[off : off + blk_sz]
            if len(block) < 8:
                break
            pred_l = struct.unpack_from("<h", block, 0)[0]
            idx_l = min(block[2], 88)
            pred_r = struct.unpack_from("<h", block, 4)[0]
            idx_r = min(block[6], 88)
            samples.append(pred_l)
            samples.append(pred_r)
            body = block[8:]
            n_pairs = len(body) // 8
            for p in range(n_pairs):
                pb = body[p * 8 : p * 8 + 8]
                l8 = [0] * 8
                r8 = [0] * 8
                for i in range(4):
                    bl = pb[i]
                    for k, nib in ((i * 2, bl & 0x0F), (i * 2 + 1, (bl >> 4) & 0x0F)):
                        mag = nib & 7
                        step = step_tbl[idx_l]
                        delta = (step * mag) // 4 + (step >> 3)
                        pred_l = pred_l - delta if (nib & 8) else pred_l + delta
                        pred_l = 32767 if pred_l > 32767 else (-32768 if pred_l < -32768 else pred_l)
                        idx_l = max(0, min(88, idx_l + idx_tbl[mag]))
                        l8[k] = pred_l
                    br = pb[4 + i]
                    for k, nib in ((i * 2, br & 0x0F), (i * 2 + 1, (br >> 4) & 0x0F)):
                        mag = nib & 7
                        step = step_tbl[idx_r]
                        delta = (step * mag) // 4 + (step >> 3)
                        pred_r = pred_r - delta if (nib & 8) else pred_r + delta
                        pred_r = 32767 if pred_r > 32767 else (-32768 if pred_r < -32768 else pred_r)
                        idx_r = max(0, min(88, idx_r + idx_tbl[mag]))
                        r8[k] = pred_r
                for i in range(8):
                    samples.append(l8[i])
                    samples.append(r8[i])

    if sys.byteorder != "little":
        samples.byteswap()
    return samples.tobytes()


def encode_pcm16_wav(sample_rate: int, channels: int, pcm_bytes: bytes) -> bytes:
    """Wraps signed 16-bit LE PCM bytes into a canonical 44-byte header RIFF/WAVE file."""
    ch = 2 if channels == 2 else 1
    sr = max(8000, int(sample_rate))
    block_align = ch * 2
    byte_rate = sr * block_align
    data_len = len(pcm_bytes)
    header = struct.pack(
        "<4sI4s4sIHHIIHH4sI",
        b"RIFF",
        36 + data_len,
        b"WAVE",
        b"fmt ",
        16,
        1,  # PCM
        ch,
        sr,
        byte_rate,
        block_align,
        16,
        b"data",
        data_len,
    )
    return header + pcm_bytes


def decode_audio_bag_entry(entry: AudioIdxEntry, bag_bytes: bytes) -> bytes | None:
    """Decodes one `AudioIdxEntry` from `audio.bag` into a standard 16-bit PCM RIFF/WAV."""
    start = entry.offset
    end = start + entry.size
    if end > len(bag_bytes) or entry.size == 0:
        return None
    raw = bag_bytes[start:end]
    channels = 2 if (entry.flags & 0x01) != 0 else 1
    is_adpcm = (entry.flags & 0x08) != 0
    if not is_adpcm:
        is_16bit = (entry.flags & 0x02) != 0
        if is_16bit:
            pcm_bytes = raw[: len(raw) - (len(raw) & 1)]
        else:
            samples = array.array("h", ((b - 128) << 8 for b in raw))
            if sys.byteorder != "little":
                samples.byteswap()
            pcm_bytes = samples.tobytes()
        return encode_pcm16_wav(entry.sample_rate, channels, pcm_bytes)

    pcm_bytes = decode_ima_adpcm_blocks(raw, channels, entry.chunk_size)
    if not pcm_bytes:
        return None
    return encode_pcm16_wav(entry.sample_rate, channels, pcm_bytes)


def normalize_wav_to_pcm16(wav_bytes: bytes) -> bytes | None:
    """Converts PCM (8/16-bit) or IMA ADPCM (tag `0x0011`) RIFF/WAVE into canonical 16-bit PCM WAV."""
    if len(wav_bytes) < 12 or wav_bytes[:4] != b"RIFF" or wav_bytes[8:12] != b"WAVE":
        return None
    pos = 12
    fmt_info: tuple[int, int, int, int, int] | None = None
    pcm_data: bytes | None = None
    while pos + 8 <= len(wav_bytes):
        cid = wav_bytes[pos : pos + 4]
        csz = struct.unpack_from("<I", wav_bytes, pos + 4)[0]
        body_start = pos + 8
        body_end = min(len(wav_bytes), body_start + csz)
        if cid == b"fmt " and body_end - body_start >= 16:
            tag, ch, sr, _br, block_align, bps = struct.unpack_from("<HHIIHH", wav_bytes, body_start)
            fmt_info = (tag, ch, sr, block_align, bps)
        elif cid == b"data":
            pcm_data = wav_bytes[body_start:body_end]
        if fmt_info is not None and pcm_data is not None:
            break
        nxt = body_start + csz + (csz & 1)
        if nxt <= pos:
            break
        pos = nxt

    if fmt_info is None or pcm_data is None:
        return None
    tag, ch, sr, block_align, bps = fmt_info
    if ch not in (1, 2) or sr == 0:
        return None
    if tag == 1:
        if bps == 16:
            return encode_pcm16_wav(sr, ch, pcm_data[: len(pcm_data) - (len(pcm_data) & 1)])
        if bps == 8:
            samples = array.array("h", ((b - 128) << 8 for b in pcm_data))
            if sys.byteorder != "little":
                samples.byteswap()
            return encode_pcm16_wav(sr, ch, samples.tobytes())
        return None
    if tag == 0x0011:  # IMA ADPCM WAV (used by Westwood `ceva*.wav` in audio.mix)
        decoded = decode_ima_adpcm_blocks(pcm_data, ch, block_align or 512)
        if not decoded:
            return None
        return encode_pcm16_wav(sr, ch, decoded)
    return None


# =============================================================================
# INI Parsing, Two-Pass Dynamic Filename Harvester, & Tactical Audio Extraction
# =============================================================================

_INI_LIST_SECTIONS = frozenset(
    {
        "buildingtypes",
        "infantrytypes",
        "vehicletypes",
        "aircrafttypes",
        "overlaytypes",
        "animations",
        "voxelanims",
        "superweapontypes",
        "smudgetypes",
        "terraintypes",
        "projectiles",
        "weapons",
        "particles",
        "particlesystems",
        "multimaps",
        "scenariolist",
    }
)

_INI_ASSET_KEYS = frozenset(
    {
        "image",
        "cameo",
        "altcameo",
        "cameopcx",
        "altcameopcx",
        "sidebarimage",
        "sidebarpcx",
        "buildup",
        "bibshape",
        "alphaimage",
        "voxelanim",
        "turretanim",
        "deployinganim",
        "underdooranim",
        "dooranim",
        "productionanim",
        "preproductionanim",
        "startanim",
        "endanim",
        "damageanim",
        "rubble",
        "anim",
        "animlist",
        "weaponanim",
        "explosion",
        "cursor",
        "shp",
        "vxl",
        "filename",
    }
)

_INI_ANIM_PREFIXES = ("activeanim", "idleanim", "superanim", "specialanim")
_INI_BOOL_SKIP = frozenset({"yes", "no", "true", "false", "none", "<none>", "null"})
_VALID_STEM_RE = re.compile(r"^[a-z0-9_.\-$]+$")
_UNKNOWN_KEY_RE = re.compile(r"^unknown_([0-9a-f]{8})\.bin$")

_HARVEST_INI_PREFIXES = (
    "rules",
    "art",
    "temperat",
    "snow",
    "urban",
    "urbann",
    "newurban",
    "desert",
    "lunar",
    "sound",
    "eva",
    "ui",
    "battle",
    "mission",
    "mapsel",
    "mpmaps",
    "mpmodes",
    "theme",
)

_BOOT_CORE_INI_PREFIXES = (
    "rules",
    "art",
    "temperat",
    "snow",
    "urban",
    "urbann",
    "newurban",
    "desert",
    "lunar",
    "sound",
    "eva",
    "battle",
    "ui",
    "mission",
    "mapsel",
    "mpmodes",
    "modcd",
)

_THEATER_INI_PREFIXES = ("temperat", "snow", "urban", "urbann", "newurban", "desert", "lunar")
_THEATER_EXTS = (".tem", ".sno", ".urb", ".ubn", ".des", ".lun")


def _parse_ini_sections(raw_bytes: bytes) -> dict[str, dict[str, str]]:
    """Fast tolerant Westwood/Ares INI parser returning `{section_lower: {key_lower: value}}`."""
    text = raw_bytes.decode("latin1", errors="ignore")
    sections: dict[str, dict[str, str]] = {}
    current: dict[str, str] | None = None
    for line in text.splitlines():
        semi = line.find(";")
        if semi != -1:
            line = line[:semi]
        s = line.strip()
        if not s:
            continue
        if s[0] == "[":
            end_br = s.find("]")
            if end_br > 1:
                sec = s[1:end_br].strip().lower()
                current = sections.setdefault(sec, {})
                # Capture Ares `[Child]:[Parent]` parent stem as synthetic `_parent`
                rest = s[end_br + 1 :].strip()
                if rest.startswith(":[") and "]" in rest:
                    parent = rest[2 : rest.find("]")].strip().lower()
                    if parent:
                        current.setdefault("__parent__", parent)
            continue
        if current is None:
            continue
        eq = s.find("=")
        if eq > 0:
            k = s[:eq].strip().lower()
            v = s[eq + 1 :].strip()
            if k and v:
                current[k] = v
    return sections


def _clean_stem_token(raw: str) -> str | None:
    tok = raw.strip().strip('"').strip("'").lower()
    if not tok or len(tok) > 32 or tok in _INI_BOOL_SKIP:
        return None
    if tok[0].isdigit() and tok.replace("-", "").replace(".", "").isdigit():
        return None
    if not _VALID_STEM_RE.match(tok):
        return None
    return tok


def _mix_priority_key(rel_posix_lower: str) -> tuple[int, int, str]:
    """Returns deterministic Westwood/YR/MO MIX load priority (lower loads first, higher overrides)."""
    if "/" in rel_posix_lower:
        return (0, 0, rel_posix_lower)
    m = re.match(r"^(ecache|expand)(md|mo)?(\d+)\.mix$", rel_posix_lower)
    if m:
        kind, branch, num_str = m.group(1), m.group(2) or "", m.group(3)
        num = int(num_str)
        if branch == "":
            tier = 30 if kind == "ecache" else 35
        elif branch == "md":
            tier = 60 if kind == "ecache" else 65
        else:
            tier = 80 if kind == "ecache" else 85
        return (tier, num, rel_posix_lower)

    if rel_posix_lower in (
        "wdt.mix",
        "theme.mix",
        "mov01.mix",
        "mov02.mix",
        "maps01.mix",
        "maps02.mix",
        "multi.mix",
    ):
        return (10, 0, rel_posix_lower)
    if rel_posix_lower == "language.mix":
        return (15, 0, rel_posix_lower)
    if rel_posix_lower == "ra2.mix":
        return (20, 0, rel_posix_lower)
    if rel_posix_lower in ("thememd.mix", "movmd03.mix", "mapsmd03.mix", "multimd.mix"):
        return (40, 0, rel_posix_lower)
    if rel_posix_lower == "langmd.mix":
        return (45, 0, rel_posix_lower)
    if rel_posix_lower == "ra2md.mix":
        return (50, 0, rel_posix_lower)
    if rel_posix_lower in ("thememo.mix", "movmo03.mix", "mapsmo03.mix", "multimo.mix"):
        return (70, 0, rel_posix_lower)
    return (25, 0, rel_posix_lower)


def _harvest_and_resolve_unknowns(
    assets: dict[str, tuple[bytes, str, int]],
    known_resolved_names: set[str],
    check_classic: bool,
    resolved_id_cache: dict[int, str] | None = None,
) -> int:
    """Pass-2 INI + `audio.idx` dynamic filename harvester resolving `unknown_<8hex>.bin` entries."""
    unknown_ids: dict[int, str] = {}
    for key in assets:
        m = _UNKNOWN_KEY_RE.match(key)
        if m:
            unknown_ids[int(m.group(1), 16)] = key
    if not unknown_ids:
        return 0

    # Fast-path: resolve any hashes already discovered by an earlier edition in this build
    resolved_count = 0
    if resolved_id_cache:
        for h, unk_key in list(unknown_ids.items()):
            cached_name = resolved_id_cache.get(h)
            if cached_name is None:
                continue
            unknown_ids.pop(h, None)
            unk_entry = assets.pop(unk_key, None)
            if unk_entry is None:
                continue
            existing = assets.get(cached_name)
            if existing is None or unk_entry[2] >= existing[2]:
                src_prefix = unk_entry[1].rsplit("/", 1)[0]
                assets[cached_name] = (unk_entry[0], f"{src_prefix}/{cached_name}", unk_entry[2])
            resolved_count += 1
        if not unknown_ids:
            return resolved_count

    general_stems: set[str] = set()
    building_art_stems: set[str] = set()
    palette_stems: set[str] = set()
    audio_stems: set[str] = set()
    # Map (prefix, theater_ext_bytes) -> max_tiles_in_set so each theater only tests its own ext!
    tileset_specs: dict[tuple[str, bytes], int] = {}
    direct_candidates: set[str] = set(known_resolved_names)

    def _theater_ext_for_ini(basename: str) -> bytes | None:
        if basename.startswith("temperat"):
            return b".TEM"
        if basename.startswith("snow"):
            return b".SNO"
        if basename.startswith(("urbann", "newurban")):
            return b".UBN"
        if basename.startswith("urban"):
            return b".URB"
        if basename.startswith("desert"):
            return b".DES"
        if basename.startswith("lunar"):
            return b".LUN"
        return None

    for key, (payload, _src, _ord) in list(assets.items()):
        if not key.endswith(".ini"):
            continue
        base = key.rsplit("/", 1)[-1]
        if base.startswith("ai") or key.startswith("ini/game options/"):
            continue
        if not (key.startswith("ini/") or base.startswith(_HARVEST_INI_PREFIXES)):
            continue
        sections = _parse_ini_sections(payload)
        theater_ext_b = _theater_ext_for_ini(base)
        is_art = base.startswith("art")
        is_eva = base.startswith("eva")
        is_sound = base.startswith("sound")

        for sec, kv in sections.items():
            # Skip Westwood/FinalAlert AI GUID sections like `0A1B2C3D-G`
            if sec.endswith("-g") and len(sec) >= 9:
                continue
            s_tok = _clean_stem_token(sec)
            if s_tok:
                general_stems.add(s_tok)
                if is_art and (
                    "foundation" in kv
                    or "newtheater" in kv
                    or "buildup" in kv
                    or "activeanim" in kv
                    or "bibshape" in kv
                ):
                    building_art_stems.add(s_tok)

            if theater_ext_b is not None and sec.startswith("tileset"):
                fn = _clean_stem_token(kv.get("filename", ""))
                if fn:
                    try:
                        n_tiles = int(kv.get("tilesinset", "16"))
                    except ValueError:
                        n_tiles = 16
                    tkey = (fn, theater_ext_b)
                    prev = tileset_specs.get(tkey, 0)
                    if n_tiles > prev:
                        tileset_specs[tkey] = min(max(n_tiles, 1), 64)

            if sec in _INI_LIST_SECTIONS:
                for val in kv.values():
                    for part in val.split(","):
                        tok = _clean_stem_token(part)
                        if tok:
                            general_stems.add(tok)
                            if sec == "buildingtypes":
                                building_art_stems.add(tok)

            for k, val in kv.items():
                if k == "__parent__":
                    tok = _clean_stem_token(val)
                    if tok:
                        general_stems.add(tok)
                    continue
                if k in ("palette", "custompalette"):
                    tok = _clean_stem_token(val)
                    if tok:
                        palette_stems.add(tok)
                    continue
                if is_eva and k in ("allied", "russian", "soviet", "yuri", "foehn", "china", "sound"):
                    tok = _clean_stem_token(val)
                    if tok:
                        audio_stems.add(tok)
                    continue
                if is_sound and k == "sounds":
                    for part in re.split(r"[\s,]+", val):
                        tok = _clean_stem_token(part)
                        if tok:
                            audio_stems.add(tok.lstrip("$"))
                    continue
                is_anim_key = any(k.startswith(p) for p in _INI_ANIM_PREFIXES)
                if k in _INI_ASSET_KEYS or is_anim_key:
                    if is_anim_key and (
                        k.endswith(("x", "y", "z", "zadjust", "ysort", "powered", "delay", "loop"))
                    ):
                        continue
                    for part in val.split(","):
                        tok = _clean_stem_token(part)
                        if not tok:
                            continue
                        if "." in tok:
                            direct_candidates.add(tok)
                            base_tok = tok.rsplit(".", 1)[0]
                            if base_tok:
                                general_stems.add(base_tok)
                        else:
                            general_stems.add(tok)
                            if (
                                k in ("buildup", "bibshape")
                                or is_anim_key
                                or (k == "image" and len(tok) >= 4 and len(tok) <= 8 and tok[1] in ("a", "g", "t"))
                            ):
                                building_art_stems.add(tok)

    # Also harvest audio stems directly from audio.idx / audiomd.idx if present
    for idx_name in ("audio.idx", "audiomd.idx"):
        if idx_name in assets:
            for clip_name in parse_audio_idx(assets[idx_name][0]):
                audio_stems.add(clip_name)

    _crc32 = zlib.crc32
    _mask = _MASK32
    _unk_get = unknown_ids.get

    def _commit_match(h: int, unk_key: str, cand_lower: str) -> None:
        nonlocal resolved_count
        unknown_ids.pop(h, None)
        unk_entry = assets.pop(unk_key, None)
        if unk_entry is None:
            return
        clean_target = sanitize_logical_path(cand_lower)
        if resolved_id_cache is not None:
            resolved_id_cache[h] = clean_target
        existing = assets.get(clean_target)
        if existing is None or unk_entry[2] >= existing[2]:
            src_prefix = unk_entry[1].rsplit("/", 1)[0]
            assets[clean_target] = (unk_entry[0], f"{src_prefix}/{clean_target}", unk_entry[2])
        resolved_count += 1

    def try_bytes_crc(upper_bytes: bytes) -> None:
        n = len(upper_bytes)
        rem = n & 3
        if rem:
            b0 = upper_bytes[n - rem]
            if rem == 1:
                padded = upper_bytes + bytes((1, b0, b0))
            elif rem == 2:
                padded = upper_bytes + bytes((2, b0))
            else:
                padded = upper_bytes + b"\x03"
            h = _crc32(padded) & _mask
        else:
            h = _crc32(upper_bytes) & _mask
        unk_key = _unk_get(h)
        if unk_key is not None:
            _commit_match(h, unk_key, upper_bytes.decode("ascii").lower())

    def try_candidate(cand: str, allow_classic: bool = False) -> None:
        if not unknown_ids:
            return
        raw_up = cand.upper().encode("ascii", errors="ignore")
        n = len(raw_up)
        rem = n & 3
        if rem:
            b0 = raw_up[n - rem]
            if rem == 1:
                padded = raw_up + bytes((1, b0, b0))
            elif rem == 2:
                padded = raw_up + bytes((2, b0))
            else:
                padded = raw_up + b"\x03"
            h = _crc32(padded) & _mask
        else:
            h = _crc32(raw_up) & _mask
        unk_key = _unk_get(h)
        if unk_key is not None:
            _commit_match(h, unk_key, cand)
            return
        if allow_classic and check_classic:
            h2 = classic_td_mix_hash(cand)
            unk_key2 = _unk_get(h2)
            if unk_key2 is not None:
                _commit_match(h2, unk_key2, cand)

    # 1. Direct filenames (already carrying extensions or discovered via LMD/loose files)
    for cand in direct_candidates:
        try_candidate(cand, allow_classic=True)

    # 2. Audio stems (.wav, .aud)
    for astem in audio_stems:
        if not unknown_ids:
            break
        try_candidate(f"{astem}.wav", allow_classic=True)
        try_candidate(f"{astem}.aud", allow_classic=True)

    # 3. Palette stems
    for pstem in palette_stems:
        if not unknown_ids:
            break
        base_p = pstem[:-4] if pstem.endswith(".pal") else pstem
        try_candidate(f"{base_p}.pal", allow_classic=True)
        bp_up = base_p.upper().encode("ascii", errors="ignore")
        for th in (b"TEM.PAL", b"SNO.PAL", b"URB.PAL", b"UBN.PAL", b"DES.PAL", b"LUN.PAL"):
            try_bytes_crc(bp_up + th)

    # 4. General stems: direct extensions + voxel turret/barrel + cameos (fast uppercase bytes!)
    direct_exts_b = (
        b".SHP", b".VXL", b".HVA", b".TEM", b".SNO", b".URB", b".UBN", b".DES", b".LUN",
        b".PAL", b".WAV", b".AUD", b".MAP", b".MPR", b".PCX", b".CSF",
        b"TUR.VXL", b"TUR.HVA", b"BARL.VXL", b"BARL.HVA",
        b"ICON.SHP", b"ICO.SHP", b"UICO.SHP", b"ICON.PCX", b"UICO.PCX", b"ICO.PCX",
    )
    classic_exts = (".shp", ".pal", ".wav", ".aud")
    for stem in general_stems:
        if not unknown_ids:
            break
        s = stem.lstrip("$")
        if not s:
            continue
        if "." in s:
            try_candidate(s, allow_classic=True)
            s = s.rsplit(".", 1)[0]
            if not s:
                continue
        s_up = s.upper().encode("ascii", errors="ignore")
        if not s_up:
            continue
        for ext_b in direct_exts_b:
            try_bytes_crc(s_up + ext_b)
        if check_classic and len(s) <= 8:
            for ce in classic_exts:
                h2 = classic_td_mix_hash(f"{s}{ce}")
                uk2 = _unk_get(h2)
                if uk2 is not None:
                    _commit_match(h2, uk2, f"{s}{ce}")

    # 5. Building `NewTheater` 2nd-letter swaps (RA2/TS CRC-32 only — deduplicated pure bytes!)
    theater_swap_b = (b"G", b"A", b"T", b"S", b"U", b"N", b"D", b"L")
    bldg_core_sufs_b = (b"", b"MK", b"_A", b"_B", b"_AD", b"_BD")
    bldg_extra_sufs_b = (
        b"_C", b"_D", b"_E", b"_F", b"_CD", b"_DD", b"_ED", b"_FD",
        b"L1", b"L2", b"L3", b"L4", b"BB", b"DP", b"S",
    )
    bldg_exts_all_b = (b".SHP", b".TEM", b".SNO", b".URB", b".UBN", b".DES", b".LUN")
    bldg_exts_short_b = (b".SHP", b".TEM")
    seen_swapped_full: set[bytes] = set()
    seen_swapped_bare: set[bytes] = set()
    for stem in building_art_stems:
        if not unknown_ids:
            break
        s = stem.rsplit(".", 1)[0] if "." in stem else stem
        if len(s) < 3 or len(s) > 10 or "-" in s:
            continue
        s_up = s.upper().encode("ascii", errors="ignore")
        if len(s_up) < 3:
            continue
        # Stems that already carry an anim/buildup suffix (`_A`, `_AD`, `MK`) only need 2nd-letter swaps, not re-suffixing!
        already_suffixed = (b"_" in s_up) or s_up.endswith((b"MK", b"BB", b"DP"))
        if s_up[1] in (65, 71, 84):  # 'A', 'G', 'T'
            p0 = s_up[:1]
            tail = s_up[2:]
            canon_key = p0 + tail
            if already_suffixed:
                if canon_key in seen_swapped_bare:
                    continue
                seen_swapped_bare.add(canon_key)
                for ch_b in theater_swap_b:
                    swapped = p0 + ch_b + tail
                    for ext_b in bldg_exts_all_b:
                        try_bytes_crc(swapped + ext_b)
            else:
                if canon_key in seen_swapped_full:
                    continue
                seen_swapped_full.add(canon_key)
                for ch_b in theater_swap_b:
                    swapped = p0 + ch_b + tail
                    for suf_b in bldg_core_sufs_b:
                        base_b = swapped + suf_b
                        for ext_b in bldg_exts_all_b:
                            try_bytes_crc(base_b + ext_b)
                    for suf_b in bldg_extra_sufs_b:
                        base_b = swapped + suf_b
                        for ext_b in bldg_exts_short_b:
                            try_bytes_crc(base_b + ext_b)
        elif not already_suffixed:
            if s_up in seen_swapped_full:
                continue
            seen_swapped_full.add(s_up)
            for suf_b in bldg_core_sufs_b:
                base_b = s_up + suf_b
                for ext_b in bldg_exts_short_b:
                    try_bytes_crc(base_b + ext_b)

    # 6. `[TileSetXXXX]` terrain tiles (scoped to each INI's own theater ext!) + core prefixes
    core_tile_prefixes = (
        "clear",
        "clat",
        "water",
        "shore",
        "cliff",
        "road",
        "bridge",
        "bridges",
        "slope",
        "ramp",
        "rough",
        "sand",
        "pave",
        "tib",
        "gem",
        "rip",
        "cru",
        "glat",
        "dlat",
        "rlat",
        "plat",
        "slat",
    )
    theater_exts_b = (b".TEM", b".SNO", b".URB", b".UBN", b".DES", b".LUN")
    for prefix in core_tile_prefixes:
        for ext_b in theater_exts_b:
            tileset_specs.setdefault((prefix, ext_b), 24)
    tile_variants_b = (b"", b"A", b"B", b"C", b"D", b"E", b"F", b"G")
    seen_shp_prefixes: set[str] = set()
    for (prefix, ext_b), count in tileset_specs.items():
        if not unknown_ids:
            break
        p_up = prefix.upper().encode("ascii", errors="ignore")
        max_idx = max(count + 1, 25)
        do_shp = prefix not in seen_shp_prefixes
        if do_shp:
            seen_shp_prefixes.add(prefix)
        for idx in range(1, max_idx + 1):
            base_idx = p_up + f"{idx:02d}".encode("ascii")
            for var_b in tile_variants_b:
                try_bytes_crc(base_idx + var_b + ext_b)
            if do_shp:
                try_bytes_crc(base_idx + b".SHP")

    return resolved_count


def extract_tactical_audio_clips(
    assets: dict[str, tuple[bytes, str, int]],
    edition_slug: str = "ra2",
) -> int:
    """Extracts essential EVA voice & tactical SFX clips into canonical 16-bit PCM `audio/*.wav`."""
    # Load audio.idx + audio.bag pairs (audiomd overrides audio when both exist)
    bag_sources: list[tuple[dict[str, AudioIdxEntry], bytes, str]] = []
    for idx_key, bag_key in (("audiomd.idx", "audiomd.bag"), ("audio.idx", "audio.bag")):
        if idx_key in assets and bag_key in assets:
            parsed = parse_audio_idx(assets[idx_key][0])
            if parsed:
                bag_sources.append((parsed, assets[bag_key][0], bag_key))

    # Parse eva*.ini and sound*.ini in priority order
    eva_sections: dict[str, dict[str, str]] = {}
    for ini_name in ("eva.ini", "evamd.ini", "evamo.ini"):
        if ini_name in assets:
            for sec, kv in _parse_ini_sections(assets[ini_name][0]).items():
                eva_sections.setdefault(sec, {}).update(kv)

    sound_sections: dict[str, dict[str, str]] = {}
    for ini_name in ("sound.ini", "soundmd.ini", "soundmo.ini"):
        if ini_name in assets:
            for sec, kv in _parse_ini_sections(assets[ini_name][0]).items():
                sound_sections.setdefault(sec, {}).update(kv)

    faction_key_order = {
        "ra2": ("allied", "russian", "soviet"),
        "roc": ("allied", "russian", "soviet"),
        "yr": ("yuri", "allied", "russian", "soviet"),
        "mo": ("foehn", "allied", "yuri", "russian", "soviet"),
    }.get(edition_slug, ("allied", "russian", "yuri", "foehn"))

    max_clip_bytes = 512 * 1024

    def resolve_clip_wav(stems: list[str]) -> tuple[bytes, str] | None:
        seen: set[str] = set()
        for raw_stem in stems:
            stem = raw_stem.strip().lstrip("$").lower()
            if not stem or stem in seen:
                continue
            seen.add(stem)
            wav_key = stem if stem.endswith(".wav") else f"{stem}.wav"
            # Prefer loose/MIX `.wav` (e.g. MO Foehn PCM WAV or RA2/YR `ceva*.wav` IMA ADPCM)
            if wav_key in assets:
                pcm_wav = normalize_wav_to_pcm16(assets[wav_key][0])
                if pcm_wav is not None and 44 < len(pcm_wav) <= max_clip_bytes:
                    return pcm_wav, wav_key
            # Search audio.bag / audiomd.bag via audio.idx
            idx_stem = stem[:-4] if stem.endswith(".wav") else stem
            for idx_map, bag_bytes, bag_label in bag_sources:
                entry = idx_map.get(idx_stem)
                if entry is not None:
                    pcm_wav = decode_audio_bag_entry(entry, bag_bytes)
                    if pcm_wav is not None and 44 < len(pcm_wav) <= max_clip_bytes:
                        return pcm_wav, f"{bag_label}:{idx_stem}"
        return None

    def eva_candidates(section_names: tuple[str, ...], fallbacks: tuple[str, ...]) -> list[str]:
        out: list[str] = []
        for sec in section_names:
            kv = eva_sections.get(sec.lower())
            if not kv:
                continue
            for fk in faction_key_order:
                if fk in kv:
                    out.append(kv[fk])
        out.extend(fallbacks)
        return out

    def sound_candidates(section_names: tuple[str, ...], fallbacks: tuple[str, ...]) -> list[str]:
        out: list[str] = []
        for sec in section_names:
            kv = sound_sections.get(sec.lower())
            if not kv:
                continue
            sounds_val = kv.get("sounds", "")
            for tok in re.split(r"[\s,]+", sounds_val):
                if tok:
                    out.append(tok.lstrip("$"))
        out.extend(fallbacks)
        return out

    targets: list[tuple[str, list[str]]] = [
        (
            "audio/eva_online.wav",
            eva_candidates(
                ("EVA_BattleControlOnline", "EVA_BattlefieldControlOnline", "EVA_EstablishingBattlefieldControl"),
                ("cfoe120", "ceva120", "ceva001", "csof120", "csof001", "cyur120"),
            ),
        ),
        (
            "audio/eva_unit_ready.wav",
            eva_candidates(
                ("EVA_UnitReady",),
                ("cfoe062", "ceva062", "csof062", "cyur062", "ceva052"),
            ),
        ),
        (
            "audio/eva_construction.wav",
            eva_candidates(
                ("EVA_ConstructionComplete",),
                ("cfoe048", "ceva048", "csof048", "cyur048"),
            ),
        ),
        (
            "audio/eva_reinforcements.wav",
            eva_candidates(
                ("EVA_ReinforcementsHaveArrived",),
                ("cfoe038", "ceva038", "csof038", "cyur038"),
            ),
        ),
        (
            "audio/eva_sw_ready.wav",
            eva_candidates(
                (
                    "EVA_NuclearMissileReady",
                    "EVA_IronCurtainReady",
                    "EVA_ChronosphereReady",
                    "EVA_LightningStormReady",
                    "EVA_PsychicDominatorReady",
                ),
                ("cfoe003", "ceva003", "ceva006", "ceva009", "csof003"),
            ),
        ),
        (
            "audio/eva_low_power.wav",
            eva_candidates(
                ("EVA_LowPower",),
                ("cfoe053", "ceva053", "csof053", "cyur053"),
            ),
        ),
        (
            "audio/eva_victory.wav",
            eva_candidates(
                ("EVA_MissionAccomplished",),
                ("cfoe013", "ceva013", "csof013", "cyur013"),
            ),
        ),
        (
            "audio/eva_defeat.wav",
            eva_candidates(
                ("EVA_MissionFailed",),
                ("cfoe014", "ceva014", "csof014", "cyur014"),
            ),
        ),
        (
            "audio/click.wav",
            sound_candidates(
                ("PlaceBuilding", "ButtonClick", "GenericClick", "MenuClick"),
                ("uplace", "umoplace", "utab", "umenucl1", "ubutton", "gclick1"),
            ),
        ),
        (
            "audio/select.wav",
            sound_candidates(
                ("GISelect", "GrizzlyTankSelect", "ConscriptSelect", "RhinoTankSelect"),
                ("igisea", "vgrasea", "vgrisel", "vconsel", "idogsela"),
            ),
        ),
        (
            "audio/move.wav",
            sound_candidates(
                ("GIMove", "GrizzlyTankMove", "ConscriptMove", "RhinoTankMove"),
                ("igimoa", "vgramoa", "vgrimova", "vconmova", "idogmova"),
            ),
        ),
        (
            "audio/cannon.wav",
            sound_candidates(
                ("GrizzlyTankAttack", "RhinoTankAttack", "ApocalypseAttack"),
                ("vgriatta", "vrhiatta", "bgriatta", "vturrwea", "vrhinoata"),
            ),
        ),
        (
            "audio/explode.wav",
            sound_candidates(
                ("BuildingDie", "TankDie", "Explosion"),
                ("gexp01a", "gexp05a", "gexp06a", "gexp10a", "bexp01a"),
            ),
        ),
    ]

    extracted = 0
    for target_path, candidates in targets:
        if target_path in assets:
            continue
        found = resolve_clip_wav(candidates)
        if found is not None:
            wav_bytes, src_desc = found
            assets[target_path] = (wav_bytes, f"extracted:{src_desc}", 900_000)
            extracted += 1
    return extracted


_BOOT_SKIP_MIXES = frozenset(
    {
        "mov01.mix",
        "mov02.mix",
        "movmd03.mix",
        "movmo03.mix",
        "theme.mix",
        "thememd.mix",
        "thememo.mix",
        "wdt.mix",
    }
)
_BOOT_SKIP_LOOSE_EXTS = frozenset(
    {".exe", ".dll", ".sys", ".bik", ".vqa", ".bmp", ".tlb", ".lcf", ".dat", ".pdb", ".log", ".pdf", ".mp3", ".ogg"}
)
_MAP_EXTS = frozenset({".map", ".mpr", ".mmx", ".yro", ".yrm"})


def scan_edition_directory(
    edition_dir: pathlib.Path,
    edition_slug: str = "ra2",
    boot_only: bool = False,
    mix_cache: dict[tuple[int, bytes], MixUnpackResult] | None = None,
    resolved_id_cache: dict[int, str] | None = None,
) -> tuple[dict[str, tuple[bytes, str]], int]:
    """Collects MIX-unpacked assets and loose file overlays from one edition directory.

    Performs:
    - Pass 1: Priority-ordered `.mix` unpacking (base -> expansion -> YR -> MO) + loose overlays.
    - Pass 2: Dynamic INI + `audio.idx` filename harvester resolving `unknown_<8hex>.bin` IDs.
    - Pass 3: Essential EVA & tactical SFX extraction from `audio.idx`+`audio.bag` / IMA WAVs.
    """
    ordered_assets: dict[str, tuple[bytes, str, int]] = {}
    known_resolved_names: set[str] = set()
    quarantined_poison = 0
    has_classic_mix = False
    order_seq = 0

    if not edition_dir.is_dir():
        return {}, quarantined_poison

    all_files = sorted(p for p in edition_dir.rglob("*") if p.is_file() and not p.name.startswith("."))

    # Pass 1a: Unpack `.mix` archives in authentic Westwood/YR/MO precedence order
    mix_files: list[tuple[tuple[int, int, str], str, pathlib.Path]] = []
    loose_files: list[tuple[str, pathlib.Path]] = []
    loose_maps: list[tuple[int, str, pathlib.Path]] = []
    for fp in all_files:
        rel = fp.relative_to(edition_dir).as_posix()
        rel_low = rel.lower()
        suffix = fp.suffix.lower()
        if suffix == ".mix":
            if boot_only and (rel_low in _BOOT_SKIP_MIXES or "/" in rel_low):
                continue
            mix_files.append((_mix_priority_key(rel_low), rel_low, fp))
        else:
            if boot_only:
                if rel_low.startswith("map editor/") or suffix in _BOOT_SKIP_LOOSE_EXTS:
                    continue
                if suffix in _MAP_EXTS:
                    sz = fp.stat().st_size
                    if 4096 <= sz <= 400 * 1024:
                        loose_maps.append((sz, rel, fp))
                    continue
            loose_files.append((rel, fp))

    if boot_only and loose_maps:
        # Only read up to 6 smallest valid loose maps in boot-only mode (avoids 700+ MO maps I/O)
        loose_maps.sort(key=lambda item: (0 if item[1].lower().startswith(("all01", "sov01")) else 1, item[0], item[1]))
        for _, rel, fp in loose_maps[:6]:
            loose_files.append((rel, fp))

    mix_files.sort(key=lambda item: item[0])
    for _, rel_low, fp in mix_files:
        order_seq += 1
        unpacked: MixUnpackResult | None = None
        if mix_cache is not None:
            st_size = fp.stat().st_size
            with fp.open("rb") as fh:
                head = fh.read(65536)
                mid = b""
                tail = b""
                if st_size > 131072:
                    fh.seek(st_size // 2)
                    mid = fh.read(65536)
                    fh.seek(max(0, st_size - 65536))
                    tail = fh.read(65536)
            cache_key = (st_size, hashlib.blake2b(head + mid + tail, digest_size=16).digest())
            unpacked = mix_cache.get(cache_key)
            if unpacked is None:
                unpacked = unpack_mix_bytes(fp.read_bytes(), source_name=rel_low)
                mix_cache[cache_key] = unpacked
        else:
            unpacked = unpack_mix_bytes(fp.read_bytes(), source_name=rel_low)
        quarantined_poison += unpacked.quarantined_poison_entries
        has_classic_mix = has_classic_mix or unpacked.has_classic_header
        for inner_name, payload in sorted(unpacked.files.items()):
            key = sanitize_logical_path(inner_name)
            ordered_assets[key] = (payload, f"{rel_low}/{inner_name}", order_seq)
            if not _UNKNOWN_KEY_RE.match(key):
                known_resolved_names.add(key.rsplit("/", 1)[-1])

    # Pass 1b: Overlay loose files (highest priority, matching Westwood search order)
    for rel, fp in loose_files:
        key = sanitize_logical_path(rel)
        ordered_assets[key] = (fp.read_bytes(), f"loose:{key}", 1_000_000)
        known_resolved_names.add(key.rsplit("/", 1)[-1])

    # Pass 2: Two-Pass INI + `audio.idx` Dynamic Filename Harvester
    _harvest_and_resolve_unknowns(
        ordered_assets,
        known_resolved_names=known_resolved_names,
        check_classic=has_classic_mix,
        resolved_id_cache=resolved_id_cache,
    )

    # Pass 3: Extract essential EVA & tactical SFX clips into canonical `audio/*.wav`
    extract_tactical_audio_clips(ordered_assets, edition_slug=edition_slug)

    return {k: (v[0], v[1]) for k, v in ordered_assets.items()}, quarantined_poison


# =============================================================================
# Single-Request Fast Web Boot Bundle (`RA2PACK1`) & Curated Asset Selection
# =============================================================================

_CORE_SIGNATURE_TECHNOS: tuple[str, ...] = (
    # Core base & tech buildings across RA2 / RoC / YR / MO
    "gacnst", "nacnst", "cacnst", "yacnst", "facnst",
    "gapowr", "napowr", "yapowr", "fapowr", "naapwr", "nanrct",
    "garefn", "narefn", "yarefn", "farefn",
    "gapile", "nahand", "yahand", "fapile", "yabrck",
    "gaweap", "naweap", "yaweap", "faweap",
    "garada", "naradr", "gaairc", "amrad", "gayard", "nayard", "yayard",
    "gatech", "natech", "yatech", "fatech", "gaorep", "naclno", "naidrn", "yagrnd",
    "gapill", "nasam", "nalasr", "gacsam", "gaprism", "atesla", "gacan", "gtgcan", "yaggat", "yapsyt",
    "gacspc", "gaweat", "nairon", "namisl", "yappd", "yagntk", "napost", "gawall", "nawall",
    # Core infantry
    "e1", "e2", "gi", "ggi", "cons", "pla", "yuri", "init", "brute", "slav", "dog", "adog",
    "cleg", "sniper", "deso", "shk", "ivan", "flakt", "engineer", "sengineer", "yengineer",
    "seal", "tanya", "spy", "boris", "virus", "lunr",
    # Core vehicles & naval
    "mtnk", "gtnk", "htnk", "apoc", "sref", "amcv", "smcv", "cmcv", "ymcv", "fmcv",
    "cmin", "harv", "smin", "mind", "bfrt", "fv", "ifv", "mgtk", "tnkd", "ttnk",
    "dron", "v3", "flak", "ltnk", "tele", "caos", "dest", "sub", "aegis", "dlph", "sqd",
    "dred", "carrier", "boomer", "cfv", "cdrone", "foehntnk", "ptitan",
    # Core aircraft
    "zep", "orca", "shad", "hornet", "beag", "pdplane", "spyp", "disk", "asw", "v3rock",
)

_CORE_FX_PREFIXES: tuple[str, ...] = (
    "twlt", "vtexpl", "s_bang", "s_brnl", "s_clsn", "s_tumu", "piff", "muzzle",
    "wake", "ring", "nuke", "chronobm", "ironfx", "ionbeam", "fire", "flame", "expl",
)

_CORE_PALETTES: frozenset[str] = frozenset(
    {
        "isotem.pal", "unittem.pal", "cameo.pal", "anim.pal",
        "isosno.pal", "unitsno.pal", "isourb.pal", "uniturb.pal",
        "isoubn.pal", "unitubn.pal", "isodes.pal", "unitdes.pal",
        "isolun.pal", "unitlun.pal", "palette.pal", "temperat.pal",
        "snow.pal", "urban.pal", "newurban.pal", "desert.pal", "lunar.pal",
        "modunititem.pal", "lib.pal", "city.pal", "mousepal.pal", "sidebar.pal",
    }
)


def _primary_ini_name(assets: dict[str, tuple[bytes, str]], candidates: tuple[str, ...]) -> str | None:
    for c in candidates:
        if c in assets:
            return c
    return None


def select_boot_bundle_entries(
    raw_assets: dict[str, tuple[bytes, str]],
    edition_slug: str,
    max_raw_bytes: int = DEFAULT_BOOT_MAX_RAW_BYTES,
) -> list[tuple[str, bytes]]:
    """Selects curated authentic assets for single-request `*_boot.pack` within `max_raw_bytes`."""
    selected: dict[str, bytes] = {}
    used_raw = 0

    def try_add(path: str, force: bool = False) -> bool:
        nonlocal used_raw
        if path in selected or path not in raw_assets:
            return False
        payload = raw_assets[path][0]
        sz = len(payload)
        if not force and used_raw + sz > max_raw_bytes:
            return False
        selected[path] = payload
        used_raw += sz
        return True

    # Parse edition primary rules*.ini & art*.ini for targeted techno/cameo/art discovery
    rules_order = {
        "mo": ("rulesmo.ini", "rulesmd.ini", "rules.ini"),
        "yr": ("rulesmd.ini", "rules.ini"),
    }.get(edition_slug, ("rules.ini", "rulesmd.ini"))
    art_order = {
        "mo": ("artmo.ini", "artmd.ini", "art.ini"),
        "yr": ("artmd.ini", "art.ini"),
    }.get(edition_slug, ("art.ini", "artmd.ini"))

    rules_key = _primary_ini_name(raw_assets, rules_order)
    art_key = _primary_ini_name(raw_assets, art_order)
    rules_secs = _parse_ini_sections(raw_assets[rules_key][0]) if rules_key else {}
    art_secs = _parse_ini_sections(raw_assets[art_key][0]) if art_key else {}

    # -------------------------------------------------------------------------
    # Tier 0: Mandatory Core INIs (edition-scoped), CSF stringtables, Palettes, & Audio
    # -------------------------------------------------------------------------
    if rules_key:
        try_add(rules_key, force=True)
    if art_key:
        try_add(art_key, force=True)

    # Active-edition INI suffix preference avoids bundling obsolete base rules/art/ai in YR/MO
    ed_ini_skip = {
        "mo": {"rules.ini", "rulesmd.ini", "art.ini", "artmd.ini", "sound.ini", "soundmd.ini", "eva.ini", "evamd.ini"},
        "yr": {"rules.ini", "art.ini", "sound.ini", "eva.ini"},
    }.get(edition_slug, set())

    for key in sorted(raw_assets):
        base = key.rsplit("/", 1)[-1]
        sz = len(raw_assets[key][0])
        if key.endswith(".ini") and sz <= 4 * 1024 * 1024:
            if base in ed_ini_skip or base.startswith("ai") or key.startswith("ini/game options/"):
                continue
            if base.startswith(_BOOT_CORE_INI_PREFIXES):
                try_add(key, force=True)
        elif key.endswith(".csf") and not key.startswith("map editor/"):
            if base in ("ra2.csf", "ra2md.csf", "ra2mo.csf") or base.startswith("stringtable"):
                try_add(key, force=True)
        elif key.endswith(".pal") and (base in _CORE_PALETTES or sz <= 1024):
            try_add(key, force=True)
        elif key.startswith("audio/") and key.endswith(".wav"):
            try_add(key, force=True)

    # Also add any Palette= / CustomPalette= referenced in active art*.ini
    for kv in art_secs.values():
        for pk in ("palette", "custompalette"):
            val = _clean_stem_token(kv.get(pk, ""))
            if not val:
                continue
            b = val[:-4] if val.endswith(".pal") else val
            for cand in (f"{b}.pal", f"{b}tem.pal", f"{b}sno.pal", f"{b}urb.pal"):
                try_add(cand, force=True)

    # -------------------------------------------------------------------------
    # Tier 1: Core Temperate & Secondary Theater Terrain Tiles + Ore/Gem Overlays + 1-2 Maps
    # -------------------------------------------------------------------------
    tile_priority_keys: list[str] = []
    # Signature temperate tiles & ore/gem overlays first
    for idx in range(1, 21):
        tile_priority_keys.append(f"clear{idx:02d}.tem")
        tile_priority_keys.append(f"clat{idx:02d}.tem")
        tile_priority_keys.append(f"clat{idx:02d}a.tem")
        tile_priority_keys.append(f"tib{idx:02d}.tem")
        tile_priority_keys.append(f"gem{idx:02d}.tem")
    for prefix, limit in (
        ("water", 6),
        ("shore", 14),
        ("cliff", 14),
        ("road", 20),
        ("bridge", 12),
        ("bridges", 12),
        ("pave", 12),
        ("rough", 12),
        ("slope", 16),
    ):
        for idx in range(1, limit + 1):
            tile_priority_keys.append(f"{prefix}{idx:02d}.tem")
            tile_priority_keys.append(f"{prefix}{idx:02d}a.tem")
    for th in (".sno", ".urb", ".ubn", ".des", ".lun"):
        for base_t in ("clear01", "clear02", "water01", "clat01", "road01", "tib01", "tib02", "tib03", "tib04", "gem01", "gem02"):
            tile_priority_keys.append(f"{base_t}{th}")
    for tk in tile_priority_keys:
        try_add(tk)

    # Reserve 1-2 small authentic campaign/skirmish maps (< 400 KiB) BEFORE sprite budget fills up
    map_candidates: list[tuple[int, int, str]] = []
    for key, (payload, _src) in raw_assets.items():
        if key in selected or key.startswith("map editor/"):
            continue
        ext = pathlib.Path(key).suffix.lower()
        sz = len(payload)
        if ext in _MAP_EXTS and 2048 <= sz <= 400 * 1024:
            base = key.rsplit("/", 1)[-1]
            prio = 0 if base in ("all01t.map", "sov01t.map", "all01umd.map", "sov01umd.map") else 1
            map_candidates.append((prio, sz, key))
    map_candidates.sort()
    added_maps = 0
    for _, _, mkey in map_candidates:
        if added_maps >= 2:
            break
        if try_add(mkey):
            added_maps += 1

    # -------------------------------------------------------------------------
    # Collect Playable Buildable Technos + Superweapons (Signature First!)
    # -------------------------------------------------------------------------
    priority_technos: list[str] = list(_CORE_SIGNATURE_TECHNOS)
    secondary_technos: list[str] = []
    seen_tech: set[str] = set(priority_technos)

    for list_sec in ("buildingtypes", "infantrytypes", "vehicletypes", "aircrafttypes", "superweapontypes"):
        for val in rules_secs.get(list_sec, {}).values():
            tid = val.strip().lower()
            if not tid or tid in seen_tech:
                continue
            kv = rules_secs.get(tid, {})
            if list_sec == "superweapontypes":
                seen_tech.add(tid)
                priority_technos.append(tid)
                continue
            tl_raw = kv.get("techlevel", "")
            try:
                tl = int(tl_raw)
            except ValueError:
                tl = -1
            if 1 <= tl <= 10:
                seen_tech.add(tid)
                secondary_technos.append(tid)

    all_playable_technos = priority_technos + secondary_technos

    def techno_image_stem(tid: str) -> str:
        kv = rules_secs.get(tid, {})
        img = kv.get("image", "").strip().lower()
        return img if img else tid

    # -------------------------------------------------------------------------
    # Tier 2: 100% Cameo Icon Coverage (*icon.shp / *ico.shp / *uico.shp / *.pcx)
    # -------------------------------------------------------------------------
    cameo_candidates: list[str] = ["gtnkicon.shp", "mtnkicon.shp", "powricon.shp", "plaicon.shp", "pluicon.shp", "xunlicon.shp"]
    for tid in all_playable_technos:
        img = techno_image_stem(tid)
        for sec_id in (tid, img):
            for table in (art_secs, rules_secs):
                kv = table.get(sec_id, {})
                for ck in ("cameo", "altcameo", "cameopcx", "altcameopcx", "sidebarimage", "sidebarpcx"):
                    val = _clean_stem_token(kv.get(ck, ""))
                    if not val:
                        continue
                    if "." in val:
                        cameo_candidates.append(val)
                    else:
                        cameo_candidates.append(f"{val}.shp")
                        cameo_candidates.append(f"{val}.pcx")
        for base_id in (tid, img):
            cameo_candidates.extend(
                (
                    f"{base_id}icon.shp",
                    f"{base_id}ico.shp",
                    f"{base_id}uico.shp",
                    f"{base_id}icon.pcx",
                    f"{base_id}uico.pcx",
                )
            )
    for ck in cameo_candidates:
        try_add(ck)

    # Also include any remaining small `*icon.shp` / `*ico.shp` / `*icon.pcx` cameos (<= 32 KiB)
    for key in sorted(raw_assets):
        if key in selected:
            continue
        base = key.rsplit("/", 1)[-1]
        if (
            base.endswith(("icon.shp", "ico.shp", "uico.shp", "icon.pcx", "uico.pcx"))
            and len(raw_assets[key][0]) <= 32 * 1024
        ):
            try_add(key)

    # -------------------------------------------------------------------------
    # Tier 3: Playable Unit/Building Sprites, Voxels + HVAs, Active Anims, & FX
    # -------------------------------------------------------------------------
    def collect_techno_primary_and_anims(tid: str) -> tuple[list[str], list[str]]:
        primary: list[str] = []
        anims: list[str] = []
        img = techno_image_stem(tid)
        art_kv = art_secs.get(img) or art_secs.get(tid) or {}
        stems: list[str] = [img]
        if tid != img:
            stems.append(tid)
        art_img = _clean_stem_token(art_kv.get("image", ""))
        if art_img and art_img not in stems:
            stems.insert(0, art_img)

        is_voxel = art_kv.get("voxel", "").strip().lower() in ("yes", "true", "1")
        for s in stems:
            primary.extend(
                (
                    f"{s}.vxl",
                    f"{s}.hva",
                    f"{s}tur.vxl",
                    f"{s}tur.hva",
                    f"{s}barl.vxl",
                    f"{s}barl.hva",
                )
            )
            if not is_voxel:
                if len(s) >= 3 and s[1] in ("a", "g", "t"):
                    g_swap = f"{s[0]}g{s[2:]}"
                    t_swap = f"{s[0]}t{s[2:]}"
                    primary.extend((f"{g_swap}.shp", f"{g_swap}.tem", f"{t_swap}.shp", f"{t_swap}.tem"))
                primary.extend((f"{s}.shp", f"{s}.tem"))

        for k, v in art_kv.items():
            if k in (
                "activeanim",
                "activeanimtwo",
                "activeanimthree",
                "idleanim",
                "superanim",
                "specialanim",
                "deployinganim",
                "underdooranim",
                "bibshape",
            ):
                anim = _clean_stem_token(v)
                if not anim:
                    continue
                if len(anim) >= 3 and anim[1] in ("a", "g", "t"):
                    anims.append(f"{anim[0]}g{anim[2:]}.shp")
                anims.append(f"{anim}.shp")
        return primary, anims

    # Pass 3a-1: Guaranteed core vanguard/signature bodies (buildings + infantry + tanks + aircraft)
    for must_visual in (
        "ggcnst.shp", "ngcnst.shp", "ygcnst.shp",
        "gi.shp", "e2.shp", "cons.shp", "pla.shp", "init.shp", "brute.shp", "yuri.shp",
        "gtnk.vxl", "gtnk.hva", "gtnktur.vxl", "gtnktur.hva", "gtnkbarl.vxl", "gtnkbarl.hva",
        "mtnk.vxl", "mtnk.hva", "mtnktur.vxl", "mtnktur.hva", "mtnkbarl.vxl", "mtnkbarl.hva",
        "htnk.vxl", "htnk.hva", "htnktur.vxl", "htnktur.hva", "htnkbarl.vxl", "htnkbarl.hva",
        "apoc.vxl", "apoc.hva", "sref.vxl", "sref.hva", "zep.vxl", "zep.hva",
        "cmin.vxl", "cmin.hva", "harv.vxl", "harv.hva", "smin.vxl", "smin.hva",
        "bfrt.vxl", "bfrt.hva", "mind.vxl", "mind.hva", "amcv.vxl", "smcv.vxl",
    ):
        try_add(must_visual)

    priority_anims: list[str] = []
    for tid in priority_technos:
        prim, an = collect_techno_primary_and_anims(tid)
        priority_anims.extend(an)
        for path in prim:
            try_add(path)

    # Pass 3a-2: Secondary playable units/vehicles/infantry primary sprites & voxels (compact first!)
    secondary_anims: list[str] = []
    for tid in secondary_technos:
        if used_raw >= max_raw_bytes - 2 * 1024 * 1024:
            break
        prim, an = collect_techno_primary_and_anims(tid)
        secondary_anims.extend(an)
        for path in prim:
            if path in raw_assets and len(raw_assets[path][0]) <= 384 * 1024:
                try_add(path)

    # Pass 3b: Signature building active/idle animations & core explosion/muzzle FX SHPs
    for path in priority_anims:
        if path in raw_assets and len(raw_assets[path][0]) <= 512 * 1024:
            try_add(path)

    for key in sorted(raw_assets):
        if key in selected or not key.endswith(".shp"):
            continue
        base = key.rsplit("/", 1)[-1]
        if base.startswith(_CORE_FX_PREFIXES) and len(raw_assets[key][0]) <= 256 * 1024:
            try_add(key)

    # Pass 3c: Fill remaining budget with secondary building animations
    for path in secondary_anims:
        if used_raw >= max_raw_bytes - 256 * 1024:
            break
        if path in raw_assets and len(raw_assets[path][0]) <= 384 * 1024:
            try_add(path)

    return sorted(selected.items(), key=lambda kv: kv[0])


def build_ra2pack_bundle(
    entries: list[tuple[str, bytes]],
    compress_mode: str = "zstd",
) -> bytes:
    """Encodes `(logical_path, raw_bytes)` entries into an `RA2PACK1` binary boot bundle.

    Format:
    - `0..8`: ASCII `b"RA2PACK1"`
    - `8..12`: `<I` entry_count
    - Repeated `entry_count` times:
      - `<H` path_len + UTF-8 lowercase logical_path
      - `<B` codec (`0` = raw, `1` = RFC 8878 Zstd frame)
      - `<I` stored_len + payload bytes
    """
    ordered = sorted(entries, key=lambda kv: kv[0])
    out = bytearray(RA2PACK_MAGIC)
    out.extend(struct.pack("<I", len(ordered)))
    for logical_path, raw_bytes in ordered:
        clean_path = sanitize_logical_path(logical_path)
        path_bytes = clean_path.encode("utf-8")
        if len(path_bytes) > 0xFFFF:
            raise ValueError(f"path exceeds u16 length: {clean_path}")
        codec = 0
        payload = raw_bytes
        if compress_mode == "zstd" and raw_bytes:
            _, comp = compress_blob(raw_bytes, "zstd")
            if len(comp) < len(raw_bytes):
                codec = 1
                payload = comp
        out.extend(struct.pack("<H", len(path_bytes)))
        out.extend(path_bytes)
        out.extend(struct.pack("<BI", codec, len(payload)))
        out.extend(payload)
    return bytes(out)


def parse_ra2pack_bundle(bundle: bytes) -> list[tuple[str, int, bytes]]:
    """Parses an `RA2PACK1` binary container into `(logical_path, codec, raw_bytes)` tuples."""
    if len(bundle) < 12 or bundle[:8] != RA2PACK_MAGIC:
        raise ValueError("invalid RA2PACK1 magic or truncated header")
    count = struct.unpack_from("<I", bundle, 8)[0]
    pos = 12
    items: list[tuple[str, int, bytes]] = []
    for _ in range(count):
        if pos + 2 > len(bundle):
            raise ValueError("truncated RA2PACK1 entry path_len")
        plen = struct.unpack_from("<H", bundle, pos)[0]
        pos += 2
        if pos + plen + 5 > len(bundle):
            raise ValueError("truncated RA2PACK1 entry header")
        path = bundle[pos : pos + plen].decode("utf-8")
        pos += plen
        codec, stored_len = struct.unpack_from("<BI", bundle, pos)
        pos += 5
        if pos + stored_len > len(bundle):
            raise ValueError(f"truncated RA2PACK1 entry payload for {path}")
        payload = bundle[pos : pos + stored_len]
        pos += stored_len
        if codec == 0:
            raw = payload
        elif codec == 1:
            raw = decompress_zstd_pure_rle_raw(payload)
        else:
            raise ValueError(f"unsupported RA2PACK1 codec {codec} for {path}")
        items.append((path, codec, raw))
    return items


def build_assets(
    resources_dir: pathlib.Path,
    dist_dir: pathlib.Path,
    compress_mode: str = "zstd",
    audio_format: str = "opus",
    video_format: str = "webm",
    disable_ffmpeg: bool = False,
    boot_only: bool = False,
    max_boot_raw_bytes: int = DEFAULT_BOOT_MAX_RAW_BYTES,
) -> dict[str, Any]:
    """Builds deduplicated CAS blobs, `RA2PACK1` boot bundles, 4-edition manifests, and report."""
    cas_dir = dist_dir / "cas"
    manifests_dir = dist_dir / "manifests"
    packs_dir = dist_dir / "packs"
    manifests_dir.mkdir(parents=True, exist_ok=True)
    packs_dir.mkdir(parents=True, exist_ok=True)
    if not boot_only:
        cas_dir.mkdir(parents=True, exist_ok=True)

    ffmpeg_exe = None if boot_only else resolve_ffmpeg_exe(disable_ffmpeg=disable_ffmpeg)
    written_blobs: dict[str, tuple[int, int]] = {}  # blake3 -> (raw_bytes, stored_bytes)
    b3_cache_by_sha256: dict[str, str] = {}
    mix_cache: dict[tuple[int, bytes], MixUnpackResult] = {}
    resolved_id_cache: dict[int, str] = {}
    per_edition_blobs: dict[str, dict[str, int]] = {}
    edition_summaries: list[dict[str, Any]] = []
    total_quarantined_poison = 0
    total_transcoded_audio = 0
    total_transcoded_video = 0
    combined_raw_bytes = 0

    def fast_digest_hex(data: bytes, sha256_hex: str, allow_sha256_fast_path: bool) -> str:
        cached = b3_cache_by_sha256.get(sha256_hex)
        if cached is not None:
            return cached
        if _native_blake3 is not None or not allow_sha256_fast_path:
            digest = blake3_hex(data)
        else:
            digest = sha256_hex
        b3_cache_by_sha256[sha256_hex] = digest
        return digest

    for ed in EDITIONS:
        slug = ed["slug"]
        ed_dir = resources_dir / ed["dir_name"]
        raw_assets, poison_count = scan_edition_directory(
            ed_dir,
            edition_slug=slug,
            boot_only=boot_only,
            mix_cache=mix_cache,
            resolved_id_cache=resolved_id_cache,
        )
        total_quarantined_poison += poison_count

        # Build single-request `RA2PACK1` fast web boot bundle
        boot_entries = select_boot_bundle_entries(
            raw_assets,
            edition_slug=slug,
            max_raw_bytes=max_boot_raw_bytes,
        )
        pack_codec_mode = "zstd" if compress_mode != "none" else "none"
        pack_bytes = build_ra2pack_bundle(
            boot_entries,
            compress_mode=pack_codec_mode,
        )
        pack_rel = f"packs/{slug}_boot.pack"
        (packs_dir / f"{slug}_boot.pack").write_bytes(pack_bytes)
        boot_pack_sha256 = hashlib.sha256(pack_bytes).hexdigest()
        boot_pack_fast_hash = boot_only and _native_blake3 is None and len(pack_bytes) > 512 * 1024
        boot_pack_blake3 = (
            blake3_hex(boot_pack_sha256.encode("ascii"))
            if boot_pack_fast_hash
            else blake3_hex(pack_bytes)
        )

        entries: dict[str, dict[str, Any]] = {}
        ed_unique: dict[str, int] = {}
        ed_total_raw = 0
        ed_total_stored = 0

        if boot_only:
            # Read stored_len & codec directly from the encoded RA2PACK1 stream (zero double-compress!)
            pack_stored_meta: dict[str, tuple[str, int]] = {}
            pos = 12
            cnt = struct.unpack_from("<I", pack_bytes, 8)[0]
            for _ in range(cnt):
                plen = struct.unpack_from("<H", pack_bytes, pos)[0]
                pos += 2
                pstr = pack_bytes[pos : pos + plen].decode("utf-8")
                pos += plen
                c_id, slen = struct.unpack_from("<BI", pack_bytes, pos)
                pos += 5 + slen
                pack_stored_meta[pstr] = ("zstd" if c_id == 1 else "raw", slen)

            boot_total_raw = sum(len(b) for _, b in boot_entries)
            use_fast_entry_hash = _native_blake3 is None and boot_total_raw > 1024 * 1024
            for logical_path, final_raw in boot_entries:
                source_ref = raw_assets[logical_path][1]
                s256 = hashlib.sha256(final_raw).hexdigest()
                b3 = fast_digest_hex(final_raw, s256, allow_sha256_fast_path=use_fast_entry_hash)
                codec, stored_len = pack_stored_meta.get(logical_path, ("raw", len(final_raw)))
                if b3 not in written_blobs:
                    written_blobs[b3] = (len(final_raw), stored_len)
                ed_unique[b3] = len(final_raw)
                ed_total_raw += len(final_raw)
                ed_total_stored += stored_len
                entries[logical_path] = {
                    "logical_path": logical_path,
                    "blake3": b3,
                    "sha256": s256,
                    "raw_bytes": len(final_raw),
                    "stored_bytes": stored_len,
                    "codec": codec,
                    "source": source_ref,
                    "media_kind": classify_media_kind(logical_path),
                }
        else:
            for logical_path, (raw_bytes, source_ref) in sorted(raw_assets.items()):
                final_path, final_raw, did_transcode = transcode_media_bytes(
                    logical_path,
                    raw_bytes,
                    ffmpeg_exe=ffmpeg_exe,
                    audio_format=audio_format,
                    video_format=video_format,
                )
                if did_transcode:
                    if pathlib.Path(logical_path).suffix.lower() in AUDIO_EXTENSIONS:
                        total_transcoded_audio += 1
                    else:
                        total_transcoded_video += 1

                s256 = hashlib.sha256(final_raw).hexdigest()
                b3 = fast_digest_hex(final_raw, s256, allow_sha256_fast_path=False)
                codec, stored_bytes = compress_blob(final_raw, compress_mode)

                blob_path = cas_dir / b3
                if b3 not in written_blobs:
                    blob_path.write_bytes(stored_bytes)
                    written_blobs[b3] = (len(final_raw), len(stored_bytes))

                ed_unique[b3] = len(final_raw)
                ed_total_raw += len(final_raw)
                ed_total_stored += len(stored_bytes)

                entries[final_path] = {
                    "logical_path": final_path,
                    "blake3": b3,
                    "sha256": s256,
                    "raw_bytes": len(final_raw),
                    "stored_bytes": len(stored_bytes),
                    "codec": codec,
                    "source": source_ref,
                    "media_kind": classify_media_kind(final_path),
                }

        manifest = {
            "schema": EDITION_MANIFEST_SCHEMA,
            "edition": slug,
            "version": ed["version"],
            "fallback_chain": ed["fallback_chain"],
            "boot_pack": pack_rel,
            "boot_pack_blake3": boot_pack_blake3,
            "boot_pack_sha256": boot_pack_sha256,
            "boot_pack_bytes": len(pack_bytes),
            "boot_pack_entries": len(boot_entries),
            "entries": dict(sorted(entries.items())),
        }
        (manifests_dir / f"{slug}.json").write_text(
            json.dumps(manifest, indent=2, ensure_ascii=False) + "\n",
            encoding="utf-8",
        )

        combined_raw_bytes += ed_total_raw
        per_edition_blobs[slug] = ed_unique
        resolved_total = sum(1 for k in raw_assets if not _UNKNOWN_KEY_RE.match(k))
        unresolved_total = len(raw_assets) - resolved_total
        edition_summaries.append(
            {
                "edition": slug,
                "dir_name": ed["dir_name"],
                "present": ed_dir.is_dir(),
                "logical_files": len(entries),
                "scanned_resolved_files": resolved_total,
                "scanned_unresolved_files": unresolved_total,
                "boot_pack": pack_rel,
                "boot_pack_entries": len(boot_entries),
                "boot_pack_bytes": len(pack_bytes),
                "boot_pack_blake3": boot_pack_blake3,
                "unique_blobs": len(ed_unique),
                "total_raw_bytes": ed_total_raw,
                "unique_raw_bytes": sum(ed_unique.values()),
                "total_stored_bytes": ed_total_stored,
                "quarantined_poison_entries": poison_count,
            }
        )

    slugs = [ed["slug"] for ed in EDITIONS]
    pairwise_overlaps: list[dict[str, Any]] = []
    for i, a in enumerate(slugs):
        for b in slugs[i + 1 :]:
            shared = set(per_edition_blobs[a].keys()) & set(per_edition_blobs[b].keys())
            pairwise_overlaps.append(
                {
                    "edition_a": a,
                    "edition_b": b,
                    "shared_blobs": len(shared),
                    "shared_raw_bytes": sum(per_edition_blobs[a][h] for h in shared),
                }
            )

    dedup_raw_bytes = sum(v[0] for v in written_blobs.values())
    dedup_stored_bytes = sum(v[1] for v in written_blobs.values())
    saved_bytes = max(0, combined_raw_bytes - dedup_raw_bytes)
    savings_ratio = (saved_bytes / combined_raw_bytes) if combined_raw_bytes > 0 else 0.0

    report = {
        "schema": "ra2.asset_report.v1",
        "boot_only": boot_only,
        "compress_mode": compress_mode,
        "ffmpeg_available": ffmpeg_exe is not None,
        "transcoded_audio_count": total_transcoded_audio,
        "transcoded_video_count": total_transcoded_video,
        "quarantined_poison_entries": total_quarantined_poison,
        "editions": edition_summaries,
        "pairwise_overlaps": pairwise_overlaps,
        "combined_raw_bytes": combined_raw_bytes,
        "deduplicated_unique_blobs": len(written_blobs),
        "deduplicated_raw_bytes": dedup_raw_bytes,
        "deduplicated_stored_bytes": dedup_stored_bytes,
        "saved_bytes": saved_bytes,
        "savings_ratio": round(savings_ratio, 6),
    }
    (dist_dir / "asset_report.json").write_text(
        json.dumps(report, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    return report


def main(argv: list[str] | None = None) -> int:
    use_utf8_output()
    default_resources = pathlib.Path(os.environ.get("RA_RESOURCES", "resources"))
    parser = argparse.ArgumentParser(
        description="Build 4-edition deduplicated CAS assets, RA2PACK1 boot bundles, and report."
    )
    parser.add_argument(
        "--resources",
        type=pathlib.Path,
        default=default_resources,
        help="Root directory containing ra2-vanilla / republic-of-china / yuris-revenge / mental-omega",
    )
    parser.add_argument(
        "--dist",
        type=pathlib.Path,
        default=pathlib.Path("dist"),
        help="Output directory for cas/, packs/, manifests/, and asset_report.json",
    )
    parser.add_argument(
        "--compress",
        choices=("none", "zstd", "zlib"),
        default="zstd",
        help="CAS blob / RA2PACK1 compression codec (default: zstd)",
    )
    parser.add_argument(
        "--transcode-audio",
        choices=("opus", "mp3", "none"),
        default="opus",
        help="Target offline FFmpeg audio codec when FFmpeg is available",
    )
    parser.add_argument(
        "--transcode-video",
        choices=("webm", "mp4", "none"),
        default="webm",
        help="Target offline FFmpeg FMV video codec when FFmpeg is available",
    )
    parser.add_argument(
        "--no-ffmpeg",
        action="store_true",
        help="Disable FFmpeg media transcoding and preserve original bytes",
    )
    parser.add_argument(
        "--boot-only",
        action="store_true",
        help="Skip individual dist/cas/ blobs & FFmpeg transcoding; emit fast dist/packs/*_boot.pack + manifests",
    )
    parser.add_argument(
        "--max-boot-mb",
        type=int,
        default=28,
        help="Maximum raw uncompressed asset budget per edition boot pack in MiB (default: 28)",
    )
    args = parser.parse_args(argv)

    report = build_assets(
        resources_dir=args.resources,
        dist_dir=args.dist,
        compress_mode=args.compress,
        audio_format=args.transcode_audio,
        video_format=args.transcode_video,
        disable_ffmpeg=args.no_ffmpeg,
        boot_only=args.boot_only,
        max_boot_raw_bytes=max(1, args.max_boot_mb) * 1024 * 1024,
    )
    print(
        f"[build_assets] boot_only={report['boot_only']} unique_blobs={report['deduplicated_unique_blobs']} "
        f"raw={report['deduplicated_raw_bytes']}B stored={report['deduplicated_stored_bytes']}B "
        f"saved={report['saved_bytes']}B ({report['savings_ratio'] * 100:.1f}%) "
        f"quarantined_poison={report['quarantined_poison_entries']}"
    )
    for es in report["editions"]:
        print(
            f"  [{es['edition']}] resolved={es['scanned_resolved_files']} "
            f"unresolved={es['scanned_unresolved_files']} "
            f"boot_entries={es['boot_pack_entries']} "
            f"boot_pack={es['boot_pack_bytes'] / (1024 * 1024):.2f}MiB"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
