use super::*;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{env, fs, process::Command};

#[test]
fn managed_staging_reuses_a_verified_snapshot_and_keeps_its_lease() {
    const CHILD: &str = "AP_TEST_MANAGED_STAGING";
    let Some(pm) = env::var_os("AGENTPACK_RUST_PM") else {
        assert!(
            env::var_os("AP_T_ALLOW_SKIP").is_some(),
            "run with cargo t or set AGENTPACK_RUST_PM"
        );
        return;
    };
    if let Some(root) = env::var_os(CHILD) {
        verify(&PathBuf::from(root), &PathBuf::from(pm));
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    let home = root.join("home");
    fs::create_dir(&home).unwrap();
    let output = Command::new(env::current_exe().unwrap())
        .args([
            "managed_staging_reuses_a_verified_snapshot_and_keeps_its_lease",
            "--nocapture",
        ])
        .env(CHILD, &root)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("AGENTPACK_HOME", &home)
        .env("AGENTPACK_STAGING_ROOT", root.join("stage"))
        .env("AGENTPACK_REQUIRE_VERIFIED", "1")
        .env_remove("AGENTPACK_DOT_AGENTS")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    print!("{}", String::from_utf8_lossy(&output.stdout));
}

fn verify(root: &Path, library: &Path) {
    let home = root.join("home");
    let target_os = if cfg!(target_os = "macos") {
        "darwin"
    } else {
        env::consts::OS
    };
    let target_arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    };
    let target = format!("{target_os}/{target_arch}");
    let digest = hex(Sha256::digest(fs::read(library).unwrap()).as_ref());
    let (layout, lock) = if cfg!(feature = "autocode") {
        ("autocode-libs", "autocode-libs.lock")
    } else {
        ("agentpack-libs", "libs.lock")
    };
    let installed = home.join(layout).join("pm/test").join(&digest);
    fs::create_dir_all(&installed).unwrap();
    fs::copy(
        library,
        installed.join(format!("libap_pm{}", env::consts::DLL_SUFFIX)),
    )
    .unwrap();
    fs::write(
        home.join(lock),
        json!({
            "abi_major": ap_abi::ABI_MAJOR,
            "libraries": [{"name": "pm", "version": "test", "sha256": {target: digest}}],
        })
        .to_string(),
    )
    .unwrap();

    let definition = root.join("definition");
    let workspace = root.join("workspace");
    fs::create_dir(&definition).unwrap();
    fs::write(
        definition.join("agentpack.toml"),
        r#"
name = 'fixture'
[modes.review]
base = 'all'
disable = ['mcp:hidden']
[mcp.servers.duplicate]
command = 'definition'
[mcp.servers.hidden]
command = 'hidden'
[mcp.servers.pinned]
command = 'npx'
args = ['fixture-server']
[mcp.servers.connected]
url = 'https://fixture.invalid/mcp'
credential = 'test-connection'
"#,
    )
    .unwrap();
    let key = "a".repeat(64);
    let package = home.join("cache").join(&key);
    let body = b"---\nname: Fixture\ndescription: Fixture skill\n---\nPackaged\n";
    fs::create_dir_all(&package).unwrap();
    fs::write(package.join("SKILL.md"), body).unwrap();
    let mut hash = Sha256::new();
    hash.update(format!("f\0SKILL.md\0{}\0", body.len()));
    hash.update(body);
    let content = hex(hash.finalize().as_ref());
    let mcp_definition = crate::cli::definition::mcp::definition(&json!({
        "command": "npx", "args": ["fixture-server"],
    }));
    fs::write(
        definition.join("pack.lock"),
        format!(
            r#"
lockfile_version = 3
[[packages]]
module = 'fixture/skill'
name = 'fixture'
kind = 'skill'
owner = 'path'
repo = 'skill'
url = 'file:///fixture/skill'
cache_key = '{key}'
content_hash = 'sha256-tree-v2:{content}'
[[mcp_servers]]
name = 'pinned'
source = 'manifest'
launcher = 'npm'
status = 'pinned'
definition = '{mcp_definition}'
requested = 'fixture-server'
package = 'fixture-server'
version = '1.2.3'
"#
        ),
    )
    .unwrap();

    let agents = workspace.join(".agents");
    let local_skill = agents.join("skills/fixture/SKILL.md");
    fs::create_dir_all(local_skill.parent().unwrap()).unwrap();
    fs::create_dir(agents.join("hooks")).unwrap();
    fs::create_dir(agents.join("rules")).unwrap();
    fs::write(&local_skill, "Local skill v1").unwrap();
    fs::write(workspace.join("AGENTS.md"), "Workspace instructions").unwrap();
    fs::write(agents.join("AGENTS.md"), "Authored instructions").unwrap();
    fs::write(
        agents.join("rules/style.md"),
        "---\nalwaysApply: true\n---\nAlways use the style\n",
    )
    .unwrap();
    fs::write(agents.join("hooks/hooks.json"), br#"{"hooks":{"PreToolUse":[{"matcher":"Read","hooks":[{"type":"command","command":"fixture-hook"}]}]}}"#).unwrap();
    fs::write(
        agents.join("mcp.json"),
        br#"{"mcpServers":{"duplicate":{"command":"authored"}}}"#,
    )
    .unwrap();
    fs::write(home.join("global-packages.json"), json!({"node": "n1", "packages": [
        {"id":"a", "kind":"mcp", "name":"duplicate", "server":{"command":"global"}, "scopes":{"*":true}},
        {"id":"b", "kind":"mcp", "name":"global", "server":{"command":"global"}, "scopes":{"*":true}}
    ]}).to_string()).unwrap();
    fs::write(home.join("mcp-credentials.json"), json!({"credentials": [
        {"id":"test-connection", "label":"Test connection", "kind":"token", "match":"https://fixture.invalid/mcp"}
    ]}).to_string()).unwrap();

    let prepare = || prepare_managed(&definition, &workspace, "review");
    let cold_start = std::time::Instant::now();
    let first = prepare().unwrap();
    let cold = cold_start.elapsed();
    assert!(!first.warm());
    let mut samples = [std::time::Duration::ZERO; 5];
    for sample in &mut samples {
        let start = std::time::Instant::now();
        let warm = prepare().unwrap();
        *sample = start.elapsed();
        assert!(warm.warm());
        assert_eq!(warm.generation(), first.generation());
        assert_eq!(warm.stamp(), first.stamp());
    }
    samples.sort_unstable();
    println!(
        "Managed staging fixture cold {:.3}ms, warm median {:.3}ms",
        cold.as_secs_f64() * 1000.0,
        samples[2].as_secs_f64() * 1000.0
    );
    let component = crate::cli::definition::mode_component("review");
    assert!(!first
        .generation()
        .parent()
        .unwrap()
        .join(format!("{component}.current"))
        .exists());
    let guide = first.instructions().unwrap();
    for expected in [
        "Workspace instructions",
        "Authored instructions",
        "Always use the style",
    ] {
        assert!(guide.contains(expected), "{guide}");
    }
    assert!(first.bundle().join("rules/style.md").is_file());
    let hooks = first.hooks().unwrap();
    assert_eq!(hooks.len(), 1);
    assert_eq!(hooks[0]["event"], "PreToolUse");
    assert_eq!(hooks[0]["matcher"], "Read");
    assert!(Path::new(hooks[0]["working_dir"].as_str().unwrap()).starts_with(first.bundle()));
    let codes: Value = serde_json::from_slice(&first.code_servers().unwrap().unwrap()).unwrap();
    assert_eq!(codes["duplicate"]["command"], "authored");
    assert_eq!(codes["global"]["command"], "global");
    assert_eq!(codes["pinned"]["args"][0], "fixture-server@1.2.3");
    assert_eq!(codes["connected"]["credential"], "test-connection");
    assert_eq!(codes["connected"]["url"], "https://fixture.invalid/mcp");
    assert!(codes.get("hidden").is_none());

    let staged_skill = |stage: &ManagedStaging| stage.bundle().join("skills/fixture/SKILL.md");
    assert_eq!(
        fs::read_to_string(staged_skill(&first)).unwrap(),
        "Local skill v1"
    );
    fs::write(&local_skill, "Local skill v2").unwrap();
    let updated = prepare().unwrap();
    assert_ne!(first.generation(), updated.generation());
    assert_eq!(
        fs::read_to_string(staged_skill(&first)).unwrap(),
        "Local skill v1"
    );
    assert_eq!(
        fs::read_to_string(staged_skill(&updated)).unwrap(),
        "Local skill v2"
    );
    let lease = fs::File::options()
        .read(true)
        .write(true)
        .open(first.generation().with_extension("lease"))
        .unwrap();
    assert!(matches!(
        lease.try_lock(),
        Err(fs::TryLockError::WouldBlock)
    ));

    fs::write(staged_skill(&updated), "tampered").unwrap();
    let rebuilt = prepare().unwrap();
    assert_ne!(rebuilt.generation(), updated.generation());
    assert_eq!(
        fs::read_to_string(staged_skill(&rebuilt)).unwrap(),
        "Local skill v2"
    );
    fs::write(package.join("SKILL.md"), "corrupt pack").unwrap();
    assert!(prepare().is_err());
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
