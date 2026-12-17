use super::*;
use sha2::{Digest, Sha256};
use std::{
    ffi::CStr,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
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
                assert!(
                    hooks
                        .iter()
                        .any(|value| value.as_str() == Some(hook.as_str()))
                );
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
