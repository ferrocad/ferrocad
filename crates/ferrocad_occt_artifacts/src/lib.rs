//! Manifest and verification for the linked OCCT wasm kernel artifact.
//!
//! The workspace release publishes `ferrocad_occt_wasm.wasm` (and its Brotli
//! form) plus `manifest-kernel-wasm32-unknown-unknown.json`. A client reads the
//! manifest, verifies the artifact's SHA-256 and size, and only then hands the
//! bytes to Wasmtime. The manifest also pins the `occt-dist` release and the
//! ABI/EH/SIMD contract, so a swapped or rebuilt artifact fails closed.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The manifest layout this crate understands.
pub const MANIFEST_SCHEMA: u32 = 1;
/// `kind` for a linked kernel artifact (as opposed to an `occt-dist` prefix).
pub const KERNEL_KIND: &str = "wasm-kernel";
/// The only target the kernel is built for.
pub const KERNEL_TARGET: &str = "wasm32-unknown-unknown";

/// One file in the release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelArtifact {
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

/// The `occt-dist` release the kernel was linked against.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcctDistPin {
    pub release: String,
    /// SHA-256 of the prefix `manifest.json` that was verified at build time.
    pub manifest_sha256: String,
}

/// The linked kernel's manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelManifest {
    pub schema: u32,
    pub kind: String,
    pub abi_version: u32,
    pub occt_version: String,
    pub target: String,
    pub wasm_eh: String,
    pub simd128: bool,
    pub occt_dist: OcctDistPin,
    pub artifacts: Vec<KernelArtifact>,
}

impl KernelManifest {
    /// Parse a manifest from JSON.
    pub fn from_json(json: &str) -> Result<Self, ArtifactError> {
        let manifest: Self =
            serde_json::from_str(json).map_err(|error| ArtifactError::Json(error.to_string()))?;
        manifest.check()?;
        Ok(manifest)
    }

    /// Read and parse a manifest.
    pub fn from_file(path: &Path) -> Result<Self, ArtifactError> {
        let json = std::fs::read_to_string(path)
            .map_err(|error| ArtifactError::Io(format!("{}: {error}", path.display())))?;
        Self::from_json(&json)
    }

    /// Serialize the manifest, pretty-printed for a release asset.
    pub fn to_json(&self) -> Result<String, ArtifactError> {
        serde_json::to_string_pretty(self).map_err(|error| ArtifactError::Json(error.to_string()))
    }

    /// Validate the contract fields. Every loader calls this before trusting an
    /// artifact, so a manifest that names another ABI/EH/target fails closed.
    pub fn check(&self) -> Result<(), ArtifactError> {
        if self.schema != MANIFEST_SCHEMA {
            return Err(ArtifactError::InvalidManifest(
                "unsupported manifest schema",
            ));
        }
        if self.kind != KERNEL_KIND {
            return Err(ArtifactError::InvalidManifest("not a wasm-kernel manifest"));
        }
        if self.abi_version != u32::from(ferrocad_occt_wasm_abi::ABI_VERSION) {
            return Err(ArtifactError::InvalidManifest(
                "kernel ABI version mismatch",
            ));
        }
        if self.target != KERNEL_TARGET {
            return Err(ArtifactError::InvalidManifest("unexpected kernel target"));
        }
        if self.wasm_eh != "exnref" {
            return Err(ArtifactError::InvalidManifest(
                "kernel is not native exnref",
            ));
        }
        if self.artifacts.is_empty() {
            return Err(ArtifactError::InvalidManifest("manifest has no artifacts"));
        }
        Ok(())
    }

    /// The named artifact, if the manifest lists it.
    pub fn artifact(&self, name: &str) -> Option<&KernelArtifact> {
        self.artifacts.iter().find(|artifact| artifact.name == name)
    }

    /// The raw `.wasm` entry (not the Brotli file).
    pub fn wasm(&self) -> Option<&KernelArtifact> {
        self.artifacts
            .iter()
            .find(|artifact| artifact.name.ends_with(".wasm"))
    }

    /// The `.wasm.br` entry.
    pub fn wasm_br(&self) -> Option<&KernelArtifact> {
        self.artifacts
            .iter()
            .find(|artifact| artifact.name.ends_with(".wasm.br"))
    }

    /// Verify `bytes` against the named artifact.
    pub fn verify_named(&self, name: &str, bytes: &[u8]) -> Result<(), ArtifactError> {
        self.check()?;
        let artifact = self
            .artifact(name)
            .ok_or_else(|| ArtifactError::MissingArtifact(name.to_string()))?;
        let actual = sha256_hex(bytes);
        if !actual.eq_ignore_ascii_case(&artifact.sha256) {
            return Err(ArtifactError::HashMismatch {
                name: artifact.name.clone(),
                expected: artifact.sha256.clone(),
                actual,
            });
        }
        let size = bytes.len() as u64;
        if size != artifact.size {
            return Err(ArtifactError::SizeMismatch {
                name: artifact.name.clone(),
                expected: artifact.size,
                actual: size,
            });
        }
        Ok(())
    }

