use ap_abi::ApBuf;
use std::cmp::Ordering;

// The host supplies the revision extracted using its canonical field policy.
// This boundary receives clock metadata only, never the underlying value.
#[repr(C)]
pub struct FieldConflict {
    current_hlc: i64,
    current_version: i64,
    current_revision: i64,
    current_node: ApBuf,
    row_hlc: i64,
    row_version: i64,
    row_node: ApBuf,
    incoming_hlc: i64,
    incoming_version: i64,
    incoming_revision: i64,
    incoming_node: ApBuf,
    effective_hlc: i64,
    effective_node: ApBuf,
    row_deleted: u8,
}

fn accepts(stored: (i64, &[u8], i64), incoming: (i64, &[u8], i64)) -> bool {
    match (stored.0, stored.1).cmp(&(incoming.0, incoming.1)) {
        Ordering::Less => true,
        Ordering::Equal => stored.2 == incoming.2,
        Ordering::Greater => false,
    }
}

// 0 = tombstone blocks the change, 1 = field loses, 2 = field wins, -1 = invalid input.
#[no_mangle]
pub unsafe extern "C" fn ap_db_field_conflict(input: *const FieldConflict) -> i32 {
    let Some(c) = input.as_ref() else { return -1 };
    let Some(current_node) = super::buf_bytes(&c.current_node) else {
        return -1;
    };
    let Some(row_node) = super::buf_bytes(&c.row_node) else {
        return -1;
    };
    let Some(incoming_node) = super::buf_bytes(&c.incoming_node) else {
        return -1;
    };
    let Some(effective_node) = super::buf_bytes(&c.effective_node) else {
        return -1;
    };
    if c.row_deleted > 1 {
        return -1;
    }
    if c.row_deleted == 1
        && !accepts(
            (c.row_hlc, row_node, c.row_version),
            (c.effective_hlc, effective_node, c.incoming_version),
        )
    {
        return 0;
    }
    if c.incoming_revision > c.current_revision
        || c.incoming_revision == c.current_revision
            && accepts(
                (c.current_hlc, current_node, c.current_version),
                (c.incoming_hlc, incoming_node, c.incoming_version),
            )
    {
        2
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamp_ties_use_node_bytes_then_exact_batch() {
        assert!(accepts((3, b"a", 8), (3, b"z", 2)));
        assert!(!accepts((3, b"z", 2), (3, b"a", 8)));
        assert!(accepts((3, b"a", 2), (3, b"a", 2)));
        assert!(!accepts((3, b"a", 2), (3, b"a", 8)));
    }
}
