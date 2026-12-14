#[path = "src/engine_config.rs"]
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

    println!("cargo:rerun-if-changed=src/engine_config.rs");
    let mut config = engine_config::engine_config();
    config.target(&env::var("TARGET")?)?;
    let engine = Engine::new(&config)?;
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for (input, output) in [
        ("../../../third_party/qjs/qjs-ng.wasm", "qjs.cwasm"),
        ("src/wasi_wait.wat", "wasi_wait.cwasm"),
    ] {
        println!("cargo:rerun-if-changed={input}");
        fs::write(
            out.join(output),
            engine.precompile_module(&fs::read(input)?)?,
        )?;
    }
    Ok(())
}
