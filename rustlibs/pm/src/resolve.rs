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
