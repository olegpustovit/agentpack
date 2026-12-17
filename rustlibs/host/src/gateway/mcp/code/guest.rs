//! The host side of the pinned Code Mode guest ABI. All QuickJS calls stay on the cell thread.
use crate::libraries::load_pinned;
use serde_json::{Value, json};
use std::cell::UnsafeCell;
use std::ffi::{CString, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock};

type Pointer = *mut c_void;
type Callback = extern "C" fn(u64, Pointer, u32, u64, u32, u32, *mut u64) -> usize;
type Open = unsafe extern "C" fn(u64, Option<Callback>, *mut Pointer, *mut Pointer) -> i32;
type Close = unsafe extern "C" fn(Pointer, Pointer);
type Abort = unsafe extern "C" fn(Pointer);
type Call =
    unsafe extern "C" fn(Pointer, Pointer, *const u8, usize, *const u64, usize, *mut u64) -> i32;
type Memory = unsafe extern "C" fn(Pointer, Pointer, u32, u32, *mut u8, u32) -> i64;

const MAX_BRIDGE: usize = 8 << 20;
const MEMORY_LIMIT: u64 = 64 << 20;
const FAILED: &str = "Script runtime stopped (memory limit or VM trap)";
type Result<T> = std::result::Result<T, String>;

#[derive(Default)]
pub(super) struct Stop(Mutex<(bool, Option<(Abort, usize)>)>);

impl Stop {
    pub(super) fn cancel(&self) {
        let mut state = self.0.lock().unwrap();
        if !state.0 {
            state.0 = true;
            if let Some((abort, ptr)) = state.1 {
                // The VM waits for this lock before freeing the stop handle.
                unsafe { abort(ptr as Pointer) };
            }
        }
    }

    pub(super) fn cancelled(&self) -> bool {
        self.0.lock().unwrap().0
    }
}

struct Library {
    open: Open,
    close: Close,
    abort: Abort,
    call: Call,
    memory: Memory,
}

impl Library {
    fn installed() -> Result<&'static Self> {
        static LIBRARY: OnceLock<Result<Library>> = OnceLock::new();
        LIBRARY
            .get_or_init(Self::load)
            .as_ref()
            .map_err(Clone::clone)
    }

    fn load() -> Result<Self> {
        let pin = load_pinned("codemode")?;
        let lookup = |operation: &str| {
            let name = CString::new(format!("{}_{operation}", pin.prefix)).unwrap();
            pin.library.symbol(&name)
        };
        // The pinned loader checks the ABI version, capability and all five symbols first.
        let functions = unsafe {
            Self {
                open: std::mem::transmute::<Pointer, Open>(lookup("guest_open")),
                close: std::mem::transmute::<Pointer, Close>(lookup("guest_close")),
                abort: std::mem::transmute::<Pointer, Abort>(lookup("guest_cancel")),
                call: std::mem::transmute::<Pointer, Call>(lookup("guest_call")),
                memory: std::mem::transmute::<Pointer, Memory>(lookup("guest_memory")),
            }
        };
        // Like the Go gateway, keep the verified shared library mapped until process exit.
        std::mem::forget(pin);
        Ok(functions)
    }
}

#[derive(Clone, Copy)]
struct Guest {
    cell: Pointer,
    scope: Pointer,
    call: Call,
    memory: Memory,
    context: u64,
}

impl Guest {
    fn call(self, name: &str, args: &[u64]) -> Result<u64> {
        let mut out = 0;
        let status = unsafe {
            (self.call)(
                self.cell,
                self.scope,
                name.as_ptr(),
                name.len(),
                args.as_ptr(),
                args.len(),
                &mut out,
            )
        };
        if status != 0 {
            return Err(FAILED.into());
        }
        Ok(out)
    }

    fn read(self, offset: u32, data: &mut [u8]) -> Result<()> {
        let status = unsafe {
            (self.memory)(
                self.cell,
                self.scope,
                3,
                offset,
                data.as_mut_ptr(),
                data.len() as u32,
            )
        };
        if status != 0 {
            return Err(FAILED.into());
        }
        Ok(())
    }

