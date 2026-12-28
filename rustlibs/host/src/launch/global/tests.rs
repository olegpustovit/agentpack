use super::*;
use serde_json::json;
use std::{fs, process::Command};

fn scopes(entries: &[(&str, bool)]) -> BTreeMap<String, bool> {
    entries
        .iter()
        .map(|(key, on)| (key.to_string(), *on))
        .collect()
}

#[test]
fn narrowest_target_decides() {
    let (project, owner) = (Some("github.com/acme/api"), Some("github.com/acme"));
    for (targets, expected) in [
        (&[("*", true)][..], Some(0)),
        (&[("github.com/acme", true)], Some(1)),
        (&[("github.com/Acme/API", true)], Some(2)),
        (&[("*", true), ("github.com/acme", false)], None),
        (&[("*", true), ("github.com/acme/api", false)], None),
        (
            &[("github.com/acme", false), ("github.com/acme/api", true)],
            Some(2),
        ),
        (&[("*", false), ("github.com/acme", true)], Some(1)),
        (&[("github.com/other", true)], None),
        (&[], None),
    ] {
        assert_eq!(
            applies(&scopes(targets), project, owner),
            expected,
            "{targets:?}"
        );
    }
    assert_eq!(
        applies(&scopes(&[("github.com/acme", true)]), None, None),
        None
    );
}

fn server(id: &str, name: &str, created: i64, targets: Value) -> Value {
    json!({"id": id, "kind": "mcp", "name": name, "server": {"command": id}, "login": "",
        "created_at": created, "scopes": targets})
}

fn write(home: &Path, items: Value) {
    fs::write(
        home.join(FILE),
        json!({"node": "n1", "packages": items}).to_string(),
    )
    .unwrap();
}

fn repository(path: &Path, origin: Option<&str>) {
    fs::create_dir_all(path).unwrap();
    let git = |args: &[&str]| {
        assert!(Command::new("git")
            .arg("-C")
            .arg(path)
            .args(args)
            .output()
            .unwrap()
            .status
            .success());
    };
    git(&["init", "-q"]);
    if let Some(origin) = origin {
        git(&["remote", "add", "origin", origin]);
    }
}

fn commands(set: &Set) -> Vec<&str> {
    set.servers
        .iter()
        .map(|(_, server)| server["command"].as_str().unwrap())
        .collect()
}

#[test]
fn a_workspace_gets_the_items_its_remote_and_path_select() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let home = root.join("home");
    let acme = root.join("acme");
    let other = root.join("other");
    let local = root.join("local");
    let plain = root.join("plain");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&plain).unwrap();
    repository(&acme, Some("https://github.com/Acme/API.git"));
    repository(&other, Some("https://github.com/someone/thing"));
    repository(&local, None);
    fs::create_dir_all(acme.join("sub/folder")).unwrap();
    let here = format!("local:n1:{}", local.join(".git").display());
    let elsewhere = format!("local:n2:{}", other.join(".git").display());

    assert!(load(&home, &acme).digest.is_none(), "no file");
    write(&home, json!([]));
    assert!(load(&home, &acme).digest.is_none(), "empty file");
    write(
        &home,
        json!([
            server("everywhere", "a", 1, json!({"*": true})),
            server("owner", "b", 1, json!({"github.com/acme": true})),
            server(
                "off-here",
                "c",
                1,
                json!({"*": true, "github.com/acme/api": false})
            ),
            server("local", "d", 1, json!({here: true})),
            server("foreign", "e", 1, json!({elsewhere: true})),
        ]),
    );
    let at = |path: &Path| load(&home, path);
    assert_eq!(commands(&at(&acme)), ["owner", "everywhere"]);
    assert_eq!(
        commands(&at(&acme.join("sub/folder"))),
        ["owner", "everywhere"]
    );
    assert_eq!(commands(&at(&other)), ["everywhere", "off-here"]);
    assert_eq!(commands(&at(&local)), ["local", "everywhere", "off-here"]);
    assert_eq!(commands(&at(&plain)), ["everywhere", "off-here"]);
    let linked = root.join("linked");
    let git = |args: &[&str]| {
        assert!(Command::new("git")
            .arg("-C")
            .arg(&acme)
            .args(args)
            .output()
            .unwrap()
            .status
            .success());
    };
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
        "-qm",
        "one",
        "--allow-empty",
    ]);
    git(&["worktree", "add", "-q", linked.to_str().unwrap()]);
    assert_eq!(commands(&at(&linked)), ["owner", "everywhere"]);

    // Only a workspace whose set changes gets a new digest.
    let (acme_before, other_before) = (at(&acme).digest, at(&other).digest);
    write(
        &home,
        json!([
            server(
                "everywhere",
                "a",
                1,
                json!({"*": true, "github.com/unrelated": true})
            ),
            server("owner", "b", 1, json!({"github.com/acme": true})),
            server(
                "off-here",
                "c",
                1,
                json!({"*": true, "github.com/acme/api": false})
            ),
            server("new-for-acme", "f", 2, json!({"github.com/acme": true})),
        ]),
    );
    assert_ne!(at(&acme).digest, acme_before);
    assert_eq!(at(&other).digest, other_before);

    let crew = home.join("crew/agents/raven");
    fs::create_dir_all(&crew).unwrap();
    assert!(at(&crew).digest.is_none(), "Crew thread folders get none");
    {
        let _ignore = ignore();
        assert!(at(&acme).digest.is_none());
    }
    assert!(at(&acme).digest.is_some());
}

