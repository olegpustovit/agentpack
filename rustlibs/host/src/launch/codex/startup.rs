use super::*;
use sha2::{Digest, Sha256};
use std::{env, ffi::CStr, hint::black_box, time::Instant};

#[test]
#[ignore = "requires isolated Linux ARM64 benchmark directories and candidate library files"]
fn benchmark_startup() {
    assert_eq!(std::env::consts::ARCH, "aarch64");
    let sandbox =
        PathBuf::from(env::var_os("AGENTPACK_BENCH_SANDBOX").expect("isolated benchmark sandbox"))
            .canonicalize()
            .unwrap();
    let user = unsafe { libc::getpwuid(rustix::process::geteuid().as_raw()) };
    assert!(!user.is_null(), "benchmark account is missing");
    let real = unsafe { CStr::from_ptr((*user).pw_dir) };
    assert!(!sandbox.starts_with(Path::new(real.to_str().unwrap())));
    let directory = |variable: &str| {
        let root = PathBuf::from(env::var_os(variable).expect("isolated benchmark directory"))
            .canonicalize()
            .unwrap();
        assert!(
            root.starts_with(&sandbox) && root != sandbox,
            "{variable} must be in the benchmark sandbox"
        );
        root
    };
    let project = directory("HOME");
    let ap_home = directory("AGENTPACK_HOME");
    for key in [
        "AGENTPACK_STAGING_ROOT",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "CURSOR_CONFIG_DIR",
        "GROK_HOME",
        "OPENCODE_CONFIG_DIR",
        "GEMINI_CLI_HOME",
        "PI_CONFIG_DIR",
        "XDG_CONFIG_HOME",
    ] {
        directory(key);
    }
    let native = project.join(".codex");
    fs::create_dir_all(&native).unwrap();
    let history = project.join(".claude/projects");
    fs::create_dir_all(&history).unwrap();
    fs::File::create(history.join("history.jsonl"))
        .unwrap()
        .set_len(32 << 20)
        .unwrap();
    fs::write(
        project.join("agentpack.toml"),
        b"name = 'fixture'\nversion = '0.0.1'\n\n[dependencies]\n",
    )
    .unwrap();
    fs::write(project.join("pack.lock"), b"lockfile_version = 2\n").unwrap();
    let mut pm = pin(&ap_home, "pm", "AGENTPACK_RUST_PM");
    pm["pins"] =
        serde_json::json!({"harness_codex":pin(&ap_home, "harness_codex", "AGENTPACK_RUST_CODEX")});
    fs::write(ap_home.join("libs.lock"), serde_json::to_vec(&pm).unwrap()).unwrap();
    let mut library = libraries::load_pinned("harness_codex")
        .unwrap()
        .allocate()
        .unwrap();
    let (initial, launch_home) = setup(&project, &project, "default", false, &native, &ap_home, &mut library).unwrap();
    assert!(!initial.warm);
    let state = fs::read_dir(ap_home.join("projects"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let cleanup = launch_home
        .home
        .root
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    drop(launch_home);
    assert_eq!(cleanup.file_name(), state.file_name());
    let inherited =
        [CONFIG, "AGENTS.md", "hooks.json", "skills", "themes"].map(|name| native.join(name));
    let launch_record = state.join("launch-sync-default.codex-57de4cf4.state");
    assert!(
        launch_record.is_file(),
        "missing Codex launch record: {}",
        launch_record.display()
    );
    measure("BenchmarkMaterializationHome", || {
        black_box(
            crate::pm::frozen::provenance::fingerprints_for(
                &ap_home,
                &state,
                &project,
                &project,
                &initial.root,
                "default",
                "codex",
                &inherited,
            )
            .unwrap(),
        );
    });
    measure("BenchmarkCodexSetup/warm", || {
        let (prepared, home) = setup(&project, &project, "default", false, &native, &ap_home, &mut library).unwrap();
        assert!(prepared.warm);
        assert_eq!(prepared.root, initial.root);
        black_box(home);
    });
    measure_with_setup(
        "BenchmarkCodexSetup/cold",
        || fs::remove_file(&launch_record).unwrap(),
        || {
            let (prepared, home) = setup(&project, &project, "default", false, &native, &ap_home, &mut library).unwrap();
            assert!(!prepared.warm);
            black_box(home);
        },
    );
    fs::remove_dir_all(cleanup).unwrap();
}

fn pin(home: &Path, name: &str, variable: &str) -> serde_json::Value {
    let source = env::var_os(variable).expect("candidate library file");
    let bytes = fs::read(source).unwrap();
    let sha: String = Sha256::digest(&bytes)
        .into_iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let directory = home
        .join("agentpack-libs")
        .join(name)
        .join("bench")
        .join(&sha);
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join(format!("libap_{name}.so")), bytes).unwrap();
    serde_json::json!({"abi_major": ap_abi::ABI_MAJOR, "libraries": [{"name":name,"version":"bench","sha256":{"linux/arm64":sha}}]})
}

fn measure(name: &str, action: impl FnMut()) {
    measure_with_setup(name, || (), action);
}

fn measure_with_setup(name: &str, mut before: impl FnMut(), mut action: impl FnMut()) {
    let mut samples = [0; 5];
    for sample in &mut samples {
        for _ in 0..40 {
            before();
            let start = Instant::now();
            action();
            *sample += start.elapsed().as_nanos();
        }
        *sample /= 40;
    }
    let mut sorted = samples;
    sorted.sort_unstable();
    println!("{name} {} ns/op median, {samples:?}", sorted[2]);
}