    fn with_buffer<T>(self, data: &[u8], run: impl FnOnce(u64) -> Result<T>) -> Result<T> {
        if data.len() > MAX_BRIDGE {
            return Err("Script bridge exceeds byte limit".into());
        }
        let ptr = self.call("malloc", &[data.len() as u64])?;
        if ptr == 0 {
            return Err(FAILED.into());
        }
        let status = unsafe {
            (self.memory)(
                self.cell,
                self.scope,
                4,
                ptr as u32,
                data.as_ptr().cast_mut(),
                data.len() as u32,
            )
        };
        let out = if status == 0 {
            run(ptr)
        } else {
            Err(FAILED.into())
        };
        let _ = self.call("free", &[ptr]);
        out
    }

    fn with_cstr<T>(self, value: &str, run: impl FnOnce(u64) -> Result<T>) -> Result<T> {
        let data = CString::new(value).map_err(|_| "Invalid script source")?;
        self.with_buffer(data.as_bytes_with_nul(), run)
    }

    fn string(self, value: u64) -> Result<String> {
        let boxed = self.call("QJS_ToCString", &[self.context, value])?;
        if boxed == 0 {
            return Err(FAILED.into());
        }
        let mut packed = [0; 8];
        let read = self.read(boxed as u32, &mut packed);
        let _ = self.call("free", &[boxed]);
        read?;
        let packed = u64::from_le_bytes(packed);
        let (offset, len) = ((packed >> 32) as u32, packed as u32 as usize);
        let out = if len <= MAX_BRIDGE {
            let mut bytes = vec![0; len];
            self.read(offset, &mut bytes)
                .map(|()| String::from_utf8_lossy(&bytes).into_owned())
        } else {
            Err("Script bridge exceeds byte limit".into())
        };
        let _ = self.call("JS_FreeCString", &[self.context, offset as u64]);
        out
    }

    fn free_value(self, value: u64) {
        let _ = self.call("QJS_FreeValue", &[self.context, value]);
    }

    fn checked(self, value: u64) -> Result<u64> {
        if self.call("JS_HasException", &[self.context])? == 0 {
            return Ok(value);
        }
        self.free_value(value);
        let error = self.call("JS_GetException", &[self.context])?;
        let message = self.string(error);
        self.free_value(error);
        Err(message.unwrap_or_else(|_| FAILED.into()))
    }
}

struct Bridge<'a> {
    guest: Guest,
    step: &'a mut dyn FnMut(Value) -> Result<Value>,
}

extern "C" fn proxy(
    owner: u64,
    scope: Pointer,
    ctx: u32,
    _: u64,
    argc: u32,
    argv: u32,
    out: *mut u64,
) -> usize {
    // The pinned guest calls synchronously, with its live Caller and a single JS string
    // following four proxy metadata slots. No guest operation here invokes user code.
    if owner == 0 || scope.is_null() || out.is_null() || argc != 5 {
        return 1;
    }
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<()> {
        let bridge = unsafe { &mut *(owner as *mut Bridge<'_>) };
        let guest = Guest {
            scope,
            context: ctx.into(),
            ..bridge.guest
        };
        let mut argument = [0; 8];
        guest.read(argv.checked_add(32).ok_or(FAILED)?, &mut argument)?;
        let value = u64::from_le_bytes(argument);
        // Reject values with a user-defined conversion before borrowing the bridge again.
        if guest.call("QJS_IsString", &[value])? == 0 {
            return Err(FAILED.into());
        }
        let request = guest.string(value)?;
        let reply = serde_json::from_str(&request)
            .map_err(|_| "Invalid script bridge request".to_owned())
            .and_then(&mut bridge.step);
        let answer = match reply {
            Ok(value) => json!([null, value]),
            Err(error) => json!([error]),
        };
        let value = guest.with_cstr(&answer.to_string(), |ptr| {
            guest.call("QJS_NewString", &[guest.context, ptr])
        })?;
        unsafe { *out = value };
        Ok(())
    }));
    usize::from(!matches!(result, Ok(Ok(()))))
}

pub(super) struct Vm<'a> {
    library: &'static Library,
    _bridge: Box<UnsafeCell<Bridge<'a>>>,
    guest: Guest,
    stop: Arc<Stop>,
    stop_handle: Pointer,
    runtime: u64,
}

