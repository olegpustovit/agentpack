//! Execute the signed Mach-O mapping in place. Hardened Runtime rejects a
//! second, anonymous executable copy of the precompiled guest.

use std::ptr::NonNull;
use wasmtime::{ensure, CustomCodeMemory, Engine, Module};

#[repr(C, align(16384))]
struct Image<const N: usize>([u8; N]);

macro_rules! signed_image {
    ($name:ident, $file:literal) => {
        #[link_section = "__TEXT,__ap_guest"]
        static $name: Image<{ include_bytes!(concat!(env!("OUT_DIR"), $file)).len() }> =
            Image(*include_bytes!(concat!(env!("OUT_DIR"), $file)));
    };
}

signed_image!(GUEST, "/qjs.cwasm");
#[cfg(test)]
signed_image!(WAIT, "/wasi_wait.cwasm");

pub(super) struct SignedCode;

impl CustomCodeMemory for SignedCode {
    fn required_alignment(&self) -> usize {
        1
    }

    fn publish_executable(&self, ptr: *const u8, len: usize) -> wasmtime::Result<()> {
        // dyld already mapped __TEXT read/execute. Only accept embedded code.
        let within = |image: &[u8]| {
            let range = image.as_ptr_range();
            range.contains(&ptr) && len <= range.end as usize - ptr as usize
        };
        #[cfg(test)]
        if within(&WAIT.0) {
            return Ok(());
        }
        ensure!(within(&GUEST.0), "unexpected Code Mode executable mapping");
        Ok(())
    }

    fn unpublish_executable(&self, _: *const u8, _: usize) -> wasmtime::Result<()> {
        Ok(())
    }
}

pub(super) fn guest(engine: &Engine) -> wasmtime::Result<Module> {
    // SAFETY: the pinned producer generated this immutable, process-lifetime image.
    unsafe { Module::deserialize_raw(engine, NonNull::from(&GUEST.0[..])) }
}

#[cfg(test)]
pub(super) fn wait(engine: &Engine) -> wasmtime::Result<Module> {
    // SAFETY: the clock fixture has the same producer and lifetime as the guest.
    unsafe { Module::deserialize_raw(engine, NonNull::from(&WAIT.0[..])) }
}
