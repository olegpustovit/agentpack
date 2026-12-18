use crate::{sha256::Sha256, tree::PREFIX};
use std::borrow::Cow;

// shortcut: read the lock writer's table/array-table form, use a full TOML parser if arbitrary TOML lock syntax is required.
pub(crate) fn check_lock(bytes: &[u8]) -> Option<()> {
    let mut section = "";
    // The largest accepted table, mcp_servers, has 16 distinct fields.
    let mut fields = [const { ("", Cow::Borrowed("")) }; 16];
    let mut count = 0;
    let (mut meta, mut config) = (false, false);
    let mut has_mcp = false;
    for line in std::str::from_utf8(bytes).ok()?.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            check_section(section, &fields[..count])?;
            count = 0;
            section = bare(line);
            match section {
                "[meta]" if !meta => meta = true,
                "[config]" if !config => config = true,
                "[[packages]]" => {}
                "[[mcp_servers]]" => has_mcp = true,
                "[[mcp_servers.tree]]" if has_mcp => {}
                _ => return None,
            }
            continue;
        }
        let (key, value) = line.split_once('=')?;
        let key = key.trim();
        let value = value.trim();
        let parsed = match (section, key) {
            ("", "lockfile_version" | "lockfile-version") => {
                let version = bare(value);
                if !matches!(version, "2" | "3" | "4") {
                    return None;
                }
                Cow::Borrowed(version)
            }
            ("[meta]", "name" | "version")
            | (
                "[[packages]]",
                "kind" | "module" | "owner" | "repo" | "commit" | "path" | "url" | "cache_key"
                | "content_hash" | "name",
            )
            | (
                "[[mcp_servers]]",
                "name" | "source" | "launcher" | "status" | "definition" | "requested" | "package"
                | "version" | "integrity" | "registry" | "host" | "command" | "reason" | "bin"
                | "tree_digest",
            )
            | ("[[mcp_servers.tree]]", "path" | "version" | "integrity" | "resolved") => {
                let (value, rest) = quoted(value)?;
                if !bare(rest).is_empty() {
                    return None;
                }
                value
            }
            ("[[packages]]", "direct")
            | ("[[mcp_servers]]", "allow_unpinned")
            | ("[[mcp_servers.tree]]", "optional") => {
                if !matches!(bare(value), "true" | "false") {
                    return None;
                }
                Cow::Borrowed("")
            }
            ("[config]", "disabled_plugins") | ("[[mcp_servers.tree]]", "os" | "cpu") => {
                string_array(value)?;
                Cow::Borrowed("")
            }
            _ => return None,
        };
        if get_field(&fields[..count], key).is_some() {
            return None;
        }
        *fields.get_mut(count)? = (key, parsed);
        count += 1;
    }
    check_section(section, &fields[..count])
}

type Fields<'a> = [(&'a str, Cow<'a, str>)];

fn get_field<'a>(fields: &'a Fields<'_>, key: &str) -> Option<&'a str> {
    fields
        .iter()
        .find_map(|(name, value)| (*name == key).then_some(value.as_ref()))
}

fn check_section(section: &str, fields: &Fields<'_>) -> Option<()> {
    match section {
        "" => match (
            get_field(fields, "lockfile_version"),
            get_field(fields, "lockfile-version"),
        ) {
            (None, None) => None,
            (Some(a), Some(b)) if a != b => None,
            _ => Some(()),
        },
        "[[packages]]" => check_package(fields),
        _ => Some(()),
    }
}

fn bare(value: &str) -> &str {
    value.split('#').next().unwrap_or_default().trim()
}

fn string_array(mut rest: &str) -> Option<()> {
    rest = rest.strip_prefix('[')?.trim_start();
    while !rest.starts_with(']') {
        let (_, tail) = quoted(rest)?;
        rest = tail.trim_start();
        if rest.starts_with(']') {
            break;
        }
        rest = rest.strip_prefix(',')?.trim_start();
    }
    bare(rest.strip_prefix(']')?).is_empty().then_some(())
}

pub(crate) fn toml_control(byte: u8) -> bool {
    (byte < b' ' && byte != b'\t') || byte == 0x7f
}

fn quoted(value: &str) -> Option<(Cow<'_, str>, &str)> {
    let mut scratch = String::new();
    let (plain, rest) = quoted_into(value, &mut scratch)?;
    Some((
        plain.map_or_else(|| Cow::Owned(scratch), Cow::Borrowed),
        rest,
    ))
}

