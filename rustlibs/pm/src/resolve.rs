use std::{cell::RefCell, cmp::Ordering, ops::Range};

thread_local! {
    static MODULES: RefCell<Vec<Range<usize>>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn wave(wire: &[u8]) -> Option<Vec<u8>> {
    let pending = wire.strip_suffix(b"\0")?;
    MODULES.with(|modules| {
        let mut modules = modules.borrow_mut();
        modules.clear();
        let mut start = 0;
        for module in pending.split(|&byte| byte == 0) {
            if module.is_empty() {
                return None;
            }
            let end = start + module.len();
            modules.push(start..end);
            start = end + 1;
        }
        modules.sort_unstable_by(|a, b| {
            pending[a.clone()]
                .cmp(&pending[b.clone()])
                .then(a.start.cmp(&b.start))
        });
        modules.dedup_by(|a, b| pending[a.clone()] == pending[b.clone()]);
        modules.sort_unstable_by_key(|range| range.start);
        let mut output = crate::output::VARIABLE.with(ap_abi::output::Output::take);
        output.reserve(wire.len());
        for range in modules.iter() {
            output.extend_from_slice(&wire[range.start..=range.end]);
        }
        Some(output)
    })
}

// A tie at the maximum returns control to the host's existing tag sort.
pub(crate) fn candidate(mut wire: &[u8]) -> Result<Option<u64>, ()> {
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
    Ok((!tied).then(|| best.map_or(u64::MAX, |(index, _, _)| index)))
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
        assert_eq!(wave(b"z\0a\0z\0b\0a\0"), Some(b"z\0a\0b\0".to_vec()));
        assert_eq!(wave(b"valid\0\0"), None);
        assert_eq!(wave(b"no-terminator"), None);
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
        assert_eq!(candidate(&wire), Ok(Some(2)));
        assert_eq!(candidate(&wire[..66]), Ok(None));
        wire.pop();
        assert_eq!(candidate(&wire), Err(()));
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

fn git_refs(listing: &str) -> impl Iterator<Item = (&str, &str)> {
    listing.split('\n').filter_map(|line| {
        let mut fields = line.split_whitespace();
        let (sha, name) = (fields.next()?, fields.next()?);
        fields.next().is_none().then_some((name, sha))
    })
}

pub(crate) fn git_ref(listing: &str, wanted: &str) -> Option<[u8; 40]> {
    // As in the Go parser, the last entry for a ref is authoritative.
    let mut matches = [""; 4];
    for (name, sha) in git_refs(listing) {
        if name == wanted {
            matches[0] = sha;
        } else if wanted != "HEAD" {
            if name.strip_prefix("refs/heads/") == Some(wanted) {
                matches[1] = sha;
            } else if let Some(tag) = name.strip_prefix("refs/tags/") {
                if tag.strip_suffix("^{}") == Some(wanted) {
                    matches[2] = sha;
                }
                if tag == wanted {
                    matches[3] = sha;
                }
            }
        }
    }
    matches.into_iter().find_map(|sha| {
        let mut sha: [u8; 40] = sha.as_bytes().try_into().ok()?;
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
    pub(crate) fn write(&mut self, listing: &str, out: &mut String) -> bool {
        self.0.clear();
        let location = |text: &str| {
            let start = text.as_ptr().addr() - listing.as_ptr().addr();
            start..start + text.len()
        };
        for (reference, sha) in git_refs(listing) {
            if let Some(name) = reference.strip_prefix("refs/tags/") {
                let peeled = name.strip_suffix("^{}");
                if name.contains('\0') || sha.contains('\0') || !sha.is_ascii() {
                    return false;
                }
                self.0.push(GitTag {
                    name: location(peeled.unwrap_or(name)),
                    sha: location(sha),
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
        let mut previous = None;
        for tag in &self.0 {
            let name = &listing[tag.name.clone()];
            if previous == Some(name) {
                continue;
            }
            previous = Some(name);
            out.push_str(name);
            out.push('\0');
            for byte in listing[tag.sha.clone()].bytes() {
                out.push(byte.to_ascii_lowercase().into());
            }
            out.push('\0');
        }
        true
    }
}
