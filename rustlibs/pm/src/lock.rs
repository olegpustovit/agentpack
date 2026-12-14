use crate::{sha256::Sha256, tree::PREFIX};
use std::collections::BTreeMap;

// shortcut: read the lock writer's table/array-table form, use a full TOML parser if arbitrary TOML lock syntax is required.
pub(crate) fn check_lock(bytes: &[u8]) -> Option<()> {
    let mut section = "";
    let mut fields = BTreeMap::new();
    let mut single_tables = Vec::new();
    let mut has_mcp = false;
    for line in std::str::from_utf8(bytes).ok()?.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            check_section(section, &fields)?;
            fields.clear();
            section = bare(line);
            match section {
                "[meta]" | "[config]" if !single_tables.contains(&section) => {
                    single_tables.push(section)
                }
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
                version.to_owned()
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
                String::new()
            }
            ("[config]", "disabled_plugins") | ("[[mcp_servers.tree]]", "os" | "cpu") => {
                string_array(value)?;
                String::new()
            }
            _ => return None,
        };
        if fields.insert(key, parsed).is_some() {
            return None;
        }
    }
    check_section(section, &fields)
}

fn check_section(section: &str, fields: &BTreeMap<&str, String>) -> Option<()> {
    match section {
        "" => match (
            fields.get("lockfile_version"),
            fields.get("lockfile-version"),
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

fn quoted(value: &str) -> Option<(String, &str)> {
    if let Some(literal) = value.strip_prefix('\'') {
        let (contents, rest) = literal.split_once('\'')?;
        if contents.chars().any(|c| c.is_control() && c != '\t') {
            return None;
        }
        return Some((contents.to_owned(), rest));
    }
    let mut rest = value.strip_prefix('"')?;
    let mut out = String::new();
    loop {
        let end = rest.find(['"', '\\'])?;
        let plain = &rest[..end];
        if plain.chars().any(|c| c.is_control() && c != '\t') {
            return None;
        }
        out.push_str(plain);
        let (mark, tail) = rest.split_at(end + 1);
        if mark.ends_with('"') {
            return Some((out, tail));
        }
        let (escape, tail) = tail.split_at_checked(1)?;
        rest = tail;
        out.push(match escape {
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

fn check_package(fields: &BTreeMap<&str, String>) -> Option<()> {
    let get = |key| fields.get(key).map_or("", String::as_str);
    let (module, url, kind) = (get("module"), get("url"), get("kind"));
    let (owner, repo, path, commit, key) = (
        get("owner"),
        get("repo"),
        get("path"),
        get("commit"),
        get("cache_key"),
    );
    let content = fields.get("content_hash").map(String::as_str);
    if !matches!(kind, "" | "skill" | "plugin") {
        return None;
    }
    if let Some(content) = content {
        let hex = content
            .strip_prefix("sha256-tree-v2:")
            .or_else(|| content.strip_prefix("sha256-tree-v1:"))?;
        if !lower_hex(hex, 64) {
            return None;
        }
    }
    let mut hash = Sha256::new();
    if module.starts_with("library/") || url.starts_with("agentpack-library:") {
        let id = module.strip_prefix("library/")?;
        if !lower_hex(id, 32)
            || !lower_hex(commit, 64)
            || kind != "plugin"
            || owner != "library"
            || repo != id
            || !path.is_empty()
            || !content?.as_bytes().starts_with(PREFIX)
            || url != format!("agentpack-library:{id}@{commit}")
        {
            return None;
        }
        hash.update(url.as_bytes());
    } else {
        if kind == "plugin"
            && url.starts_with("https://github.com/")
            && [key, commit, owner, repo].contains(&"")
        {
            return None;
        }
        if content.is_none()
            || matches!(owner, "path" | "local")
            || url.starts_with("file:")
            || url.starts_with("agentpack-local:")
        {
            return Some(());
        }
        hash.update(b"github:");
        hash.update(owner.to_lowercase().as_bytes());
        hash.update(b"/");
        hash.update(repo.to_lowercase().as_bytes());
        hash.update(b"\0");
        hash.update(path.as_bytes());
        hash.update(b"\0");
        hash.update(commit.trim().to_lowercase().as_bytes());
    }
    (hash.hex() == key.as_bytes()).then_some(())
}

fn lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
