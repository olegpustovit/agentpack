use super::{document, fsops, Manifest, ModeDefinition};
#[cfg(unix)]
use rustix::fs::{openat, Mode, OFlags, CWD};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, File, FileType, Metadata};
use std::io::{self, Read};
#[cfg(unix)]
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};

const MISSING: &str = "__missing__";
const LAYOUT: &str = "7";

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Materialized {
    pub(super) digest: String,
}

pub fn verify_claude(
    home: &Path,
    definition: &Path,
    workspace: &Path,
    stage: &Path,
    mode: &str,
    mode_slug: &str,
    owner: u32,
) -> Result<bool, &'static str> {
    let project_hash = hex(&Sha256::digest(definition.as_os_str().as_encoded_bytes())[..8]);
    let projects = home.join("projects");
    let state = projects.join(project_hash);
    let legacy = || {
        if workspace == definition {
            Ok(false)
        } else {
            Err("external workspace has no materialization record")
        }
    };
    for directory in [&projects, &state] {
        match directory.symlink_metadata() {
            Ok(info) if info.is_dir() && fsops::owned(directory, &info, owner) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return legacy(),
            _ => return Err("unsafe project state directory"),
        }
    }
    let path = state.join(format!("materialized-{mode_slug}-claude.json"));
    let mut file = match fsops::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // Go records full sync, target sync, and launch state separately.
            for name in [
                format!("materialized-{mode_slug}.json"),
                format!("synced-{mode_slug}.json"),
                format!("launch-sync-{mode_slug}.claude-c857d09d.state"),
            ] {
                match state.join(name).symlink_metadata() {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    _ => return Err("Claude target materialization record required"),
                }
            }
            return legacy();
        }
        Err(_) => return Err("cannot open Claude materialization record"),
    };
    if !file
        .metadata()
        .is_ok_and(|info| info.is_file() && fsops::file_owned(&file, &info, owner) && info.len() <= 1024)
    {
        return Err("unsafe Claude materialization record");
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(1025)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read Claude materialization record")?;
    let recorded: Materialized =
        serde_json::from_slice(&bytes).map_err(|_| "invalid Claude materialization record")?;
    if bytes.len() > 1024
        || !recorded.digest.strip_prefix("sha256:").is_some_and(|hex| {
            hex.len() == 64
                && hex
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
    {
        return Err("invalid Claude materialization digest");
    }
    let (_, actual) = go_claude_fingerprints(home, &state, definition, workspace, stage, mode)?;
    if recorded.digest != actual {
        return Err("Claude materialization inputs or generation changed");
    }
    Ok(true)
}

// Go consumes these records when a verified Go generation is republished.
pub(super) fn go_claude_fingerprints(
    home: &Path,
    state: &Path,
    definition: &Path,
    workspace: &Path,
    stage: &Path,
    mode: &str,
) -> Result<(String, String), &'static str> {
    let staged = staged_base(home, state, definition, workspace, stage, mode, "claude")?;
    let staged = hex(&staged.finalize());
    let ambient = ambient(workspace, "claude", &[])
        .map_err(|_| "cannot fingerprint workspace configuration")?;
    let materialized = materialization_digest(&staged, &ambient)?;
    Ok((staged, materialized))
}

pub(crate) fn fingerprints_for(
    home: &Path,
    state: &Path,
    definition: &Path,
    workspace: &Path,
    stage: &Path,
    mode: &str,
    target: &str,
    inherited: &[PathBuf],
) -> Result<(String, String), &'static str> {
    let base = staged_base(home, state, definition, workspace, stage, mode, target)?;
    if target == "opencode" {
        let (native, inherited) = crate::launch::opencode::inputs::fingerprint(workspace)
            .map_err(|_| "cannot fingerprint OpenCode configuration")?;
        let staged = hex(&with_target_input(base, target, &native).finalize());
        let ambient = ambient(workspace, target, &inherited)
            .map_err(|_| "cannot fingerprint workspace configuration")?;
        let materialized = materialization_digest(&staged, &ambient)?;
        return Ok((launch_overlay_digest(staged), materialized));
    }
    let staged = launch_digest(base.clone(), target, inherited)?;
    let (portable_staged, inherited) = match target {
        "codex" => (hex(&base.finalize()), inherited.get(..2).ok_or("missing Codex inputs")?),
        "grok" => (hex(&base.finalize()), inherited),
        "cursor" => (
            target_digest(base, target, inherited.get(2..3).ok_or("missing Cursor inputs")?)?,
            inherited.get(..3).ok_or("missing Cursor inputs")?,
        ),
        _ => (staged.clone(), inherited),
    };
    let ambient = if target == crate::launch::managed::TARGET {
        hex(&Sha256::digest([]))
    } else {
        ambient(workspace, target, inherited)
            .map_err(|_| "cannot fingerprint workspace configuration")?
    };
    let materialized = materialization_digest(&portable_staged, &ambient)?;
    let staged = launch_collision_digest(staged, workspace, target)?;
    Ok((launch_overlay_digest(staged), materialized))
}

