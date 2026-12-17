//! Bounded QuickJS guest and native qualification fixtures.

#[cfg(target_os = "macos")]
mod apple;
mod bridge;
mod engine_config;
mod ffi;
mod wasi_wait;

use std::sync::{Arc, OnceLock};
use wasmtime::{
    ensure, format_err, Engine, Instance, InstancePre, Linker, Memory, Store, StoreLimits,
    StoreLimitsBuilder, UpdateDeadline,
};
use wasmtime_wasi::p1::{self, WasiP1Ctx};
use wasmtime_wasi::WasiCtx;

use crate::engine_config::{engine_config, GUEST_BYTES};
use wasi_wait::Cancellation;

const PAGE_BYTES: usize = 64 * 1024;
const PAGES: u64 = (GUEST_BYTES / PAGE_BYTES) as u64;
const RETURN: &str = "42";
const NEAR_CAP: &str = "const bytes = new Uint8Array(62 * 1024 * 1024);
    for (let i = 0; i < bytes.length; i += 4096) bytes[i] = 1; bytes.byteLength";
const OVER_CAP: &str = "const a = new Uint8Array(33 * 1024 * 1024);
    const b = new Uint8Array(33 * 1024 * 1024); a.byteLength + b.byteLength";

struct Host {
    wasi: WasiP1Ctx,
    limits: StoreLimits,
    cancelled: Arc<Cancellation>,
    foreign: Option<ffi::Foreign>,
    bridge: Option<bridge::State>,
}

struct Candidate {
    engine: Engine,
    guest: InstancePre<Host>,
}

impl Candidate {
    fn load() -> wasmtime::Result<Self> {
        let config = engine_config();
        #[cfg(target_os = "macos")]
        let config = {
            let mut config = config;
            config.with_custom_code_memory(Some(Arc::new(apple::SignedCode)));
            config
        };
        let engine = Engine::new(&config)?;
        #[cfg(target_os = "macos")]
        let module = apple::guest(&engine)?;
        #[cfg(not(target_os = "macos"))]
        let module = {
            let artifact = include_bytes!(concat!(env!("OUT_DIR"), "/qjs.cwasm"));
            // SAFETY: the pinned producer generated these bytes from the checked-in image.
            unsafe { wasmtime::Module::deserialize(&engine, artifact)? }
        };
        let guest = guest_linker(&engine)?.instantiate_pre(&module)?;
        Ok(Self { engine, guest })
    }

    fn new_store(&self) -> Store<Host> {
        let mut store = Store::new(
            &self.engine,
            Host {
                wasi: WasiCtx::builder()
                    .allow_blocking_current_thread(false)
                    .build_p1(),
                limits: StoreLimitsBuilder::new()
                    .memory_size(GUEST_BYTES)
                    .memories(1)
                    .instances(1)
                    .build(),
                cancelled: Arc::new(Cancellation::default()),
                foreign: None,
                bridge: None,
            },
        );
        store.limiter(|host| &mut host.limits);
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(|store| {
            ensure!(
                !store.data().cancelled.is_cancelled(),
                "synthetic cell cancelled"
            );
            Ok(UpdateDeadline::Continue(1))
        });
        store
    }

    fn instantiate(&self) -> wasmtime::Result<(Store<Host>, Instance)> {
        let mut store = self.new_store();
        let instance = self.guest.instantiate(&mut store)?;
        Ok((store, instance))
    }

    fn check_cap(&self) -> wasmtime::Result<()> {
        let (mut store, instance) = self.instantiate()?;
        let memory = linear_memory(instance, &mut store)?;
        ensure!(
            memory.ty(&store).maximum() == Some(PAGES),
            "incorrect guest declaration"
        );
        let initial = memory.size(&store);
        memory.grow(&mut store, PAGES - initial)?;
        ensure!(
            memory.data_size(&store) == GUEST_BYTES,
            "did not reach 64 MiB"
        );
        ensure!(memory.grow(&mut store, 1).is_err(), "grew past 64 MiB");
        ensure!(
            memory.data_size(&store) == GUEST_BYTES,
            "failed growth changed memory"
        );
        Ok(())
    }

