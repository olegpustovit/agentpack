//! Run alone with --ignored and one test thread for process-wide allocation counts.
use super::*;

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

fn measure<T>(op: impl FnOnce() -> T) -> (T, (u64, u64)) {
    let before = (ap_mem::alloc_count(), ap_mem::alloc_bytes());
    let value = op();
    let after = (ap_mem::alloc_count(), ap_mem::alloc_bytes());
    (value, (after.0 - before.0, after.1 - before.1))
}

#[test]
#[ignore = "uses process-wide allocation counters"]
fn warm_allocations() -> wasmtime::Result<()> {
    const RUNS: u64 = 20;
    fn show(label: &str, (allocations, bytes): (u64, u64)) {
        println!(
            "{label}: {} allocs/op, {} bytes/op",
            allocations as f64 / RUNS as f64,
            bytes as f64 / RUNS as f64
        );
    }

    let candidate = candidate().expect("Code Mode engine");
    assert_eq!(candidate.run(RETURN)?, 42);
    let (result, counts) = measure(|| -> wasmtime::Result<()> {
        for _ in 0..RUNS {
            assert_eq!(candidate.run(RETURN)?, 42);
        }
        Ok(())
    });
    result?;
    show("fresh cell with warm engine and imports", counts);

    let mut store_counts = (0, 0);
    let mut instance_counts = (0, 0);
    let mut runtime_counts = (0, 0);
    let mut eval_counts = (0, 0);
    for _ in 0..RUNS {
        let (mut store, counts) = measure(|| candidate.new_store());
        store_counts = (store_counts.0 + counts.0, store_counts.1 + counts.1);
        let (instance, counts) = measure(|| candidate.guest.instantiate(&mut store));
        let instance = instance?;
        instance_counts = (instance_counts.0 + counts.0, instance_counts.1 + counts.1);
        let (runtime, counts) = measure(|| open_runtime(&mut store, instance));
        let (rt, ctx) = runtime?;
        runtime_counts = (runtime_counts.0 + counts.0, runtime_counts.1 + counts.1);
        let (answer, counts) = measure(|| eval_integer(&mut store, instance, ctx, RETURN));
        assert_eq!(answer?, 42);
        eval_counts = (eval_counts.0 + counts.0, eval_counts.1 + counts.1);
        close_runtime(&mut store, instance, rt)?;
    }
    show("new store", store_counts);
    show("fresh instance", instance_counts);
    show("open QuickJS", runtime_counts);
    show("first eval in cell", eval_counts);
    assert_eq!(runtime_counts, (0, 0));
    assert_eq!(eval_counts, (0, 0));

    // Repeated evaluation here measures one cell's local hot path, never cross-cell reuse.
    let (mut store, instance) = candidate.instantiate()?;
    let (rt, ctx) = open_runtime(&mut store, instance)?;
    assert_eq!(eval_integer(&mut store, instance, ctx, RETURN)?, 42);
    let (result, counts) = measure(|| -> wasmtime::Result<()> {
        for _ in 0..RUNS {
            assert_eq!(eval_integer(&mut store, instance, ctx, RETURN)?, 42);
        }
        Ok(())
    });
    result?;
    show("repeated eval in one cell", counts);
    assert_eq!(counts, (0, 0), "warm scalar evaluation allocated in Rust");
    close_runtime(&mut store, instance, rt)?;
    guest_abi_allocations();
    Ok(())
}

fn guest_abi_allocations() {
    use std::ffi::c_void;
    use std::ptr::null_mut;

    // guest_open is the sole exception: every cell owns a fresh Store and instance.
    const GUEST_OPEN_MAX_BYTES: u64 = 35_564;

    extern "C" fn unused(
        _: u64,
        _: *mut c_void,
        _: u32,
        _: u64,
        _: u32,
        _: u32,
        _: *mut u64,
    ) -> usize {
        1
    }

    for warm in [false, true] {
        let mut cell = null_mut();
        let mut stop = null_mut();
        // SAFETY: Each handle has one owner and all calls finish before close.
        let (status, open) = measure(|| unsafe {
            ffi::libap_codemode_guest_open(1, Some(unused), &mut cell, &mut stop)
        });
        assert_eq!(status, ap_abi::ERR_OK);
        let memory = |op, ptr, size| unsafe {
            ffi::libap_codemode_guest_memory(cell, null_mut(), op, 0, ptr, size)
        };
        let pages = memory(2, null_mut(), 0);
        assert!(pages > 0 && pages < PAGES as i64);
        assert_eq!(memory(2, null_mut(), PAGES as u32 - pages as u32), pages);
        let exercise = || {
            let name = b"QJS_SetNoHostModules";
            let mut out = 0;
            let status = unsafe {
                ffi::libap_codemode_guest_call(
                    cell,
                    null_mut(),
                    name.as_ptr(),
                    name.len(),
                    &1,
                    1,
                    &mut out,
                )
            };
            assert_eq!(status, ap_abi::ERR_OK);
            let mut byte = 0;
            assert_eq!(memory(1, null_mut(), 0), GUEST_BYTES as i64);
            assert_eq!(memory(2, null_mut(), 1), -1);
            assert_eq!(memory(3, &mut byte, 1), 0);
            assert_eq!(memory(4, &mut byte, 1), 0);
        };
        exercise();
        let (_, calls) = measure(exercise);
        let (_, close) = measure(|| unsafe {
            ffi::libap_codemode_guest_cancel(stop);
            ffi::libap_codemode_guest_close(cell, stop);
        });
        if warm {
            println!("guest ABI (allocations, bytes): open {open:?}, call and memory {calls:?}, cancel and close {close:?}");
            assert!(
                open.1 <= GUEST_OPEN_MAX_BYTES,
                "guest_open allocated {open:?}"
            );
            assert_eq!(calls, (0, 0));
            assert_eq!(close, (0, 0));
        }
    }
}