pub(crate) fn full_materialization(
    home: &Path,
    state: &Path,
    definition: &Path,
    workspace: &Path,
    stage: &Path,
    mode: &str,
) -> Result<String, &'static str> {
    let base = staged_base(home, state, definition, workspace, stage, mode, "__none__")?;
    let inputs = |target| crate::launch::config_inputs(workspace, target)
        .map_err(|_| "cannot fingerprint harness configuration");
    let cursor = inputs("cursor")?;
    let codex = inputs("codex")?;
    let omp = inputs("omp")?;
    let (opencode_digest, opencode_paths) = crate::launch::opencode::inputs::fingerprint(workspace)
        .map_err(|_| "cannot fingerprint OpenCode configuration")?;
    let cursor_digest = fingerprint_files(&cursor[2..3])
        .map_err(|_| "cannot fingerprint Cursor configuration")?;
    let omp_digest = fingerprint_files(&omp)
        .map_err(|_| "cannot fingerprint OMP configuration")?;
    let base = with_target_input(base, "cursor", &cursor_digest);
    let base = with_target_input(base, "omp", &omp_digest);
    let staged = hex(&with_target_input(base, "opencode", &opencode_digest).finalize());
    let mut inherited = cursor[..3].to_vec();
    inherited.extend_from_slice(&codex[..2]);
    inherited.extend(opencode_paths);
    inherited.extend(inputs("grok")?);
    inherited.extend(inputs("agy")?);
    inherited.extend(omp);
    let ambient = ambient(workspace, "", &inherited)
        .map_err(|_| "cannot fingerprint workspace configuration")?;
    materialization_digest(&staged, &ambient)
}

fn materialization_digest(staged: &str, ambient: &str) -> Result<String, &'static str> {
    let attribution = env_string("AGENTPACK_KEEP_ATTRIBUTION")?;
    let digest = Sha256::digest(format!("{staged}\0ambient\0{ambient}\0attribution\0{attribution}"));
    Ok(format!("sha256:{}", hex(&digest)))
}

pub(super) fn staged_for(
    home: &Path,
    state: &Path,
    definition: &Path,
    workspace: &Path,
    stage: &Path,
    mode: &str,
    target: &str,
    inherited: &[PathBuf],
) -> Result<String, &'static str> {
    let base = staged_base(home, state, definition, workspace, stage, mode, target)?;
    if target == "opencode" {
        let (native, _) = crate::launch::opencode::inputs::fingerprint(workspace)
            .map_err(|_| "cannot fingerprint OpenCode configuration")?;
        return Ok(launch_overlay_digest(hex(&with_target_input(base, target, &native).finalize())));
    }
    let staged = launch_digest(base, target, inherited)?;
    launch_collision_digest(staged, workspace, target).map(launch_overlay_digest)
}

fn launch_collision_digest(staged: String, workspace: &Path, target: &str) -> Result<String, &'static str> {
    use crate::launch::staging::collisions::{Collisions, user_roots};
    if user_roots(target).is_empty() {
        return Ok(staged);
    }
    let native = Collisions::read(workspace, target, &BTreeSet::new())
        .map_err(|_| "cannot fingerprint native artifacts")?;
    if native == Collisions::default() {
        return Ok(staged);
    }
    let mut hash = Sha256::new();
    hash.update(staged);
    hash.update([0]);
    native.update_stamp(&mut hash);
    Ok(hex(&hash.finalize()))
}

fn launch_overlay_digest(staged: String) -> String {
    if std::env::var_os("AGENTPACK_DOT_AGENTS").as_deref() == Some("0".as_ref()) {
        hex(&Sha256::digest(format!("{staged}\0dot-agents=0")))
    } else {
        staged
    }
}

fn launch_digest(base: Sha256, target: &str, inherited: &[PathBuf]) -> Result<String, &'static str> {
    if matches!(target, "omp" | "codex" | "cursor" | "grok") {
        target_digest(base, target, inherited)
    } else {
        Ok(hex(&base.finalize()))
    }
}

