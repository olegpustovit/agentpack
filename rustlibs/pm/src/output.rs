use crate::{Digest, ARCHIVE_HEADER_BYTES};
use ap_abi::{output::Output, ApBuf};
use std::{
    cell::UnsafeCell,
    sync::atomic::{AtomicBool, Ordering},
};

thread_local! {
    pub(crate) static VARIABLE: Output = const { Output::new() };
}

pub(crate) fn string() -> String {
    String::from_utf8(VARIABLE.with(Output::take)).expect("cleared output buffer")
}

const DIGEST_BYTES: usize = size_of::<Digest>();
const SLOT_BYTES: usize = 1 + DIGEST_BYTES;

struct Slot {
    in_use: AtomicBool,
    bytes: UnsafeCell<[u8; SLOT_BYTES]>,
}

// A successful acquire grants exclusive access until the owner returns the buffer.
unsafe impl Sync for Slot {}

static SLOTS: [Slot; 8] = [const {
    Slot {
        in_use: AtomicBool::new(false),
        bytes: UnsafeCell::new([0; SLOT_BYTES]),
    }
}; 8];

pub(crate) fn take(bytes: &[u8]) -> Option<ApBuf> {
    if !fits(bytes.len()) {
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
    if !fits(buf.len) {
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

fn fits(len: usize) -> bool {
    matches!(
        len,
        1 | 8 | ARCHIVE_HEADER_BYTES | DIGEST_BYTES | SLOT_BYTES
    )
}
