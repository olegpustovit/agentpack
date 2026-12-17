mod engine_config;

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Cranelift compiling the pinned guest exceeds the Windows launcher stack.
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(precompile)?
        .join()
        .expect("Code Mode AOT compiler panicked")
}

fn precompile() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use std::{env, fs, path::PathBuf};
    use wasmtime::Engine;

    let args: Vec<_> = env::args_os().skip(1).collect();
    let [target, output] = args.as_slice() else {
        return Err("usage: ap_codemode_precompile TARGET OUTPUT_DIRECTORY".into());
    };
    let target = target.to_str().ok_or("target must be UTF-8")?;
    let out = PathBuf::from(output);
    let mut config = engine_config::engine_config();
    config.target(target)?;
    let engine = Engine::new(&config)?;
    for (input, output) in [
        (
            include_bytes!("../../../../third_party/qjs/qjs-ng.wasm").as_slice(),
            "qjs.cwasm",
        ),
        (
            include_bytes!("wasi_wait.wat").as_slice(),
            "wasi_wait.cwasm",
        ),
    ] {
        fs::write(out.join(output), engine.precompile_module(input)?)?;
    }
    Ok(())
}
