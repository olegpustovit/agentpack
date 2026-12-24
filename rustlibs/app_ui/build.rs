use std::{env, path::PathBuf};

fn main() {
    let (library, abi, rpath) = match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => ("libpxui.dylib", "libpxui.2.dylib", "@executable_path/.."),
        Ok("linux") => ("libpxui.so", "libpxui.so.2", "$ORIGIN/.."),
        _ => return,
    };
    println!("cargo:rustc-link-arg=-Wl,-rpath,{rpath}");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let products = out.ancestors().find(|path| path.ends_with("build")).and_then(|build| build.parent()).expect("Cargo profile directory");
    let local_library = products.join(library);
    let local_abi = products.join(abi);
    println!("cargo:rerun-if-changed={}", local_library.display());
    println!("cargo:rerun-if-changed={}", local_abi.display());
    if !(local_library.is_file() && local_abi.is_file()) {
        println!("cargo::warning=libpxui missing: run make app-lib with the same CARGO_TARGET_DIR");
    }
}
