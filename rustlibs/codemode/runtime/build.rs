use std::{env, fs, io, path::PathBuf};

fn main() -> io::Result<()> {
    // The release build uses only the output of the locked, local AOT producer.
    const INPUT: &str = "AP_CODEMODE_AOT_DIR";
    println!("cargo:rerun-if-env-changed={INPUT}");
    let source = PathBuf::from(
        env::var_os(INPUT).expect("set AP_CODEMODE_AOT_DIR with the locked AOT producer"),
    );
    let destination = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for name in ["qjs.cwasm", "wasi_wait.cwasm"] {
        let path = source.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        fs::copy(path, destination.join(name))?;
    }
    Ok(())
}
