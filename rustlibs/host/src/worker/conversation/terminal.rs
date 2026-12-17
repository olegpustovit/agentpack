use super::*;
use std::{
    collections::{BTreeMap, VecDeque},
    process::{Child, Stdio},
};

pub(super) struct Group {
    #[cfg(unix)]
    pid: nix::unistd::Pid,
    #[cfg(windows)]
    job: os::Job,
}
impl Group {
    pub fn spawn(cmd: &mut Command) -> Result<(Self, Child)> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let child = cmd.process_group(0).spawn()?;
            Ok((
                Self {
                    pid: nix::unistd::Pid::from_raw(child.id() as i32),
                },
                child,
            ))
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            let mut child = cmd.spawn()?;
            match os::Job::assign(child.as_raw_handle()) {
                Ok(job) => Ok((Self { job }, child)),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    Err(e)
                }
            }
        }
    }
    pub fn kill(&self) -> Result<()> {
        #[cfg(unix)]
        {
            use nix::sys::signal::{Signal, killpg};
            match killpg(self.pid, Signal::SIGKILL) {
                Ok(()) | Err(nix::errno::Errno::ESRCH) => Ok(()),
                Err(e) => Err(e.into()),
            }
        }
        #[cfg(windows)]
        self.job.kill()
    }
}
impl Drop for Group {
    fn drop(&mut self) {
        if self.kill().is_err() {
            failure("acp.terminal.kill", 500, "");
        }
    }
}
#[derive(Default)]
struct Output {
    bytes: VecDeque<u8>,
    truncated: bool,
    exit: Option<Value>,
}
struct Terminal {
    group: Group,
    output: Arc<Mutex<Output>>,
    wait: Vec<Value>,
}
#[derive(Default)]
pub(super) struct Pool {
    next: u64,
    terminals: BTreeMap<String, Terminal>,
}
impl Pool {
    fn create(&mut self, root: &Path, p: &Value) -> Result<Value> {
        let mut cmd = Command::new(field(p, "command"));
        let cwd = resolve(root, field(p, "cwd"))?;
        let limit = p["outputByteLimit"]
            .as_u64()
            .filter(|n| *n > 0)
            .unwrap_or(256 << 10)
            .min(4 << 20) as usize;
        for arg in p["args"].as_array().into_iter().flatten() {
            cmd.arg(arg.as_str().ok_or("invalid argument")?);
        }
        for var in p["env"].as_array().into_iter().flatten() {
            cmd.env(field(var, "name"), field(var, "value"));
        }
        let (mut reader, writer) = io::pipe()?;
        cmd.env("AGENTPACK_SESSION", "1")
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(writer.try_clone()?)
            .stderr(writer);
        let (group, mut child) = Group::spawn(&mut cmd)?;
        let output = Arc::new(Mutex::new(Output::default()));
        let shared = output.clone();
        thread::spawn(move || {
            let mut buf = [0; 8192];
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        failure("acp.terminal.output", 500, "");
                        break;
                    }
                };
                let mut out = shared.lock().unwrap();
                let skip = (out.bytes.len() + n).saturating_sub(limit);
                let drop = skip.min(out.bytes.len());
                out.truncated |= skip != 0;
                out.bytes.drain(..drop);
                out.bytes.extend(&buf[skip - drop..n]);
            }
            let mut result = json!({});
            match child.wait() {
                Ok(exit) => {
                    if let Some(code) = exit.code() {
                        result["exitCode"] = json!(code);
                    }
                    #[cfg(unix)]
                    {
                        use std::os::unix::process::ExitStatusExt;
                        if let Some(signal) = exit.signal() {
                            result["signal"] = json!(signal.to_string());
                        }
                    }
                }
                Err(_) => failure("acp.terminal.wait", 500, ""),
            }
            shared.lock().unwrap().exit = Some(result);
        });
        self.next += 1;
        let id = self.next.to_string();
        self.terminals.insert(
            id.clone(),
            Terminal {
                group,
                output,
                wait: Vec::new(),
            },
        );
        Ok(json!({"terminalId":id}))
    }
    pub fn call(
        &mut self,
        root: &Path,
        id: &Value,
        method: &str,
        p: &Value,
    ) -> Result<Option<Value>> {
        if method == "terminal/create" {
            return self.create(root, p).map(Some);
        }
        let key = field(p, "terminalId");
        let term = self.terminals.get_mut(key).ok_or("unknown terminal")?;
        match method {
            "terminal/output" => {
                let mut out = term.output.lock().unwrap();
                let mut result = json!({"truncated":out.truncated,"output":if out.bytes.is_empty(){" ".into()}else{String::from_utf8_lossy(out.bytes.make_contiguous())}});
                if let Some(exit) = &out.exit {
                    result["exitStatus"] = exit.clone();
                }
                Ok(Some(result))
            }
            "terminal/wait_for_exit" => {
                term.wait.push(id.clone());
                Ok(None)
            }
            "terminal/kill" => {
                term.group.kill()?;
                Ok(Some(json!({})))
            }
            "terminal/release" => {
                term.group.kill()?;
                if term.wait.is_empty() {
                    self.terminals.remove(key);
                }
                Ok(Some(json!({})))
            }
            _ => Err("unknown terminal method".into()),
        }
    }
    pub fn completed(&mut self) -> Vec<(Value, Value)> {
        let mut done = Vec::new();
        for term in self.terminals.values_mut().filter(|t| !t.wait.is_empty()) {
            if let Some(exit) = &term.output.lock().unwrap().exit {
                done.extend(term.wait.drain(..).map(|id| (id, exit.clone())));
            }
        }
        done
    }
}

