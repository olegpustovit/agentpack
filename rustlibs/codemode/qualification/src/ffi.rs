//! Guest-only ABI for exercising the existing Go broker in qualification tests.

use std::ffi::c_void;
use std::sync::Arc;
use wasmtime::{
    ensure, format_err, AsContextMut, Caller, Extern, Instance, Store, StoreContextMut, Val,
    ValType,
};

use super::{bridge, candidate, Cancellation, Host};

// The callback receives a borrow of the active Caller. Its scope is valid only
// on the current thread until this callback returns, including nested calls.
type Callback = extern "C" fn(u64, *mut c_void, u32, u64, u32, u32, *mut u64) -> usize;

#[derive(Clone, Copy)]
pub(super) struct Foreign {
    callback: Callback,
    owner: u64,
}

pub(super) fn host_call(
    mut caller: Caller<'_, Host>,
    ctx: i32,
    this: i64,
    argc: i32,
    argv: i32,
) -> wasmtime::Result<i64> {
    let Some(foreign) = caller.data().foreign else {
        return bridge::host_call(caller, ctx, this, argc, argv);
    };
    let mut result = 0;
    let scope = (&mut caller as *mut Caller<'_, Host>).cast();
    ensure!(
        (foreign.callback)(
            foreign.owner,
            scope,
            ctx as u32,
            this as u64,
            argc as u32,
            argv as u32,
            &mut result
        ) == 0,
        "Go proxy callback failed"
    );
    Ok(result as i64)
}

pub struct Cell {
    store: Store<Host>,
    instance: Instance,
}

pub struct Cancel(pub(super) Arc<Cancellation>);

#[no_mangle]
pub unsafe extern "C" fn libap_codemode_guest_open(
    owner: u64,
    callback: Option<Callback>,
    out: *mut *mut Cell,
    stop: *mut *mut Cancel,
) -> i32 {
    if out.is_null() || stop.is_null() {
        return ap_abi::ERR_FAILED;
    }
    let Some(callback) = callback else {
        return ap_abi::ERR_FAILED;
    };
    let Some(candidate) = candidate() else {
        return ap_abi::ERR_FAILED;
    };
    let Ok((mut store, instance)) = candidate.instantiate() else {
        return ap_abi::ERR_FAILED;
    };
    store.data_mut().foreign = Some(Foreign { callback, owner });
    let cancel = Cancel(Arc::clone(&store.data().cancelled));
    // SAFETY: Both outputs are caller-owned, writable pointers of the indicated type.
    unsafe {
        *out = Box::into_raw(Box::new(Cell { store, instance }));
        *stop = Box::into_raw(Box::new(cancel));
    }
    ap_abi::ERR_OK
}

#[no_mangle]
pub unsafe extern "C" fn libap_codemode_guest_cancel(stop: *const Cancel) {
    // SAFETY: The owner holds the separate cancel handle until cancellation returns.
    let Some(stop) = (unsafe { stop.as_ref() }) else {
        return;
    };
    stop.0.cancel();
    if let Some(candidate) = candidate() {
        candidate.engine.increment_epoch();
    }
}

#[no_mangle]
pub unsafe extern "C" fn libap_codemode_guest_close(cell: *mut Cell, stop: *mut Cancel) {
    // SAFETY: The sole owner closes both handles once after calls and cancellation finish.
    unsafe {
        if !cell.is_null() {
            drop(Box::from_raw(cell));
        }
        if !stop.is_null() {
            drop(Box::from_raw(stop));
        }
    }
}

unsafe fn with_export<T>(
    cell: *mut Cell,
    scope: *mut c_void,
    name: &str,
    run: impl FnOnce(StoreContextMut<'_, Host>, Extern) -> wasmtime::Result<T>,
) -> wasmtime::Result<T> {
    // SAFETY: A callback uses only its live Caller. The outer cell is already
    // borrowed by Wasmtime, so it may be accessed only with no active scope.
    let (context, export) = if scope.is_null() {
        let cell = unsafe { cell.as_mut() }.ok_or_else(|| format_err!("missing cell"))?;
        let export = cell.instance.get_export(&mut cell.store, name);
        (cell.store.as_context_mut(), export)
    } else {
        let caller = unsafe { &mut *scope.cast::<Caller<'_, Host>>() };
        let export = caller.get_export(name);
        (caller.as_context_mut(), export)
    };
    let export = export.ok_or_else(|| format_err!("missing guest export {name}"))?;
    run(context, export)
}

#[no_mangle]
pub unsafe extern "C" fn libap_codemode_guest_call(
    cell: *mut Cell,
    scope: *mut c_void,
    name: *const u8,
    name_len: usize,
    args: *const u64,
    argc: usize,
    out: *mut u64,
) -> i32 {
    if name.is_null()
        || name_len == 0
        || name_len > 128
        || argc > 16
        || (argc != 0 && args.is_null())
        || out.is_null()
    {
        return ap_abi::ERR_FAILED;
    }
    // SAFETY: These synchronous ABI buffers belong to the Go caller for this call.
    let name = unsafe { std::slice::from_raw_parts(name, name_len) };
    let Ok(name) = std::str::from_utf8(name) else {
        return ap_abi::ERR_FAILED;
    };
    let args = if argc == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(args, argc) }
    };
    let result = unsafe {
        with_export(cell, scope, name, |mut store, export| {
            ensure!(!store.data().cancelled.is_cancelled(), "guest cancelled");
            let function = export
                .into_func()
                .ok_or_else(|| format_err!("export is not a function"))?;
            let ty = function.ty(&store);
            ensure!(ty.params().len() == argc, "invalid argument count");
            let mut params = [Val::I64(0); 16];
            for (index, (arg, ty)) in args.iter().zip(ty.params()).enumerate() {
                params[index] = match ty {
                    ValType::I32 => Val::I32(*arg as i32),
                    ValType::I64 => Val::I64(*arg as i64),
                    ValType::F32 => Val::F32(*arg as u32),
                    ValType::F64 => Val::F64(*arg),
                    _ => return Err(format_err!("unsupported guest parameter")),
                };
            }
            let count = ty.results().len();
            ensure!(count <= 1, "unsupported result count");
            let mut result = [Val::I64(0)];
            function.call(&mut store, &params[..argc], &mut result[..count])?;
            match result[0] {
                Val::I32(value) => Ok(value as u32 as u64),
                Val::I64(value) => Ok(value as u64),
                Val::F32(value) => Ok(value as u64),
                Val::F64(value) => Ok(value),
                _ => Err(format_err!("unsupported guest result")),
            }
        })
    };
    match result {
        Ok(result) => {
            unsafe { *out = result };
            ap_abi::ERR_OK
        }
        Err(_) => ap_abi::ERR_FAILED,
    }
}

#[no_mangle]
pub unsafe extern "C" fn libap_codemode_guest_memory(
    cell: *mut Cell,
    scope: *mut c_void,
    operation: u32,
    offset: u32,
    buffer: *mut u8,
    size: u32,
) -> i64 {
    let result = unsafe {
        with_export(cell, scope, "memory", |mut store, export| {
            let memory = export
                .into_memory()
                .ok_or_else(|| format_err!("invalid guest memory"))?;
            match operation {
                1 => Ok(memory.data_size(&store) as i64),
                // Refuse predictable over-cap requests before Wasmtime allocates an error.
                2 if memory.size(&store) + u64::from(size) > super::PAGES => Ok(-1),
                2 => Ok(memory.grow(&mut store, size.into())? as i64),
                3 if size == 0 => Ok(0),
                4 if size == 0 => Ok(0),
                3 if !buffer.is_null() => {
                    let output = std::slice::from_raw_parts_mut(buffer, size as usize);
                    memory.read(&store, offset as usize, output)?;
                    Ok(0)
                }
                4 if !buffer.is_null() => {
                    let input = std::slice::from_raw_parts(buffer, size as usize);
                    memory.write(&mut store, offset as usize, input)?;
                    Ok(0)
                }
                _ => Err(format_err!("invalid memory operation")),
            }
        })
    };
    result.unwrap_or(-1)
}
