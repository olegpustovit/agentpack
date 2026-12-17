//! Synthetic echo broker using the gateway prelude and the real guest proxy import.

use wasmtime::{ensure, format_err, Caller, Extern, Instance, Store};

use super::{close_runtime, eval_integer, open_runtime, Candidate, Host};

const PRELUDE: &str = include_str!("../../../../internal/gateway/mcp/code_runtime.js");
const BINDINGS: &str = r#"(() => {
    const host = globalThis.__fixture_host;
    delete globalThis.__fixture_host;
    globalThis.__cell_list = () => { host(1); return '{"echo":"Return the supplied integer"}'; };
    globalThis.__cell_start = (name, data) => {
        if (name !== 'echo') throw Error('unexpected synthetic tool');
        return host(2, JSON.parse(data));
    };
    globalThis.__cell_finish = (failed, data) => host(3, failed ? -1 : JSON.parse(data));
    globalThis.fixtureDispatch = ("#;
const START: &str = r#")('{}');
    fixtureDispatch.start(async () => {
        if (!ALL_TOOLS.some(tool => tool.name === 'echo')) throw Error('catalog');
        const [a, b] = await Promise.all([tools.echo(40), tools.echo(2)]);
        if (a !== 40 || b !== 2) throw Error('reply identity');
        return a + b;
    });
    return 0;
})()"#;

#[derive(Default)]
pub(super) struct State {
    listed: bool,
    calls: Vec<i32>,
    result: Option<i32>,
}

pub(super) fn host_call(
    mut caller: Caller<'_, Host>,
    ctx: i32,
    _: i64,
    argc: i32,
    argv: i32,
) -> wasmtime::Result<i64> {
    ensure!(
        caller.data().bridge.is_some(),
        "tool callback outside the echo fixture"
    );
    ensure!(
        (5..=6).contains(&argc),
        "invalid synthetic proxy argument count"
    );
    let memory = caller
        .get_export("memory")
        .and_then(Extern::into_memory)
        .ok_or_else(|| format_err!("missing guest memory"))?;
    let mut bytes = [0; 48];
    memory.read(
        &caller,
        argv as u32 as usize,
        &mut bytes[..argc as usize * 8],
    )?;
    let mut args = [0; 6];
    for (arg, part) in args.iter_mut().zip(bytes.chunks_exact(8)) {
        *arg = i64::from_le_bytes(part.try_into().unwrap());
    }
    ensure!(
        args[..3] == [1, 1, 0],
        "unexpected synthetic proxy identity"
    );
    let convert = caller
        .get_export("QJS_ToInt32")
        .and_then(Extern::into_func)
        .ok_or_else(|| format_err!("missing guest number conversion"))?
        .typed::<(i32, i64), i32>(&caller)?;
    let operation = convert.call(&mut caller, (ctx, args[4]))?;
    let value = if argc == 6 {
        convert.call(&mut caller, (ctx, args[5]))?
    } else {
        0
    };
    let state = caller.data_mut().bridge.as_mut().unwrap();
    let result = match (operation, argc) {
        (1, 5) => {
            ensure!(!state.listed, "catalog discovered twice");
            state.listed = true;
            0
        }
        (2, 6) => {
            ensure!(
                state.listed && state.calls.len() < 2,
                "unexpected synthetic tool call"
            );
            state.calls.push(value);
            state.calls.len() as i32
        }
        (3, 6) => {
            ensure!(state.result.is_none(), "synthetic cell finished twice");
            state.result = Some(value);
            0
        }
        _ => return Err(format_err!("invalid synthetic tool operation")),
    };
    caller
        .get_export("QJS_NewInt32")
        .and_then(Extern::into_func)
        .ok_or_else(|| format_err!("missing guest number allocation"))?
        .typed::<(i32, i32), i64>(&caller)?
        .call(&mut caller, (ctx, result))
}

fn bind_proxy(store: &mut Store<Host>, instance: Instance, ctx: i32) -> wasmtime::Result<()> {
    let memory = super::linear_memory(instance, store)?;
    let key = b"__fixture_host\0";
    let ptr = instance
        .get_typed_func::<i32, i32>(&mut *store, "malloc")?
        .call(&mut *store, key.len() as i32)?;
    ensure!(ptr != 0, "guest proxy name allocation failed");
    memory.write(&mut *store, ptr as usize, key)?;
    let global = instance
        .get_typed_func::<i32, i64>(&mut *store, "JS_GetGlobalObject")?
        .call(&mut *store, ctx)?;
    let proxy = instance
        .get_typed_func::<(i32, i64, i64, i64), i64>(&mut *store, "QJS_CreateFunctionProxy")?
        .call(&mut *store, (ctx, 1, 1, 0))?;
    let set = instance
        .get_typed_func::<(i32, i64, i32, i64), i32>(&mut *store, "JS_SetPropertyStr")?
        .call(&mut *store, (ctx, global, ptr, proxy))?;
    ensure!(set == 1, "could not bind synthetic guest proxy");
    instance
        .get_typed_func::<i32, ()>(&mut *store, "free")?
        .call(&mut *store, ptr)?;
    instance
        .get_typed_func::<(i32, i64), ()>(&mut *store, "QJS_FreeValue")?
        .call(&mut *store, (ctx, global))
}

struct EchoCell {
    store: Store<Host>,
    instance: Instance,
    runtime: i32,
    ctx: i32,
}

impl EchoCell {
    fn start(candidate: &Candidate) -> wasmtime::Result<Self> {
        let (mut store, instance) = candidate.instantiate()?;
        let (runtime, ctx) = open_runtime(&mut store, instance)?;
        store.data_mut().bridge = Some(State::default());
        bind_proxy(&mut store, instance, ctx)?;
        eval_integer(
            &mut store,
            instance,
            ctx,
            &[BINDINGS, PRELUDE, START].concat(),
        )?;
        let broker = store.data().bridge.as_ref().unwrap();
        ensure!(
            broker.calls == [40, 2] && broker.result.is_none(),
            "expected two pending echo calls"
        );
        Ok(Self {
            store,
            instance,
            runtime,
            ctx,
        })
    }

    fn complete(mut self) -> wasmtime::Result<()> {
        let second = r#"fixtureDispatch.resume(2, false, '["","2"]'); 0"#;
        let first = r#"fixtureDispatch.resume(1, false, '["","40"]'); 0"#;
        eval_integer(&mut self.store, self.instance, self.ctx, second)?;
        ensure!(
            self.store.data().bridge.as_ref().unwrap().result.is_none(),
            "finished before both replies"
        );
        eval_integer(&mut self.store, self.instance, self.ctx, first)?;
        ensure!(
            self.store.data().bridge.as_ref().unwrap().result == Some(42),
            "incorrect synthetic result"
        );
        close_runtime(&mut self.store, self.instance, self.runtime)
    }
}

pub(super) fn run(candidate: &Candidate) -> wasmtime::Result<()> {
    let one = EchoCell::start(candidate)?;
    let two = EchoCell::start(candidate)?;
    two.complete()?;
    ensure!(
        one.store.data().bridge.as_ref().unwrap().result.is_none(),
        "reply crossed cell boundary"
    );
    one.complete()
}

#[cfg(test)]
#[test]
fn synthetic_prelude_and_out_of_order_replies() -> wasmtime::Result<()> {
    run(super::candidate().expect("Code Mode engine"))
}
