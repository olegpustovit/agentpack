use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
};

use crate::libraries::{self, Handle};

const OP_LAUNCH: u32 = 7;
const OP_STAGE_COMPANION: u32 = 10;

pub(super) fn run(launch: super::Invocation) -> Result<ExitCode, String> {
    if launch.proxy {
        return Err("--proxy requires claude".into());
    }
    let (definition, workspace, mode) = launch.frozen_roots()?;
    let mut library = libraries::load_pinned("harness_omp")?.allocate()?;
    let prepared = prepare(
        &mut library,
        &definition,
        &workspace,
        mode,
        launch.strict_external,
    )?;
    if launch.debug {
        eprintln!(
            "agentpack: target=omp mode={mode} definition={} workspace={} fast-sync={}",
            definition.display(),
            workspace.display(),
            prepared.warm,
        );
    }
    let overlay = libraries::agentpack_home()
        .map(|home| home.join("omp/settings.yml"))
        .filter(|file| file.metadata().is_ok())
        .unwrap_or_default();
    let bundle = prepared.root.join("omp");
    let mut fields = vec![
        b"terminal".as_slice(),
        bundle.as_os_str().as_encoded_bytes(),
        overlay.as_os_str().as_encoded_bytes(),
        if launch.yolo { b"true" } else { b"false" },
    ];
    fields.extend(launch.arguments.iter().map(|arg| arg.as_encoded_bytes()));
    let (status, [plan]) = library.invoke(OP_LAUNCH, &fields, 1 << 20)?;
    let arguments = plan
        .strip_prefix(b"plan\0")
        .filter(|_| status == ap_abi::ERR_OK)
        .ok_or("invalid OMP terminal plan")?;
    let mut command = super::process::command("OMP", "OMP_PATH", "omp", &workspace)?;
    let _signals = super::process::Signals::install()?;
    let child = command
        .args(super::process::arguments(arguments))
        .spawn()
        .map_err(|error| format!("start OMP: {error}"))?;
    let status = super::presence::wait(child, &workspace, "omp")?;
    drop(prepared);
    Ok(ExitCode::from(status.code().unwrap_or(-1) as u8))
}

pub(super) fn prepare(
    library: &mut Handle,
    definition: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
) -> Result<crate::pm::frozen::Prepared, String> {
    let inherited = config_inputs(workspace)?;
    crate::pm::frozen::prepare_omp(
        definition,
        workspace,
        mode,
        strict_external,
        &inherited,
        |root| write_companions(library, root),
    )
}

pub(super) fn write_companions(library: &mut Handle, root: &Path) -> Result<(), String> {
    let mut files = vec![
        (".claude-plugin/plugin.json", b"manifest".as_slice(), 0o644),
        (".omp-plugin/plugin.json", b"manifest".as_slice(), 0o644),
    ];
    if !super::keep_attribution() {
        files.push(("rules/agentpack-guidance.md", b"attribution", 0o644));
    }
    super::write_companions(library, OP_STAGE_COMPANION, root, &files)
}

pub(super) fn config_inputs(workspace: &Path) -> Result<Vec<PathBuf>, String> {
    let home = env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or("cannot find the user home")?;
    let config = env::var_os("PI_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .unwrap_or_else(|| ".omp".into());
    let mut root = home.join(
        Path::new(&config)
            .strip_prefix("/")
            .unwrap_or(Path::new(&config)),
    );
    let profile = env::var_os("OMP_PROFILE")
        .or_else(|| env::var_os("PI_PROFILE"))
        .unwrap_or_default();
    if !profile.is_empty() && Path::new(&profile).file_name() == Some(&profile) {
        root = root.join("profiles").join(&profile);
    }
    let mut roots = vec![root.join("agent")];
    if profile.is_empty() {
        if let Some(dir) = env::var_os("PI_CODING_AGENT_DIR").filter(|dir| !dir.is_empty()) {
            roots.push(workspace.join(dir));
        }
    }
    roots.extend([
        home.join(".claude"),
        home.join(".codex"),
        home.join(".agents"),
    ]);
    for dir in workspace.ancestors() {
        roots.push(dir.join(".omp"));
        if dir.join(".git").exists() || dir == home {
            break;
        }
    }
    let mut files = Vec::new();
    for root in roots {
        files.extend(
            [
                "config.yml",
                "config.yaml",
                "settings.json",
                "models.yml",
                "models.yaml",
                "mcp.json",
                ".mcp.json",
                "lsp.json",
                ".lsp.json",
                "AGENTS.md",
                "RULES.md",
                "SYSTEM.md",
                "SYSTEM_TEMPLATE.md",
                "APPEND_SYSTEM.md",
                "skills",
                "agents",
                "commands",
                "rules",
                "hooks",
                "extensions",
                "tools",
                "prompts",
                "instructions",
            ]
            .map(|name| root.join(name)),
        );
    }
    if let Some(configs) = env::var_os("PI_CONFIG_FILES").filter(|value| !value.is_empty()) {
        files.extend(env::split_paths(&configs).map(|path| workspace.join(path)));
    }
    Ok(files)
}
