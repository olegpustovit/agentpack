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
    use super::edge;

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
