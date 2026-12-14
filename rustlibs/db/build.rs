fn main() {
    println!("cargo:rerun-if-changed=sqlite3.c");
    println!("cargo:rerun-if-changed=sqlite.c");
    // The vendored SQLite 3.54.1 amalgamation comes from libsqlite3-sys 0.40.0.
    cc::Build::new()
        .file("sqlite.c")
        .flag_if_supported("-fvisibility=hidden")
        .define("SQLITE_ENABLE_FTS5", None)
        .define("SQLITE_OMIT_LOAD_EXTENSION", None)
        .warnings(false)
        .compile("sqlite3");
}
