use super::*;

fn archive(paths: &[&str]) -> fs::File {
    let file = tempfile::tempfile().unwrap();
    let gzip = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
    let mut tar = tar::Builder::new(gzip);
    for path in paths {
        let mut header = tar::Header::new_gnu();
        header.set_size(5);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, format!("repo/{path}/SKILL.md"), &b"skill"[..])
            .unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

fn library(name: &str) -> Handle {
    let path = env::var_os(format!("AGENTPACK_RUST_{}", name.to_uppercase())).unwrap();
    libraries::open_test_lib(Path::new(&path), &format!("libap_{name}"))
        .unwrap()
        .allocate()
        .unwrap()
}

#[test]
fn new_add_ignores_another_projects_cached_branch_pin() {
    let home = tempfile::tempdir().unwrap();
    let mut client = Client::new(home.path());
    fs::create_dir(home.path().join("cache")).unwrap();
    let mut db = library("db");
    execute(&mut db, 1, &[b":memory:", &[2]]).unwrap();
    execute(
        &mut db,
        DB_EXEC,
        &[b"CREATE TABLE github_metadata(bucket BLOB,key BLOB,body BLOB,PRIMARY KEY(bucket,key))"],
    )
    .unwrap();
    client.index = Some((db, true));
    let key = "o\0r\0HEAD";
    let old = "a".repeat(40);
    let head = "b".repeat(40);
    client
        .record(
            "github_ref_cache",
            key,
            &json!({"sha":old,"checked_at_unix":now_ms().unwrap()/1000}),
        )
        .unwrap();
    let mut pm = library("pm");
    let source = Source::from_spec("o/r/skill").unwrap();
    assert_eq!(client.commit(&mut pm, &source, "HEAD", false).unwrap(), old);
    client.refreshed.insert(key.into(), head.clone());
    for pin in [&old, &head] {
        client
            .archives
            .insert(format!("o/r@{pin}"), archive(&["skill"]));
    }
    let (_, pkg) = client
        .add_package(&mut pm, source, &[])
        .map_err(String::from)
        .unwrap();
    assert_eq!(pkg.commit, head);
}
