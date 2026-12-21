use std::{env, path::PathBuf};

#[cfg(target_os = "macos")]
fn find_sparkle_dir(products: &std::path::Path) -> Option<PathBuf> {
    if let Some(dir) = env::var_os("SPARKLE_DIR") {
        let path = PathBuf::from(dir);
        if path.join("Sparkle.framework/Sparkle").is_file() {
            return Some(path);
        }
    }
    if let Some(target_dir) = products.parent() {
        for name in ["sparkle", "sparkle-2.10.1"] {
            let candidate = target_dir.join(name);
            if candidate.join("Sparkle.framework/Sparkle").is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn compile_keychain(flag: &str) {
    println!("cargo:rerun-if-changed=src/apple/keychain.m");
    cc::Build::new()
        .file("src/apple/keychain.m")
        .flag("-fobjc-arc")
        .flag(flag)
        .warnings(true)
        .flag("-Wextra")
        .flag("-Werror")
        .compile("ap_apple_keychain");
    println!("cargo:rustc-link-lib=framework=Security");
    println!("cargo:rustc-link-lib=framework=Foundation");
}

fn main() {
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    #[cfg(target_vendor = "apple")]
    if matches!(target_os.as_str(), "macos" | "ios") {
        println!("cargo::rerun-if-changed=src/apple/keychain.m");
        println!("cargo::rustc-link-lib=framework=Foundation");
        println!("cargo::rustc-link-lib=framework=Security");
        cc::Build::new()
            .flag("-fobjc-arc")
            .file("src/apple/keychain.m")
            .compile("agentpack_keychain");
    }
    let (library, abi, rpath) = match target_os.as_str() {
        "macos" => ("libpxui.dylib", "libpxui.2.dylib", "@executable_path"),
        "linux" => ("libpxui.so", "libpxui.so.2", "$ORIGIN"),
        _ => {
            if target_os == "ios" {
                compile_keychain("-miphoneos-version-min=13.0");
            }
            return;
        }
    };
    println!("cargo:rustc-link-arg-bin=agentpack-app=-Wl,-rpath,{rpath}");
    if env::var("PROFILE").as_deref() == Ok("debug") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{rpath}/..");
    }
    println!("cargo:rerun-if-env-changed=PXUI_LIB_DIR");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    let products = out.ancestors().nth(3).expect("Cargo profile directory");
    let local_library = products.join(library);
    let local_abi = products.join(abi);
    let installed_library = env::var_os("PXUI_LIB_DIR").map(|dir| PathBuf::from(dir).join(library));
    for path in [&local_library, &local_abi].into_iter().chain(installed_library.as_ref()) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    if !(local_library.is_file() && local_abi.is_file())
        && !installed_library.is_some_and(|path| path.is_file())
    {
        println!("cargo::error=libpxui is missing for this profile: run make app-lib (with the matching APP_PROFILE)");
    }
    if target_os == "macos" {
        compile_keychain("-mmacosx-version-min=13.0");
        compile_macos_shims(products);
    }
}

#[cfg(target_os = "macos")]
fn compile_macos_shims(products: &std::path::Path) {
    println!("cargo:rerun-if-env-changed=AGENTPACK_SDL_ARCHIVE");
    if let Some(archive) = env::var_os("AGENTPACK_SDL_ARCHIVE") {
        println!("cargo:rerun-if-changed={}", PathBuf::from(archive).display());
    }
    println!("cargo:rerun-if-changed=src/apple/service.m");
    println!("cargo:rerun-if-changed=src/apple/usage_calendar.m");
    cc::Build::new()
        .file("src/apple/service.m")
        .file("src/apple/usage_calendar.m")
        .flag("-fobjc-arc")
        .flag("-mmacosx-version-min=13.0")
        .warnings(true)
        .flag("-Wextra")
        .flag("-Werror")
        .compile("ap_apple_service");
    println!("cargo:rustc-link-lib=framework=ServiceManagement");
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rerun-if-env-changed=SPARKLE_DIR");
    if env::var_os("CARGO_FEATURE_SPARKLE").is_some() {
        println!("cargo:rerun-if-changed=src/apple/sparkle.m");
        let Some(sparkle_dir) = find_sparkle_dir(products) else {
            println!("cargo::error=Sparkle.framework not found: run scripts/fetch-sparkle.sh DEST and set SPARKLE_DIR=DEST");
            return;
        };
        let framework_flag = format!("-F{}", sparkle_dir.display());
        cc::Build::new()
            .file("src/apple/sparkle.m")
            .flag(&framework_flag)
            .flag("-fobjc-arc")
            .flag("-mmacosx-version-min=13.0")
            .warnings(true)
            .flag("-Wextra")
            .flag("-Werror")
            .compile("ap_apple_sparkle");
        println!("cargo:rustc-link-search=framework={}", sparkle_dir.display());
        println!("cargo:rustc-link-lib=framework=Sparkle");
        println!("cargo:rustc-link-arg-bin=agentpack-app=-Wl,-rpath,@executable_path/../Frameworks");
    }
}
