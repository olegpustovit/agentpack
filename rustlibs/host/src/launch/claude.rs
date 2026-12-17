use std::{
    env,
    ffi::OsString,
    fs,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

const OP_TERMINAL_PLAN: u32 = 4;
const OP_FROZEN_COMPANIONS: u32 = 12;

pub(super) fn run(launch: super::Invocation) -> Result<ExitCode, String> {
    if launch.proxy {
        return Err("Claude proxy is unavailable in the Rust host".into());
    }
    if launch.mode.as_deref().is_some_and(|mode| mode != "default") {
        return Err("frozen staging requires the default mode".into());
    }
    if launch
        .environment
        .as_ref()
        .is_some_and(|value| !value.is_empty())
    {
        return Err("named environments are unavailable in the Rust launcher".into());
    }
    let (definition, workspace) = roots(launch.project_root, launch.definition, launch.workspace)?;
    if definition != workspace {
        return Err(
            "frozen staging requires the definition and workspace to share a directory".into(),
        );
    }
    if launch.strict_external && definition.join("contract.json").symlink_metadata().is_ok() {
        return Err("frozen staging cannot check environment contracts".into());
    }
    let mut library = crate::libraries::load_pinned("harness_claude")?.allocate()?;
    let keep_attribution = matches!(
        env::var("AGENTPACK_KEEP_ATTRIBUTION")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes"
    );
    let (status, [companions]) = library.invoke(
        OP_FROZEN_COMPANIONS,
        &[if keep_attribution { b"true" } else { b"false" }],
        4096,
    )?;
    if status != ap_abi::ERR_OK {
        return Err(format!("Claude staging companions failed: status {status}"));
    }
    let prepared = crate::pm::frozen::prepare_claude(&definition, &companions)?;
    if launch.debug {
        eprintln!(
            "agentpack: target=claude mode=default definition={} workspace={} fast-sync={}",
            definition.display(),
            workspace.display(),
            prepared.warm
        );
    }
    let bundle = prepared.root.join("plugins/agentpack-bundle");
    let settings = crate::pm::frozen::claude_settings(&bundle)?;
    let mut args = vec![
        if launch.yolo {
            b"true".as_slice()
        } else {
            b"false"
        },
        b"1",
        bundle.as_os_str().as_encoded_bytes(),
    ];
    args.extend(launch.arguments.iter().map(|arg| arg.as_encoded_bytes()));
    let (status, [plan]) = library.invoke(OP_TERMINAL_PLAN, &args, 1 << 20)?;
    if status != ap_abi::ERR_OK {
        return Err(format!("Claude terminal plan failed: status {status}"));
    }
    let Some(arguments) = plan.strip_prefix(b"plan\0--settings\0\0") else {
        return Err("invalid Claude terminal plan".into());
    };
    let executable = env::var_os("CLAUDE_CODE_PATH")
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| OsString::from("claude"));
    let executable = Path::new(&executable);
    let executable = if executable.components().count() > 1 {
        executable
            .canonicalize()
            .map_err(|error| format!("resolve Claude executable: {error}"))?
    } else {
        executable.to_owned()
    };
    let _signals = super::process::Signals::install()?;
    let child = Command::new(executable)
        .arg("--settings")
        .arg(settings)
        .args(
            arguments
                .split(|byte| *byte == 0)
                .map(|arg| OsString::from_vec(arg.to_vec())),
        )
        .current_dir(&workspace)
        .env("PWD", &workspace)
        .env_remove("AGENTPACK_SESSION_WORKER")
        .env_remove("AGENTPACK_SESSION_ID")
        .spawn()
        .map_err(|error| format!("start Claude: {error}"))?;
    let status = super::presence::wait(child, &workspace)?;
    drop(prepared);
    Ok(ExitCode::from(status.code().unwrap_or(-1) as u8))
}

fn roots(
    project: Option<OsString>,
    definition: Option<OsString>,
    workspace: Option<OsString>,
) -> Result<(PathBuf, PathBuf), String> {
    let workspace_hint = workspace.as_deref().or(project.as_deref());
    let workspace = match workspace_hint {
        Some(value) => fs::canonicalize(Path::new(value)),
        None => env::current_dir(),
    }
    .map_err(|error| format!("resolve workspace: {error}"))?;
    let definition = if let Some(value) = definition.as_deref().or(project.as_deref()) {
        fs::canonicalize(Path::new(value))
            .map_err(|error| format!("resolve project definition: {error}"))?
    } else {
        let mut found = None;
        for path in workspace.ancestors() {
            if path.join("pack.lock").symlink_metadata().is_ok()
                || path.join("agentpack.toml").symlink_metadata().is_ok()
            {
                found = Some(path);
                break;
            }
            if path.join(".git").symlink_metadata().is_ok() {
                break;
            }
        }
        found.unwrap_or(workspace.as_path()).to_owned()
    };
    if !workspace.is_dir() || !definition.is_dir() {
        return Err("project and workspace must be directories".into());
    }
    Ok((definition, workspace))
}