fn target_digest(base: Sha256, target: &str, files: &[PathBuf]) -> Result<String, &'static str> {
    let digest = fingerprint_files(files).map_err(|_| "cannot fingerprint harness configuration")?;
    Ok(hex(&with_target_input(base, target, &digest).finalize()))
}

fn with_target_input(mut base: Sha256, target: &str, digest: &str) -> Sha256 {
    base.update(format!("\0{target}\0{digest}"));
    base
}

fn staged_base(
    home: &Path,
    state: &Path,
    definition: &Path,
    workspace: &Path,
    stage: &Path,
    mode: &str,
    target: &str,
) -> Result<Sha256, &'static str> {
    let lock = document(&definition.join("pack.lock")).map_err(|_| "cannot read pack.lock")?;
    let manifest =
        document(&definition.join("agentpack.toml")).map_err(|_| "cannot read agentpack.toml")?;
    let mode_input = mode_input(definition, manifest.as_deref(), mode)?;
    let mut context = Sha256::new();
    context.update(format!("staging_layout_version\0{LAYOUT}"));
    for (name, path) in [
        ("mcp_credentials", home.join("mcp-credentials.json")),
        ("mcp_logins", state.join("mcp-logins.json")),
        ("mcp_plugin_logins", state.join("mcp-plugin-logins.json")),
    ] {
        context.update(name);
        context.update(b"\0");
        match regular(&path, false) {
            Ok(mut file) => {
                hash_file(&mut file, &mut context).map_err(|_| "cannot read MCP staging inputs")?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => context.update(MISSING),
            Err(_) => return Err("unsafe MCP staging input"),
        }
    }
    if let Some(digest) = crate::launch::global::load(home, workspace).digest {
        context.update(format!("\0global\0{digest}"));
    }
    let staging_root = env_string("AGENTPACK_STAGING_ROOT")?;
    let generation = stage.to_str().ok_or("non-UTF-8 staging generation")?;
    let workspace_path = workspace.to_str().ok_or("non-UTF-8 workspace")?;
    context.update(format!("staging_root\0{staging_root}\0staging_generation\0{generation}\0mode\0{mode_input}\0target\0{target}\0workspace\0{workspace_path}"));
    let digest = |bytes: Option<&[u8]>| {
        bytes.map_or_else(
            || MISSING.into(),
            |bytes| format!("sha256:{}", hex(&Sha256::digest(bytes))),
        )
    };
    if target == crate::launch::managed::TARGET {
        let guidance = document(&workspace.join("AGENTS.md"))
            .map_err(|_| "cannot fingerprint workspace instructions")?;
        context.update(digest(guidance.as_deref()));
    }
    let dot = dot_agents(&workspace.join(".agents")).map_err(|_| "cannot fingerprint .agents")?;
    let mut staged = Sha256::new();
    staged.update(format!(
        "lock\0{}\0manifest\0{}\0dot_agents\0{dot}\0context\0{}",
        digest(lock.as_deref()),
        digest(manifest.as_deref()),
        hex(&context.finalize())
    ));
    Ok(staged)
}

fn env_string(name: &str) -> Result<String, &'static str> {
    std::env::var_os(name)
        .unwrap_or_default()
        .into_string()
        .map_err(|_| "non-UTF-8 staging environment")
}

pub(crate) fn mode_input(
    definition: &Path,
    manifest: Option<&[u8]>,
    mode: &str,
) -> Result<String, &'static str> {
    let selected = if let Some(raw) = manifest {
        let name = definition
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("invalid definition path")?;
        let text = std::str::from_utf8(raw).map_err(|_| "invalid manifest encoding")?;
        let value = crate::cli::definition::document::decode_manifest(text, name)
            .map_err(|_| "unsupported manifest provenance")?;
        let mut manifest: Manifest =
            serde_json::from_value(value).map_err(|_| "invalid manifest provenance")?;
        manifest.modes.remove(mode)
    } else {
        None
    };
    let ModeDefinition {
        base,
        enable,
        disable,
    } = match selected {
        Some(selected) => selected,
        None if mode == "default" => ModeDefinition {
            base: "all".into(),
            enable: vec![],
            disable: vec![],
        },
        None => return Err("unknown materialization mode"),
    };
    fn selectors(mut values: Vec<String>) -> io::Result<String> {
        values.sort_unstable();
        values.dedup();
        Ok(values
            .iter()
            .map(|value| go_quote(value.as_ref()))
            .collect::<io::Result<Vec<_>>>()?
            .join(" "))
    }
    let enable = selectors(enable).map_err(|_| "unsupported mode selector")?;
    let disable = selectors(disable).map_err(|_| "unsupported mode selector")?;
    Ok(format!(
        "mode={mode}\nbase={base}\nenable=[{enable}]\ndisable=[{disable}]\n"
    ))
}

