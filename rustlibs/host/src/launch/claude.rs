use std::{env, process::ExitCode};

const OP_TERMINAL_PLAN: u32 = 4;
const OP_FROZEN_COMPANIONS: u32 = 12;

pub(super) fn run(launch: super::Invocation) -> Result<ExitCode, String> {
    if launch.proxy {
        return Err("Claude proxy is unavailable in the Rust host".into());
    }
    let (definition, workspace) = launch.frozen_roots()?;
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
    let prepared =
        crate::pm::frozen::prepare_claude(&definition, launch.strict_external, &companions)?;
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
    let mut command = super::process::command("Claude", "CLAUDE_CODE_PATH", "claude", &workspace)?;
    let _signals = super::process::Signals::install()?;
    let child = command
        .arg("--settings")
        .arg(settings)
        .args(super::process::arguments(arguments))
        .spawn()
        .map_err(|error| format!("start Claude: {error}"))?;
    let status = super::presence::wait(child, &workspace, "claude")?;
    drop(prepared);
    Ok(ExitCode::from(status.code().unwrap_or(-1) as u8))
}
