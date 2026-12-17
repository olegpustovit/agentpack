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

    let candidate = Candidate::load()?;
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
    Ok(())
}
