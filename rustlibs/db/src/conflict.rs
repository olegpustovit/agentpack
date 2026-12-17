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
    i32::from(decide_field(
        Stamp {
            hlc: c.current_hlc,
            node: current_node,
            version: c.current_version,
        },
        c.current_revision,
        (c.row_deleted == 1).then_some(Stamp {
            hlc: c.row_hlc,
            node: row_node,
            version: c.row_version,
        }),
        Stamp {
            hlc: c.incoming_hlc,
            node: incoming_node,
            version: c.incoming_version,
        },
        c.incoming_revision,
        (c.effective_hlc, effective_node),
    ))
}

pub(super) struct Stamp<'a> {
    pub hlc: i64,
    pub node: &'a [u8],
    pub version: i64,
}

pub(super) fn decide_field(
    current: Stamp<'_>,
    current_revision: i64,
    tombstone: Option<Stamp<'_>>,
    incoming: Stamp<'_>,
    incoming_revision: i64,
    effective: (i64, &[u8]),
) -> u8 {
    if let Some(row) = tombstone {
        if !accepts(
            (row.hlc, row.node, row.version),
            (effective.0, effective.1, incoming.version),
        ) {
            return 0;
        }
    }
    if incoming_revision > current_revision
        || incoming_revision == current_revision
            && accepts(
                (current.hlc, current.node, current.version),
                (incoming.hlc, incoming.node, incoming.version),
            )
    {
        2
    } else {
        1
    }
}

// Facts use flags 1=matching owner, 2=recorded owner is empty, 4=session insert.
// 0 = reject, 1 = allow, 2 = defer for a handoff, 3 = look up historical proof.
#[no_mangle]
pub extern "C" fn ap_db_session_owner(
    flags: u32,
    owner_hlc: i64,
    seen_owner_hlc: i64,
    change_hlc: i64,
) -> i32 {
    if flags & !7 != 0 {
        return -1;
    }
    if flags & 1 != 0 || flags & 6 == 6 {
        return 1;
    }
    if seen_owner_hlc > owner_hlc {
        return 2;
    }
    if seen_owner_hlc > 0 && seen_owner_hlc < owner_hlc && change_hlc <= owner_hlc {
        return 3;
    }
    0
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

    #[test]
    fn warm_conflict_exports_allocate_no_rust_bytes() {
        use crate::{
            allocations::{measure_rust, SQLITE_TEST},
            tests::input,
        };

        let _counts = SQLITE_TEST.lock().unwrap();
        let field = FieldConflict {
            current_hlc: 1,
            current_version: 1,
            current_revision: 0,
            current_node: input(b"a"),
            row_hlc: 1,
            row_version: 1,
            row_node: input(b"a"),
            incoming_hlc: 2,
            incoming_version: 2,
            incoming_revision: 0,
            incoming_node: input(b"b"),
            effective_hlc: 2,
            effective_node: input(b"b"),
            row_deleted: 0,
        };
        let decide = || {
            assert_eq!(unsafe { ap_db_field_conflict(&field) }, 2);
            assert_eq!(ap_db_session_owner(1, 1, 1, 2), 1);
        };
        decide();
        assert_eq!(measure_rust(decide), (0, 0));
    }
}