// A plain string borrows the input. Escaped text is appended to the caller's scratch.
pub(crate) fn quoted_into<'a>(
    value: &'a str,
    scratch: &mut String,
) -> Option<(Option<&'a str>, &'a str)> {
    if let Some(literal) = value.strip_prefix('\'') {
        let (contents, rest) = literal.split_once('\'')?;
        if contents.bytes().any(toml_control) {
            return None;
        }
        return Some((Some(contents), rest));
    }
    let mut rest = value.strip_prefix('"')?;
    let mut escaped = false;
    loop {
        let end = rest.find(['"', '\\'])?;
        let plain = &rest[..end];
        if plain.bytes().any(toml_control) {
            return None;
        }
        let (mark, tail) = rest.split_at(end + 1);
        if mark.ends_with('"') {
            return Some((
                if escaped {
                    scratch.push_str(plain);
                    None
                } else {
                    Some(plain)
                },
                tail,
            ));
        }
        escaped = true;
        scratch.push_str(plain);
        let (escape, tail) = tail.split_at_checked(1)?;
        rest = tail;
        scratch.push(match escape {
            "\"" => '"',
            "\\" => '\\',
            "t" => '\t',
            "r" => '\r',
            "n" => '\n',
            "b" => '\u{8}',
            "f" => '\u{c}',
            "u" | "U" => {
                let (digits, tail) = rest.split_at_checked(if escape == "u" { 4 } else { 8 })?;
                rest = tail;
                if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                char::from_u32(u32::from_str_radix(digits, 16).ok()?)?
            }
            _ => return None,
        });
    }
}

fn check_package(fields: &Fields<'_>) -> Option<()> {
    let get = |key| get_field(fields, key).map_or(&b""[..], str::as_bytes);
    let pin = LockPin {
        module: get("module"),
        kind: get("kind"),
        url: get("url"),
        owner: get("owner"),
        repo: get("repo"),
        path: get("path"),
        commit: get("commit"),
        cache_key: get("cache_key"),
        content_hash: get_field(fields, "content_hash").map(str::as_bytes),
    };
    if !supported_kind(pin.kind) || matches!(project_hash(pin.content_hash), ProjectHash::Malformed)
    {
        return None;
    }
    check_lock_pin(pin).ok()
}

