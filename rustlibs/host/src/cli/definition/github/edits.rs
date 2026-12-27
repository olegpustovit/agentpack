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

#[test]
fn package_update_saves_all_manifest_forms_once_and_keeps_other_pins() {
    use crate::cli::definition::{lock, package::update};
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    fs::create_dir(root.join("cache")).unwrap();
    let mut client = Client::new(root);
    let mut pm = library("pm");
    let old = "a".repeat(40);
    let head = "b".repeat(40);
    let text = format!(
        r#"[dependencies]
"github.com/o/r/one" = "{old}" # keep
"github.com/o/r/two" = {{ commit = "{old}" }}
"github.com/o/r/four" = {{ branch = "dev" }}
"github.com/o/r/rest" = {{}}
[dependencies."github.com/o/r/three"]
commit = "{old}"
"#
    );
    let paths = ["one", "two", "three", "four", "rest"];
    client
        .archives
        .insert(format!("o/r@{old}"), archive(&paths));
    let mut lock = lock::empty("test", "0.0.1");
    let mut targets = Vec::new();
    for path in paths {
        let source = Source::from_spec(&format!("o/r/{path}@{old}")).unwrap();
        let (_, mut pkg) = client
            .add_package(&mut pm, source, &[])
            .map_err(String::from)
            .unwrap();
        pkg.direct = true;
        if path != "rest" {
            targets.push(update::Target {
                module: pkg.module.to_uppercase(),
                pin: head.clone(),
            });
        }
        lock.packages.push(pkg);
    }
    fs::write(root.join(MANIFEST), &text).unwrap();
    lock.save(root).unwrap();
    let read = || [MANIFEST, "pack.lock"].map(|file| fs::read_to_string(root.join(file)).unwrap());
    let before = read();
    client
        .archives
        .insert(format!("o/r@{head}"), archive(&["one"]));
    assert_eq!(
        update::apply(&mut pm, root, root, root, &targets[..2], &mut client)
            .unwrap_err()
            .0,
        502
    );
    assert_eq!(read(), before);
    client
        .archives
        .insert(format!("o/r@{head}"), archive(&paths));
    let updated = update::apply(&mut pm, root, root, root, &targets, &mut client).unwrap();
    assert_eq!(updated.len(), 4);
    assert!(updated.iter().all(|row| row["commit"] == head));
    assert_eq!(read()[0], text.replace(&old, &head));
    let saved = lock::load(&mut pm, root)
        .map_err(|e| e.message)
        .unwrap()
        .unwrap();
    for pkg in saved.packages {
        assert_eq!(
            pkg.commit,
            if pkg.path == "rest" { &old } else { &head }.as_str()
        );
        if pkg.path == "four" {
            assert!(pkg.url.ends_with("/tree/dev/four"));
        }
    }
}
