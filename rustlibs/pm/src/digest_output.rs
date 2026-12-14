use crate::Digest;
use ap_abi::ApBuf;
use std::{
    cell::UnsafeCell,
    sync::atomic::{AtomicBool, Ordering},
};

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

pub(crate) fn take(digest: Digest) -> Option<ApBuf> {
    for slot in &SLOTS {
        if slot.in_use.load(Ordering::Relaxed)
            || slot
                .in_use
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
        {
            continue;
        }
        let bytes = slot.bytes.get();
        unsafe { bytes.write(digest) };
        return Some(ApBuf {
            ptr: bytes.cast(),
            len: digest.len(),
        });
    }
    None
}

// The caller owns the buffer and must have finished all accesses before freeing it.
pub(crate) unsafe fn release(buf: &ApBuf) -> bool {
    if buf.len != size_of::<Digest>() {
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
