pub(crate) mod frozen;
pub(crate) mod inventory;

use crate::libraries::{self, Handle};
use ap_abi::{ERR_OK, OP_PM_CACHE_VERIFY, OP_PM_DIGEST};
use std::{ffi::OsStr, fmt::Write as _, path::Path, sync::LazyLock};

const DIGEST_PREFIX: &str = "sha256-tree-v2:";
const DIGEST_LENGTH: usize = DIGEST_PREFIX.len() + 64;
const ERR_CACHE_MISMATCH: i32 = 3;

pub(crate) fn run(path: &Path, expected: Option<&OsStr>) -> Result<(), String> {
    let expected = expected
        .map(|value| {
            value
                .to_str()
                .filter(|value| valid_digest(value))
                .ok_or("expected sha256-tree-v2: followed by 64 lowercase hexadecimal digits")
        })
        .transpose()?;
    let info = path
        .symlink_metadata()
        .map_err(|error| format!("inspect package tree {}: {error}", path.display()))?;
    if !info.is_dir() {
        return Err(format!(
            "package tree {} is not a directory",
            path.display()
        ));
    }
    let mut pm = libraries::load_pinned("pm")?.allocate()?;
    let path_bytes = path.as_os_str().as_encoded_bytes();
    #[cfg(windows)]
    if path.to_str().is_none() {
        return Err("PM requires a Unicode Windows path".into());
    }
    let result = if let Some(expected) = expected {
        verify(&mut pm, path, expected)?;
        Ok(expected.to_owned())
    } else {
        digest(&mut pm, path_bytes)
            .map_err(|error| format!("hash package tree {}: {error}", path.display()))
    }?;
    println!("{result}");
    Ok(())
}

fn verify(pm: &mut Handle, path: &Path, expected: &str) -> Result<(), String> {
    let path_bytes = path.as_os_str().as_encoded_bytes();
    let (status, []) = pm.invoke::<0>(OP_PM_CACHE_VERIFY, &[path_bytes, expected.as_bytes()], 0)?;
    match status {
        ERR_OK => Ok(()),
        ERR_CACHE_MISMATCH => {
            let actual = digest(pm, path_bytes)?;
            if actual == expected {
                return Err(format!(
                    "package tree {} changed during verification",
                    path.display()
                ));
            }
            Err(format!(
                "package tree {}: expected {expected}, got {actual}",
                path.display()
            ))
        }
        _ => Err(format!(
            "verify package tree {}: native PM status {status}",
            path.display()
        )),
    }
}

fn valid_digest(value: &str) -> bool {
    valid_digest_with_prefix(value, DIGEST_PREFIX)
}

fn valid_digest_with_prefix(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

pub(crate) fn digest(pm: &mut Handle, path: &[u8]) -> Result<String, String> {
    let (status, [data]) = pm.invoke(OP_PM_DIGEST, &[path], DIGEST_LENGTH)?;
    if status != ERR_OK {
        return Err(format!("native PM status {status}"));
    }
    String::from_utf8(data)
        .ok()
        .filter(|value| valid_digest(value))
        .ok_or_else(|| "native PM returned an invalid digest".into())
}

pub(crate) fn go_json_escapes(json: &str) -> String {
    json.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

// Match strconv.Quote for valid UTF-8 paths, including Go's escaping of nonprinting space.
pub(crate) fn go_quote(value: &str) -> String {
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
