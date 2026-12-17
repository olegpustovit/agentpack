mod credentials;
mod generation;
#[cfg(all(test, target_os = "linux"))]
mod startup;

use std::{
    cell::RefCell,
    ffi::OsString,
    fs::{self, OpenOptions},
    os::unix::fs::{symlink, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::ExitCode,
};

use toml_edit::DocumentMut;

use super::files::{read_regular, write_private};
use crate::libraries::{self, Handle};
use credentials::Credentials;
use generation::Home;

const OP_TERMINAL_PLAN: u32 = 4;
const OP_STAGE_CONFIG: u32 = 14;
const DURABLE_DIRECTORIES: [&str; 3] = ["sessions", "archived_sessions", "thread-writer-locks"];
const HISTORY: &str = "history.jsonl";
const CONFIG: &str = "config.toml";

pub(crate) struct LaunchHome {
    home: Home,
    credentials: Credentials,
}

pub(super) fn run(launch: super::Invocation) -> Result<ExitCode, String> {
    if launch.proxy {
        return Err("--proxy requires claude".into());
    }
    let (definition, workspace, mode) = launch.frozen_roots()?;
    let native = super::user_home()?.join(".codex");
    let ap_home = libraries::agentpack_home().ok_or("cannot find the Agentpack home")?;
    let mut library = libraries::load_pinned("harness_codex")?.allocate()?;
    let (prepared, launch_home) = setup(
        &definition,
        &workspace,
        mode,
        launch.strict_external,
        &native,
        &ap_home,
        &mut library,
    )?;
    if launch.debug {
        eprintln!(
            "agentpack: target=codex mode={mode} definition={} workspace={} fast-sync={}",
            definition.display(),
            workspace.display(),
            prepared.warm,
        );
    }
    let mut fields = vec![if launch.yolo {
        b"true".as_slice()
    } else {
        b"false"
    }];
    fields.extend(launch.arguments.iter().map(|arg| arg.as_encoded_bytes()));
    let (status, [plan]) = library.invoke(OP_TERMINAL_PLAN, &fields, 1 << 20)?;
    let mut plan = plan.splitn(4, |byte| *byte == 0);
    let (Some(b"plan"), Some(mode @ (b"normal" | b"login")), Some(b"CODEX_HOME=")) =
        (plan.next(), plan.next(), plan.next())
    else {
        return Err("invalid Codex terminal plan".into());
    };
    if status != ap_abi::ERR_OK {
        return Err(format!("Codex terminal plan failed: status {status}"));
    }
    let arguments = plan.next().into_iter().flat_map(super::process::arguments);
    launch_home.reconcile()?;
    let login = if mode == b"login" {
        let temp = tempfile::Builder::new()
            .prefix(".codex-login-")
            .tempdir_in(launch_home.home.root.parent().unwrap())
            .map_err(|error| format!("create isolated Codex login: {error}"))?;
        let config =
            fs::read(launch_home.home.root.join(CONFIG)).map_err(|error| error.to_string())?;
        write_private(&temp.path().join(CONFIG), &config)?;
        Some(temp)
    } else {
        None
    };
    let native_home = login
        .as_ref()
        .map_or(launch_home.home.root.as_path(), |directory| {
            directory.path()
        });
    let mut command = super::process::command("Codex", "CODEX_PATH", "codex", &workspace)?;
    let _signals = super::process::Signals::install()?;
    let child = command
        .args(arguments)
        .env("CODEX_HOME", native_home)
        .spawn()
        .map_err(|error| format!("start Codex: {error}"))?;
    launch_home.reclaim_alongside_launch();
    let status = super::presence::wait(child, &workspace, "codex")?;
    if let Err(error) = launch_home.credentials.finish_auth(
        &launch_home.home.root,
        login.as_ref().map(|directory| directory.path()),
    ) {
        if let Some(directory) = login {
            return Err(format!("{error} ({})", directory.keep().display()));
        }
        return Err(error);
    }
    launch_home.reconcile()?;
    drop(launch_home);
    drop(prepared);
    Ok(ExitCode::from(status.code().unwrap_or(-1) as u8))
}

pub(super) fn config_inputs(native: &Path) -> [PathBuf; 5] {
    [CONFIG, "AGENTS.md", "hooks.json", "skills", "themes"].map(|name| native.join(name))
}

pub(super) fn setup(
    project: &Path,
    workspace: &Path,
    mode: &str,
    strict_external: bool,
    native: &Path,
    ap_home: &Path,
    library: &mut Handle,
) -> Result<(crate::pm::frozen::Prepared, LaunchHome), String> {
    let inherited = config_inputs(native);
    let selected = RefCell::new(None);
    let prepared = crate::pm::frozen::prepare_codex(
        project,
        workspace,
        mode,
        strict_external,
        &inherited,
        |bundle, state| {
            let credentials = Credentials::new(native, ap_home, state);
            let Some(home) = Home::current(project, bundle.parent().unwrap(), state, mode)? else {
                return Ok(false);
            };
            if !verify_history(&home.root, native) || !credentials.verify(&home.root)? {
                return Ok(false);
            }
            *selected.borrow_mut() = Some(LaunchHome { home, credentials });
            Ok(true)
        },
        |bundle, state, pm| {
            let staged =
                LaunchHome::stage(project, mode, state, native, ap_home, bundle, library, pm)?;
            Ok((
                staged.root().to_owned(),
                (bundle.parent().unwrap().to_owned(), staged),
            ))
        },
        |(stage, mut launch_home)| {
            launch_home.publish(&stage)?;
            *selected.borrow_mut() = Some(launch_home);
            Ok(())
        },
    )?;
    Ok((
        prepared,
        selected
            .into_inner()
            .ok_or("Codex launch has no staged home")?,
    ))
}

impl LaunchHome {
    pub(super) fn reconcile(&self) -> Result<(), String> {
        self.credentials.reconcile(&self.home.root)
    }

    pub(super) fn reclaim_alongside_launch(&self) {
        self.home.reclaim_alongside_launch(self.credentials.clone());
    }

    pub(super) fn stage(
        project: &Path,
        mode: &str,
        state: &Path,
        native: &Path,
        ap_home: &Path,
        bundle: &Path,
        library: &mut Handle,
        pm: &mut Handle,
    ) -> Result<Self, String> {
        let home = Home::reserve(project, state, mode)?;
        let credentials = Credentials::new(native, ap_home, state);
        prepare_home(&home.root, native, bundle, library, pm, &credentials)?;
        Ok(Self { home, credentials })
    }

    pub(crate) fn root(&self) -> &Path {
        &self.home.root
    }

    pub(super) fn publish(&mut self, stage: &Path) -> Result<(), String> {
        self.home.publish(stage)
    }

    pub(crate) fn publication_guard(&self) -> Result<super::files::LockedFile, String> {
        self.home.publication_guard()
    }

    pub(crate) fn publication_files(&self, stage: &Path) -> [(PathBuf, Vec<u8>); 2] {
        self.home.publication_files(stage)
    }

    pub(crate) fn retain(&mut self) {
        self.home.retain();
    }
}

fn prepare_home(
    root: &Path,
    native: &Path,
    bundle: &Path,
    library: &mut Handle,
    pm: &mut Handle,
    credentials: &Credentials,
) -> Result<(), String> {
    fs::create_dir_all(native).map_err(|error| format!("create native Codex home: {error}"))?;
    let entries = [CONFIG, "hooks.json", "skills", "themes"].map(OsString::from);
    super::copy_seed_using(pm, native, root, &entries)?;
    let entries = fs::read_dir(bundle)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<std::io::Result<Vec<_>>>()
        })
        .map_err(|error| error.to_string())?;
    if !entries.is_empty() {
        super::copy_seed_using(pm, bundle, root, &entries)?;
    }
    fs::remove_dir_all(bundle).map_err(|error| format!("remove Codex staging input: {error}"))?;
    for name in DURABLE_DIRECTORIES {
        let directory = native.join(name);
        fs::create_dir_all(&directory)
            .and_then(|()| symlink(directory, root.join(name)))
            .map_err(|error| format!("link Codex {name}: {error}"))?;
    }
    let history = native.join(HISTORY);
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NONBLOCK)
        .open(&history)
        .map_err(|error| format!("open Codex history: {error}"))?;
    if !file.metadata().is_ok_and(|info| info.is_file()) {
        return Err("Codex history must be a regular file".into());
    }
    match fs::hard_link(&history, root.join(HISTORY)) {
        Ok(()) => (),
        Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {
            symlink(history, root.join(HISTORY))
                .map_err(|error| format!("link Codex history: {error}"))?
        }
        Err(error) => return Err(format!("link Codex history: {error}")),
    }
    credentials.stage(root)?;
    stage_config(root, native, library)
}

