use crate::ApBuf;
use std::{cell::RefCell, ptr};

// One retained response per calling thread. Outstanding replies remain independently owned.
pub struct Output(RefCell<Vec<u8>>);

impl Output {
    pub const fn new() -> Self {
        Self(RefCell::new(Vec::new()))
    }

    pub fn take(&self) -> Vec<u8> {
        self.0.take()
    }

    pub fn recycle(&self, mut bytes: Vec<u8>) {
        bytes.clear();
        let mut slot = self.0.borrow_mut();
        if bytes.capacity() > slot.capacity() {
            *slot = bytes;
        }
    }
}

impl Default for Output {
    fn default() -> Self {
        Self::new()
    }
}

// Hide the allocation capacity immediately after the payload so a caller can free on any thread.
pub fn publish(mut bytes: Vec<u8>) -> ApBuf {
    let len = bytes.len();
    bytes.reserve(size_of::<usize>());
    bytes.extend_from_slice(&bytes.capacity().to_ne_bytes());
    let (ptr, _, _) = bytes.into_raw_parts();
    ApBuf { ptr, len }
}

/// # Safety
/// buf must be an unmodified outstanding buffer from publish, returned exactly once.
pub unsafe fn reclaim(buf: ApBuf) -> Vec<u8> {
    let capacity = unsafe { ptr::read_unaligned(buf.ptr.add(buf.len).cast()) };
    unsafe { Vec::from_raw_parts(buf.ptr, buf.len, capacity) }
}

/// Append one POSIX shell word using the hook configuration's quoting rules.
pub fn shell_word(output: &mut Vec<u8>, word: &[u8]) {
    if !word.is_empty()
        && word.iter().all(|byte| byte.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(byte))
    {
        output.extend_from_slice(word);
        return;
    }
    output.push(b'\'');
    for &byte in word {
        if byte == b'\'' {
            output.extend_from_slice(b"'\\''");
        } else {
            output.push(byte);
        }
    }
    output.push(b'\'');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outstanding_outputs_own_their_memory_and_recycle_capacity() {
        let scratch = Output::new();
        let mut bytes = scratch.take();
        bytes.reserve(100);
        bytes.extend_from_slice(b"first");
        let first = publish(bytes);
        let second = publish(b"second".to_vec());
        assert_ne!(first.ptr, second.ptr);
        let first = unsafe { reclaim(first) };
        let second = unsafe { reclaim(second) };
        assert_eq!(first, b"first");
        assert_eq!(second, b"second");
        scratch.recycle(first);
        scratch.recycle(second);
        let bytes = scratch.take();
        assert!(bytes.is_empty());
        assert!(bytes.capacity() >= 100);
    }
}
