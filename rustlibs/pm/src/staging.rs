use std::{collections::HashSet, ops::Range};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OverlayPackageKind {
    Plugin,
    Skill,
    Other,
}

pub struct OverlayPackage<'a> {
    pub kind: OverlayPackageKind,
    pub key: &'a [u8],
    pub owner: &'a [u8],
    pub repo: &'a [u8],
    pub commit: &'a [u8],
    pub path: &'a [u8],
}

/// Returns one decision per package in lock order using the stage_overlay flags.
pub fn overlay_decisions<'a>(
    packages: &[OverlayPackage<'a>],
    disabled: impl IntoIterator<Item = &'a [u8]>,
) -> Vec<u8> {
    use OverlayPackageKind::Plugin;

    let disabled: HashSet<_> = disabled.into_iter().collect();
    let roots: HashSet<_> = packages
        .iter()
        .filter(|pkg| {
            pkg.kind == Plugin
                && !pkg.key.is_empty()
                && !pkg.owner.is_empty()
                && !pkg.repo.is_empty()
                && !pkg.commit.is_empty()
        })
        .map(|pkg| (pkg.owner, pkg.repo, pkg.commit, trim_slashes(pkg.path)))
        .collect();
    packages
        .iter()
        .map(|pkg| {
            decide_overlay(
                pkg,
                |key| disabled.contains(key),
                |parent| roots.contains(&(pkg.owner, pkg.repo, pkg.commit, parent)),
            )
        })
        .collect()
}

fn decide_overlay<'a>(
    pkg: &OverlayPackage<'a>,
    disabled: impl Fn(&'a [u8]) -> bool,
    contains: impl Fn(&'a [u8]) -> bool,
) -> u8 {
    let mut decision = if disabled(pkg.key) {
        1
    } else if pkg.key.len() > 16 && disabled(&pkg.key[..16]) {
        4
    } else {
        0
    };
    if pkg.kind == OverlayPackageKind::Skill {
        let path = trim_slashes(pkg.path);
        if contains(b"")
            || contains(path)
            || path
                .iter()
                .enumerate()
                .any(|(i, &byte)| byte == b'/' && contains(&path[..i]))
        {
            decision |= 2;
        }
    }
    decision
}

fn trim_slashes(mut path: &[u8]) -> &[u8] {
    while let Some(prefix) = path.strip_suffix(b"/") {
        path = prefix;
    }
    path
}

#[derive(Default)]
pub(crate) struct OverlayScratch {
    records: Vec<PackRecord>,
    roots: Vec<usize>,
    disabled: Vec<Range<usize>>,
}

struct PackRecord {
    kind: OverlayPackageKind,
    fields: [Range<usize>; 5],
}

impl PackRecord {
    fn package<'a>(&self, wire: &'a [u8]) -> OverlayPackage<'a> {
        let [key, owner, repo, commit, path] =
            self.fields.each_ref().map(|range| &wire[range.clone()]);
        OverlayPackage {
            kind: self.kind,
            key,
            owner,
            repo,
            commit,
            path,
        }
    }
}

