use std::{cell::RefCell, cmp::Ordering, ops::Range};

thread_local! {
    static MODULES: RefCell<Vec<Range<usize>>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn wave(wire: &[u8], sized: bool) -> Option<Vec<u8>> {
    MODULES.with(|modules| {
        let mut modules = modules.borrow_mut();
        modules.clear();
        if sized {
            let mut fields = wire;
            while !fields.is_empty() {
                let module = take_field(&mut fields)?;
                modules.push(location(wire, module));
            }
        } else {
            for module in wire.strip_suffix(b"\0")?.split(|&byte| byte == 0) {
                if module.is_empty() {
                    return None;
                }
                modules.push(location(wire, module));
            }
        }
        modules.sort_unstable_by(|a, b| {
            wire[a.clone()]
                .cmp(&wire[b.clone()])
                .then(a.start.cmp(&b.start))
        });
        modules.dedup_by(|a, b| wire[a.clone()] == wire[b.clone()]);
        modules.sort_unstable_by_key(|range| range.start);
        let mut output = crate::output::VARIABLE.with(ap_abi::output::Output::take);
        output.reserve(wire.len());
        for range in modules.iter() {
            output.extend_from_slice(if sized {
                &wire[range.start - 4..range.end]
            } else {
                &wire[range.start..=range.end]
            });
        }
        Some(output)
    })
}

// Match Go's existing small-list ordering. Equal versions retain feed order.
pub(crate) fn candidate(mut wire: &[u8], first_on_tie: bool) -> Result<Option<u64>, ()> {
    let mut best = None;
    let mut tied = false;
    while !wire.is_empty() {
        let (header, tail) = wire.split_first_chunk::<32>().ok_or(())?;
        let mut words = header
            .chunks_exact(8)
            .map(|w| u64::from_le_bytes(w.try_into().unwrap()));
        let index = words.next().unwrap();
        let version = [
            words.next().unwrap(),
            words.next().unwrap(),
            words.next().unwrap(),
        ];
        let end = tail.iter().position(|&b| b == 0).ok_or(())?;
        let prerelease = std::str::from_utf8(&tail[..end]).map_err(|_| ())?;
        wire = &tail[end + 1..];
        match best.map_or(Ordering::Greater, |(_, core, pre)| {
            version
                .cmp(&core)
                .then_with(|| compare_prerelease(prerelease, pre))
        }) {
            Ordering::Greater => {
                best = Some((index, version, prerelease));
                tied = false;
            }
            Ordering::Equal => tied = true,
            Ordering::Less => {}
        }
    }
    Ok((first_on_tie || !tied).then(|| best.map_or(u64::MAX, |(index, _, _)| index)))
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    if a.is_empty() || b.is_empty() {
        return a.is_empty().cmp(&b.is_empty());
    }
    let mut left = a.split('.');
    let mut right = b.split('.');
    loop {
        match (left.next(), right.next()) {
            (Some(a), Some(b)) => {
                // Masterminds treats identifiers overflowing uint64 as text.
                let order = match (a.parse::<u64>(), b.parse::<u64>()) {
                    (Ok(a), Ok(b)) => a.cmp(&b),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => a.cmp(b),
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
        }
    }
}

// Wire flags: queued = 1, resolved = 2, previously exact = 4.
pub(crate) fn edge(flags: u8, exact: &[u8], current: &[u8]) -> u8 {
    if flags & 2 != 0 {
        if exact.is_empty() || exact == current {
            return 0;
        }
        return if flags & 4 != 0 { 3 } else { 2 };
    }
    if flags & 1 == 0 {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::{candidate, edge, wave};

    #[test]
    fn wave_preserves_the_order_of_first_occurrences() {
        assert_eq!(wave(b"z\0a\0z\0b\0a\0", false), Some(b"z\0a\0b\0".to_vec()));
        assert_eq!(wave(b"valid\0\0", false), None);
        assert_eq!(wave(b"no-terminator", false), None);
        let fields = b"\x02\0\0\0a\0\0\0\0\0";
        assert_eq!(
            wave(&[fields.as_slice(), fields].concat(), true).as_deref(),
            Some(fields.as_slice())
        );
    }

    #[test]
    fn candidate_excludes_lower_ties_and_rejects_truncation() {
        let mut wire = Vec::new();
        for (index, major) in [(0u64, 1u64), (1, 1), (2, 2)] {
            for field in [index, major, 0, 0] {
                wire.extend_from_slice(&field.to_le_bytes());
            }
            wire.push(0);
        }
        assert_eq!(candidate(&wire, false), Ok(Some(2)));
        assert_eq!(candidate(&wire[..66], false), Ok(None));
        assert_eq!(candidate(&wire[..66], true), Ok(Some(0)));
        wire.pop();
        assert_eq!(candidate(&wire, false), Err(()));
    }

    #[test]
    fn graph_edges_preserve_pins_and_queue_order() {
        assert_eq!(edge(0, b"", b""), 1);
        assert_eq!(edge(1, b"new", b""), 0);
        assert_eq!(edge(2, b"", b"old"), 0);
        assert_eq!(edge(2 | 4, b"old", b"old"), 0);
        assert_eq!(edge(1 | 2, b"new", b"old"), 2);
        assert_eq!(edge(1 | 2 | 4, b"new", b"old"), 3);
    }
}

fn location(haystack: &[u8], part: &[u8]) -> Range<usize> {
    let start = part.as_ptr().addr() - haystack.as_ptr().addr();
    start..start + part.len()
}

pub(crate) fn take_field<'a>(wire: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (size, tail) = wire.split_first_chunk::<4>()?;
    let (field, rest) = tail.split_at_checked(u32::from_le_bytes(*size) as usize)?;
    *wire = rest;
    Some(field)
}

fn git_fields(line: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = line;
    std::iter::from_fn(move || {
        let mut start = None;
        let mut index = 0;
        while let Some(&byte) = rest.get(index) {
            let (space, width) = if byte.is_ascii() {
                (matches!(byte, b' ' | b'\t'..=b'\r'), 1)
            } else {
                let width = byte.leading_ones() as usize;
                let scalar = (2..=4)
                    .contains(&width)
                    .then(|| rest.get(index..index + width))
                    .flatten()
                    .and_then(|bytes| std::str::from_utf8(bytes).ok())
                    .and_then(|text| text.chars().next());
                scalar.map_or((false, 1), |rune| (rune.is_whitespace(), width))
            };
            if space {
                if let Some(start) = start {
                    let field = &rest[start..index];
                    rest = &rest[index + width..];
                    return Some(field);
                }
            } else if start.is_none() {
                start = Some(index);
            }
            index += width;
        }
        let field = start.map(|start| &rest[start..]);
        rest = &[];
        field
    })
}

fn git_refs(listing: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    listing.split(|&byte| byte == b'\n').filter_map(|line| {
        let mut fields = git_fields(line);
        let (sha, name) = (fields.next()?, fields.next()?);
        fields.next().is_none().then_some((name, sha))
    })
}

pub(crate) fn git_ref(listing: &[u8], wanted: &[u8]) -> Option<[u8; 40]> {
    // As in the Go parser, the last entry for a ref is authoritative.
    let mut matches = [&b""[..]; 4];
    for (name, sha) in git_refs(listing) {
        if name == wanted {
            matches[0] = sha;
        } else if wanted != b"HEAD" {
            if name.strip_prefix(b"refs/heads/") == Some(wanted) {
                matches[1] = sha;
            } else if let Some(tag) = name.strip_prefix(b"refs/tags/") {
                if tag.strip_suffix(b"^{}") == Some(wanted) {
                    matches[2] = sha;
                }
                if tag == wanted {
                    matches[3] = sha;
                }
            }
        }
    }
    matches.into_iter().find_map(|sha| {
        let mut sha: [u8; 40] = sha.try_into().ok()?;
        if !sha.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        sha.make_ascii_lowercase();
        Some(sha)
    })
}

#[derive(Default)]
pub(crate) struct Tags(Vec<GitTag>);

struct GitTag {
    name: std::ops::Range<usize>,
    sha: std::ops::Range<usize>,
    peeled: bool,
}

impl Tags {
    pub(crate) fn write(&mut self, listing: &[u8], sized: bool) -> Option<Vec<u8>> {
        self.0.clear();
        for (reference, sha) in git_refs(listing) {
            if let Some(name) = reference.strip_prefix(b"refs/tags/") {
                let peeled = name.strip_suffix(b"^{}");
                if !sized && (name.contains(&0) || sha.contains(&0) || !sha.is_ascii()) {
                    return None;
                }
                self.0.push(GitTag {
                    name: location(listing, peeled.unwrap_or(name)),
                    sha: location(listing, sha),
                    peeled: peeled.is_some(),
                });
            }
        }
        self.0.sort_unstable_by(|a, b| {
            listing[a.name.clone()]
                .cmp(&listing[b.name.clone()])
                .then_with(|| b.peeled.cmp(&a.peeled))
                .then_with(|| b.sha.start.cmp(&a.sha.start))
        });
        let mut out = crate::output::VARIABLE.with(ap_abi::output::Output::take);
        let mut previous = None;
        for tag in &self.0 {
            let name = &listing[tag.name.clone()];
            if previous == Some(name) {
                continue;
            }
            previous = Some(name);
            let sha = &listing[tag.sha.clone()];
            if sized {
                out.extend_from_slice(&u32::try_from(name.len()).ok()?.to_le_bytes());
                out.extend_from_slice(name);
                let size = out.len();
                out.extend_from_slice(&[0; 4]);
                crate::lock::lowercase(sha, |bytes| out.extend_from_slice(bytes));
                let length = u32::try_from(out.len() - size - 4).ok()?;
                out[size..size + 4].copy_from_slice(&length.to_le_bytes());
            } else {
                out.extend_from_slice(name);
                out.push(0);
                crate::lock::lowercase(sha, |bytes| out.extend_from_slice(bytes));
                out.push(0);
            }
        }
        Some(out)
    }
}
