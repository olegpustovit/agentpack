use std::future::{poll_fn, Future};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::Poll;
use tokio::sync::Notify;
use wasmtime::{format_err, AsContextMut, Caller, Extern};
use wasmtime_wasi::p1::wasi_snapshot_preview1::{self, WasiSnapshotPreview1};
use wasmtime_wasi::runtime::in_tokio;
use wiggle::GuestMemory;

use super::Host;

#[derive(Default)]
pub(super) struct Cancellation {
    stopped: AtomicBool,
    wake: Notify,
    #[cfg(test)]
    waiting: AtomicBool,
}

impl Cancellation {
    pub(super) fn is_cancelled(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    pub(super) fn cancel(&self) {
        self.stopped.store(true, Ordering::Release);
        self.wake.notify_one();
    }
}

// Keep the generated Preview 1 ABI and poll implementation. Only its blocking
// adapter changes, so the C ABI and the Go broker stay synchronous on this thread.
pub(super) fn poll_oneoff(
    mut caller: Caller<'_, Host>,
    input: i32,
    output: i32,
    count: i32,
    events: i32,
) -> wasmtime::Result<i32> {
    let Some(Extern::Memory(memory)) = caller.get_export("memory") else {
        return Err(format_err!("missing guest memory"));
    };
    let fuel = caller.as_context_mut().hostcall_fuel();
    let (bytes, host) = memory.data_and_store_mut(&mut caller);
    let cancelled = Arc::clone(&host.cancelled);
    let mut memory = GuestMemory::Unshared(bytes);
    host.wasi.set_hostcall_fuel(fuel);
    in_tokio(async {
        let mut wake = pin!(cancelled.wake.notified());
        let mut call = pin!(wasi_snapshot_preview1::poll_oneoff(
            &mut host.wasi,
            &mut memory,
            input,
            output,
            count,
            events,
        ));
        poll_fn(|cx| {
            if cancelled.is_cancelled() || wake.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Err(format_err!("WASI wait cancelled")));
            }
            let result = call.as_mut().poll(cx).map(|result| result.map(i32::from));
            #[cfg(test)]
            cancelled
                .waiting
                .store(result.is_pending(), Ordering::Release);
            result
        })
        .await
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{candidate, ffi, guest_linker, Host};
    use std::{
        thread,
        time::{Duration, Instant},
    };
    use wasmtime::InstancePre;

    #[test]
    fn cancel_during_preview1_wait() -> wasmtime::Result<()> {
        let candidate = candidate().expect("qualification engine");
        #[cfg(target_os = "macos")]
        let module = crate::apple::wait(&candidate.engine)?;
        #[cfg(not(target_os = "macos"))]
        let module = {
            let artifact = include_bytes!(concat!(env!("OUT_DIR"), "/wasi_wait.cwasm"));
            // SAFETY: the pinned producer compiled the clock fixture with this engine's config.
            unsafe { wasmtime::Module::deserialize(&candidate.engine, artifact)? }
        };
        let pre = guest_linker(&candidate.engine)?.instantiate_pre(&module)?;
        let mut cancelled = candidate.new_store();
        let mut surviving = candidate.new_store();
        let stop = ffi::Cancel(Arc::clone(&cancelled.data().cancelled));
        let survivor = Arc::clone(&surviving.data().cancelled);
        let wait = |pre: &InstancePre<Host>,
                    store: &mut wasmtime::Store<Host>,
                    ns|
         -> wasmtime::Result<()> {
            let instance = pre.instantiate(&mut *store)?;
            let wait = instance.get_typed_func::<i64, i32>(&mut *store, "wait")?;
            assert_eq!(wait.call(&mut *store, ns)?, 0);
            let memory = instance.get_memory(&mut *store, "memory").unwrap();
            assert_eq!(
                &memory.data(&*store)[48..58],
                &[42, 0, 0, 0, 0, 0, 0, 0, 0, 0]
            );
            assert_eq!(&memory.data(&*store)[80..84], &1u32.to_le_bytes());
            Ok(())
        };
        thread::scope(|scope| {
            let blocked = scope.spawn(|| wait(&pre, &mut cancelled, 3_000_000_000));
            let independent = scope.spawn(|| wait(&pre, &mut surviving, 1_000_000_000));
            let deadline = Instant::now() + Duration::from_secs(2);
            while !stop.0.waiting.load(Ordering::Acquire)
                || !survivor.waiting.load(Ordering::Acquire)
            {
                assert!(
                    Instant::now() < deadline,
                    "clock fixtures never entered WASI waits"
                );
                thread::sleep(Duration::from_millis(1));
            }
            let start = Instant::now();
            // SAFETY: The cancellation handle lives through the synchronous call.
            unsafe { ffi::libap_codemode_guest_cancel(&stop) };
            let error = blocked.join().unwrap().unwrap_err();
            let elapsed = start.elapsed();
            assert!(
                elapsed < Duration::from_secs(1),
                "wait cancellation took {elapsed:?}"
            );
            eprintln!("WASI host wait cancelled in {elapsed:?}");
            assert!(format!("{error:?}").contains("WASI wait cancelled"));
            independent.join().unwrap()?;
            wait(&pre, &mut candidate.new_store(), 1_000_000)
        })
    }
}
