use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

#[cfg(unix)]
use rustix::fs::{renameat_with, RenameFlags, CWD};

use crate::libraries::{self, Handle};

const OP_LAUNCH: u32 = 8;
const OP_STAGE_COMPANION: u32 = 11;
const OP_STAGE_MCP: u32 = 12;
const OP_STAGE_REMOTE_MCP: u32 = 13;
const OP_STAGE_RULE: u32 = 15;
const WORKSPACE_BUNDLE: &str = ".agents/plugins/agentpack-bundle";
const MARKER: &str = ".agentpack-overlay";
const MANIFEST: &str = "agy-overlay.manifest";

pub(super) fn run(launch: super::Invocation) -> Result<ExitCode, String> {
    if launch.proxy {
        return Err("--proxy requires claude".into());
    }
    let (definition, workspace, mode) = launch.frozen_roots()?;
    let mut library = libraries::load_pinned("harness_agy")?.allocate()?;
    let prepared = prepare(
        &mut library,
        &definition,
        &workspace,
        mode,
        launch.strict_external,
    )?;
    if launch.debug {
        eprintln!(
            "agentpack: target=agy mode={mode} definition={} workspace={} fast-sync={}",
            definition.display(),
            workspace.display(),
            prepared.warm,
        );
    }
    let mut fields = vec![
        b"terminal".as_slice(),
        if launch.yolo { b"yolo" } else { b"normal" },
        workspace.as_os_str().as_encoded_bytes(),
    ];
    fields.extend(launch.arguments.iter().map(|arg| arg.as_encoded_bytes()));
    let (status, [plan]) = library.invoke(OP_LAUNCH, &fields, 1 << 20)?;
    let arguments = plan
        .strip_prefix(b"plan\0")
        .filter(|_| status == ap_abi::ERR_OK)
        .ok_or("invalid Antigravity terminal plan")?;
    let mut command = super::process::command("Antigravity", "AGY_PATH", "agy", &workspace)?;
    let _signals = super::process::Signals::install()?;
    let child = command
        .args(super::process::arguments(arguments))
        .spawn()
        .map_err(|error| format!("start Antigravity: {error}"))?;
    let status = super::presence::wait(child, &workspace, "agy")?;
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
    if strict_external {
        return Err("agy workspace overlay refused under --strict-external".into());
    }
    let home = super::user_home()?;
    let inherited = config_inputs(&home);
    let overlay = workspace.join(WORKSPACE_BUNDLE);
    crate::pm::frozen::prepare_agy(
        definition,
        workspace,
        mode,
        strict_external,
        &inherited,
        |bundle, state| verify_overlay(bundle, &overlay, state),
        |bundle, state, mcp| {
            write_companions(library, bundle)?;
            if let Some(mcp) = mcp {
                stage_mcp(library, bundle, mcp)?;
            }
            Overlay::install(bundle, &overlay, workspace, state)
        },
        Overlay::commit,
    )
}

pub(super) fn config_inputs(home: &Path) -> [PathBuf; 2] {
    [home.join(".gemini/settings.json"), home.join(".gemini/GEMINI.md")]
}

pub(crate) fn render_rule(
    library: &mut Handle,
    rule: &super::staging::rule::Rule<'_>,
) -> Result<String, String> {
    use super::staging::rule::scalar;
    let description = scalar(&rule.description);
    let globs = (!rule.globs.is_empty()).then(|| scalar(&rule.globs.join(",")));
    let (status, [data]) = library.invoke(
        OP_STAGE_RULE,
        &[
            if rule.always { b"1" } else { b"0" },
            description.as_bytes(),
            globs.as_deref().unwrap_or_default().as_bytes(),
            rule.body.as_bytes(),
        ],
        (16 << 20) + 128,
    )?;
    let rule = data
        .strip_prefix(b"plan\0")
        .filter(|_| status == ap_abi::ERR_OK)
        .ok_or("pinned Antigravity library could not stage a rule")?;
    std::str::from_utf8(rule).map(str::to_owned).map_err(|_| "invalid Antigravity rule output".into())
}

pub(super) fn stage_mcp(
    library: &mut Handle,
    bundle: &Path,
    mcp: &serde_json::Value,
) -> Result<(), String> {
    let Some(projection) = project_mcp(library, mcp, |name, fields| {
        eprintln!("warning: {}", super::mcp::omission_warning("Antigravity", name, fields));
    })? else {
        return Ok(());
    };
    super::files::write_private(&bundle.join("mcp_config.json"), &projection.config)?;
    let stage = bundle.parent().and_then(Path::parent).ok_or("missing Antigravity staging generation")?;
    super::mcp::write_code_servers(&stage.join("plugins/agentpack-bundle"), "agy", projection.code, mcp)
}

pub(crate) struct McpProjection<'a> {
    pub(crate) config: Vec<u8>,
    code: std::collections::BTreeMap<&'a String, super::mcp::CodeServer>,
}

