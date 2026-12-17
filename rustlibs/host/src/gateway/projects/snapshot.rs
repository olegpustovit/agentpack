//! Fingerprints the exact on-disk files a person reviews before a write.
use super::{packages, *};
use std::{fmt::Write as _, sync::LazyLock};

pub(super) struct Snapshot {
    pub manifest: Option<Vec<u8>>,
    pub lock: Option<Vec<u8>>,
}

impl Snapshot {
    pub(super) fn read(root: &Path) -> Result<Self, Failure> {
        Ok(Self {
            manifest: packages::read_optional(&root.join("agentpack.toml"))?,
            lock: packages::read_optional(&root.join("pack.lock"))?,
        })
    }

    pub(super) fn digest(&self, root: &Path, action: &str) -> String {
        sha256(
            format!(
                "{}:{}:{}:{}:{}:{}",
                quote(&root.to_string_lossy()),
                quote(action),
                self.manifest.is_some(),
                sha256(self.manifest.as_deref().unwrap_or_default()),
                self.lock.is_some(),
                sha256(self.lock.as_deref().unwrap_or_default())
            )
            .as_bytes(),
        )
    }
}

pub(super) fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

// Match strconv.Quote for valid UTF-8 paths, including Go's escaping of nonprinting space.
fn quote(value: &str) -> String {
    static PRINT: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^[\pL\pM\pN\pP\pS ]$").unwrap());
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x0b' => out.push_str("\\v"),
            ' '..='~' => out.push(c),
            '\0'..='\x7f' => write!(out, "\\x{:02x}", c as u32).unwrap(),
            c if PRINT.is_match(c.encode_utf8(&mut [0; 4])) => out.push(c),
            c if (c as u32) < 0x10000 => write!(out, "\\u{:04x}", c as u32).unwrap(),
            c => write!(out, "\\U{:08x}", c as u32).unwrap(),
        }
    }
    out.push('"');
    out
}
