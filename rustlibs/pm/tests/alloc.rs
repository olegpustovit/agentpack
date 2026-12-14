use ap_pm::{tree_files_digest, TreeFile};
use std::hint::black_box;

#[test]
fn warm_digest_of_cached_listing_allocates_nothing() {
    let files = [
        TreeFile {
            path: b"hooks/run.sh",
            executable: true,
            data: b"#!/bin/sh\n",
        },
        TreeFile {
            path: b"mcp.json",
            executable: false,
            data: b"{}",
        },
    ];
    let warmup = tree_files_digest(black_box(&files));
    ap_mem::reset();
    let warm = tree_files_digest(black_box(&files));
    let allocations = ap_mem::alloc_count();
    let bytes = ap_mem::alloc_bytes();
    assert_eq!(warm, warmup);
    assert_eq!(allocations, 0);
    assert_eq!(bytes, 0);
}
