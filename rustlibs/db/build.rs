use std::fs;
use std::io;
use std::path::PathBuf;

fn embed_bootstrap() {
    let source = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("../../internal/state/migrations");
    let policy = "src/bootstrap.sql.gz";
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed={policy}");
    let output = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut files: Vec<_> = fs::read_dir(source)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|file| file.extension().is_some_and(|ext| ext == "sql"))
        .collect();
    files.sort_unstable();
    let mut migrations = String::from("&[\n");
    for (index, file) in files.iter().enumerate() {
        let name = file.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with(&format!("{:04}_", index + 1)), "{name}");
        migrations.push_str(&format!("({name:?}, include_bytes!({file:?})),\n"));
    }
    migrations.push(']');
    fs::write(output.join("bootstrap_migrations.rs"), migrations).unwrap();
    let mut policy = flate2::read::GzDecoder::new(fs::File::open(policy).unwrap());
    let mut sql = fs::File::create(output.join("bootstrap_policy.sql")).unwrap();
    io::copy(&mut policy, &mut sql).unwrap();
}

fn main() {
    embed_bootstrap();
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