pub(crate) fn project_mcp<'a>(
    library: &mut Handle,
    mcp: &'a serde_json::Value,
    mut omit: impl FnMut(&'a str, &[&'static str]),
) -> Result<Option<McpProjection<'a>>, String> {
    let Some(entries) = mcp.get("servers").and_then(serde_json::Value::as_object) else {
        return Ok(None);
    };
    if entries.is_empty() {
        return Ok(None);
    }
    use serde_json::json;
    let any_remote = entries.values().any(|server| server["url"].is_string());
    let mut tokens = Vec::new();
    let mut code = std::collections::BTreeMap::new();
    for (name, server) in entries {
        let disabled = super::mcp::disabled(mcp, name, server);
        let mut fields = [None, None, None, disabled.map(|disabled| json!(disabled)), None, None, None, None];
        let [args, command, cwd, _, env, headers, auth, url] = &mut fields;
        let code_server = if let Some(remote) = super::mcp::RemoteServer::parse(name, server)? {
            *headers = (!remote.headers.is_empty()).then(|| json!(remote.headers));
            if let Some(oauth) = &remote.oauth {
                if !oauth.client_id.is_empty() {
                    let mut client = json!({"clientId": oauth.client_id});
                    if !oauth.client_secret.is_empty() {
                        client["clientSecret"] = oauth.client_secret.as_str().into();
                    }
                    *auth = Some(client);
                }
                let fields: Vec<_> = [
                    (oauth.scopes.as_ref().is_some_and(|scopes| !scopes.is_empty()), "OAuth scopes"),
                    (oauth.callback_port != 0, "an OAuth callback port"),
                    (!oauth.metadata_url.is_empty(), "an OAuth metadata URL"),
                ].into_iter().filter_map(|(set, field)| set.then_some(field)).collect();
                if !fields.is_empty() {
                    omit(name, &fields);
                }
            }
            *url = Some(json!(remote.url));
            remote.code()
        } else {
            let local = super::mcp::local_server(name, server)?;
            *args = (!local.args.is_empty()).then(|| json!(local.args));
            *command = Some(json!(local.command));
            *cwd = local.cwd.as_ref().map(|cwd| json!(cwd));
            *env = (!local.env.is_empty()).then(|| json!(local.env));
            Some(local.into())
        };
        let len = if any_remote { fields.len() } else { 5 };
        for value in std::iter::once(Some(json!(name))).chain(fields.into_iter().take(len)) {
            let token = value.as_ref().map(serde_json::to_string_pretty).transpose()
                .map_err(|_| "encode Antigravity MCP config")?.unwrap_or_default();
            tokens.push(crate::pm::go_json_escapes(&token));
        }
        if disabled != Some(true) {
            code.extend(code_server.map(|server| (name, server)));
        }
    }
    let input = tokens.iter().map(|token| token.as_bytes()).collect::<Vec<_>>();
    let op = if any_remote { OP_STAGE_REMOTE_MCP } else { OP_STAGE_MCP };
    let (status, [data]) = library.invoke(op, &input, 1 << 20)?;
    let data = data.strip_prefix(b"plan\0").filter(|_| status == ap_abi::ERR_OK)
        .ok_or("invalid Antigravity MCP staging response")?;
    Ok(Some(McpProjection { config: data.to_vec(), code }))
}

pub(super) fn write_companions(library: &mut Handle, root: &Path) -> Result<(), String> {
    let mut files = vec![
        ("plugin.json", b"manifest".as_slice(), 0o644),
        ("agents/agentpack-code-mode.md", b"agent".as_slice(), 0o644),
    ];
    if !super::keep_attribution() {
        files.push(("rules/agentpack-no-attribution.md", b"attribution", 0o644));
    }
    super::write_companions(library, OP_STAGE_COMPANION, root, &files)
}

fn verify_overlay(bundle: &Path, overlay: &Path, state: &Path) -> Result<bool, String> {
    let Some(record) = read_optional(&state.join(MANIFEST))? else {
        return Ok(overlay.symlink_metadata().is_ok());
    };
    if record != overlay_record(overlay) {
        return Ok(false);
    }
    Ok(read_optional(&overlay.join(MARKER))?.as_deref()
        == Some(bundle.as_os_str().as_encoded_bytes()))
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let error = |err| format!("read {}: {err}", path.display());
    match path.symlink_metadata() {
        Ok(info) if info.is_file() && info.len() <= 65536 => {
            fs::read(path).map(Some).map_err(error)
        }
        Ok(_) => Err(format!("invalid overlay file {}", path.display())),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(error(err)),
    }
}

fn overlay_record(overlay: &Path) -> Vec<u8> {
    let mut record = overlay.as_os_str().as_encoded_bytes().to_vec();
    record.push(b'\n');
    record
}

struct Overlay {
    replacement: Option<Replacement>,
    record: PathBuf,
}