impl<'a> Vm<'a> {
    pub(super) fn open(
        stop: Arc<Stop>,
        step: &'a mut dyn FnMut(Value) -> Result<Value>,
    ) -> Result<Self> {
        let library = Library::installed()?;
        let guest = Guest {
            cell: null_mut(),
            scope: null_mut(),
            call: library.call,
            memory: library.memory,
            context: 0,
        };
        let bridge = Box::new(UnsafeCell::new(Bridge { guest, step }));
        let owner = bridge.get() as u64;
        let mut cell = null_mut();
        let mut stop_handle = null_mut();
        if unsafe { (library.open)(owner, Some(proxy), &mut cell, &mut stop_handle) } != 0 {
            return Err("Could not start script runtime".into());
        }
        // Guest callbacks start only after the proxy is bound below.
        unsafe { (*bridge.get()).guest.cell = cell };
        let guest = Guest { cell, ..guest };
        let mut vm = Self {
            library,
            _bridge: bridge,
            guest,
            stop,
            stop_handle,
            runtime: 0,
        };
        {
            let mut state = vm.stop.0.lock().unwrap();
            if state.0 {
                return Err("context canceled".into());
            }
            state.1 = Some((vm.library.abort, stop_handle as usize));
        }
        let guest = vm.guest;
        guest.call("QJS_SetNoHostModules", &[1])?;
        vm.runtime = guest.call("New_QJS", &[MEMORY_LIMIT, 0, 0, 0])?;
        if vm.runtime == 0 {
            return Err(FAILED.into());
        }
        vm.guest.context = guest.call("QJS_GetContext", &[vm.runtime])?;
        let guest = vm.guest;
        let global = guest.call("JS_GetGlobalObject", &[guest.context])?;
        let installed = guest.with_cstr("__cell_host", |key| {
            let callback = guest.call("QJS_CreateFunctionProxy", &[guest.context, 1, 1, 0])?;
            guest.call("JS_SetPropertyStr", &[guest.context, global, key, callback])
        });
        guest.free_value(global);
        if installed? != 1 {
            return Err(FAILED.into());
        }
        Ok(vm)
    }

    pub(super) fn eval(&self, script: &str) -> Result<u64> {
        let guest = self.guest;
        guest.with_cstr(script, |code| {
            guest.with_cstr("cell", |file| {
                let options = guest.call("QJS_CreateEvalOption", &[code, 0, 0, file, 0])?;
                if options == 0 {
                    return Err(FAILED.into());
                }
                let value = guest.call("QJS_Eval", &[guest.context, options]);
                let _ = guest.call("free", &[options]);
                guest.checked(value?)
            })
        })
    }

    pub(super) fn property(&self, object: u64, key: &str) -> Result<u64> {
        let guest = self.guest;
        guest.with_cstr(key, |key| {
            guest.checked(guest.call("JS_GetPropertyStr", &[guest.context, object, key])?)
        })
    }

    pub(super) fn invoke(&self, function: u64, argument: u64) -> Result<()> {
        let guest = self.guest;
        let undefined = guest.call("JS_NewUndefined", &[])?;
        let value = guest.with_buffer(&argument.to_le_bytes(), |args| {
            guest.checked(guest.call("QJS_Call", &[guest.context, function, undefined, 1, args])?)
        })?;
        guest.free_value(value);
        Ok(())
    }

    pub(super) fn invoke_json(&self, function: u64, message: &Value) -> Result<()> {
        let guest = self.guest;
        let argument = guest.with_cstr(&message.to_string(), |ptr| {
            guest.call("QJS_NewString", &[guest.context, ptr])
        })?;
        let result = self.invoke(function, argument);
        guest.free_value(argument);
        result
    }

    pub(super) fn free(&self, value: u64) {
        self.guest.free_value(value);
    }
}

impl Drop for Vm<'_> {
    fn drop(&mut self) {
        let mut state = self.stop.0.lock().unwrap();
        state.1 = None;
        let cancelled = state.0;
        drop(state);
        if self.runtime != 0 && !cancelled {
            let _ = self.guest.call("QJS_Free", &[self.runtime]);
        }
        unsafe { (self.library.close)(self.guest.cell, self.stop_handle) };
    }
}