impl OverlayScratch {
    pub(crate) fn wire(
        &mut self,
        packages: &[u8],
        disabled: &[u8],
        sized: bool,
    ) -> Option<Vec<u8>> {
        use crate::resolve::take_field;
        self.records.clear();
        self.roots.clear();
        self.disabled.clear();
        if sized {
            let mut input = packages;
            while let Some((&kind, remaining)) = input.split_first() {
                input = remaining;
                let mut fields = [&b""[..]; 5];
                for field in &mut fields {
                    *field = take_field(&mut input)?;
                }
                self.record(packages, kind, fields)?;
            }
            let mut input = disabled;
            while !input.is_empty() {
                self.disabled.push(range(disabled, take_field(&mut input)?));
            }
        } else if !packages.is_empty() {
            let mut fields = packages.strip_suffix(b"\0")?.split(|&byte| byte == 0);
            while let Some(first) = fields.next() {
                let (&kind, key) = first.split_first()?;
                let fields = [
                    key,
                    fields.next()?,
                    fields.next()?,
                    fields.next()?,
                    fields.next()?,
                ];
                self.record(packages, kind, fields)?;
            }
        }
        if !sized && !disabled.is_empty() {
            self.disabled.extend(
                disabled
                    .strip_suffix(b"\0")?
                    .split(|&byte| byte == 0)
                    .map(|key| range(disabled, key)),
            );
        }
        let plugin_key = |index: usize| {
            let pkg = self.records[index].package(packages);
            (pkg.owner, pkg.repo, pkg.commit, trim_slashes(pkg.path))
        };
        self.roots.sort_unstable_by_key(|&index| plugin_key(index));
        self.disabled
            .sort_unstable_by_key(|key| &disabled[key.clone()]);
        let mut output = crate::output::VARIABLE.with(ap_abi::output::Output::take);
        output.extend(self.records.iter().map(|record| {
            let pkg = record.package(packages);
            decide_overlay(
                &pkg,
                |key| {
                    self.disabled
                        .binary_search_by(|range| disabled[range.clone()].cmp(key))
                        .is_ok()
                },
                |parent| {
                    self.roots
                        .binary_search_by(|&index| {
                            plugin_key(index).cmp(&(pkg.owner, pkg.repo, pkg.commit, parent))
                        })
                        .is_ok()
                },
            )
        }));
        Some(output)
    }

    fn record(&mut self, packages: &[u8], kind: u8, fields: [&[u8]; 5]) -> Option<()> {
        let kind = match kind {
            b'p' => OverlayPackageKind::Plugin,
            b's' => OverlayPackageKind::Skill,
            b'o' => OverlayPackageKind::Other,
            _ => return None,
        };
        let [key, owner, repo, commit, _] = fields;
        if kind == OverlayPackageKind::Plugin
            && [key, owner, repo, commit]
                .iter()
                .all(|field| !field.is_empty())
        {
            self.roots.push(self.records.len());
        }
        self.records.push(PackRecord {
            kind,
            fields: fields.map(|slice| range(packages, slice)),
        });
        Some(())
    }
}

fn range(buffer: &[u8], slice: &[u8]) -> Range<usize> {
    let start = slice.as_ptr().addr() - buffer.as_ptr().addr();
    start..start + slice.len()
}

// Each clean slash-separated virtual path maps to skip (empty), markdown (m),
// or a verbatim skill support destination (s followed by the path).
pub(crate) fn classify(paths: &[u8], bare_skill: &[u8]) -> Option<Vec<u8>> {
    if bare_skill.contains(&0) {
        return None;
    }
    let mut output = crate::output::VARIABLE.with(ap_abi::output::Output::take);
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
    use super::{classify, OverlayScratch};

    #[test]
    fn overlay_wire_keeps_raw_identity_and_legacy_disable_match() {
        let records = concat!(
            "pplugin\0owner\0repo\0pin\0tree/\0",
            "s1234567890123456-key\0owner\0repo\0pin\0tree/skill/\0",
            "sibling\0owner\0repo\0pin\0tree-sibling\0",
            "sdifferent\0owner\0repo\0other-pin\0tree/skill\0",
        );
        assert_eq!(
            OverlayScratch::default().wire(
                records.as_bytes(),
                b"plugin\x001234567890123456\0",
                false
            ),
            Some(vec![1, 6, 0, 0])
        );
        assert_eq!(
            OverlayScratch::default().wire(b"sk\0\xff\0r\0c\0\0", b"", false),
            Some(vec![0])
        );
        assert_eq!(
            OverlayScratch::default().wire(b"skey\0owner\0", b"", false),
            None
        );
        assert_eq!(
            OverlayScratch::default().wire(b"?key\0owner\0r\0c\0\0", b"", false),
            None
        );
        assert_eq!(
            OverlayScratch::default().wire(b"", b"unterminated", false),
            None
        );
    }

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