    fn run(&self, script: &str) -> wasmtime::Result<i32> {
        let (mut store, instance) = self.instantiate()?;
        let (rt, ctx) = open_runtime(&mut store, instance)?;
        let answer = eval_integer(&mut store, instance, ctx, script)?;
        close_runtime(&mut store, instance, rt)?;
        Ok(answer)
    }
}

fn guest_linker(engine: &Engine) -> wasmtime::Result<Linker<Host>> {
    let mut linker = Linker::<Host>::new(engine);
    p1::add_to_linker_sync(&mut linker, |host| &mut host.wasi)?;
    linker.allow_shadowing(true);
    linker.func_wrap(
        "wasi_snapshot_preview1",
        "poll_oneoff",
        wasi_wait::poll_oneoff,
    )?;
    linker.allow_shadowing(false);
    linker.func_wrap("env", "jsFunctionProxy", ffi::host_call)?;
    Ok(linker)
}

fn linear_memory(instance: Instance, store: &mut Store<Host>) -> wasmtime::Result<Memory> {
    instance
        .get_memory(store, "memory")
        .ok_or_else(|| format_err!("missing guest memory"))
}

fn open_runtime(store: &mut Store<Host>, instance: Instance) -> wasmtime::Result<(i32, i32)> {
    instance
        .get_typed_func::<i32, ()>(&mut *store, "QJS_SetNoHostModules")?
        .call(&mut *store, 1)?;
    let rt = instance
        .get_typed_func::<(i32, i32, i32, i32), i32>(&mut *store, "New_QJS")?
        .call(&mut *store, (GUEST_BYTES as i32, 0, 0, 0))?;
    ensure!(rt != 0, "guest runtime allocation failed");
    let ctx = instance
        .get_typed_func::<i32, i32>(&mut *store, "QJS_GetContext")?
        .call(&mut *store, rt)?;
    ensure!(ctx != 0, "missing guest context");
    Ok((rt, ctx))
}

fn eval_integer(
    store: &mut Store<Host>,
    instance: Instance,
    ctx: i32,
    script: &str,
) -> wasmtime::Result<i32> {
    let memory = linear_memory(instance, store)?;
    let file = b"fixture.js\0";
    let end = script.len() + 1;
    let ptr = instance
        .get_typed_func::<i32, i32>(&mut *store, "malloc")?
        .call(&mut *store, (end + file.len()) as i32)?;
    ensure!(ptr != 0, "guest source allocation failed");
    memory.write(&mut *store, ptr as usize, script.as_bytes())?;
    memory.write(&mut *store, ptr as usize + script.len(), &[0])?;
    memory.write(&mut *store, ptr as usize + end, file)?;
    let opts = instance
        .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&mut *store, "QJS_CreateEvalOption")?
        .call(&mut *store, (ptr, 0, 0, ptr + end as i32, 0))?;
    ensure!(opts != 0, "guest option allocation failed");
    let value = instance
        .get_typed_func::<(i32, i32), i64>(&mut *store, "QJS_Eval")?
        .call(&mut *store, (ctx, opts))?;
    let has_exception = instance
        .get_typed_func::<i32, i32>(&mut *store, "JS_HasException")?
        .call(&mut *store, ctx)?;
    if has_exception != 0 {
        let exception = instance
            .get_typed_func::<i32, i64>(&mut *store, "JS_GetException")?
            .call(&mut *store, ctx)?;
        let string = instance
            .get_typed_func::<(i32, i64), i32>(&mut *store, "QJS_ToCString")?
            .call(&mut *store, (ctx, exception))?;
        ensure!(string != 0, "guest exception string unavailable");
        let mut packed = [0; 8];
        memory.read(&*store, string as usize, &mut packed)?;
        let packed = u64::from_le_bytes(packed);
        let length = packed as u32 as usize;
        ensure!(length <= 256, "fixture exception too long");
        let mut message = [0; 256];
        memory.read(&*store, (packed >> 32) as usize, &mut message[..length])?;
        return Err(format_err!(
            "{}",
            String::from_utf8_lossy(&message[..length])
        ));
    }
    let answer = instance
        .get_typed_func::<(i32, i64), i32>(&mut *store, "QJS_ToInt32")?
        .call(&mut *store, (ctx, value))?;
    instance
        .get_typed_func::<(i32, i64), ()>(&mut *store, "QJS_FreeValue")?
        .call(&mut *store, (ctx, value))?;
    let free = instance.get_typed_func::<i32, ()>(&mut *store, "free")?;
    free.call(&mut *store, opts)?;
    free.call(&mut *store, ptr)?;
    Ok(answer)
}

