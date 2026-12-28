//! Fingerprints the exact on-disk files a person reviews before a write.
use super::{read_optional, Failure};
use crate::pm::go_quote;
use sha2::{Digest, Sha256};
use std::path::Path;

pub struct Snapshot {
    pub manifest: Option<Vec<u8>>,
    pub lock: Option<Vec<u8>>,
}

impl Snapshot {
    pub fn read(root: &Path) -> Result<Self, Failure> {
        Ok(Self {
            manifest: read_optional(&root.join("agentpack.toml"))?,
            lock: read_optional(&root.join("pack.lock"))?,
        })
    }

    pub fn digest(&self, root: &Path, action: &str) -> String {
        sha256(
            format!(
                "{}:{}:{}:{}:{}:{}",
                go_quote(&root.to_string_lossy()),
                go_quote(action),
                self.manifest.is_some(),
                sha256(self.manifest.as_deref().unwrap_or_default()),
                self.lock.is_some(),
                sha256(self.lock.as_deref().unwrap_or_default())
            )
            .as_bytes(),
        )
    }
}

pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