pub(super) fn resolve(root: &Path, path: &str) -> Result<PathBuf> {
    let root = root.canonicalize()?;
    let path = root.join(path);
    let mut existing = path.as_path();
    while !existing.try_exists()? {
        existing = existing.parent().ok_or("missing parent")?;
    }
    let base = existing.canonicalize()?;
    let suffix = path.strip_prefix(existing)?;
    if !base.starts_with(&root)
        || suffix
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err("outside workspace".into());
    }
    if suffix.as_os_str().is_empty() {
        Ok(base)
    } else {
        Ok(base.join(suffix))
    }
}
pub(super) fn replace(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or("missing parent")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    if path.try_exists()? {
        tmp.as_file()
            .set_permissions(path.metadata()?.permissions())?;
    }
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}
pub(super) fn files(root: &Path, method: &str, p: &Value) -> Result<Value> {
    let path = resolve(root, field(p, "path"))?;
    match method {
        "fs/read_text_file" => {
            if !path.is_file() {
                return Err("invalid file".into());
            }
            let data = fs::read_to_string(path)?;
            let start = p["line"].as_u64().unwrap_or(1).saturating_sub(1) as usize;
            let limit = p["limit"].as_u64().filter(|n| *n > 0).unwrap_or(u64::MAX) as usize;
            Ok(
                json!({"content":data.split('\n').skip(start).take(limit).collect::<Vec<_>>().join("\n")}),
            )
        }
        "fs/write_text_file" => {
            let data = p["content"].as_str().ok_or("missing text")?;
            fs::create_dir_all(path.parent().ok_or("missing parent")?)?;
            replace(&resolve(root, field(p, "path"))?, data.as_bytes())?;
            Ok(json!({}))
        }
        _ => Err("unknown file method".into()),
    }
}
#[cfg(all(test, unix))]
#[test]
fn terminal_output_and_release() -> Result<()> {
    let mut pool = Pool::default();
    let root = Path::new("/tmp");
    let id = json!(42);
    let refid = pool.create(
        root,
        &json!({"command":"/bin/sh","args":["-c","printf abcdef"],"outputByteLimit":3}),
    )?;
    pool.call(root, &id, "terminal/wait_for_exit", &refid)?;
    let deadline = Instant::now() + Duration::from_secs(1);
    while pool.completed().is_empty() {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    assert_eq!(
        pool.call(root, &id, "terminal/output", &refid)?,
        Some(json!({"output":"def","truncated":true,"exitStatus":{"exitCode":0}}))
    );
    pool.call(root, &id, "terminal/release", &refid)?;
    assert!(pool.terminals.is_empty());
    Ok(())
}
