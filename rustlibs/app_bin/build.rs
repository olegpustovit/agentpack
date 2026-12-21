use std::{env, path::PathBuf};

fn main() {
    let (library, abi, rpath) = match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => ("libpxui.dylib", "libpxui.2.dylib", "@executable_path"),
        Ok("linux") => ("libpxui.so", "libpxui.so.2", "$ORIGIN"),
        _ => return,
    };
    println!("cargo:rustc-link-arg-bin=agentpack-app=-Wl,-rpath,{rpath}");
    println!("cargo:rerun-if-env-changed=PXUI_LIB_DIR");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    let products = out.ancestors().nth(3).expect("Cargo profile directory");
    let local_library = products.join(library);
    let local_abi = products.join(abi);
    let installed_library = env::var_os("PXUI_LIB_DIR").map(|dir| PathBuf::from(dir).join(library));
    for path in [&local_library, &local_abi]
        .into_iter()
        .chain(installed_library.as_ref())
    {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    if !(local_library.is_file() && local_abi.is_file())
        && !installed_library.is_some_and(|path| path.is_file())
    {
        println!("cargo::error=libpxui is missing for this profile: run make app-lib (with the matching APP_PROFILE)");
    }
}