fn close_runtime(store: &mut Store<Host>, instance: Instance, rt: i32) -> wasmtime::Result<()> {
    instance
        .get_typed_func::<i32, ()>(&mut *store, "QJS_Free")?
        .call(&mut *store, rt)
}

fn candidate() -> Option<&'static Candidate> {
    static CANDIDATE: OnceLock<wasmtime::Result<Candidate>> = OnceLock::new();
    CANDIDATE.get_or_init(Candidate::load).as_ref().ok()
}

/// Bit zero advertises the cell-local guest and cancellation ABI.
///
/// # Safety
/// `out` must be null or point to a writable ABI header.
#[no_mangle]
pub unsafe extern "C" fn libap_codemode_abi(out: *mut ap_abi::AbiInfo) -> i32 {
    let Some(out) = (unsafe { out.as_mut() }) else {
        return ap_abi::ERR_FAILED;
    };
    *out = ap_abi::info();
    out.caps = 1;
    ap_abi::ERR_OK
}

// Fixture entry point for the engine-only benchmark.
#[no_mangle]
pub extern "C" fn libap_codemode_qualification_fixture(operation: u32) -> i32 {
    if !(1..=5).contains(&operation) {
        return ap_abi::ERR_UNSUPPORTED;
    }
    let Some(candidate) = candidate() else {
        return ap_abi::ERR_FAILED;
    };
    let passed = match operation {
        1 => candidate.run(RETURN).is_ok_and(|n| n == 42),
        2 => candidate.check_cap().is_ok(),
        3 => candidate.run(NEAR_CAP).is_ok_and(|n| n == 62 * 1024 * 1024),
        4 => candidate
            .run(OVER_CAP)
            .is_err_and(|e| e.to_string().contains("out of memory")),
        5 => bridge::run(candidate).is_ok(),
        _ => unreachable!(),
    };
    if passed {
        ap_abi::ERR_OK
    } else {
        ap_abi::ERR_FAILED
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod allocations;

    #[test]
    fn fresh_guest_and_memory_cap() -> wasmtime::Result<()> {
        let candidate = candidate().expect("Code Mode engine");
        assert_eq!(candidate.run("globalThis.sentinel = 1; 42")?, 42);
        assert_eq!(candidate.run("Number(typeof sentinel === 'undefined')")?, 1);
        assert_eq!(
            candidate.run("import('qjs:std').then(() => 0, () => 1)")?,
            1
        );
        assert_eq!(candidate.run(NEAR_CAP)?, 62 * 1024 * 1024);
        assert!(candidate
            .run(OVER_CAP)
            .unwrap_err()
            .to_string()
            .contains("out of memory"));
        candidate.check_cap()?;
        assert_eq!(candidate.run(RETURN)?, 42);
        Ok(())
    }

    #[test]
    fn store_limit_applies_without_module_maximum() -> wasmtime::Result<()> {
        let candidate = candidate().expect("Code Mode engine");
        let mut store = candidate.new_store();
        let memory = Memory::new(&mut store, wasmtime::MemoryType::new(1, None))?;
        assert_eq!(memory.ty(&store).maximum(), None);
        assert_eq!(memory.grow(&mut store, PAGES - 1)?, 1);
        assert!(memory.grow(&mut store, 1).is_err());
        assert_eq!(memory.data_size(&store), GUEST_BYTES);
        Ok(())
    }

    #[test]
    fn cancellation_is_cell_local() -> wasmtime::Result<()> {
        let candidate = candidate().expect("Code Mode engine");
        let (mut cancelled, first) = candidate.instantiate()?;
        let (mut surviving, second) = candidate.instantiate()?;
        cancelled.data().cancelled.cancel();
        candidate.engine.increment_epoch();
        let error = open_runtime(&mut cancelled, first).unwrap_err();
        assert!(format!("{error:?}").contains("synthetic cell cancelled"));
        let (runtime, ctx) = open_runtime(&mut surviving, second)?;
        assert_eq!(eval_integer(&mut surviving, second, ctx, RETURN)?, 42);
        close_runtime(&mut surviving, second, runtime)?;
        Ok(())
    }
}