/// The fields needed to validate a decoded lock package before cache access.
#[derive(Clone, Copy)]
pub struct LockPin<'a> {
    pub module: &'a [u8],
    pub kind: &'a [u8],
    pub url: &'a [u8],
    pub owner: &'a [u8],
    pub repo: &'a [u8],
    pub path: &'a [u8],
    pub commit: &'a [u8],
    pub cache_key: &'a [u8],
    pub content_hash: Option<&'a [u8]>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ProjectHash<'a> {
    Absent,
    Legacy,
    TreeV2(&'a [u8]),
    Malformed,
}

/// Classifies a hash from a project lock. Only TreeV2 can verify a live tree.
pub fn project_hash(content_hash: Option<&[u8]>) -> ProjectHash<'_> {
    let Some(value) = content_hash else {
        return ProjectHash::Absent;
    };
    if value
        .strip_prefix(PREFIX)
        .is_some_and(|hex| lower_hex(hex, 64))
    {
        ProjectHash::TreeV2(value)
    } else if value
        .strip_prefix(b"sha256-tree-v1:")
        .is_some_and(|hex| lower_hex(hex, 64))
    {
        ProjectHash::Legacy
    } else {
        ProjectHash::Malformed
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum LockPinError {
    MissingGitHubPins,
    Inconsistent([u8; 64]),
    UnsupportedIdentity,
}

/// Checks source identity using the effective hash after project or snapshot
/// parsing. A project caller must report malformed hashes and clear v1 hashes
/// before passing a pin here.
pub fn check_lock_pin(pin: LockPin<'_>) -> Result<(), LockPinError> {
    let content = pin.content_hash.unwrap_or_default();
    let mut hash = Sha256::new();
    const LIBRARY_MODULE: &[u8] = b"library/";
    const LIBRARY_URL: &[u8] = b"agentpack-library:";
    if pin.module.starts_with(LIBRARY_MODULE) || pin.url.starts_with(LIBRARY_URL) {
        let id = pin
            .module
            .strip_prefix(LIBRARY_MODULE)
            .unwrap_or(pin.module);
        hash.update(LIBRARY_URL);
        hash.update(id);
        hash.update(b"@");
        hash.update(pin.commit);
        let expected = hash.hex();
        if !lower_hex(id, 32)
            || !lower_hex(pin.commit, 64)
            || pin.kind != b"plugin"
            || pin.owner != b"library"
            || pin.repo != id
            || !pin.path.is_empty()
            || !matches!(project_hash(pin.content_hash), ProjectHash::TreeV2(_))
            || pin
                .url
                .strip_prefix(LIBRARY_URL)
                .and_then(|url| url.strip_prefix(id))
                .and_then(|tail| tail.strip_prefix(b"@"))
                != Some(pin.commit)
            || pin.cache_key != expected
        {
            return Err(LockPinError::Inconsistent(expected));
        }
        return Ok(());
    }
    if pin.kind == b"plugin"
        && pin.url.starts_with(b"https://github.com/")
        && [pin.cache_key, pin.commit, pin.owner, pin.repo].contains(&&b""[..])
    {
        return Err(LockPinError::MissingGitHubPins);
    }
    if content.is_empty()
        || matches!(pin.owner, b"path" | b"local")
        || pin.url.starts_with(b"file:")
        || pin.url.starts_with(b"agentpack-local:")
    {
        return Ok(());
    }
    let expected = github_cache_key(pin.owner, pin.repo, pin.path, pin.commit)?;
    if pin.cache_key != expected {
        return Err(LockPinError::Inconsistent(expected));
    }
    Ok(())
}

pub(crate) fn github_cache_key(
    owner: &[u8],
    repo: &[u8],
    path: &[u8],
    commit: &[u8],
) -> Result<[u8; 64], LockPinError> {
    let mut hash = Sha256::new();
    hash.update(b"github:");
    lowercase(owner, |bytes| hash.update(bytes));
    hash.update(b"/");
    lowercase(repo, |bytes| hash.update(bytes));
    hash.update(b"\0");
    hash.update(path);
    hash.update(b"\0");
    lowercase(trim_coordinate(commit), |bytes| hash.update(bytes));
    Ok(hash.hex())
}

fn trim_coordinate(field: &[u8]) -> &[u8] {
    let mut chunks = field.utf8_chunks();
    let Some(first) = chunks.next() else { return field };
    if first.invalid().is_empty() {
        return first.valid().trim().as_bytes();
    }
    let start = first.valid().len() - first.valid().trim_start().len();
    let last = chunks.last().unwrap_or(first);
    let end = if last.invalid().is_empty() {
        field.len() - (last.valid().len() - last.valid().trim_end().len())
    } else {
        field.len()
    };
    &field[start..end]
}

pub(crate) fn lowercase(field: &[u8], mut emit: impl FnMut(&[u8])) {
    if field.is_ascii() {
        let mut buf = [0; 128];
        for chunk in field.chunks(buf.len()) {
            let buf = &mut buf[..chunk.len()];
            buf.copy_from_slice(chunk);
            buf.make_ascii_lowercase();
            emit(buf);
        }
    } else {
        // Go uses simple Unicode case mapping, without contextual sigma or dotted-I expansion.
        let mut bytes = [0; 4];
        for chunk in field.utf8_chunks() {
            for character in chunk.valid().chars() {
                let lowercase = character.to_lowercase().next().unwrap();
                emit(lowercase.encode_utf8(&mut bytes).as_bytes());
            }
            for _ in chunk.invalid() {
                emit("\u{fffd}".as_bytes());
            }
        }
    }
}

fn supported_kind(kind: &[u8]) -> bool {
    matches!(kind, b"" | b"skill" | b"plugin")
}

pub(crate) fn pins_wire(wire: &[u8]) -> Result<Option<Vec<u8>>, ()> {
    let (&mode, records) = wire.split_first().ok_or(())?;
    if mode > 1 {
        return Err(());
    }
    let mut first = None;
    let mut legacy = 0;
    if !records.is_empty() {
        let mut fields = records.strip_suffix(b"\0").ok_or(())?.split(|&b| b == 0);
        let mut index = 0;
        while let Some(record) = fields.next() {
            let (&present, module) = record.split_first().ok_or(())?;
            let mut field = || fields.next().ok_or(());
            let mut pin = LockPin {
                module,
                kind: field()?,
                url: field()?,
                owner: field()?,
                repo: field()?,
                path: field()?,
                commit: field()?,
                cache_key: field()?,
                content_hash: match (present, field()?) {
                    (b'0', b"") => None,
                    (b'1', value) => Some(value),
                    _ => return Err(()),
                },
            };
            if mode == 1 {
                if !supported_kind(pin.kind) {
                    return Ok(Some(pin_result(4, index)));
                }
                match project_hash(pin.content_hash) {
                    ProjectHash::Malformed => return Ok(Some(pin_result(3, index))),
                    ProjectHash::Legacy => {
                        pin.content_hash = None;
                        legacy += 1;
                    }
                    _ => {}
                }
            }
            if first.is_none() {
                first = check_lock_pin(pin).err().map(|error| (index, error));
            }
            index += 1;
        }
    }
    Ok(match first {
        None => Some(pin_result(0, legacy)),
        Some((index, LockPinError::MissingGitHubPins)) => Some(pin_result(1, index)),
        Some((index, LockPinError::Inconsistent(expected))) => {
            let mut result = pin_result(2, index);
            result.extend_from_slice(&expected);
            Some(result)
        }
        Some((_, LockPinError::UnsupportedIdentity)) => None,
    })
}

fn pin_result(tag: u8, value: u64) -> Vec<u8> {
    let mut result = crate::output::VARIABLE.with(ap_abi::output::Output::take);
    result.reserve(if tag == 2 { 73 } else { 9 });
    result.push(tag);
    result.extend_from_slice(&value.to_le_bytes());
    result
}

fn lower_hex(value: &[u8], len: usize) -> bool {
    value.len() == len
        && value
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(wire: &mut Vec<u8>, pin: LockPin<'_>) {
        wire.push(b'0' + u8::from(pin.content_hash.is_some()));
        for field in [
            pin.module,
            pin.kind,
            pin.url,
            pin.owner,
            pin.repo,
            pin.path,
            pin.commit,
            pin.cache_key,
            pin.content_hash.unwrap_or_default(),
        ] {
            wire.extend_from_slice(field);
            wire.push(0);
        }
    }

    #[test]
    fn decoded_lock_pins_report_refusal_and_legacy_hashes() {
        let hash =
            b"sha256-tree-v2:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let key = b"eebc115e14241e315fb57e853be1c77e0488b1af9ef00889a3c71a9852761865";
        let valid = LockPin {
            module: b"github.com/acme/demo/plugins/demo",
            kind: b"plugin",
            url: b"https://github.com/acme/demo",
            owner: b"ACME",
            repo: b"Demo",
            path: b"plugins/demo",
            commit: b" \x0bABCDEF ",
            cache_key: key,
            content_hash: Some(hash),
        };
        assert_eq!(project_hash(None), ProjectHash::Absent);
        assert_eq!(project_hash(Some(hash)), ProjectHash::TreeV2(hash));
        assert_eq!(check_lock_pin(valid), Ok(()));
        let mut stale = LockPin {
            cache_key: b"stale",
            ..valid
        };
        assert_eq!(check_lock_pin(stale), Err(LockPinError::Inconsistent(*key)));

        let mut wire = vec![1];
        record(&mut wire, valid);
        record(&mut wire, stale);
        let mut expected = pin_result(2, 1);
        expected.extend_from_slice(key);
        assert_eq!(pins_wire(&wire), Ok(Some(expected)));
        let mut legacy = *hash;
        legacy[b"sha256-tree-v".len()] = b'1';
        stale.content_hash = Some(&legacy);
        let mut wire = vec![1];
        record(&mut wire, stale);
        record(
            &mut wire,
            LockPin {
                content_hash: None,
                ..valid
            },
        );
        assert_eq!(pins_wire(&wire), Ok(Some(pin_result(0, 1))));
        record(
            &mut wire,
            LockPin {
                content_hash: Some(b""),
                ..valid
            },
        );
        assert_eq!(pins_wire(&wire), Ok(Some(pin_result(3, 2))));
        assert_eq!(pins_wire(&wire[..wire.len() - 1]), Err(()));
        let mut wire = vec![1];
        record(
            &mut wire,
            LockPin {
                kind: b"unknown",
                ..valid
            },
        );
        assert_eq!(pins_wire(&wire), Ok(Some(pin_result(4, 0))));
        let mut wire = vec![0];
        record(
            &mut wire,
            LockPin {
                owner: "İ".as_bytes(),
                ..valid
            },
        );
        let mut inconsistent = pin_result(2, 0);
        inconsistent.extend_from_slice(
            &github_cache_key(b"i", valid.repo, valid.path, valid.commit).unwrap(),
        );
        assert_eq!(pins_wire(&wire), Ok(Some(inconsistent)));
    }
}