    /// Verify a raw `.wasm` module against the manifest.
    pub fn verify_wasm(&self, bytes: &[u8]) -> Result<(), ArtifactError> {
        let name = self
            .wasm()
            .ok_or_else(|| ArtifactError::MissingArtifact("*.wasm".to_string()))?
            .name
            .clone();
        self.verify_named(&name, bytes)
    }

    /// Verify a Brotli-compressed `.wasm.br` file against the manifest.
    pub fn verify_wasm_br(&self, bytes: &[u8]) -> Result<(), ArtifactError> {
        let name = self
            .wasm_br()
            .ok_or_else(|| ArtifactError::MissingArtifact("*.wasm.br".to_string()))?
            .name
            .clone();
        self.verify_named(&name, bytes)
    }

    /// Read `path` and verify it as the named artifact.
    pub fn verify_file(&self, name: &str, path: &Path) -> Result<(), ArtifactError> {
        let bytes = std::fs::read(path)
            .map_err(|error| ArtifactError::Io(format!("{}: {error}", path.display())))?;
        self.verify_named(name, &bytes)
    }
}

/// The lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// A manifest or artifact failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtifactError {
    Io(String),
    Json(String),
    InvalidManifest(&'static str),
    MissingArtifact(String),
    HashMismatch {
        name: String,
        expected: String,
        actual: String,
    },
    SizeMismatch {
        name: String,
        expected: u64,
        actual: u64,
    },
}

impl fmt::Display for ArtifactError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "artifact I/O failed: {message}"),
            Self::Json(message) => write!(f, "manifest is not valid JSON: {message}"),
            Self::InvalidManifest(message) => write!(f, "invalid kernel manifest: {message}"),
            Self::MissingArtifact(name) => write!(f, "manifest does not list {name}"),
            Self::HashMismatch {
                name,
                expected,
                actual,
            } => write!(f, "{name} hash mismatch: expected {expected}, got {actual}"),
            Self::SizeMismatch {
                name,
                expected,
                actual,
            } => write!(f, "{name} size mismatch: expected {expected}, got {actual}"),
        }
    }
}

impl std::error::Error for ArtifactError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(wasm: &[u8], br: &[u8]) -> KernelManifest {
        KernelManifest {
            schema: MANIFEST_SCHEMA,
            kind: KERNEL_KIND.to_string(),
            abi_version: u32::from(ferrocad_occt_wasm_abi::ABI_VERSION),
            occt_version: "8.0.2".to_string(),
            target: KERNEL_TARGET.to_string(),
            wasm_eh: "exnref".to_string(),
            simd128: true,
            occt_dist: OcctDistPin {
                release: "v8.0.2-r2".to_string(),
                manifest_sha256: "00".repeat(32),
            },
            artifacts: vec![
                KernelArtifact {
                    name: "ferrocad_occt_wasm.wasm".to_string(),
                    sha256: sha256_hex(wasm),
                    size: wasm.len() as u64,
                },
                KernelArtifact {
                    name: "ferrocad_occt_wasm.wasm.br".to_string(),
                    sha256: sha256_hex(br),
                    size: br.len() as u64,
                },
            ],
        }
    }

    #[test]
    fn round_trips_and_verifies() {
        let wasm = b"not really wasm";
        let br = b"compressed";
        let manifest = manifest(wasm, br);
        let json = manifest.to_json().unwrap();
        let parsed = KernelManifest::from_json(&json).unwrap();
        assert_eq!(parsed, manifest);
        parsed.verify_wasm(wasm).unwrap();
        parsed.verify_wasm_br(br).unwrap();
    }

    #[test]
    fn rejects_a_tampered_artifact() {
        let manifest = manifest(b"wasm", b"br");
        let error = manifest.verify_wasm(b"tampered").unwrap_err();
        assert!(matches!(error, ArtifactError::HashMismatch { .. }));
    }

    #[test]
    fn rejects_another_abi() {
        let mut manifest = manifest(b"wasm", b"br");
        manifest.abi_version += 1;
        assert!(matches!(
            manifest.check(),
            Err(ArtifactError::InvalidManifest(_))
        ));
    }

    #[test]
    fn rejects_a_size_mismatch() {
        let mut manifest = manifest(b"wasm", b"br");
        manifest.artifacts[0].sha256 = sha256_hex(b"wasm");
        manifest.artifacts[0].size += 1;
        assert!(matches!(
            manifest.verify_wasm(b"wasm"),
            Err(ArtifactError::SizeMismatch { .. })
        ));
    }
}
