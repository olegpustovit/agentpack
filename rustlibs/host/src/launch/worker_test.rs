use super::*;
use sha2::{Digest, Sha256};
use std::{
    ffi::CStr,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, PermissionsExt},
    },
};

#[test]
#[ignore = "requires isolated harness homes, a stub OpenCode, and eight candidate library files"]
fn prepared_workers_keep_staging_leased_and_read_inputs_without_publishing() {
    let home = user_home().unwrap().canonicalize().unwrap();
    let sandbox = home.parent().unwrap();
    let login = unsafe { libc::getpwuid(rustix::process::geteuid().as_raw()) };
    assert!(!login.is_null());
    let real = Path::new(std::ffi::OsStr::from_bytes(
        unsafe { CStr::from_ptr((*login).pw_dir) }.to_bytes(),
    ));
    assert!(!sandbox.starts_with(real));
    let isolated = |variable: &str| {
        let path = PathBuf::from(env::var_os(variable).expect("isolated home variable"))
            .canonicalize()
            .unwrap();
        assert!(
            path.starts_with(sandbox) && path != sandbox,
            "{variable} must be inside the test sandbox"
        );
        path
    };
    for key in [
        "USERPROFILE",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "CURSOR_CONFIG_DIR",
        "CURSOR_DATA_DIR",
        "GROK_HOME",
        "OPENCODE_CONFIG_DIR",
        "OPENCODE_STATE_DIR",
        "OPENCODE_DATA_DIR",
        "GEMINI_CLI_HOME",
        "AGY_HOME",
        "ANTIGRAVITY_HOME",
        "PI_CONFIG_DIR",
        "PI_CODING_AGENT_DIR",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_RUNTIME_DIR",
        "OPENCODE_PATH",
    ] {
        isolated(key);
    }
    let app = isolated("AGENTPACK_HOME");
    let staging = isolated("AGENTPACK_STAGING_ROOT");
    assert!(app.read_dir().unwrap().next().is_none());
    let pins = [
        "agy", "claude", "codex", "cursor", "grok", "omp", "opencode",
    ];
    let mut manifest = pin(&app, "pm", "PM");
    for target in pins {
        let name = format!("harness_{target}");
        manifest["pins"][&name] = pin(&app, &name, &target.to_ascii_uppercase());
    }
    fs::write(
        app.join("libs.lock"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let fixture = tempfile::tempdir_in(sandbox).unwrap();
    let project = fixture.path();
    let cache_key = "a".repeat(64);
    let entry = app.join("cache").join(&cache_key);
    fs::create_dir_all(&entry).unwrap();
    let skill = entry.join("SKILL.md");
    let body = b"---\nname: Fixture\ndescription: Worker fixture\n---\nBody\n";
    fs::write(&skill, body).unwrap();
    fs::set_permissions(&skill, fs::Permissions::from_mode(0o755)).unwrap();
    let mut tree = Sha256::new();
    tree.update(format!("x\0SKILL.md\0{}\0", body.len()));
    tree.update(body);
    let content = hex(&tree.finalize());
    fs::write(
        project.join("agentpack.toml"),
        "name = 'fixture'\n[modes.review]\nbase = 'all'\n",
    )
    .unwrap();
    fs::write(project.join("pack.lock"), format!("lockfile_version = 3\n[[packages]]\nmodule = 'fixture/module'\nname = 'Fixture <review>'\nkind = 'skill'\nowner = 'path'\nrepo = 'module'\nurl = 'file:///fixture/module'\ncache_key = '{cache_key}'\ncontent_hash = 'sha256-tree-v2:{content}'\n")).unwrap();

    let before = current_launch_stamp(project, project, "review", "claude").unwrap();
    assert!(!before.is_empty());
    assert!(!staging.join("projects").exists());
    assert!(!app.join("projects").exists());
    let mut agy_stamp = None;
    for target in pins {
        let mut prepared = prepare_for_worker(project, project, "review", target)
            .unwrap_or_else(|error| panic!("{target}: {error}"));
        let modes = prepared.staged.parent().unwrap();
        let pointer = modes.join(format!(
            "{}.current",
            crate::cli::definition::mode_component("review")
        ));
        let saved = fs::read(&pointer).unwrap();
        let stamp = current_launch_stamp(project, project, "review", target).unwrap();
        let selected = selected_environment(project, project, "review", target).unwrap();
        assert_eq!(stamp, prepared.stamp, "{target}");
        if target == "agy" {
            agy_stamp = Some(stamp);
        }
        if target == "claude" {
            assert_ne!(
                agy_stamp.as_deref(),
                Some(
                    current_launch_stamp(project, project, "review", "agy")
                        .unwrap()
                        .as_str()
                )
            );
        }
        assert_eq!(selected.digest, prepared.selected.digest, "{target}");
        assert_eq!(
            selected.digest, "5a12890684d87582b878b9f4eaeb011a0cefe32d4ff032dc6d79e2672b356798",
            "{target}"
        );
        assert_eq!(selected.items, ["skill Fixture <review>"], "{target}");
        assert_eq!(fs::read(&pointer).unwrap(), saved, "{target}");
        assert!(prepared.plugin_dir.is_dir(), "{target}");
        let lease = fs::File::options()
            .read(true)
            .write(true)
            .open(prepared.staged.with_extension("lease"))
            .unwrap();
        assert!(
            matches!(lease.try_lock(), Err(fs::TryLockError::WouldBlock)),
            "{target}"
        );
        let mut codex_project = None;
        match target {
            "codex" => {
                let root = prepared.harness_home.as_ref().unwrap();
                assert_eq!(
                    prepared.environment[std::ffi::OsStr::new("CODEX_HOME")],
                    root.as_os_str()
                );
                let home_lease = fs::File::options()
                    .read(true)
                    .write(true)
                    .open(root.with_extension("lease"))
                    .unwrap();
                assert!(matches!(
                    home_lease.try_lock(),
                    Err(fs::TryLockError::WouldBlock)
                ));
                codex_project = Some(root.parent().unwrap().parent().unwrap().to_owned());
            }
            "cursor" => assert_eq!(
                prepared.environment[std::ffi::OsStr::new("HOME")],
                prepared.harness_home.as_ref().unwrap().as_os_str()
            ),
            "grok" => assert_eq!(
                prepared.environment[std::ffi::OsStr::new("GROK_HOME")],
                prepared.harness_home.as_ref().unwrap().as_os_str()
            ),
            "opencode" => {
                let inline = &prepared.environment[std::ffi::OsStr::new("OPENCODE_CONFIG_CONTENT")];
                let config: serde_json::Value =
                    serde_json::from_slice(inline.as_encoded_bytes()).unwrap();
                let hooks = config["plugin"].as_array().unwrap();
                let hook =
                    url::Url::from_file_path(prepared.plugin_dir.join("agentpack-hooks/index.js"))
                        .unwrap();
                assert!(hooks
                    .iter()
                    .any(|value| value.as_str() == Some(hook.as_str())));
                assert_eq!(prepared.harness_home.as_ref(), Some(&prepared.plugin_dir));
            }
            _ => assert!(prepared.environment.is_empty()),
        }
        verify_credential_lifecycle(&mut prepared, target, &home, &app);
        drop(prepared);
        if let Some(directory) = codex_project {
            fs::remove_dir_all(directory).unwrap();
        }
    }
    verify_mode_publication(project, &app);
    fs::write(
        project.join("agentpack.toml"),
        "name = 'fixture'\n[modes.review]\nbase = 'all'\n[mcp.servers.fixture]\ncommand = 'tool'\n",
    )
    .unwrap();
    let prepared = prepare_for_worker(project, project, "review", "agy").unwrap();
    assert_eq!(
        prepared.selected.items,
        ["MCP fixture", "skill Fixture <review>"]
    );
    assert_eq!(
        prepared.selected.digest,
        selected_environment(project, project, "review", "agy")
            .unwrap()
            .digest
    );
    let mcp = prepared.plugin_dir.join("mcp_config.json");
    assert_eq!(
        fs::read(&mcp).unwrap(),
        fs::read(project.join(".agents/plugins/agentpack-bundle/mcp_config.json")).unwrap()
    );
}

fn verify_mode_publication(project: &Path, app: &Path) {
    use crate::libraries::{self, Handle};
    use crate::pm::frozen::{
        prepare_publication, DefinitionBytes, PreparedPublication, PublicationFile,
    };
    use std::cell::{Cell, RefCell};

    let checkout = project.join("publication");
    fs::create_dir(&checkout).unwrap();
    let manifest = checkout.join("agentpack.toml");
    let lock = checkout.join("pack.lock");
    let old = b"name = 'old'\n[modes.review]\nbase = 'all'\n";
    let proposed = b"name = 'new'\n[modes.review]\nbase = 'none'\n";
    let lock_bytes = fs::read(project.join("pack.lock")).unwrap();
    fs::write(&manifest, old).unwrap();
    fs::write(&lock, b"lockfile_version = 2\n").unwrap();
    fs::set_permissions(&manifest, fs::Permissions::from_mode(0o640)).unwrap();
    let modes = ["review".to_owned(), "default".to_owned()];
    let prepare = |pm: &mut Handle, input: &[u8]| -> PreparedPublication {
        prepare_publication(
            pm,
            &checkout,
            &checkout,
            DefinitionBytes {
                manifest: input,
                lock: &lock_bytes,
            },
            &modes,
            &BTreeMap::new(),
        )
        .unwrap()
    };
    let mut pm = libraries::load_pinned("pm").unwrap().allocate().unwrap();
    let staged = prepare(&mut pm, proposed);
    let staged_roots: Vec<_> = staged
        .modes()
        .iter()
        .map(|mode| mode.root.clone())
        .collect();
    let codex_dir = staged.modes()[0]
        .roots()
        .iter()
        .find(|(target, _)| *target == "codex")
        .unwrap()
        .1
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    for mode in staged.modes() {
        assert_eq!(mode.roots().len(), 7);
        assert_eq!(
            mode.digest,
            format!("sha256:{}", hex(&Sha256::digest(&mode.inventory)))
        );
        assert_eq!(
            mode.inventory
                .windows(8)
                .any(|window| window == b"SKILL.md"),
            mode.mode == "default"
        );
        let lease = fs::File::open(mode.root.with_extension("lease")).unwrap();
        assert!(matches!(
            lease.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
    }
    let hash = hex(&Sha256::digest(
        checkout
            .canonicalize()
            .unwrap()
            .as_os_str()
            .as_encoded_bytes(),
    )[..8]);
    let state = app.join("projects").join(hash);
    let checkout_file = checkout.join("converted");
    let locks_are_held = |files: &[PublicationFile]| {
        let mode_locks = modes.iter().map(|mode| {
            state.join(format!(
                "staging-{}.lock",
                crate::cli::definition::mode_component(mode)
            ))
        });
        let pointer_locks = files
            .iter()
            .filter(|file| file.path.extension().is_some_and(|ext| ext == "current"))
            .map(|file| file.path.with_extension("current.lock"));
        for path in std::iter::once(state.join("mutation.lock"))
            .chain(mode_locks)
            .chain(pointer_locks)
        {
            let lock = fs::File::open(path).unwrap();
            assert!(matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)));
        }
    };
    let saved = RefCell::new(Vec::new());
    staged
        .commit(
            |files| {
                locks_are_held(files);
                assert_eq!(files.len(), 8);
                for file in files.iter().skip(2) {
                    assert!(!file.path.exists());
                }
                assert_eq!(fs::read(&manifest).unwrap(), old);
                fs::write(&checkout_file, b"converted").unwrap();
                *saved.borrow_mut() = files
                    .iter()
                    .map(|file| (file.path.clone(), file.after.clone()))
                    .collect();
                Ok(())
            },
            |_| panic!("a successful publication must not roll back"),
        )
        .unwrap();
    assert_eq!(fs::read(&manifest).unwrap(), proposed);
    assert_eq!(fs::read(&lock).unwrap(), lock_bytes);
    assert_eq!(
        fs::metadata(&manifest).unwrap().permissions().mode() & 0o777,
        0o640
    );
    for (path, data) in saved.borrow().iter() {
        assert_eq!(&fs::read(path).unwrap(), data);
    }

    let staged = prepare(&mut pm, old);
    let rejected_roots: Vec<_> = staged
        .modes()
        .iter()
        .map(|mode| mode.root.clone())
        .collect();
    let conflict = RefCell::new(None);
    let rolled_back = Cell::new(false);
    let error = staged
        .commit(
            |files| {
                locks_are_held(files);
                let file = files.last().unwrap();
                fs::write(&file.path, b"interfering writer").unwrap();
                *conflict.borrow_mut() = Some(file.path.clone());
                fs::write(&checkout_file, b"second conversion").unwrap();
                Ok(())
            },
            |restored| {
                assert!(restored);
                let path = conflict.borrow_mut().take().unwrap();
                let pointer_guard = fs::File::open(path.with_extension("current.lock")).unwrap();
                let definition_guard = fs::File::open(state.join("mutation.lock")).unwrap();
                assert!(matches!(
                    pointer_guard.try_lock(),
                    Err(fs::TryLockError::WouldBlock)
                ));
                assert!(matches!(
                    definition_guard.try_lock(),
                    Err(fs::TryLockError::WouldBlock)
                ));
                for (saved_path, data) in saved.borrow().iter() {
                    if saved_path == &path {
                        fs::write(saved_path, data).unwrap();
                    } else {
                        assert_eq!(&fs::read(saved_path).unwrap(), data);
                    }
                }
                fs::write(&checkout_file, b"converted").unwrap();
                rolled_back.set(true);
                Ok(())
            },
        )
        .unwrap_err();
    assert!(error.contains("changed before publication"), "{error}");
    assert!(rolled_back.get());
    assert_eq!(fs::read(checkout_file).unwrap(), b"converted");
    for root in staged_roots {
        assert!(root.is_dir());
    }
    for root in rejected_roots {
        assert!(!root.exists());
        assert!(!root.with_extension("lease").exists());
    }
    verify_future_authored(&mut pm, &checkout, old, &lock_bytes, &modes);
    fs::write(
        project.join("agentpack.toml"),
        "name = 'fixture'\n[modes.mcp-only]\nbase = 'none'\nenable = ['mcp:selected']\n[mcp.servers.selected]\ncommand = 'tool'\n[mcp.servers.excluded]\ncommand = 'another-tool'\n",
    )
    .unwrap();
    let selected = selected_environment(project, project, "mcp-only", "claude").unwrap();
    assert_eq!(selected.items, ["MCP selected"]);
    let prepared = prepare_for_worker(project, project, "mcp-only", "claude").unwrap();
    assert_eq!(selected.digest, prepared.selected.digest);
    let staged: serde_json::Value =
        serde_json::from_slice(&fs::read(prepared.plugin_dir.join(".mcp.json")).unwrap()).unwrap();
    assert!(staged["mcpServers"]["selected"].is_object());
    assert!(staged["mcpServers"]["excluded"].is_null());

    fs::remove_dir_all(codex_dir).unwrap();
}

fn verify_future_authored(
    pm: &mut crate::libraries::Handle,
    checkout: &Path,
    definition: &[u8],
    lock: &[u8],
    modes: &[String],
) {
    use crate::pm::frozen::{prepare_publication, DefinitionBytes};
    use std::cell::Cell;

    let removed = PathBuf::from(".agents/skills/removed/SKILL.md");
    let added = PathBuf::from(".agents/skills/added/SKILL.md");
    let asset = PathBuf::from(".agents/skills/added/bin/tool");
    let removed_file = checkout.join(&removed);
    let added_file = checkout.join(&added);
    let asset_file = checkout.join(&asset);
    fs::create_dir_all(removed_file.parent().unwrap()).unwrap();
    fs::write(&removed_file, b"---\nname: removed\n---\nold\n").unwrap();
    let candidate = checkout.join("put-back-candidate.md");
    let executable = checkout.join("put-back-candidate-tool");
    let saved = checkout.join("extract-backup.md");
    let expected = b"---\nname: added\n---\nnew\n";
    fs::write(&candidate, expected).unwrap();
    fs::write(&executable, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    let proposed = std::str::from_utf8(definition).unwrap().replace(
        "[modes.review]\nbase = 'all'",
        "[modes.review]\nbase = 'none'\nenable = ['.agents:skills/added/SKILL.md', '.agents:skills/added/bin/tool']",
    );
    let proposal = || DefinitionBytes {
        manifest: proposed.as_bytes(),
        lock,
    };
    let invalid = BTreeMap::from([(
        PathBuf::from(".agents/skills/../outside"),
        Some(candidate.clone()),
    )]);
    let result = prepare_publication(pm, checkout, checkout, proposal(), modes, &invalid);
    assert!(
        matches!(&result, Err(error) if error.contains("invalid authored artifact edit path")),
        "unexpected prepare result: {:?}",
        result.err()
    );
    let edits = BTreeMap::from([
        (removed, None),
        (added, Some(candidate.clone())),
        (asset, Some(executable.clone())),
    ]);
    let prepare = |pm: &mut _| {
        prepare_publication(pm, checkout, checkout, proposal(), modes, &edits).unwrap()
    };
    let stage_roots = |staged: &crate::pm::frozen::PreparedPublication| {
        staged
            .modes()
            .iter()
            .map(|mode| {
                let bundle = &mode
                    .roots()
                    .iter()
                    .find(|(target, _)| *target == "claude")
                    .unwrap()
                    .1;
                let inventory: serde_json::Value = serde_json::from_slice(&mode.inventory).unwrap();
                assert_eq!(
                    inventory["claude"]["skills/added/SKILL.md"]["project"],
                    true
                );
                assert!(inventory["claude"]["skills/removed/SKILL.md"].is_null());
                assert_eq!(
                    inventory["claude"]["skills/added/bin/tool"]["project"],
                    true
                );
                assert!(removed_file.is_file());
                assert!(!added_file.exists());
                assert_eq!(
                    fs::read(bundle.join("skills/added/SKILL.md")).unwrap(),
                    expected
                );
                bundle.to_owned()
            })
            .collect::<Vec<_>>()
    };
    let staged = prepare(pm);
    let rejected = stage_roots(&staged);
    let rolled_back = Cell::new(false);
    let failure = staged
        .commit(
            |_| {
                fs::rename(&removed_file, &saved).unwrap();
                fs::create_dir_all(asset_file.parent().unwrap()).unwrap();
                fs::copy(&candidate, &added_file).unwrap();
                fs::hard_link(&executable, &asset_file).unwrap();
                Ok(())
            },
            |restored| {
                assert!(restored);
                fs::remove_file(&added_file).unwrap();
                fs::remove_file(&asset_file).unwrap();
                fs::rename(&saved, &removed_file).unwrap();
                rolled_back.set(true);
                Ok(())
            },
        )
        .unwrap_err();
    assert!(
        failure.contains("applied authored artifacts differ"),
        "{failure}"
    );
    assert!(rolled_back.get());
    assert!(rejected.iter().all(|bundle| !bundle.exists()));

    let staged = prepare(pm);
    let installed = stage_roots(&staged);
    staged
        .commit(
            |_| {
                fs::rename(&removed_file, &saved).unwrap();
                fs::rename(&candidate, &added_file).unwrap();
                fs::rename(&executable, &asset_file).unwrap();
                Ok(())
            },
            |_| panic!("a verified authored publication must not roll back"),
        )
        .unwrap();
    let authored = added_file.metadata().unwrap();
    let asset = asset_file.metadata().unwrap();
    for bundle in installed {
        let staged = bundle.join("skills/added/SKILL.md").metadata().unwrap();
        assert_eq!(
            (staged.dev(), staged.ino()),
            (authored.dev(), authored.ino())
        );
        let staged_asset = bundle.join("skills/added/bin/tool").metadata().unwrap();
        assert_eq!(
            (staged_asset.dev(), staged_asset.ino()),
            (asset.dev(), asset.ino())
        );
        assert_eq!(staged_asset.permissions().mode() & 0o777, 0o755);
        let generation = bundle.parent().unwrap().parent().unwrap();
        assert!(fs::read_dir(generation).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .as_encoded_bytes()
                .starts_with(b".authored-")
        }));
    }
    assert!(!removed_file.exists());
}

fn verify_credential_lifecycle(
    prepared: &mut PreparedLaunch,
    target: &str,
    home: &Path,
    app: &Path,
) {
    let mut environment: BTreeMap<_, _> = prepared
        .environment
        .iter()
        .map(|(key, value)| {
            (
                key.to_str().unwrap().to_owned(),
                value.to_str().unwrap().to_owned(),
            )
        })
        .collect();
    let staged = prepared.harness_home.clone();
    if matches!(target, "codex" | "cursor" | "grok") {
        assert!(prepared.before_spawn(app, false, &mut environment).is_err());
    }
    if target == "grok" {
        let native = home.join(".grok/auth.json");
        fs::write(&native, b"isolated fixture initial sign-in").unwrap();
        let mut isolated = environment.clone();
        isolated.insert(
            "GROK_HOME".into(),
            home.join("private-grok").display().to_string(),
        );
        prepared.before_spawn(app, false, &mut isolated).unwrap();
        prepared.after_exit().unwrap();
        assert!(!app.join("shared/grok/auth.json").exists());
    }
    prepared.before_spawn(app, true, &mut environment).unwrap();
    match target {
        "grok" => {
            let file = staged.as_ref().unwrap().join("auth.json");
            assert_eq!(
                fs::read(&file).unwrap(),
                b"isolated fixture initial sign-in"
            );
            fs::write(&file, b"isolated fixture refreshed sign-in").unwrap();
            let now = std::time::SystemTime::now() + std::time::Duration::from_secs(2);
            fs::OpenOptions::new()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(now)
                .unwrap();
        }
        "codex" => {
            fs::write(
                staged.as_ref().unwrap().join(".credentials.json"),
                br#"{"fixture":{}}"#,
            )
            .unwrap();
        }
        _ => {}
    }
    prepared.after_exit().unwrap();
    if target == "grok" {
        assert_eq!(
            fs::read(app.join("shared/grok/auth.json")).unwrap(),
            b"isolated fixture refreshed sign-in"
        );
        assert_eq!(
            fs::read(home.join(".grok/auth.json")).unwrap(),
            b"isolated fixture initial sign-in"
        );
    } else if target == "codex" {
        let baseline = staged
            .unwrap()
            .join(".agentpack-mcp-credentials-baseline.json");
        assert_eq!(fs::read(baseline).unwrap(), br#"{"fixture":{}}"#);
    }
}

fn pin(home: &Path, name: &str, suffix: &str) -> serde_json::Value {
    let library =
        env::var_os(format!("AGENTPACK_RUST_{suffix}")).expect("candidate shared library");
    let bytes = fs::read(library).unwrap();
    let digest = hex(&Sha256::digest(&bytes));
    let directory = home
        .join("agentpack-libs")
        .join(name)
        .join("worker-test")
        .join(&digest);
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join(format!("libap_{name}{}", env::consts::DLL_SUFFIX)),
        bytes,
    )
    .unwrap();
    let os = if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let architecture = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    };
    serde_json::json!({"abi_major": ap_abi::ABI_MAJOR, "libraries": [{"name": name, "version": "worker-test", "sha256": {format!("{os}/{architecture}"): digest}}]})
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