pub(super) fn dot_agents_files(root: &Path) -> io::Result<Vec<(PathBuf, u64)>> {
    fn collect(root: &Path, path: &Path, files: &mut Vec<(PathBuf, u64)>) -> io::Result<()> {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let path = entry.path();
            let info = entry.metadata()?;
            if path == root.join("plugins/agentpack-bundle") {
                continue;
            }
            if info.is_dir() {
                if path.parent() != Some(root)
                    || !entry
                        .file_name()
                        .as_encoded_bytes()
                        .starts_with(b".agentpack-bundle-")
                {
                    collect(root, &path, files)?;
                }
            } else if info.is_file() {
                files.push((path, info.len()));
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    match root.symlink_metadata() {
        Ok(info) if info.is_dir() => collect(root, root, &mut files)?,
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    // Go sorts complete native path strings, rather than walking component order.
    files.sort_unstable_by(|(left, _), (right, _)| left.as_os_str().cmp(right.as_os_str()));
    Ok(files)
}

pub(super) fn dot_agents(root: &Path) -> io::Result<String> {
    dot_agents_digest(root, &dot_agents_files(root)?)
}

pub(super) fn dot_agents_digest(root: &Path, files: &[(PathBuf, u64)]) -> io::Result<String> {
    if files.is_empty() {
        return Ok(hex(b"__dot_agents_absent__"));
    }
    let mut hash = Sha256::new();
    for (path, size) in files {
        hash.update(
            path.strip_prefix(root)
                .unwrap()
                .as_os_str()
                .as_encoded_bytes(),
        );
        hash.update(b"\0");
        hash.update(size.to_le_bytes());
        hash_file(&mut regular(path, true)?, &mut hash)?;
    }
    Ok(hex(&hash.finalize()))
}

fn ambient(workspace: &Path, target: &str, inherited: &[PathBuf]) -> io::Result<String> {
    let (home, mut roots) = workspace_config(workspace)?;
    if matches!(target, "" | "claude") {
        roots.extend([
            home.join(".claude.json"),
            home.join(".claude/settings.json"),
        ]);
    }
    roots.extend_from_slice(inherited);
    fingerprint_files(&roots)
}

pub(crate) fn preflight_inherited(workspace: &Path, target: &str) -> Result<Vec<PathBuf>, String> {
    Ok(match target {
        "claude" => {
            let home = crate::launch::user_home()?;
            vec![home.join(".claude.json"), home.join(".claude/settings.json")]
        }
        "opencode" => crate::launch::opencode::inputs::fingerprint(workspace)?.1,
        _ => {
            let mut paths = crate::launch::config_inputs(workspace, target)?;
            match target {
                "codex" => paths.truncate(2),
                "cursor" => paths.truncate(3),
                _ => {}
            }
            paths
        }
    })
}

pub(crate) fn preflight_workspace(workspace: &Path, inherited: &[PathBuf]) -> Result<String, String> {
    let (_, mut roots) = workspace_config(workspace).map_err(|error| error.to_string())?;
    roots.extend([workspace.join(".codex/skills"), workspace.join(".opencode/skills")]);
    roots.extend_from_slice(inherited);
    fingerprint_files(&roots).map_err(|error| error.to_string())
}

fn workspace_config(workspace: &Path) -> io::Result<(PathBuf, Vec<PathBuf>)> {
    let home = PathBuf::from(
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .filter(|value| !value.is_empty())
            .ok_or_else(unsupported_path)?,
    );
    let mut roots = vec![
        workspace.join("AGENTS.md"),
        workspace.join("CLAUDE.md"),
        home.join(".claude/skills"),
        home.join(".grok/skills"),
    ];
    roots.extend([
        "agents", "claude", "codex", "commands", "hooks", "rules", "skills", "mcp.json", "AGENTS.md", "CLAUDE.md",
    ].map(|name| workspace.join(".agents").join(name)));
    for directory in [".claude", ".cursor"] {
        for name in [
            "settings.json",
            "settings.local.json",
            "cli-config.json",
            "mcp.json",
            ".mcp.json",
            "CLAUDE.md",
            "AGENTS.md",
            "skills",
            "commands",
            "agents",
            "rules",
            "hooks",
            "hooks.json",
            "plugins/marketplace.json",
        ] {
            roots.push(workspace.join(directory).join(name));
        }
    }
    Ok((home, roots))
}

pub(crate) fn fingerprint_files(roots: &[PathBuf]) -> io::Result<String> {
    let mut hash = Sha256::new();
    for (index, path) in roots.iter().enumerate() {
        visit(path, format!("input-{index}").as_ref(), &mut hash, 0)?;
    }
    Ok(format!("sha256:{}", hex(&hash.finalize())))
}

fn visit(
    path: &Path,
    relative: &std::ffi::OsStr,
    hash: &mut Sha256,
    depth: usize,
) -> io::Result<()> {
    if depth >= 128 {
        return Err(unsupported_path());
    }
    let quoted = go_quote(fsops::slash(Path::new(relative)).as_ref().as_ref())?;
    let info = match path.symlink_metadata() {
        Ok(info) => info,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            hash.update(format!("{quoted} absent\n"));
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    let mode = go_mode(&info);
    hash.update(format!("{quoted} mode={mode} size={}\n", info.len()));
    if info.is_symlink() {
        hash.update(format!(
            "link={}\n",
            go_quote(fs::read_link(path)?.as_os_str())?
        ));
        match path.canonicalize() {
            Ok(resolved) => visit(
                &resolved,
                Path::new(relative).join("resolved").as_os_str(),
                hash,
                depth + 1,
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                hash.update(b"target absent\n");
                Ok(())
            }
            Err(error) => Err(error),
        }
    } else if info.is_dir() {
        let mut entries = fs::read_dir(path)?.collect::<io::Result<Vec<_>>>()?;
        entries.sort_unstable_by_key(|entry| entry.file_name());
        for entry in entries {
            visit(
                &entry.path(),
                Path::new(relative).join(entry.file_name()).as_os_str(),
                hash,
                depth + 1,
            )?;
        }
        Ok(())
    } else if info.is_file() {
        hash_file(&mut regular(path, true)?, hash)?;
        hash.update(b"\0");
        Ok(())
    } else {
        Err(unsupported_path())
    }
}

pub(crate) fn go_file_kind(kind: FileType) -> &'static str {
    if kind.is_dir() { return "d"; }
    if kind.is_symlink() { return "L"; }
    #[cfg(unix)]
    {
        if kind.is_fifo() { return "p"; }
        if kind.is_socket() { return "S"; }
        if kind.is_char_device() { return "Dc"; }
        if kind.is_block_device() { return "D"; }
    }
    ""
}

pub(crate) fn go_mode(info: &Metadata) -> String {
    mode_string(info, fsops::permissions(info))
}

pub(super) fn mode_string(info: &Metadata, permissions: u32) -> String {
    let mut mode = go_file_kind(info.file_type()).to_owned();
    for (bit, flag) in [(0o4000, 'u'), (0o2000, 'g'), (0o1000, 't')] {
        if permissions & bit != 0 {
            mode.push(flag);
        }
    }
    if mode.is_empty() {
        mode.push('-');
    }
    for (index, flag) in "rwxrwxrwx".chars().enumerate() {
        mode.push(if permissions & (1 << (8 - index)) != 0 {
            flag
        } else {
            '-'
        });
    }
    mode
}

fn go_quote(value: &std::ffi::OsStr) -> io::Result<String> {
    let value = value.to_str().ok_or_else(unsupported_path)?;
    Ok(crate::pm::go_quote(value))
}

fn unsupported_path() -> io::Error {
    io::Error::other("unsupported configuration input")
}

pub(crate) fn regular(path: &Path, nofollow: bool) -> io::Result<File> {
    let file = if nofollow {
        fsops::open(path)?
    } else {
        #[cfg(unix)]
        let file = File::from(openat(CWD, path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())?);
        #[cfg(windows)]
        let file = File::open(path)?;
        file
    };
    if !file.metadata()?.is_file() {
        return Err(unsupported_path());
    }
    Ok(file)
}

pub(super) fn hash_file(file: &mut File, hash: &mut Sha256) -> io::Result<()> {
    let mut buffer = [0; 8192];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Ok(());
        }
        hash.update(&buffer[..count]);
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