struct Replacement {
    _scratch: tempfile::TempDir,
    backup: PathBuf,
    overlay: PathBuf,
    previous: bool,
    committed: bool,
}

impl Drop for Replacement {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        #[cfg(unix)]
        let result = if self.previous {
            renameat_with(CWD, &self.backup, CWD, &self.overlay, RenameFlags::EXCHANGE)
        } else {
            renameat_with(
                CWD,
                &self.overlay,
                CWD,
                &self.backup,
                RenameFlags::NOREPLACE,
            )
        };
        #[cfg(windows)]
        let result = {
            use crate::platform::staging::rename;
            rename(&self.overlay, &self.backup, false).and_then(|()| {
                if self.previous {
                    rename(&self._scratch.path().join("previous"), &self.overlay, false)?;
                }
                Ok(())
            })
        };
        if result.is_err() {
            self._scratch.disable_cleanup(true);
            crate::state::obs::command_failure(&["agy".into()]);
        }
    }
}

impl Overlay {
    fn install(
        bundle: &Path,
        overlay: &Path,
        workspace: &Path,
        state: &Path,
    ) -> Result<Self, String> {
        let record = state.join(MANIFEST);
        let previous = match overlay.symlink_metadata() {
            Ok(info) => {
                let owned = info.is_symlink()
                    || info.is_dir()
                        && (overlay.join(MARKER).symlink_metadata().is_ok()
                            || read_optional(&record)?.as_deref()
                                == Some(&overlay_record(overlay))
                                && read_optional(&overlay.join("plugin.json"))?
                                    .and_then(|data| {
                                        serde_json::from_slice::<serde_json::Value>(&data).ok()
                                    })
                                    .is_some_and(|plugin| plugin["name"] == "agentpack-bundle"));
                if !owned {
                    eprintln!("agentpack: {WORKSPACE_BUNDLE} is not agentpack's, so Antigravity will not get pack content; move it and launch again");
                    return Ok(Self {
                        replacement: None,
                        record,
                    });
                }
                true
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(format!("inspect Antigravity workspace overlay: {error}")),
        };
        let scratch = tempfile::Builder::new()
            .prefix(".agentpack-bundle-")
            .tempdir_in(workspace)
            .map_err(|error| format!("create Antigravity overlay scratch: {error}"))?;
        #[cfg(windows)]
        let mut scratch = scratch;
        let backup = scratch.path().join("bundle");
        super::files::create_private_directory(&backup)
            .map_err(|error| format!("prepare Antigravity overlay: {error}"))?;
        super::copy_seed(
            bundle,
            &backup,
            &fs::read_dir(bundle)
                .and_then(|entries| {
                    entries
                        .map(|entry| entry.map(|entry| entry.file_name()))
                        .collect::<io::Result<Vec<_>>>()
                })
                .map_err(|error| format!("read Antigravity bundle: {error}"))?,
        )?;
        fs::write(backup.join(MARKER), bundle.as_os_str().as_encoded_bytes())
            .and_then(|()| fs::write(backup.join(".gitignore"), b"*\n"))
            .and_then(|()| fs::create_dir_all(overlay.parent().unwrap()))
            .map_err(|error| format!("prepare Antigravity overlay: {error}"))?;
        #[cfg(unix)]
        {
            let flags = if previous { RenameFlags::EXCHANGE } else { RenameFlags::NOREPLACE };
            renameat_with(CWD, &backup, CWD, overlay, flags)
                .map_err(|error| format!("install Antigravity workspace overlay: {error}"))?;
        }
        #[cfg(windows)]
        {
            use crate::platform::staging::rename;
            let old = scratch.path().join("previous");
            if previous {
                rename(overlay, &old, false)
                    .map_err(|error| format!("move previous Antigravity overlay: {error}"))?;
            }
            if let Err(error) = rename(&backup, overlay, false) {
                if previous && rename(&old, overlay, false).is_err() {
                    scratch.disable_cleanup(true);
                    return Err(format!("install Antigravity workspace overlay: {error}; previous overlay retained at {}", old.display()));
                }
                return Err(format!("install Antigravity workspace overlay: {error}"));
            }
        }
        Ok(Self {
            replacement: Some(Replacement {
                _scratch: scratch,
                backup,
                overlay: overlay.to_owned(),
                previous,
                committed: false,
            }),
            record,
        })
    }

    fn commit(mut self) -> Result<(), String> {
        let result = if let Some(replacement) = &mut self.replacement {
            replacement.committed = true;
            tempfile::NamedTempFile::new_in(self.record.parent().unwrap()).and_then(|mut file| {
                file.write_all(&overlay_record(&replacement.overlay))?;
                file.persist(&self.record)
                    .map(|_| ())
                    .map_err(|error| error.error)
            })
        } else {
            match fs::remove_file(&self.record) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            }
        };
        result.map_err(|error| format!("record Antigravity workspace overlay: {error}"))
    }
}
