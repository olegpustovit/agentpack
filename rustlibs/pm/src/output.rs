use crate::{Digest, ARCHIVE_HEADER_BYTES};
use ap_abi::ApBuf;
use std::{
    cell::UnsafeCell,
    sync::atomic::{AtomicBool, Ordering},
};

const DIGEST_BYTES: usize = size_of::<Digest>();

struct Slot {
    in_use: AtomicBool,
    bytes: UnsafeCell<Digest>,
}

// A successful acquire grants exclusive access until the owner returns the buffer.
unsafe impl Sync for Slot {}

static SLOTS: [Slot; 8] = [const {
    Slot {
        in_use: AtomicBool::new(false),
        bytes: UnsafeCell::new([0; size_of::<Digest>()]),
    }
}; 8];

pub(crate) fn take(bytes: &[u8]) -> Option<ApBuf> {
    if !matches!(bytes.len(), ARCHIVE_HEADER_BYTES | DIGEST_BYTES) {
        return None;
    }
    for slot in &SLOTS {
        if slot.in_use.load(Ordering::Relaxed)
            || slot
                .in_use
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
        {
            continue;
        }
        let destination = slot.bytes.get().cast::<u8>();
        unsafe { destination.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
        return Some(ApBuf {
            ptr: destination,
            len: bytes.len(),
        });
    }
    None
}

// The caller owns the buffer and must have finished all accesses before freeing it.
pub(crate) unsafe fn release(buf: &ApBuf) -> bool {
    if !matches!(buf.len, ARCHIVE_HEADER_BYTES | DIGEST_BYTES) {
        return false;
    }
    for slot in &SLOTS {
        if buf.ptr == slot.bytes.get().cast() {
            slot.in_use.store(false, Ordering::Release);
            return true;
        }
    }
    false
}