#[test]
fn narrower_then_newer_wins_a_name_and_login_and_records_are_applied() {
    let home = tempfile::tempdir().unwrap();
    let mut old = server("old", "same", 1, json!({"*": true}));
    old["login"] = "vault-1".into();
    let mut newer = server("newer", "same", 2, json!({"*": true}));
    newer["login"] = "vault-2".into();
    // The gateway's fragment: pack.lock package fields, records as the lock decoder names them.
    newer["lock"] = json!({"packages": [], "mcp_servers": [{"name": "same", "allowUnpinned": true, "treeDigest": "d"}]});
    write(home.path(), json!([old, newer]));
    let set = load(home.path(), home.path());
    assert_eq!(commands(&set), ["newer"]);
    assert_eq!(set.servers[0].1["credential"], "vault-2");
    assert_eq!(
        set.records,
        [json!({"name": "same", "allowUnpinned": true, "treeDigest": "d"})]
    );
    // Without a node ID in the file, no folder target can be this machine's.
    let folder = format!("dir:n1:{}", home.path().canonicalize().unwrap().display());
    let item = server("folder", "folder", 1, json!({folder: true}));
    write(home.path(), json!([item]));
    let work = home.path().join("work");
    fs::create_dir(&work).unwrap();
    assert_eq!(commands(&load(home.path(), &work)), ["folder"]);
    fs::write(
        home.path().join(FILE),
        json!({"packages": [item]}).to_string(),
    )
    .unwrap();
    assert!(load(home.path(), &work).digest.is_none());
}

#[test]
fn an_owner_is_the_remote_key_without_its_repository() {
    let root = tempfile::tempdir().unwrap();
    let nested = root.path().join("nested");
    repository(
        &nested,
        Some("https://gitlab.example.com/group/sub/repo.git"),
    );
    write(
        root.path(),
        json!([
            server("sub", "a", 1, json!({"gitlab.example.com/group/sub": true})),
            server("group", "b", 1, json!({"gitlab.example.com/group": true})),
        ]),
    );
    assert_eq!(commands(&load(root.path(), &nested)), ["sub"]);
}

