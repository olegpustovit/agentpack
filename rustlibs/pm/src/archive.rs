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
