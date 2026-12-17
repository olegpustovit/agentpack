use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering};

pub struct Count;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

#[cfg(feature = "thread-count")]
thread_local! {
    static THREAD_COUNTS: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(feature = "thread-count")]
pub fn thread_counts() -> (u64, u64) {
    THREAD_COUNTS.get()
}

unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = System.alloc(layout);
        if !ptr.is_null() {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
            #[cfg(feature = "thread-count")]
            let _ = THREAD_COUNTS.try_with(|counts| {
                let (calls, bytes) = counts.get();
                counts.set((calls + 1, bytes + layout.size() as u64));
            });
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
    }
}

pub fn alloc_count() -> u64 {
    ALLOCS.load(Ordering::Relaxed)
}

pub fn alloc_bytes() -> u64 {
    BYTES.load(Ordering::Relaxed)
}

pub fn reset() {
    ALLOCS.store(0, Ordering::Relaxed);
    BYTES.store(0, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[global_allocator]
    static A: Count = Count;

    #[test]
    fn counts_one_box() {
        reset();
        let before = alloc_count();
        let b = Box::new(1u64);
        assert!(alloc_count() > before);
        drop(b);
    }
}