#[test]
fn a_global_server_takes_the_vault_login_for_its_url() {
    use crate::cli::definition::mcp::Entry;
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join("mcp-credentials.json"),
        r#"{"credentials":[{"id":"kept","label":"Kept","kind":"oauth","match":"https://mcp.example.com/mcp"}]}"#).unwrap();
    let apply = |source, login: &str| {
        let mut server = json!({"url": "https://mcp.example.com/mcp"});
        if !login.is_empty() {
            server["credential"] = login.into();
        }
        let entries = BTreeMap::from([
            (
                "local".to_owned(),
                Entry {
                    source: "manifest",
                    module: None,
                    server: json!({"command":"native-mcp"}),
                },
            ),
            (
                "remote".to_owned(),
                Entry { source, module: None, server },
            ),
        ]);
        crate::launch::mcp::bindings::apply(home.path(), home.path(), entries, None)
            .unwrap()
            .unwrap()
    };
    // Without a login, as for a project's server; a deleted one counts as none.
    for (source, login) in [("global", ""), ("manifest", ""), ("global", "deleted")] {
        let config = apply(source, login);
        assert_eq!(config["servers"]["local"], json!({"command":"native-mcp"}));
        let remote = &config["servers"]["remote"];
        let bridge = Path::new(remote["command"].as_str().unwrap());
        assert_eq!(bridge.file_stem().unwrap(), "autocode");
        assert_eq!(remote["args"][0], "mcp-bridge");
        assert_eq!(remote["args"][1], "kept", "{source} {login:?}");
    }
    assert_eq!(
        apply("manifest", "deleted")["servers"]["remote"]["url"],
        "https://mcp.example.com/mcp"
    );
}

#[test]
fn a_session_worker_keeps_the_set_it_started_with() {
    let cell = OnceLock::new();
    let items = |name: &str| {
        let item = json!({"id": name, "kind": "mcp", "name": name, "server": {"command": name}});
        vec![select(serde_json::from_value(item).unwrap()).unwrap()]
    };
    for (read, cached, expected) in [
        ("first", true, "first"),
        ("second", true, "first"),
        ("second", false, "second"),
    ] {
        let kept = keep(cached.then_some(&cell), || items(read));
        assert_eq!(kept[0].label, format!("MCP server {expected:?}"));
    }
    // What a running chat skipped stays skipped, however old the marker grows.
    let home = tempfile::tempdir().unwrap();
    let item = &items("skipped")[0];
    skip(home.path(), item, "broken", Vec::new());
    age(home.path(), item);
    assert_eq!(skip_reason(home.path(), &item.key, true).unwrap(), "broken");
    assert!(skip_reason(home.path(), &item.key, false).is_none());
}

fn age(home: &Path, item: &Selected) {
    fs::File::options()
        .write(true)
        .open(home.join(SKIPS).join(&item.key))
        .unwrap()
        .set_modified(SystemTime::now() - BACKOFF)
        .unwrap();
}

#[test]
fn a_bad_entry_costs_only_itself() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    for invalid in ["{", "[]"] {
        fs::write(home.join(FILE), invalid).unwrap();
        assert!(load(home, home).digest.is_none(), "{invalid}");
    }
    // Unreadable: a directory where the file should be.
    fs::remove_file(home.join(FILE)).unwrap();
    fs::create_dir(home.join(FILE)).unwrap();
    assert!(load(home, home).digest.is_none());
    fs::remove_dir(home.join(FILE)).unwrap();

    let digest = format!("sha256-tree-v2:{}", "a".repeat(64));
    let package = |key: &str, content: &str| json!({"module": "acme/tool", "cache_key": key, "content_hash": content});
    let item = |name: &str, fields: Value| {
        let mut item = json!({"id": name, "kind": "mcp", "name": name, "server": {"command": "run"},
            "scopes": {"*": true}});
        item.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        item
    };
    let skill = |name: &str, lock: Value| item(name, json!({"kind": "skill", "lock": lock}));
    write(
        home,
        json!([
            item("kind", json!({"kind": "widget"})),
            item("no-server", json!({"server": null})),
            item(
                "bad-args",
                json!({"server": {"command": "run", "args": "x"}})
            ),
            item(
                "secret",
                json!({"server": {"command": "run", "env": {"TOKEN": "literal"}}})
            ),
            item("bad name", json!({})),
            item("scopes", json!({"scopes": {"*": "yes"}})),
            skill("lock", json!("oops")),
            skill("records", json!({"packages": [], "mcp_servers": ["oops"]})),
            skill("empty", json!({"packages": []})),
            skill("key", json!({"packages": [package("../../etc", &digest)]})),
            skill("hash", json!({"packages": [package(&"b".repeat(64), "")]})),
            skill(
                "v1",
                json!({"packages": [package(&"b".repeat(64), "sha256-tree-v1:00")]})
            ),
            item("good", json!({})),
        ]),
    );
    let set = load(home, home);
    let names: Vec<_> = set.items.iter().map(|item| item.label.as_str()).collect();
    assert_eq!(names, ["MCP server \"good\""]);
}

