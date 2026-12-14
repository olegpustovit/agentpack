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
    if target == b"." {
        return true;
    }
    let mut depth = parent
        .split(|&byte| byte == b'/')
        .filter(|part| !part.is_empty())
        .count();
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