fn stage_config(root: &Path, native: &Path, library: &mut Handle) -> Result<(), String> {
    let file = root.join(CONFIG);
    let bytes = read_regular(&file)?.unwrap_or_default();
    let parse = |data: &[u8]| -> Result<DocumentMut, String> {
        std::str::from_utf8(data)
            .ok()
            .and_then(|data| data.parse().ok())
            .ok_or("invalid Codex TOML configuration".into())
    };
    let mut config = parse(&bytes)?;
    let (status, [defaults]) = library.invoke(
        OP_STAGE_CONFIG,
        &[native.as_os_str().as_encoded_bytes()],
        1 << 15,
    )?;
    let defaults = defaults
        .strip_prefix(b"config\0")
        .filter(|_| status == ap_abi::ERR_OK)
        .ok_or("invalid Codex staging configuration")?;
    for (key, value) in parse(defaults)?.into_table() {
        if key != "sqlite_home" || !config.contains_key(&key) {
            config.insert(&key, value);
        }
    }
    if !super::keep_attribution() {
        config.remove("commit_attribution");
    }
    config.as_table_mut().sort_values();
    let text = config.to_string();
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o644)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(&file)
        .map_err(|error| format!("open staged Codex config: {error}"))?;
    std::io::Write::write_all(&mut file, text.as_bytes())
        .map_err(|error| format!("write staged Codex config: {error}"))
}

fn verify_history(root: &Path, native: &Path) -> bool {
    DURABLE_DIRECTORIES
        .into_iter()
        .chain([HISTORY])
        .all(|name| same_file(&root.join(name), &native.join(name)))
        && root
            .join(CONFIG)
            .symlink_metadata()
            .is_ok_and(|info| info.is_file())
}

fn same_file(left: &Path, right: &Path) -> bool {
    left.metadata()
        .ok()
        .zip(right.metadata().ok())
        .is_some_and(|(left, right)| (left.dev(), left.ino()) == (right.dev(), right.ino()))
}