#[test]
fn a_skip_lasts_until_its_time_is_up_or_the_content_arrives() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    write(
        home,
        json!([
            server("a", "a", 1, json!({"*": true})),
            server("b", "b", 2, json!({"*": true})),
        ]),
    );
    let before = load(home, home);
    let [b, a] = &before.items[..] else {
        panic!("two items")
    };
    skip(home, a, "broken", Vec::new());
    skip(home, b, "not there", vec!["c".repeat(64)]);
    assert!(load(home, home).digest.is_none());
    age(home, a);
    assert_eq!(commands(&load(home, home)), ["a"]);
    let entry = home.join("cache").join("c".repeat(64));
    fs::create_dir_all(&entry).unwrap();
    fs::write(entry.join("SKILL.md"), "arrived").unwrap();
    assert_eq!(commands(&load(home, home)), ["b", "a"]);
}

#[test]
fn a_staging_failure_is_traced_to_the_items_that_cause_it() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    let names = ["bad-a", "good", "bad-b"];
    write(
        home,
        names
            .iter()
            .map(|name| server(name, name, 1, json!({"*": true})))
            .collect(),
    );
    let staged = || -> Result<Vec<String>, String> {
        let set = load(home, home);
        let names: Vec<String> = set.servers.iter().map(|(name, _)| name.clone()).collect();
        match names.iter().find(|name| name.starts_with("bad")) {
            Some(name) => Err(format!("cannot stage {name}")),
            None => Ok(names),
        }
    };
    // The project's own failure is returned as it was, and no item is blamed.
    let failed = isolate(home, home, || Err::<(), _>("the project is broken"));
    assert_eq!(failed, Err("the project is broken"));
    assert_eq!(load(home, home).items.len(), 3);
    assert_eq!(isolate(home, home, staged).unwrap(), ["good"]);
    assert_eq!(staged().unwrap(), ["good"]);
}

/// Runs in its own process, so that the Agentpack home and user home are the fixture's.
const CONNECTIONS: &str = "AP_TEST_CONNECTIONS";

