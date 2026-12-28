fn main() -> std::process::ExitCode {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    agentpack::cli::run(&std::env::args_os().skip(1).collect::<Vec<_>>())
}
