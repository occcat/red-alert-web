//! Content-addressed asset store, 4-edition differential manifests, 4-layer Ed25519 pack
//! security validator, and lock-free `ArcSwap<MountedAssetDb>` tick-boundary RCU mounter.

#![forbid(unsafe_code)]

pub mod edition;
pub mod error;
pub mod manifest;
pub mod mount;
pub mod security;
pub mod store;

pub use edition::{
    compute_manifest_diff, EditionAssetEntry, EditionManifest, ManifestDiff,
    EDITION_MANIFEST_SCHEMA,
};
pub use error::{CasError, CasResult};
pub use manifest::{
    verifying_key_from_hex, AssetCodec, PackAssetEntry, PackManifest, DEFAULT_MAX_ASSET_RAW_BYTES,
    DEFAULT_MAX_PACK_RAW_BYTES, PACK_MANIFEST_SCHEMA,
};
pub use mount::{
    verify_and_assemble_pack, verify_and_assemble_pack_default, DecodedAsset, DynamicMountQueue,
    MountPolicy, MountedAssetDb, VerifiedPack,
};
pub use security::{
    compress_zlib, compress_zstd_pure, decode_asset_blob, decompress_zlib_capped,
    decompress_zstd_capped, validate_vfs_path, verify_blob_hashes, BasicLuaPreflight,
    LuaPreflightValidator,
};
pub use store::{
    blake3_bytes, blake3_hex, compute_dedup_report, sha256_bytes, sha256_hex, BlobCodec,
    CasBlobMeta, CasBlobStore, CasDedupReport, EditionCasSummary, PairwiseOverlap,
};

