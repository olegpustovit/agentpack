use crate::Digest;
use ap_abi::ApBuf;
use std::{
    cell::UnsafeCell,
    sync::atomic::{AtomicBool, Ordering},
};

const SLOT_BYTES: usize = 1 + size_of::<Digest>();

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
    if bytes.len() > SLOT_BYTES {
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
    if buf.len > SLOT_BYTES {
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

// A variable-length result stays live until free, even if its handle has closed.
static VARIABLE_SLOTS: std::sync::Mutex<Vec<Vec<u8>>> = std::sync::Mutex::new(Vec::new());

pub(crate) fn take_variable(bytes: &[u8]) -> ApBuf {
    let mut slots = VARIABLE_SLOTS.lock().unwrap();
    let index = slots
        .iter()
        .position(|slot| slot.is_empty() && slot.capacity() >= bytes.len())
        .or_else(|| slots.iter().position(Vec::is_empty))
        .unwrap_or_else(|| {
            slots.push(Vec::new());
            slots.len() - 1
        });
    let slot = &mut slots[index];
    slot.extend_from_slice(bytes);
    ApBuf {
        ptr: slot.as_mut_ptr(),
        len: slot.len(),
    }
}

pub(crate) fn release_variable(buf: &ApBuf) -> bool {
    let mut slots = VARIABLE_SLOTS.lock().unwrap();
    if let Some(slot) = slots
        .iter_mut()
        .find(|slot| !slot.is_empty() && slot.as_ptr() == buf.ptr)
    {
        slot.fill(0);
        slot.clear();
        return true;
    }
    false
}
