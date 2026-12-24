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

    assert!(load(&home, &acme).unwrap().digest.is_none(), "no file");
    write(&home, json!([]));
    assert!(load(&home, &acme).unwrap().digest.is_none(), "empty file");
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
    let at = |path: &Path| load(&home, path).unwrap();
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
    let set = load(home.path(), home.path()).unwrap();
    assert_eq!(commands(&set), ["newer"]);
    assert_eq!(set.servers[0].1["credential"], "vault-2");
    assert_eq!(
        set.records,
        [json!({"name": "same", "allowUnpinned": true, "treeDigest": "d"})]
    );
    fs::write(home.path().join(FILE), "{").unwrap();
    assert!(load(home.path(), home.path()).is_err());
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
    assert_eq!(commands(&load(root.path(), &nested).unwrap()), ["sub"]);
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
        let entries = BTreeMap::from([(
            "remote".to_owned(),
            Entry {
                source,
                module: None,
                server,
            },
        )]);
        crate::launch::mcp::bindings::apply(home.path(), home.path(), entries, None)
            .unwrap()
            .unwrap()
    };
    // Without a login, as for a project's server; a deleted one counts as none.
    for (source, login) in [("global", ""), ("manifest", ""), ("global", "deleted")] {
        assert_eq!(
            apply(source, login)["servers"]["remote"]["args"][1],
            "kept",
            "{source} {login:?}"
        );
    }
    assert_eq!(
        apply("manifest", "deleted")["servers"]["remote"]["url"],
        "https://mcp.example.com/mcp"
    );
}

#[test]
fn a_session_worker_keeps_the_set_it_started_with() {
    let cell = OnceLock::new();
    let set = |digest: &str| {
        Ok(Set {
            digest: Some(digest.into()),
            ..Set::default()
        })
    };
    assert_eq!(
        keep(Some(&cell), || set("first"))
            .unwrap()
            .digest
            .as_deref(),
        Some("first")
    );
    assert_eq!(
        keep(Some(&cell), || set("second"))
            .unwrap()
            .digest
            .as_deref(),
        Some("first")
    );
    assert_eq!(
        keep(None, || set("second")).unwrap().digest.as_deref(),
        Some("second")
    );
}

/// Runs in its own process, so that the Agentpack home and user home are the fixture's.
#[cfg(unix)]
#[test]
fn every_agent_stages_global_packages_below_the_project() {
    const CHILD: &str = "AP_TEST_GLOBAL_PACKAGES";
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
    for target in [
        "agy", "claude", "codex", "cursor", "grok", "omp", "opencode",
    ] {
        let prepared = prepare_for_worker(&plain, &plain, "default", target)
            .unwrap_or_else(|error| panic!("{target}: {error}"));
        let roots: Vec<_> = [Some(&prepared.staged), prepared.harness_home.as_ref()]
            .into_iter()
            .flatten()
            .collect();
        for needle in ["GLOBAL-SKILL", "LIBRARY-SKILL", "global-tool"] {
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
    let options = crate::pm::frozen::SyncOptions {
        reuse: true,
        allow_unverified: true,
        ..Default::default()
    };
    crate::pm::frozen::synchronize(&mut pm, &project, &project, "default", options).unwrap();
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

    // A global package that cannot be downloaded is left out; the launch still starts.
    let mut missing = skill('c', "global/missing", "MISSING-SKILL");
    missing["name"] = "missing".into();
    fs::remove_dir_all(home.join("cache").join("c".repeat(64))).unwrap();
    let gone = library("gone", "GONE-SKILL");
    fs::remove_dir_all(home.join("cache").join(gone["cache_key"].as_str().unwrap())).unwrap();
    items(
        json!([{"id": "9", "kind": "skill", "name": "missing", "scopes": {"*": true},
        "lock": {"packages": [missing, gone]}}]),
    );
    for target in ["claude", "codex"] {
        let prepared = prepare_for_worker(&plain, &plain, "default", target)
            .unwrap_or_else(|error| panic!("{target}: {error}"));
        assert_eq!(
            current_launch_stamp(&plain, &plain, "default", target).unwrap(),
            prepared.stamp
        );
    }
    let mut pm = crate::libraries::load_pinned("pm")
        .unwrap()
        .allocate()
        .unwrap();
    let options = crate::pm::frozen::SyncOptions {
        reuse: true,
        allow_unverified: true,
        ..Default::default()
    };
    crate::pm::frozen::synchronize(&mut pm, &project, &project, "default", options).unwrap();

    items(json!([]));
    fs::write(
        home.join("cache").join("a".repeat(64)).join("SKILL.md"),
        "TAMPERED",
    )
    .unwrap();
    let Err(error) = prepare_for_worker(&plain, &plain, "default", "claude") else {
        panic!("a tampered global package was staged");
    };
    assert!(error.contains("expected sha256-tree-v2:"), "{error}");
}