#[cfg(unix)]
#[test]
fn every_agent_stages_global_packages_below_the_project() {
    const CHILD: &str = "AP_TEST_GLOBAL_PACKAGES";
    // One byte per connection the silent proxy took.
    if let Some(root) = std::env::var_os(CHILD) {
        return staged(Path::new(&root));
    }
    let libraries: Vec<_> = std::env::vars_os()
        .filter(|(name, _)| name.to_string_lossy().starts_with("AGENTPACK_RUST_"))
        .collect();
    if libraries.len() < 8 {
        return; // `cargo t` builds and sets them.
    }
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let opencode = root.join("opencode-stub");
    fs::write(&opencode, "#!/bin/sh\necho 1.0.0\n").unwrap();
    fs::set_permissions(
        &opencode,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    fs::create_dir(root.join("user")).unwrap();
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let silent_count = tempfile::NamedTempFile::new().unwrap();
    let (accepting, mut log) = (silent.try_clone().unwrap(), silent_count.reopen().unwrap());
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in accepting.incoming().flatten() {
            std::io::Write::write_all(&mut log, b".").unwrap();
            held.push(stream);
        }
    });
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "launch::global::tests::every_agent_stages_global_packages_below_the_project",
            "--nocapture",
        ])
        .env_clear()
        .envs(libraries)
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", root.join("user"))
        .env("AGENTPACK_HOME", root.join("home"))
        .env("AGENTPACK_STAGING_ROOT", root.join("staging"))
        .env("AGENTPACK_ACTIVE_PROBES", "0")
        .env("OPENCODE_PATH", &opencode)
        // Stands for a GitHub that never answers; no request leaves this machine.
        .env(
            "HTTPS_PROXY",
            format!("http://{}", silent.local_addr().unwrap()),
        )
        .env("GITHUB_TOKEN", "unused")
        .env(CONNECTIONS, silent_count.path())
        .env(CHILD, &root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
fn staged(root: &Path) {
    use crate::launch::{current_launch_stamp, prepare_for_worker};
    use sha2::{Digest, Sha256};
    let home = root.join("home");
    fs::create_dir_all(home.join("cache")).unwrap();
    let hex = crate::pm::frozen::provenance::hex;

    let mut pins = json!({});
    for name in [
        "pm",
        "harness_agy",
        "harness_claude",
        "harness_codex",
        "harness_cursor",
        "harness_grok",
        "harness_omp",
        "harness_opencode",
    ] {
        let suffix = name.trim_start_matches("harness_").to_ascii_uppercase();
        let bytes =
            fs::read(std::env::var_os(format!("AGENTPACK_RUST_{suffix}")).unwrap()).unwrap();
        let digest = hex(&Sha256::digest(&bytes));
        let directory = home
            .join("agentpack-libs")
            .join(name)
            .join("test")
            .join(&digest);
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join(format!("libap_{name}{}", std::env::consts::DLL_SUFFIX)),
            bytes,
        )
        .unwrap();
        let os = if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "amd64"
        };
        let pin = json!({"abi_major": ap_abi::ABI_MAJOR, "libraries": [
            {"name": name, "version": "test", "sha256": {format!("{os}/{arch}"): digest}}]});
        if name == "pm" {
            for (key, value) in pin.as_object().unwrap() {
                pins[key] = value.clone();
            }
        } else {
            pins["pins"][name] = pin;
        }
    }
    fs::write(home.join("libs.lock"), pins.to_string()).unwrap();

    // A cached skill package whose folder is `pdf`, and the lock entry that pins it.
    let skill = |key: char, module: &str, marker: &str| {
        let cache_key = key.to_string().repeat(64);
        let entry = home.join("cache").join(&cache_key);
        fs::create_dir_all(&entry).unwrap();
        let body = format!("---\nname: pdf\ndescription: {marker}\n---\n{marker}\n");
        fs::write(entry.join("SKILL.md"), &body).unwrap();
        let digest = hex(&Sha256::digest(format!(
            "f\0SKILL.md\0{}\0{body}",
            body.len()
        )));
        json!({"module": module, "name": "pdf", "kind": "skill", "owner": "path", "repo": "pdf",
            "url": format!("file:///{module}"), "cache_key": cache_key,
            "content_hash": format!("sha256-tree-v2:{digest}")})
    };
    let global_skill = skill('a', "global/pdf", "GLOBAL-SKILL");
    let project_skill = skill('b', "project/pdf", "PROJECT-SKILL");
    // A Library package is pinned by its revision and has no GitHub source.
    let library = |name: &str, marker: &str| {
        let id = hex(&Sha256::digest(name))[..32].to_owned();
        let commit = hex(&Sha256::digest(marker));
        let url = format!("agentpack-library:{id}@{commit}");
        let key = hex(&Sha256::digest(&url));
        let entry = home.join("cache").join(&key);
        // In the tree digest's order.
        let mut tree = String::new();
        for (path, body) in [
            (
                ".claude-plugin/plugin.json".to_owned(),
                format!("{{\"name\":\"{name}\"}}"),
            ),
            (
                format!("skills/{name}/SKILL.md"),
                format!("---\nname: {name}\ndescription: {marker}\n---\n{marker}\n"),
            ),
        ] {
            fs::create_dir_all(entry.join(&path).parent().unwrap()).unwrap();
            fs::write(entry.join(&path), &body).unwrap();
            tree.push_str(&format!("f\0{path}\0{}\0{body}", body.len()));
        }
        let digest = hex(&Sha256::digest(tree));
        json!({"module": format!("library/{id}"), "name": name, "kind": "plugin", "owner": "library", "repo": id,
            "url": url, "commit": commit, "cache_key": key, "content_hash": format!("sha256-tree-v2:{digest}")})
    };
    let saved = library("saved", "LIBRARY-SKILL");
    let saved_item = json!({"id": "8", "kind": "skill", "name": "saved", "scopes": {"*": true},
        "lock": {"packages": [saved]}});
    let items = |extra: Value| {
        let mut items = vec![
            json!({"id": "1", "kind": "skill", "name": "pdf", "scopes": {"*": true},
                "lock": {"packages": [global_skill], "mcp_servers": []}}),
            server("global-tool", "global-tool", 1, json!({"*": true})),
            server("global-shared", "shared", 1, json!({"*": true})),
            saved_item.clone(),
        ];
        items.extend(extra.as_array().unwrap().clone());
        write(&home, items.into());
    };
    items(json!([]));

    fn contains(path: &Path, needle: &str, depth: u8) -> bool {
        match fs::read_dir(path) {
            Ok(entries) => {
                depth < 12
                    && entries
                        .flatten()
                        .any(|entry| contains(&entry.path(), needle, depth + 1))
            }
            Err(_) => {
                fs::read(path).is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(needle))
            }
        }
    }
    let plain = root.join("plain");
    fs::create_dir(&plain).unwrap();
    // What two MCP servers publish here, both under the name "deploy".
    let published = |key: char, marker: &str| {
        let skill = skill(key, "unused", marker);
        json!({"source": marker, "skills": [{"name": "deploy", "cache_key": skill["cache_key"],
            "content_hash": skill["content_hash"]}]})
    };
    let record = mcp_skills::path(&home, &plain);
    fs::create_dir_all(record.parent().unwrap()).unwrap();
    let servers = json!({"one": published('f', "SERVER-ONE"), "two": published('0', "SERVER-TWO")});
    fs::write(&record, json!({"set": "s", "servers": servers}).to_string()).unwrap();
    for target in [
        "agy", "claude", "codex", "cursor", "grok", "omp", "opencode",
    ] {
        let prepared = prepare_for_worker(&plain, &plain, "default", target)
            .unwrap_or_else(|error| panic!("{target}: {error}"));
        let roots: Vec<_> = [Some(&prepared.staged), prepared.harness_home.as_ref()]
            .into_iter()
            .flatten()
            .collect();
        for needle in ["GLOBAL-SKILL", "LIBRARY-SKILL", "global-tool", "SERVER-ONE", "SERVER-TWO"] {
            assert!(
                roots.iter().any(|path| contains(path, needle, 0)),
                "{target} lacks {needle}"
            );
        }
        assert!(
            prepared
                .selected
                .items
                .iter()
                .any(|item| item == "MCP global-tool"),
            "{target}: {:?}",
            prepared.selected.items
        );
    }
    let claude = prepare_for_worker(&plain, &plain, "default", "claude").unwrap();
    for folder in ["deploy", "two-deploy"] {
        let skill = claude.plugin_dir.join("skills").join(folder).join("SKILL.md");
        assert!(skill.is_file(), "{}", skill.display());
    }
    drop(claude);
    fs::remove_file(&record).unwrap();
    for name in ["pack.lock", "agentpack.toml"] {
        assert!(!plain.join(name).exists(), "{name} was written");
    }
    // Antigravity reads packages only from its gitignored overlay, as it does the project's.
    let written: Vec<_> = fs::read_dir(plain.join(".agents"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    assert_eq!(written, ["plugins"]);
    assert!(plain
        .join(".agents/plugins/agentpack-bundle/.gitignore")
        .is_file());

    // The project's server and skill win, and its switch turns a global server off.
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("agentpack.toml"), "name = 'p'\n[mcp.enabled]\nglobal-tool = false\n[mcp.servers.shared]\ncommand = 'project-shared'\n").unwrap();
    let entry: String = project_skill
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| format!("{key} = {value}\n"))
        .collect();
    let lock = format!("lockfile_version = 3\n[[packages]]\n{entry}");
    fs::write(project.join("pack.lock"), &lock).unwrap();
    let prepared = prepare_for_worker(&project, &project, "default", "claude").unwrap();
    let skills = prepared.plugin_dir.join("skills");
    assert!(contains(&skills, "PROJECT-SKILL", 0) && !contains(&skills, "GLOBAL-SKILL", 0));
    let mcp: Value =
        serde_json::from_slice(&fs::read(prepared.plugin_dir.join(".mcp.json")).unwrap()).unwrap();
    assert_eq!(mcp["mcpServers"]["shared"]["command"], "project-shared");
    assert!(!prepared.selected.items.is_empty());
    assert!(
        mcp["mcpServers"]["global-tool"].is_null()
            || mcp["mcpServers"]["global-tool"]["disabled"] == true,
        "{mcp}"
    );
    let mut pm = crate::libraries::load_pinned("pm")
        .unwrap()
        .allocate()
        .unwrap();
    // `ap sync`, and the gateway's restage after a package edit.
    let mut sync = || {
        let options = crate::pm::frozen::SyncOptions {
            reuse: true,
            allow_unverified: true,
            ..Default::default()
        };
        crate::pm::frozen::synchronize(&mut pm, &project, &project, "default", options)
            .unwrap_or_else(|error| panic!("{error}"));
    };
    sync();
    assert_eq!(fs::read_to_string(project.join("pack.lock")).unwrap(), lock);

    // Another owner's item leaves this folder's stamp alone; one that applies changes it.
    let stamp = || current_launch_stamp(&plain, &plain, "default", "claude").unwrap();
    let before = stamp();
    items(json!([server(
        "elsewhere",
        "elsewhere",
        2,
        json!({"github.com/acme": true})
    )]));
    assert_eq!(stamp(), before);
    items(json!([server("added", "added", 2, json!({"*": true}))]));
    assert_ne!(stamp(), before);

    // Every global item that cannot be used is left out; the launch starts with the rest, and
    // the next one is warm.
    let launch = |target: &str| {
        prepare_for_worker(&plain, &plain, "default", target)
            .unwrap_or_else(|error| panic!("{target}: {error}"))
    };
    let staged_text = |needle: &str| {
        let prepared = launch("claude");
        contains(&prepared.staged, needle, 0)
    };
    let launches_warm_without = |needle: &str| {
        assert!(!staged_text(needle), "{needle} was staged");
        for target in ["claude", "codex"] {
            let first = launch(target);
            let second = launch(target);
            assert_eq!(first.staged, second.staged, "{needle}: {target} restaged");
            assert_eq!(
                current_launch_stamp(&plain, &plain, "default", target).unwrap(),
                second.stamp
            );
        }
        assert!(
            staged_text("LIBRARY-SKILL"),
            "{needle}: the good items are gone"
        );
    };
    let only = |name: &str, packages: Value| {
        let item = json!({"id": name, "kind": "skill", "name": name, "scopes": {"*": true},
            "lock": {"packages": packages}});
        items(json!([item]));
    };
    let entry = |package: &Value| {
        home.join("cache")
            .join(package["cache_key"].as_str().unwrap())
    };

    // Not downloadable: no GitHub source, and a Library revision that has not replicated.
    let mut missing = skill('c', "global/missing", "MISSING-SKILL");
    missing["name"] = "missing".into();
    fs::remove_dir_all(entry(&missing)).unwrap();
    only("missing", json!([missing]));
    launches_warm_without("MISSING-SKILL");
    let gone = library("gone", "GONE-SKILL");
    fs::remove_dir_all(entry(&gone)).unwrap();
    only("gone", json!([gone]));
    launches_warm_without("GONE-SKILL");

    // A pin whose cache_key is not its source's.
    let mut wrong = library("wrong", "WRONG-SKILL");
    wrong["cache_key"] = "d".repeat(64).into();
    only("wrong", json!([wrong]));
    launches_warm_without("WRONG-SKILL");

    // Packages that cannot be staged: no marker, and a manifest that is not JSON.
    let package = |name: &str, path: &str, body: &str| {
        let key = hex(&Sha256::digest(name));
        let file = home.join("cache").join(&key).join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, body).unwrap();
        let digest = hex(&Sha256::digest(format!(
            "f\0{path}\0{}\0{body}",
            body.len()
        )));
        json!({"module": format!("global/{name}"), "name": name, "kind": "plugin", "owner": "path", "repo": name,
            "url": format!("file:///{name}"), "cache_key": key, "content_hash": format!("sha256-tree-v2:{digest}")})
    };
    let unmarked = package("unmarked", "README.md", "UNMARKED");
    only("unmarked", json!([unmarked]));
    sync();
    launches_warm_without("UNMARKED");
    let garbled = package("garbled", ".claude-plugin/plugin.json", "GARBLED");
    only("garbled", json!([garbled]));
    launches_warm_without("GARBLED");

    // Cached content that fails verification is neither loaded nor repaired.
    let tampered = skill('e', "global/tampered", "TAMPERED-SKILL");
    let file = entry(&tampered).join("SKILL.md");
    only("tampered", json!([tampered]));
    fs::write(&file, "CHANGED-BY-SOMEONE").unwrap();
    launches_warm_without("CHANGED-BY-SOMEONE");
    assert_eq!(fs::read_to_string(&file).unwrap(), "CHANGED-BY-SOMEONE");

    // A download that does not answer: the launch waits for it once, then stays warm without
    // trying again, and picks the package up as soon as something else has cached it.
    let commit = "1".repeat(40);
    let mut slow = package("slow", ".claude-plugin/plugin.json", "{\"name\":\"slow\"}");
    let cached = entry(&slow);
    let key = hex(&Sha256::digest(format!("github:acme/slow\0\0{commit}")));
    for (field, value) in [
        ("module", "github.com/acme/slow"),
        ("owner", "acme"),
        ("url", "https://github.com/acme/slow"),
        ("commit", &commit),
        ("cache_key", &key),
    ] {
        slow[field] = value.into();
    }
    only("slow", json!([slow]));
    let connections = || {
        fs::read(std::env::var_os(CONNECTIONS).unwrap())
            .unwrap()
            .len()
    };
    assert_eq!(connections(), 0);
    let started = std::time::Instant::now();
    launch("claude");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    let tried = connections();
    assert!(tried > 0, "the download did not go through the proxy");
    launches_warm_without("acme/slow");
    assert_eq!(connections(), tried, "the download was retried");
    let before = launch("claude").staged;
    fs::rename(&cached, home.join("cache").join(&key)).unwrap();
    assert_ne!(
        launch("claude").staged,
        before,
        "the arrived package was not picked up"
    );

    // Items the project already has are left to the project.
    items(json!([server("collides", "shared", 2, json!({"*": true}))]));
    let prepared = prepare_for_worker(&project, &project, "default", "claude").unwrap();
    let mcp: Value =
        serde_json::from_slice(&fs::read(prepared.plugin_dir.join(".mcp.json")).unwrap()).unwrap();
    assert_eq!(mcp["mcpServers"]["shared"]["command"], "project-shared");

    // A mode may name a global server or package, also one that is not loaded here or at all.
    items(json!([
        server("elsewhere", "elsewhere", 2, json!({"github.com/acme": true})),
        {"id": "gone", "kind": "skill", "name": "gone", "scopes": {"*": true}, "lock": {"packages": [gone]}},
    ]));
    let manifest = format!(
        "name = 'p'\n[modes.pick]\nbase = 'none'\nenable = ['mcp:elsewhere', 'mcp:global-tool', 'package:{}', 'package:global/pdf']\n",
        gone["module"].as_str().unwrap()
    );
    fs::write(plain.join("agentpack.toml"), manifest).unwrap();
    let prepared = prepare_for_worker(&plain, &plain, "pick", "claude")
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(contains(&prepared.staged, "global-tool", 0));
    assert!(
        !contains(&prepared.staged, "LIBRARY-SKILL", 0),
        "the mode picked no such package"
    );
    fs::remove_file(plain.join("agentpack.toml")).unwrap();

    // A file nothing can read costs all of them and nothing else.
    fs::write(home.join(FILE), "{").unwrap();
    for target in ["claude", "codex"] {
        launch(target);
    }
    assert!(!staged_text("GLOBAL-SKILL"));
}