/// Workspace semantic version marker.
pub use ra_core::ENGINE_VERSION;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ed25519_dalek::SigningKey;
    use ra_core::EditionId;
    use ra_formats::audio::encode_wav_delta_pcm;

    use super::*;

    fn test_signing_key() -> SigningKey {
        SigningKey::from_bytes(&[0x42u8; 32])
    }

    fn make_synthetic_wav(samples: &[i16]) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36u32 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&22050u32.to_le_bytes());
        out.extend_from_slice(&44100u32.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for &s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    fn insert_edition_file(
        store: &mut CasBlobStore,
        manifest: &mut EditionManifest,
        path: &str,
        bytes: &[u8],
    ) {
        let b3 = store.insert_raw(bytes.to_vec());
        let s256 = sha256_hex(bytes);
        manifest
            .insert_entry(EditionAssetEntry {
                logical_path: path.to_owned(),
                blake3: b3,
                sha256: s256,
                raw_bytes: bytes.len() as u64,
                stored_bytes: bytes.len() as u64,
                codec: BlobCodec::Raw,
                source: format!("synthetic:{path}"),
                media_kind: "ini".to_owned(),
            })
            .unwrap();
    }

    #[test]
    fn four_edition_cas_dedup_and_incremental_diff() {
        let mut store = CasBlobStore::new();
        let shared_pal = vec![0x11u8; 768];
        let shared_shp = vec![0x22u8; 4096];
        let ra2_rules = b"[General]\nName=RA2\n";
        let roc_rules = b"[General]\nName=RoC\n";
        let yr_rules = b"[General]\nName=YR\n";
        let mo_rules = b"[General]\nName=MO\n";
        let mo_only_vxl = vec![0x99u8; 2048];

        let mut m_ra2 = EditionManifest::new(EditionId::Ra2, "1.006");
        insert_edition_file(&mut store, &mut m_ra2, "pal/unittem.pal", &shared_pal);
        insert_edition_file(&mut store, &mut m_ra2, "shp/gi.shp", &shared_shp);
        insert_edition_file(&mut store, &mut m_ra2, "ini/rules.ini", ra2_rules);

        let mut m_roc = EditionManifest::new(EditionId::Roc, "1.00");
        insert_edition_file(&mut store, &mut m_roc, "pal/unittem.pal", &shared_pal);
        insert_edition_file(&mut store, &mut m_roc, "shp/gi.shp", &shared_shp);
        insert_edition_file(&mut store, &mut m_roc, "ini/rules.ini", roc_rules);

        let mut m_yr = EditionManifest::new(EditionId::Yr, "1.001");
        insert_edition_file(&mut store, &mut m_yr, "pal/unittem.pal", &shared_pal);
        insert_edition_file(&mut store, &mut m_yr, "shp/gi.shp", &shared_shp);
        insert_edition_file(&mut store, &mut m_yr, "ini/rulesmd.ini", yr_rules);

        let mut m_mo = EditionManifest::new(EditionId::Mo, "3.3.6");
        insert_edition_file(&mut store, &mut m_mo, "pal/unittem.pal", &shared_pal);
        insert_edition_file(&mut store, &mut m_mo, "ini/rulesmo.ini", mo_rules);
        insert_edition_file(&mut store, &mut m_mo, "vxl/foehn.vxl", &mo_only_vxl);

        // JSON serialization & validation round-trip
        let yr_json = m_yr.to_json_pretty().unwrap();
        assert!(yr_json.contains("\"edition\": \"yr\""));
        let yr_parsed = EditionManifest::from_json_slice(yr_json.as_bytes()).unwrap();
        assert_eq!(yr_parsed, m_yr);

        // Cross-edition dedup report
        let report = compute_dedup_report(&[m_ra2.clone(), m_roc, m_yr.clone(), m_mo.clone()]);
        assert_eq!(report.editions.len(), 4);
        assert_eq!(report.deduplicated_unique_blobs, 7);
        assert!(report.saved_bytes > 0);
        assert!(report.savings_ratio > 0.5);

        // Incremental switch RA2 -> MO: keeps pal/unittem.pal, unmounts gi.shp + rules.ini, fetches rulesmo.ini + foehn.vxl
        let diff = compute_manifest_diff(&m_ra2, &m_mo);
        assert_eq!(diff.retained_paths, vec!["pal/unittem.pal".to_owned()]);
        assert_eq!(
            diff.to_unmount,
            vec!["ini/rules.ini".to_owned(), "shp/gi.shp".to_owned()]
        );
        assert_eq!(diff.to_fetch.len(), 2);
        assert_eq!(diff.to_fetch_unique_blobs.len(), 2);

        // Apply to DynamicMountQueue and verify RCU snapshot transitions
        let mut queue = DynamicMountQueue::new();
        let snap0 = queue.snapshot();
        assert_eq!(snap0.generation(), 0);

        queue.apply_edition_manifest(&m_ra2, &store).unwrap();
        let snap1 = queue.snapshot();
        assert_eq!(snap1.generation(), 1);
        assert_eq!(snap1.active_edition(), Some(EditionId::Ra2));
        assert_eq!(snap1.resolve("INI/RULES.INI"), Some(ra2_rules.as_slice()));

        let switch_diff = queue.apply_edition_manifest(&m_mo, &store).unwrap();
        assert_eq!(switch_diff.to_unmount.len(), 2);
        let snap2 = queue.snapshot();
        assert_eq!(snap2.generation(), 2);
        assert_eq!(snap2.active_edition(), Some(EditionId::Mo));
        assert_eq!(snap2.resolve("ini/rules.ini"), None);
        assert_eq!(snap2.resolve("ini/rulesmo.ini"), Some(mo_rules.as_slice()));
        // Old RCU snapshot remains completely immutable for concurrent readers!
        assert_eq!(snap1.resolve("ini/rules.ini"), Some(ra2_rules.as_slice()));
    }

    #[test]
    fn signed_pack_end_to_end_and_arcswap_rcu_mount() {
        let sk = test_signing_key();
        let vk = sk.verifying_key();

        let shp_raw = b"SHP-PAYLOAD-00000000000000001234".to_vec();
        let shp_zstd = compress_zstd_pure(&shp_raw);

        let wav_raw = make_synthetic_wav(&[0, 500, 1200, 2000, 1500, 300, -400, -1200]);
        let wav_dpcm = encode_wav_delta_pcm(&wav_raw);
        let wav_zstd = compress_zstd_pure(&wav_dpcm);

        let lua_raw = b"local hp = 400\nfunction on_tick(ctx) return hp end\n".to_vec();

        let mut blobs = BTreeMap::new();
        let shp_sha = sha256_hex(&shp_zstd);
        let wav_sha = sha256_hex(&wav_zstd);
        let lua_sha = sha256_hex(&lua_raw);
        blobs.insert(shp_sha.clone(), shp_zstd.clone());
        blobs.insert(wav_sha.clone(), wav_zstd.clone());
        blobs.insert(lua_sha.clone(), lua_raw.clone());

        let mut manifest = PackManifest {
            schema: PACK_MANIFEST_SCHEMA.to_owned(),
            pack_id: "mod-apocalypse-mk2".to_owned(),
            version: "1.0.0".to_owned(),
            priority: 50,
            assets: vec![
                PackAssetEntry {
                    logical_path: "shp/apocmk2.shp".to_owned(),
                    codec: AssetCodec::ZstdShp,
                    sha256: shp_sha.clone(),
                    blake3: Some(blake3_hex(&shp_zstd)),
                    raw_sha256: Some(sha256_hex(&shp_raw)),
                    compressed_bytes: shp_zstd.len() as u64,
                    raw_bytes: shp_raw.len() as u64,
                },
                PackAssetEntry {
                    logical_path: "audio/apoc_fire.wav".to_owned(),
                    codec: AssetCodec::DpcmZstdWav,
                    sha256: wav_sha.clone(),
                    blake3: Some(blake3_hex(&wav_zstd)),
                    raw_sha256: Some(sha256_hex(&wav_raw)),
                    compressed_bytes: wav_zstd.len() as u64,
                    raw_bytes: wav_dpcm.len() as u64,
                },
                PackAssetEntry {
                    logical_path: "scripts/apoc.lua".to_owned(),
                    codec: AssetCodec::Lua,
                    sha256: lua_sha.clone(),
                    blake3: Some(blake3_hex(&lua_raw)),
                    raw_sha256: None,
                    compressed_bytes: lua_raw.len() as u64,
                    raw_bytes: lua_raw.len() as u64,
                },
            ],
            root_sha256: String::new(),
            ed25519_sig: None,
        };
        manifest.sign(&sk).unwrap();

        let verified = verify_and_assemble_pack_default(
            &manifest,
            Some(&vk),
            MountPolicy::default(),
            |hash| blobs.get(hash).cloned(),
        )
        .unwrap();

        let mut queue = DynamicMountQueue::new();
        let before = queue.snapshot();
        queue.enqueue_pack(verified);
        assert_eq!(before.resolve("shp/apocmk2.shp"), None);

        assert_eq!(queue.mount_at_tick_boundary().unwrap(), 1);
        let after = queue.snapshot();
        assert_eq!(after.generation(), 1);
        assert!(after.has_pack("mod-apocalypse-mk2"));
        assert_eq!(after.resolve("shp/apocmk2.shp"), Some(shp_raw.as_slice()));
        assert_eq!(
            after.resolve("audio/apoc_fire.wav"),
            Some(wav_raw.as_slice())
        );
        assert_eq!(after.resolve("scripts/apoc.lua"), Some(lua_raw.as_slice()));
        // Reader holding `before` snapshot saw zero mutation mid-tick
        assert_eq!(before.resolve("shp/apocmk2.shp"), None);

        queue.enqueue_unmount_pack("mod-apocalypse-mk2");
        assert_eq!(queue.mount_at_tick_boundary().unwrap(), 1);
        assert!(!queue.snapshot().has_pack("mod-apocalypse-mk2"));
    }

    #[test]
    fn attack_layer1_blocks_path_traversal_and_unsafe_paths() {
        let sk = test_signing_key();
        let vk = sk.verifying_key();
        let bad_paths = [
            "../etc/passwd",
            "scripts/../../escape.lua",
            "audio\\boom.wav",
            "/abs/path.ini",
            "C:/Windows/win.ini",
            "bad\0null.shp",
        ];

        for bad in bad_paths {
            let payload = b"x".to_vec();
            let manifest = PackManifest {
                schema: PACK_MANIFEST_SCHEMA.to_owned(),
                pack_id: "evil-l1".to_owned(),
                version: "1.0.0".to_owned(),
                priority: 10,
                assets: vec![PackAssetEntry {
                    logical_path: bad.to_owned(),
                    codec: AssetCodec::Raw,
                    sha256: sha256_hex(&payload),
                    blake3: None,
                    raw_sha256: None,
                    compressed_bytes: 1,
                    raw_bytes: 1,
                }],
                root_sha256: "0".repeat(64),
                ed25519_sig: None,
            };
            let err = verify_and_assemble_pack_default(
                &manifest,
                Some(&vk),
                MountPolicy::default(),
                |_| Some(payload.clone()),
            )
            .unwrap_err();
            assert!(
                matches!(err, CasError::PathViolation { .. }),
                "expected PathViolation for '{bad}', got {err:?}"
            );
        }
    }

    #[test]
    fn attack_layer2_blocks_forged_signature_and_1byte_blob_tamper() {
        let sk = test_signing_key();
        let wrong_sk = SigningKey::from_bytes(&[0x99u8; 32]);
        let vk = sk.verifying_key();

        let payload = b"legit-rules".to_vec();
        let payload_sha = sha256_hex(&payload);
        let mut manifest = PackManifest {
            schema: PACK_MANIFEST_SCHEMA.to_owned(),
            pack_id: "signed-pack".to_owned(),
            version: "1.0.0".to_owned(),
            priority: 10,
            assets: vec![PackAssetEntry {
                logical_path: "ini/mod.ini".to_owned(),
                codec: AssetCodec::Raw,
                sha256: payload_sha.clone(),
                blake3: Some(blake3_hex(&payload)),
                raw_sha256: None,
                compressed_bytes: payload.len() as u64,
                raw_bytes: payload.len() as u64,
            }],
            root_sha256: String::new(),
            ed25519_sig: None,
        };

        // 1. Signed with untrusted key -> InvalidSignature
        manifest.sign(&wrong_sk).unwrap();
        let err =
            verify_and_assemble_pack_default(&manifest, Some(&vk), MountPolicy::default(), |_| {
                Some(payload.clone())
            })
            .unwrap_err();
        assert!(matches!(err, CasError::InvalidSignature(_)));

        // 2. Signed with trusted key, but 1 byte tampered in wire blob -> BlobSha256Mismatch BEFORE decompression
        manifest.sign(&sk).unwrap();
        let mut tampered = payload.clone();
        tampered[0] ^= 0x01;
        let err =
            verify_and_assemble_pack_default(&manifest, Some(&vk), MountPolicy::default(), |_| {
                Some(tampered.clone())
            })
            .unwrap_err();
        assert!(matches!(err, CasError::BlobSha256Mismatch { .. }));
    }

    #[test]
    fn attack_layer3_blocks_zstd_and_zlib_decompression_bombs() {
        let sk = test_signing_key();
        let vk = sk.verifying_key();

        // 2 MiB of zeros compresses to < 100 bytes in Zstd RLE & < 3 KiB in Zlib!
        let bomb_raw = vec![0u8; 2 * 1024 * 1024];
        let zstd_bomb = compress_zstd_pure(&bomb_raw);
        assert!(zstd_bomb.len() < 128, "zstd RLE bomb should be tiny");
        let zlib_bomb = compress_zlib(&bomb_raw).unwrap();
        assert!(zlib_bomb.len() < 4096, "zlib bomb should be compact");

        // Lie in manifest: claim raw_bytes = 4096 (4 KiB) while stream actually expands to 2 MiB!
        for (codec, wire) in [(AssetCodec::Zstd, zstd_bomb), (AssetCodec::Zlib, zlib_bomb)] {
            let wire_sha = sha256_hex(&wire);
            let mut manifest = PackManifest {
                schema: PACK_MANIFEST_SCHEMA.to_owned(),
                pack_id: "bomb-pack".to_owned(),
                version: "1.0.0".to_owned(),
                priority: 10,
                assets: vec![PackAssetEntry {
                    logical_path: "data/bomb.bin".to_owned(),
                    codec,
                    sha256: wire_sha.clone(),
                    blake3: None,
                    raw_sha256: None,
                    compressed_bytes: wire.len() as u64,
                    raw_bytes: 4096,
                }],
                root_sha256: String::new(),
                ed25519_sig: None,
            };
            manifest.sign(&sk).unwrap();

            let err = verify_and_assemble_pack_default(
                &manifest,
                Some(&vk),
                MountPolicy::default(),
                |_| Some(wire.clone()),
            )
            .unwrap_err();
            assert!(
                matches!(
                    err,
                    CasError::DecompressionBomb {
                        cap_bytes: 4096,
                        ..
                    }
                ),
                "expected DecompressionBomb for {codec:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn attack_layer4_blocks_malicious_lua_and_bytecode() {
        let sk = test_signing_key();
        let vk = sk.verifying_key();

        let payloads: [&[u8]; 3] = [
            b"os.execute('whoami')",
            b"local io = require('io')",
            b"\x1bLua\x54\x00compiled-bytecode",
        ];

        for evil in payloads {
            let wire = evil.to_vec();
            let mut manifest = PackManifest {
                schema: PACK_MANIFEST_SCHEMA.to_owned(),
                pack_id: "evil-lua".to_owned(),
                version: "1.0.0".to_owned(),
                priority: 10,
                assets: vec![PackAssetEntry {
                    logical_path: "scripts/evil.lua".to_owned(),
                    codec: AssetCodec::Lua,
                    sha256: sha256_hex(&wire),
                    blake3: None,
                    raw_sha256: None,
                    compressed_bytes: wire.len() as u64,
                    raw_bytes: wire.len() as u64,
                }],
                root_sha256: String::new(),
                ed25519_sig: None,
            };
            manifest.sign(&sk).unwrap();

            let err = verify_and_assemble_pack_default(
                &manifest,
                Some(&vk),
                MountPolicy::default(),
                |_| Some(wire.clone()),
            )
            .unwrap_err();
            assert!(
                matches!(err, CasError::LuaPreflightRejected { .. }),
                "expected LuaPreflightRejected, got {err:?}"
            );
        }
    }
}
