// Each clean slash-separated virtual path maps to skip (empty), markdown (m),
// or a verbatim skill support destination (s followed by the path).
pub(crate) fn classify(paths: &[u8], bare_skill: &[u8]) -> Option<Vec<u8>> {
    if bare_skill.contains(&0) {
        return None;
    }
    let mut output = Vec::new();
    let paths = paths.strip_suffix(b"\0")?;
    for path in paths.split(|&byte| byte == 0) {
        if path.is_empty() {
            return None;
        }
        if !bare_skill.is_empty() && path != b"SKILL.md" {
            output.extend_from_slice(b"sskills/");
            output.extend_from_slice(bare_skill);
            output.push(b'/');
            output.extend_from_slice(path);
        } else if let Some(destination) = plugin_support(path) {
            output.push(b's');
            output.extend_from_slice(destination);
        } else if path[path.len().saturating_sub(3)..].eq_ignore_ascii_case(b".md")
            || path[path.len().saturating_sub(4)..].eq_ignore_ascii_case(b".mdc")
        {
            output.push(b'm');
        }
        output.push(0);
    }
    Some(output)
}

fn plugin_support(path: &[u8]) -> Option<&[u8]> {
    let separator = path.iter().position(|&byte| byte == b'/')?;
    let (head, tail) = (&path[..separator], &path[separator + 1..]);
    let path = match head {
        b".claude" | b".cursor" | b".opencode" | b".agents" | b".grok" | b".omp" => tail,
        _ => path,
    };
    let tail = path.strip_prefix(b"skills/")?;
    let separator = tail.iter().position(|&byte| byte == b'/')?;
    let member = &tail[separator + 1..];
    (member != b"SKILL.md").then_some(path)
}

#[cfg(test)]
mod tests {
    use super::classify;

    #[test]
    fn support_paths_take_precedence_over_markdown() {
        assert_eq!(
            classify(b".cursor/skills/a/SKILL.md\0.claude/skills/a/docs/SKILL.md\0agents/a.MDC\0misc.txt\0", b"").unwrap(),
            b"m\0sskills/a/docs/SKILL.md\0m\0\0"
        );
        assert_eq!(
            classify(b"SKILL.md\0docs.md\0", b"single").unwrap(),
            b"m\0sskills/single/docs.md\0"
        );
    }
}
