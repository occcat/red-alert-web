//! 100% pure-Rust Westwood RA2 / Republic of China / Yuri's Revenge / Mental Omega
//! binary asset format decoders.
//!
//! Zero C/C++ dependencies, `#![forbid(unsafe_code)]`, and `wasm32-unknown-unknown` ready.

#![forbid(unsafe_code)]

pub mod audio;
mod blowfish_tables;
pub mod compression;
pub mod crypto;
pub mod csf;
pub mod map;
pub mod mix;
pub mod pal;
pub mod pcx;
pub mod shp;
pub mod tmp;
pub mod vxl;

pub use audio::{
    decode_aud, decode_delta_pcm_bytes, decode_wav_delta_pcm, decode_wav_pcm,
    encode_delta_pcm_bytes, encode_wav_delta_pcm, AudioError, AudioIdx, AudioIdxEntry, DecodedPcm,
};
pub use compression::{
    decode_chunked_lcw, decode_chunked_lzo1x, decode_lcw, decode_lzo1x, decode_rle_zero,
    encode_lcw, encode_lzo1x_simple, encode_rle_zero, CompressionError,
};
pub use crypto::{
    decrypt_westwood_keyblock, hash_filename_classic, hash_filename_crc32, Blowfish, CryptoError,
};
pub use csf::{CsfEntry, CsfError, CsfFile, CsfTable};
pub use map::{IniDocument, IsoMapCell, MapError, ParsedMap};
pub use mix::{
    build_classic_mix, build_encrypted_mix, build_plain_mix, build_xcc_local_database,
    parse_xcc_local_database, MixArchive, MixEntry, MixError, MixFormat, MixHashMode,
    KNOWN_RA2_FILENAMES,
};
pub use pal::{PalError, Palette};
pub use pcx::{PcxError, PcxImage};
pub use shp::{AtlasPlacement, R8AtlasPacker, ShpError, ShpFile, ShpFrame, TrimmedFrame};
pub use tmp::{TmpError, TmpFile, TmpTile};
pub use vxl::{normal_vector, HvaFile, NormalMode, Voxel, VxlError, VxlFile, VxlLimb};

/// Workspace semantic version marker.
pub use ra_core::ENGINE_VERSION;
