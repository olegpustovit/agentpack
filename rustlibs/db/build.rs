fn main() {
    println!("cargo:rerun-if-changed=sqlite3.c");
    println!("cargo:rerun-if-changed=sqlite.c");
    // The vendored SQLite 3.54.1 amalgamation comes from libsqlite3-sys 0.40.0.
    let mut sqlite = cc::Build::new();
    sqlite
        .file("sqlite.c")
        .flag_if_supported("-fvisibility=hidden")
        .define("SQLITE_OMIT_LOAD_EXTENSION", None)
        // The statistics put every allocation of every connection behind one lock.
        .define("SQLITE_DEFAULT_MEMSTATUS", "0")
        .warnings(false)
        .compile("sqlite3");
}
