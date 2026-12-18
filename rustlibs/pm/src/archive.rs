// The caller passes a clean package-relative parent, or an empty root parent.
pub(crate) fn link_stays_inside(parent: &[u8], target: &[u8]) -> bool {
    if target.starts_with(b"/") || target.contains(&b'\\') || target.contains(&0) {
        return false;
    }
    let end = target
        .iter()
        .rposition(|&byte| byte != b'/')
        .map_or(0, |index| index + 1);
    let target = &target[..end];
    let target = target.strip_prefix(b"./").unwrap_or(target);
    let Some(mut depth) = relative_depth(parent) else {
        return false;
    };
    if target == b"." {
        return true;
    }
    let mut normal = false;
    for component in target.split(|&byte| byte == b'/') {
        match component {
            b"" | b"." => return false,
            b".." if normal || depth == 0 => return false,
            b".." => depth -= 1,
            _ => normal = true,
        }
    }
    true
}

fn relative_depth(path: &[u8]) -> Option<usize> {
    if path.starts_with(b"/") {
        return None;
    }
    path.split(|&byte| byte == b'/')
        .try_fold(0usize, |depth, component| match component {
            b"" | b"." => Some(depth),
            b".." => depth.checked_sub(1),
            _ => depth.checked_add(1),
        })
}

// Wire flags: below link = 1, directory = 2, symlink = 4, executable = 8.
pub(crate) fn entry(flags: u8, parent: &[u8], target: &[u8]) -> u8 {
    if flags & 1 != 0 {
        return 0;
    }
    if flags & 2 != 0 {
        return 1;
    }
    let action = if flags & 4 != 0 && link_stays_inside(parent, target) {
        3
    } else {
        2
    };
    action | ((flags & 8) >> 1)
}

// Peer archives contain root-relative names and reject links that leave the tree.
pub(crate) fn peer_entry(kind: u8, name: &[u8], target: &[u8]) -> u8 {
    if std::str::from_utf8(name).is_err()
        || name.contains(&b'\\')
        || name
            .split(|&byte| byte == b'/')
            .any(|part| matches!(part, b"" | b"." | b".."))
    {
        return 0;
    }
    match kind {
        b'5' => 1,
        b'0' | 0 => 2,
        b'2' => {
            let parent = name
                .iter()
                .rposition(|&byte| byte == b'/')
                .map_or(&b""[..], |end| &name[..end]);
            if link_stays_inside(parent, target) {
                3
            } else {
                4
            }
        }
        _ => 5,
    }
}

// Select a tar member relative to the extracted root. The host checks the
// destination with its filesystem path rules before writing.
pub(crate) fn header(flags: u8, name: &[u8], prefix: &[u8], target: &[u8]) -> Option<(usize, u8)> {
    let name = name.strip_suffix(b"/").unwrap_or(name);
    if name.contains(&b'\\') || name.starts_with(b"./") {
        return None;
    }
    let Some(wrapper) = name.iter().position(|&b| b == b'/') else {
        return Some((0, 0));
    };
    let start = wrapper + 1;
    let relative = &name[start..];
    let offset = if prefix.is_empty() {
        start
    } else if relative
        .strip_prefix(prefix)
        .is_some_and(|tail| tail.starts_with(b"/"))
    {
        start + prefix.len() + 1
    } else {
        return Some((0, 0));
    };
    let selected = &name[offset..];
    if selected.is_empty() {
        return Some((0, 0));
    }
    if relative_depth(selected)? == 0 {
        return None;
    }
    let parent = selected
        .iter()
        .rposition(|&b| b == b'/')
        .map_or(&b""[..], |end| &selected[..end]);
    Some((offset, entry(flags, parent, target)))
}

#[cfg(test)]
mod tests {
    use super::entry;

    #[test]
    fn archive_entry_selects_type_and_fallback_permissions() {
        assert_eq!(entry(1 | 2, b"scripts", b""), 0);
        assert_eq!(entry(2 | 8, b"scripts", b""), 1);
        assert_eq!(entry(0, b"scripts", b""), 2);
        assert_eq!(entry(8, b"scripts", b""), 6);
        assert_eq!(entry(4 | 8, b"scripts", b"../README.md"), 7);
        assert_eq!(entry(4 | 8, b"scripts", b"/README.md"), 6);
    }
}

pub(crate) fn package_root(directories: &[u8], entries: &[u8]) -> Option<usize> {
    let directories = directories.strip_suffix(b"\0")?.split(|&b| b == 0);
    let mut best = directories.clone().count();
    const MARKERS: &[&[u8]] = &[
        b"SKILL.md",
        b"agentpack.toml",
        b".claude-plugin/plugin.json",
        b".cursor-plugin/plugin.json",
        b".codex-plugin/plugin.json",
        b".omp-plugin/plugin.json",
        b".claude-plugin/marketplace.json",
        b".cursor-plugin/marketplace.json",
        b".agents/plugins/marketplace.json",
        b".omp-plugin/marketplace.json",
    ];
    for entry in entries.strip_suffix(b"\0")?.split(|&b| b == 0) {
        let directory = MARKERS.iter().find_map(|&marker| {
            let prefix = entry.strip_suffix(marker)?;
            if prefix.is_empty() {
                Some(prefix)
            } else {
                prefix.strip_suffix(b"/").filter(|dir| !dir.is_empty())
            }
        });
        if let Some(directory) = directory {
            if let Some(index) = directories
                .clone()
                .take(best)
                .position(|root| root == directory)
            {
                best = index;
                if best == 0 {
                    break;
                }
            }
        }
    }
    Some(best)
}
