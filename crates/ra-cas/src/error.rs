//! Error types for content-addressed storage, manifests, and 4-layer pack verification.

use core::fmt;

/// Unified error type returned by `ra-cas` operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CasError {
    /// Layer 1: VFS path traversal, backslash, drive prefix, absolute path, or control char.
    PathViolation { path: String, reason: String },
    /// Unsupported or malformed manifest schema identifier.
    InvalidSchema(String),
    /// Empty or invalid pack identifier.
    EmptyPackId,
    /// Duplicate normalized logical path inside a manifest.
    DuplicatePath(String),
    /// Unsupported edition slug.
    UnsupportedEdition(String),
    /// Invalid hexadecimal hash or signature encoding.
    InvalidHex { field: String, reason: String },
    /// Layer 2: Signature missing when policy requires a trusted Ed25519 signature.
    MissingSignature,
    /// Layer 2: Invalid Ed25519 public key bytes.
    InvalidPublicKey(String),
    /// Layer 2: Ed25519 signature verification failed.
    InvalidSignature(String),
    /// Layer 2: Manifest `root_sha256` does not match canonical hash of entries.
    RootHashMismatch { expected: String, actual: String },
    /// Required content-addressed blob is missing from storage or fetch source.
    MissingBlob { path: String, hash: String },
    /// Layer 2: Pre-decompression or post-decompression SHA-256 mismatch.
    BlobSha256Mismatch {
        path: String,
        expected: String,
        actual: String,
    },
    /// Layer 2: Pre-decompression BLAKE3 mismatch.
    BlobBlake3Mismatch {
        path: String,
        expected: String,
        actual: String,
    },
    /// Layer 3: Decompressed output exceeded declared or policy cap (anti-bomb).
    DecompressionBomb { path: String, cap_bytes: u64 },
    /// Layer 3: Total uncompressed pack payload exceeded policy budget.
    PackBudgetExceeded {
        total_raw_bytes: u64,
        cap_bytes: u64,
    },
    /// Layer 3: Decompression stream failure.
    DecompressionFailed { path: String, reason: String },
    /// Asset-specific codec decode failure (e.g., Delta-PCM WAV).
    CodecError { path: String, reason: String },
    /// Layer 4: Lua pre-flight security check rejected script payload.
    LuaPreflightRejected { path: String, reason: String },
    /// JSON serialization or deserialization error.
    JsonError(String),
}

impl fmt::Display for CasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PathViolation { path, reason } => {
                write!(f, "layer-1 path violation for '{path}': {reason}")
            }
            Self::InvalidSchema(s) => write!(f, "invalid manifest schema '{s}'"),
            Self::EmptyPackId => write!(f, "pack_id must not be empty"),
            Self::DuplicatePath(p) => write!(f, "duplicate logical path '{p}' in manifest"),
            Self::UnsupportedEdition(e) => write!(f, "unsupported edition '{e}'"),
            Self::InvalidHex { field, reason } => write!(f, "invalid hex in '{field}': {reason}"),
            Self::MissingSignature => write!(f, "layer-2 ed25519 signature is required"),
            Self::InvalidPublicKey(r) => write!(f, "layer-2 invalid ed25519 public key: {r}"),
            Self::InvalidSignature(r) => write!(f, "layer-2 ed25519 signature rejected: {r}"),
            Self::RootHashMismatch { expected, actual } => {
                write!(
                    f,
                    "layer-2 root_sha256 mismatch: expected {expected}, got {actual}"
                )
            }
            Self::MissingBlob { path, hash } => {
                write!(f, "missing blob {hash} for logical path '{path}'")
            }
            Self::BlobSha256Mismatch {
                path,
                expected,
                actual,
            } => write!(
                f,
                "layer-2 sha256 mismatch for '{path}': expected {expected}, got {actual}"
            ),
            Self::BlobBlake3Mismatch {
                path,
                expected,
                actual,
            } => write!(
                f,
                "layer-2 blake3 mismatch for '{path}': expected {expected}, got {actual}"
            ),
            Self::DecompressionBomb { path, cap_bytes } => {
                write!(
                    f,
                    "layer-3 decompression bomb blocked for '{path}': exceeded cap {cap_bytes} bytes"
                )
            }
            Self::PackBudgetExceeded {
                total_raw_bytes,
                cap_bytes,
            } => write!(
                f,
                "layer-3 pack budget exceeded: {total_raw_bytes} > {cap_bytes} bytes"
            ),
            Self::DecompressionFailed { path, reason } => {
                write!(f, "layer-3 decompression failed for '{path}': {reason}")
            }
            Self::CodecError { path, reason } => {
                write!(f, "codec error for '{path}': {reason}")
            }
            Self::LuaPreflightRejected { path, reason } => {
                write!(f, "layer-4 lua preflight rejected '{path}': {reason}")
            }
            Self::JsonError(r) => write!(f, "json error: {r}"),
        }
    }
}

impl std::error::Error for CasError {}

/// Convenience result alias for `ra-cas`.
pub type CasResult<T> = Result<T, CasError>;
