use wasmtime::Config;

pub(crate) const GUEST_BYTES: usize = 64 * 1024 * 1024;

pub(crate) fn engine_config() -> Config {
    let mut config = Config::new();
    config
        .wasm_multi_memory(false)
        .wasm_memory64(false)
        .memory_reservation(1 << 32)
        .epoch_interruption(true);
    config
}
