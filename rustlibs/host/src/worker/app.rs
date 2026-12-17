use super::*;
use logs::{Filter, Logs};
use std::{collections::BTreeMap, net::TcpListener};

type Env = BTreeMap<String, String>;
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub(super) struct App {
    #[serde(rename = "RunID")]
    run: String,
    #[serde(rename = "FolderID")]
    folder: String,
    #[serde(rename = "CwdID")]
    cwd: String,
    checkout: PathBuf,
    worktree: String,
    spec: Spec,
    plain: Option<Env>,
    secrets: Option<BTreeMap<String, bool>>,
    skip_prepare: bool,
}
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Spec {
    git_identity: String,
    run: String,
    prepare: Vec<String>,
    cwd: String,
    #[serde(rename = "url_path")]
    _url_path: String,
    ready_path: String,
    port: u16,
    env: Env,
}

fn phase(db: &mut Handle, id: &str, state: &str, code: &str, exit: Option<i32>) -> Result<()> {
    let exit = exit.map(|n| integer(n.into()));
    execute(
        db,
        DB_EXEC,
        &[
            b"UPDATE app_instances SET state=?2, error_code=?3, exit_code=?4, updated_at=?5,
             ended_at=CASE WHEN ?2 IN ('stopped','failed') THEN ?5 ELSE 0 END
             WHERE node_id=(SELECT node_id FROM local_node WHERE id=1)
             AND run_id=?1 AND state IN ('preparing','starting','running','stopping')
             AND (state<>'stopping' OR ?2 NOT IN ('preparing','starting','running'))",
            &text_param(id),
            &text_param(state),
            &text_param(code),
            exit.as_ref().map_or(&[5][..], |x| x.as_slice()),
            &integer(now() / 1_000_000),
        ],
    )?;
    Ok(())
}
impl App {
    fn cwd(&self) -> Result<PathBuf> {
        let root = self.checkout.canonicalize()?;
        let cwd = root.join(&self.spec.cwd).canonicalize()?;
        if !cwd.starts_with(&root)
            || os::identity(&root)? != self.folder
            || os::identity(&cwd)? != self.cwd
        {
            return Err("app checkout changed".into());
        }
        Ok(cwd)
    }
    fn ports(&self, db: &mut Handle) -> Result<Option<(u16, Vec<TcpListener>)>> {
        let fixed = if self.worktree.is_empty() {
            self.spec.port
        } else {
            0
        };
        for _ in 0..if fixed == 0 { 64 } else { 1 } {
            let mut base = fixed;
            let mut held = Vec::new();
            for i in 0..10 {
                let Some(port) = base.checked_add(i) else {
                    break;
                };
                if port != 0 && TcpListener::bind(("127.0.0.1", port)).is_err() {
                    break;
                }
                let Ok(listener) = TcpListener::bind(("0.0.0.0", port)) else {
                    break;
                };
                if base == 0 {
                    base = listener.local_addr()?.port();
                }
                held.push(listener);
            }
            if held.len() != 10 {
                continue;
            }
            let mut claimed = false;
            bound_rows(
                db,
                DB_PREPARE,
                b"UPDATE app_instances SET port=?2 WHERE node_id=(SELECT node_id
             FROM local_node WHERE id=1) AND run_id=?1 AND state IN ('preparing','starting')
             AND NOT EXISTS (SELECT 1 FROM app_instances WHERE node_id=(SELECT node_id
             FROM local_node WHERE id=1) AND state IN
             ('preparing','starting','running','stopping') AND port<>0
             AND port BETWEEN ?2-9 AND ?2+9) RETURNING 1",
                &[&text_param(&self.run), &integer(base.into())],
                1,
                |r| {
                    claimed = take_integer(r)? == 1;
                    Ok(())
                },
            )?;
            if claimed {
                return Ok(Some((base, held)));
            }
        }
        Ok(None)
    }
    fn secrets(&self, home: &Path, endpoint: &Endpoint) -> Result<Env> {
        let Some(expected) = self.secrets.as_ref().filter(|s| !s.is_empty()) else {
            return Ok(Env::new());
        };
        let (node, address) = load_node(&home.join("network"))?;
        let mut url = url::Url::parse(&format!(
            "http://{address}/api/local/app-runs/{}/env",
            self.run
        ))?;
        let git = !self.spec.git_identity.is_empty();
        if git {
            url.query_pairs_mut()
                .append_pair("git_identity", &self.spec.git_identity);
        }
        let mut response = local_client(Duration::from_secs(5))
            .get(url.as_str())
            .header("Authorization", format!("Bearer {}", node.secret))
            .header("Idempotency-Key", &endpoint.secret)
            .call()?;
        if response.status() != 200 {
            return Err("app environment request refused".into());
        }
        let mut vars: Env = serde_json::from_slice(
            &response
                .body_mut()
                .with_config()
                .limit(1 << 20)
                .read_to_vec()?,
        )?;
        vars.retain(|name, _| {
            expected.contains_key(name)
                || git && (name == "GIT_SSH_COMMAND" || name.starts_with("GIT_CONFIG_"))
        });
        if expected
            .iter()
            .any(|(name, optional)| !*optional && !vars.contains_key(name))
        {
            return Err("app Vault binding changed".into());
        }
        Ok(vars)
    }
    pub fn run(self, home: &Path, db: &mut Handle, announced: &mut bool) -> Result<i32> {
        if !valid_id(&self.run)
            || !self.checkout.is_absolute()
            || self.folder.is_empty()
            || self.cwd.is_empty()
        {
            return Err("invalid app launch".into());
        }
        let mut path = None;
        bound_rows(
            db,
            DB_PREPARE,
            b"SELECT url_path FROM app_instances WHERE node_id=(SELECT node_id
             FROM local_node WHERE id=1) AND run_id=? AND directory=?
             AND state IN ('preparing','starting','running','stopping')",
            &[
                &text_param(&self.run),
                &text_param(self.checkout.to_str().ok_or("invalid directory")?),
            ],
            1,
            |r| {
                path = Some(state::db_string(r)?);
                Ok(())
            },
        )?;
        let path = path.ok_or("app claim unavailable")?;
        let endpoint = Endpoint::create(db, home, "apps", self.run.clone())?;
        let logs = Arc::new(Logs::default());
        let mut runtime = Runtime {
            db,
            endpoint: &endpoint,
            app: &self,
            logs: logs.clone(),
            path,
            port: 0,
            deadline: Instant::now() + Duration::from_secs(1200),
            stop: None,
            saved: None,
        };
        let result = runtime.launch(home, announced);
        let (code, exit) = result.as_ref().copied().unwrap_or(("worker_start", None));
        let (state, code) = match code {
            "process_cleanup" => ("stopping", code),
            "stopped" => ("stopped", ""),
            _ => ("failed", code),
        };
        if state != "stopped" {
            failure("app.reap_child", 1, "");
        }
        let saved = logs.save(&endpoint.dir);
        let commit = phase(runtime.db, &self.run, state, code, exit);
        if let Some(req) = runtime.stop {
            let _ = req.respond(Response::empty(
                if code == "process_cleanup" || commit.is_err() {
                    409
                } else {
                    204
                },
            ));
        }
        logs.finish();
        let root = endpoint.dir.parent().unwrap().to_owned();
        drop(endpoint);
        prune(&root)?;
        commit?;
        saved?;
        result?;
        Ok(0)
    }
}
struct Runtime<'a> {
    db: &'a mut Handle,
    app: &'a App,
    endpoint: &'a Endpoint,
    logs: Arc<Logs>,
    path: String,
    port: u16,
    deadline: Instant,
    stop: Option<Request>,
    saved: Option<Instant>,
}
type Outcome = (&'static str, Option<i32>);
impl Runtime<'_> {
    fn launch(&mut self, home: &Path, announced: &mut bool) -> Result<Outcome> {
        let app = self.app;
        self.endpoint.publish()?;
        let Some((port, held)) = app.ports(self.db)? else {
            self.logs.append("No app port block is available\n");
            phase(self.db, &app.run, "failed", "port_busy", None)?;
            ready(&app.run, announced)?;
            return Ok(("port_busy", None));
        };
        self.port = port;
        ready(&app.run, announced)?;
        let Ok(secrets) = app.secrets(home, self.endpoint) else {
            self.logs.append("App Vault environment unavailable\n");
            return Ok(("secret_unavailable", None));
        };
        if !app.skip_prepare {
            for (i, step) in app.spec.prepare.iter().enumerate() {
                self.logs.append(&format!(
                    "Preparing ({}/{})\n",
                    i + 1,
                    app.spec.prepare.len()
                ));
                let outcome = self.command(step, &secrets, false)?;
                if !outcome.0.is_empty() {
                    return Ok(outcome);
                }
            }
        }
        phase(self.db, &app.run, "starting", "", None)?;
        self.logs.append(&format!("Starting on port {port}\n"));
        drop(held);
        let outcome = self.command(&app.spec.run, &secrets, true)?;
        if !matches!(outcome.0, "stopped" | "process_cleanup") {
            self.logs.append(&format!("App failed: {}\n", outcome.0));
        }
        Ok(outcome)
    }
    fn command(&mut self, script: &str, secrets: &Env, run: bool) -> Result<Outcome> {
        let app = self.app;
        let Ok(cwd) = app.cwd() else {
            return Ok(("checkout_changed", None));
        };
        #[cfg(unix)]
        let mut cmd = Command::new("/bin/sh");
        #[cfg(unix)]
        cmd.arg("-c");
        #[cfg(windows)]
        let mut cmd = Command::new("powershell.exe");
        #[cfg(windows)]
        cmd.args(["-NoProfile", "-NonInteractive", "-Command"]);
        cmd.arg(script).current_dir(cwd).env_clear();
        for key in [
            "PATH",
            "HOME",
            "USER",
            "LOGNAME",
            "SHELL",
            "TMPDIR",
            "TMP",
            "TEMP",
            "LANG",
            "LC_ALL",
            "TERM",
            "SYSTEMROOT",
            "WINDIR",
            "COMSPEC",
            "PATHEXT",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "PROGRAMFILES",
        ] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        if let Some(plain) = &app.plain {
            cmd.envs(plain);
        }
        cmd.envs(&app.spec.env)
            .envs(secrets)
            .env("PORT", self.port.to_string())
            .env("AGENTPACK_WORKTREE", &app.worktree);
        let mut filter = Filter::default();
        for (k, v) in secrets {
            if k.starts_with("GIT_CONFIG_") {
                if let Some(secret) = v.strip_prefix("Authorization: Basic ") {
                    filter.add(secret);
                }
            } else {
                filter.add(v);
            }
        }
        let Ok((pty, mut child, mut reader)) = os::Pty::start(cmd, 24, 80, false) else {
            return Ok(("spawn_failed", None));
        };
        #[cfg(unix)]
        let recorded = pty.record_app(&self.endpoint.dir).is_ok();
        #[cfg(windows)]
        let recorded = true;
        let finished = AtomicBool::new(false);
        let logs = self.logs.clone();
        thread::scope(|scope| {
            let flag = &finished;
            let read = scope.spawn(move || -> io::Result<()> {
                let mut buf = [0; 16384];
                loop {
                    let n = os::read(&mut reader, &mut buf, flag)
                        .inspect_err(|_| failure("app.read_output", 1, ""))?;
                    logs.append(&filter.push(&buf[..n]));
                    if n == 0 {
                        return Ok(());
                    }
                }
            });
            let result = if recorded {
                self.watch(&mut child, run)
            } else {
                Ok(("process_identity", None))
            };
            #[cfg(unix)]
            if run && matches!(result, Ok(("timeout", _))) {
                pty.record_listening_ports(&self.endpoint.dir);
            }
            let cleanup = (|| -> Result<()> {
                if recorded && child.status()?.is_none() {
                    pty.stop(false, false)?;
                    let end = Instant::now() + Duration::from_secs(5);
                    while child.status()?.is_none() && Instant::now() < end {
                        thread::sleep(Duration::from_millis(10));
                    }
                }
                pty.stop(true, false)?;
                let until = Instant::now() + Duration::from_secs(1);
                while child.status()?.is_none() {
                    if Instant::now() > until {
                        return Err("app cleanup failed".into());
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Ok(())
            })();
            finished.store(true, Ordering::Release);
            drop(pty);
            read.join().map_err(|_| "app output failed")??;
            if cleanup.is_err() {
                return Ok(("process_cleanup", None));
            }
            #[cfg(unix)]
            if recorded {
                fs::remove_file(self.endpoint.dir.join("child.json"))?;
            }
            result
        })
    }
    fn watch(&mut self, child: &mut os::Child, run: bool) -> Result<Outcome> {
        let mut running = false;
        let mut probe = Instant::now();
        loop {
            if self.endpoint.stop.load(Ordering::Acquire) {
                return Ok(("stopped", None));
            }
            if let Some(code) = child.status()? {
                return Ok(if !run && code == 0 {
                    ("", None)
                } else if run {
                    ("run_exit", Some(code))
                } else {
                    ("prepare_exit", Some(code))
                });
            }
            if !running && Instant::now() >= self.deadline {
                return Ok(("timeout", None));
            }
            if self
                .saved
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(5))
            {
                self.logs.save(&self.endpoint.dir)?;
                self.saved = Some(Instant::now());
            }
            if !running && run && probe.elapsed() >= Duration::from_millis(500) {
                probe = Instant::now();
                let client = local_client(Duration::from_secs(1));
                let mut paths = vec![&self.path, &self.app.spec.ready_path];
                paths.dedup();
                if paths.into_iter().filter(|s| !s.is_empty()).all(|s| {
                    s.starts_with('/')
                        && client
                            .get(format!("http://127.0.0.1:{}{s}", self.port))
                            .call()
                            .is_ok_and(|r| r.status().is_success())
                }) {
                    phase(self.db, &self.app.run, "running", "", None)?;
                    self.logs.append(&format!("Ready on port {}\n", self.port));
                    running = true;
                }
            }
            let Some(req) = self
                .endpoint
                .server
                .recv_timeout(Duration::from_millis(50))?
            else {
                continue;
            };
            if !self.endpoint.authorized(&req) {
                fail(req, 404, "404 page not found");
                continue;
            }
            match (req.method().as_str(), req.url().split('?').next().unwrap()) {
                ("GET" | "HEAD", "/logs") => self.logs.serve(req),
                ("GET" | "HEAD", "/state") => {
                    let _ = req.respond(Response::empty(204));
                }
                ("POST", "/stop") => {
                    self.stop = Some(req);
                    return Ok(("stopped", None));
                }
                _ => fail(req, 404, "404 page not found"),
            }
        }
    }
}
fn prune(root: &Path) -> Result<()> {
    let mut tails = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir()
            && valid_id(&entry.file_name().to_string_lossy())
            && !path.join("worker.json").exists()
        {
            if let Ok(meta) = path.join("tail.json").symlink_metadata() {
                if meta.is_file() {
                    tails.push((meta.modified()?, path));
                }
            }
        }
    }
    tails.sort_unstable();
    let extra = tails.len().saturating_sub(128);
    for (_, path) in tails.into_iter().take(extra) {
        fs::remove_file(path.join("tail.json"))?;
        let _ = fs::remove_file(path.join("ports.json"));
        let _ = fs::remove_dir(path);
    }
    Ok(())
}
