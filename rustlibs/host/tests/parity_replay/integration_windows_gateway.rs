use super::super::{Deserialize, Replay, fs, recording};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read},
    net::SocketAddr,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    process::{Command, Output},
    ptr,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0},
    System::Threading::{
        CREATE_UNICODE_ENVIRONMENT, CreateProcessW, GetExitCodeProcess, PROCESS_INFORMATION,
        STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
    },
};

fn windows_recording<T: DeserializeOwned>(name: &str, file: &str) -> Vec<T> {
    if let Some(root) = std::env::var_os("AGENTPACK_WINDOWS_PARITY_FIXTURES") {
        let path = PathBuf::from(root).join(name).join(file);
        let values: Vec<T> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert!(!values.is_empty());
        return values;
    }
    recording(name, file)
}

const ENTRYPOINT: &str = "TestRustGatewayEntrypointWindowsGoParity";

#[derive(Deserialize)]
struct WindowsEntrypoint {
    cold: String,
    warm: String,
    claimed: bool,
    joining: bool,
    pipe_eof: bool,
}

#[derive(Deserialize)]
struct Node {
    address: SocketAddr,
    secret: String,
}

struct WindowsGateway {
    replay: Replay,
    bin: PathBuf,
}

impl WindowsGateway {
    fn new(home: &str) -> Option<Self> {
        let mut replay = Replay::new();
        if let Some(binary) = std::env::var_os("AGENTPACK_RUST_HOST") {
            replay.binary = PathBuf::from(binary);
        }
        replay.pin("db")?;
        let root = replay.root().to_owned();
        let bundle = root.join("Agent & 雪");
        fs::create_dir(&bundle).unwrap();
        for file in ["ap.exe", "agentpack-libs", "release-manifest.json"] {
            fs::rename(root.join(file), bundle.join(file)).unwrap();
        }
        replay.binary = bundle.join("ap.exe");
        replay.home = root.join(home);
        let bin = root.join("fixture-bin");
        fs::create_dir(&bin).unwrap();
        Some(Self { replay, bin })
    }

    fn command(&self) -> Command {
        let mut command = self.replay.command();
        command
            .env("PATH", &self.bin)
            .env("TS_SOCKET", self.replay.root().join("no-tailscale"));
        command
    }

    fn run(&self, action: &str) -> Output {
        self.command().args(["gateway", action]).output().unwrap()
    }

    fn node(&self) -> Node {
        let record = self.replay.home.join("network/node.json");
        serde_json::from_slice(&fs::read(record).unwrap()).unwrap()
    }

    fn offline_scheduler(&self) {
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        // This executable rejects the scheduler probe's arguments without reaching PowerShell.
        fs::copy(
            system.join("System32/where.exe"),
            self.bin.join("powershell.exe"),
        )
        .unwrap();
    }
}

impl Node {
    fn request(&self, method: &str, path: &str) -> ureq::http::Response<ureq::Body> {
        assert!(self.address.ip().is_loopback());
        let client = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .proxy(None)
                .timeout_global(Some(Duration::from_millis(300)))
                .build(),
        );
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("http://{}{path}", self.address))
            .header("Authorization", format!("Bearer {}", self.secret))
            .body(())
            .unwrap();
        client.run(request).unwrap()
    }
}

impl Drop for WindowsGateway {
    fn drop(&mut self) {
        let record = self.replay.home.join("network/node.json");
        if record.is_file() {
            let stop = self.run("stop");
            assert!(
                stop.status.success(),
                "{}",
                String::from_utf8_lossy(&stop.stderr)
            );
            assert!(!record.exists());
        }
    }
}

fn inherited_pipe_start(gateway: &WindowsGateway) -> (String, bool) {
    let (mut reader, writer) = io::pipe().unwrap();
    let null = File::open(r"\\.\NUL").unwrap();
    let output_path = gateway.replay.root().join("cold-start.txt");
    let output = File::create(&output_path).unwrap();
    for handle in [
        writer.as_raw_handle(),
        null.as_raw_handle(),
        output.as_raw_handle(),
    ] {
        assert_ne!(
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) },
            0
        );
    }
    let command = gateway.command();
    let mut vars = command
        .get_envs()
        .filter_map(|(key, value)| value.map(|value| (key, value)))
        .collect::<Vec<_>>();
    vars.sort_by_key(|(key, _)| key.to_string_lossy().to_uppercase());
    let mut env = Vec::new();
    for (key, value) in vars {
        env.extend(key.encode_wide());
        env.push(b'=' as u16);
        env.extend(value.encode_wide());
        env.push(0);
    }
    env.push(0);
    let wide = |text: &OsStr| text.encode_wide().chain([0]).collect::<Vec<_>>();
    let path = wide(gateway.replay.binary.as_os_str());
    let line = format!("\"{}\" gateway start", gateway.replay.binary.display());
    let mut args = wide(OsStr::new(&line));
    let directory = wide(gateway.replay.root().as_os_str());
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTF_USESTDHANDLES,
        hStdInput: null.as_raw_handle(),
        hStdOutput: output.as_raw_handle(),
        hStdError: output.as_raw_handle(),
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    let started = unsafe {
        CreateProcessW(
            path.as_ptr(),
            args.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            CREATE_UNICODE_ENVIRONMENT,
            env.as_ptr().cast(),
            directory.as_ptr(),
            &startup,
            &mut process,
        )
    };
    assert_ne!(started, 0, "{}", io::Error::last_os_error());
    let child = unsafe { OwnedHandle::from_raw_handle(process.hProcess) };
    drop(unsafe { OwnedHandle::from_raw_handle(process.hThread) });
    let result = unsafe { WaitForSingleObject(child.as_raw_handle(), 1500) };
    if result != WAIT_OBJECT_0 {
        unsafe { TerminateProcess(child.as_raw_handle(), 1) };
    }
    let mut code = 0;
    assert_ne!(
        unsafe { GetExitCodeProcess(child.as_raw_handle(), &mut code) },
        0
    );
    drop(writer);
    drop(output);
    let text = fs::read_to_string(output_path).unwrap();
    assert_eq!(result, WAIT_OBJECT_0, "{text}");
    assert_eq!(code, 0, "{text}");
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(reader.read(&mut [0]));
    });
    let eof = matches!(receive.recv_timeout(Duration::from_millis(150)), Ok(Ok(0)));
    (text, eof)
}

#[test]
fn recorded_integration_windows_gateway_entrypoint() {
    let Some(test) = WindowsGateway::new("fresh home") else {
        return;
    };
    test.offline_scheduler();
    let expected = windows_recording::<WindowsEntrypoint>(ENTRYPOINT, "entrypoint.json")
        .pop()
        .unwrap();
    let (cold, eof) = inherited_pipe_start(&test);
    let node = test.node();
    let origin = format!("http://{}", node.address);
    assert_eq!(
        cold.replace(&origin, "$ORIGIN").trim_end(),
        expected.cold.trim_end()
    );
    assert!(
        eof && expected.pipe_eof,
        "detached gateway retained the unrelated launcher pipe"
    );
    let mut response = node.request("GET", "/api/status");
    assert_eq!(response.status(), 200);
    let account: Value =
        serde_json::from_slice(&response.body_mut().read_to_vec().unwrap()).unwrap();
    assert_eq!(
        account["claimed"].as_bool().unwrap_or_default(),
        expected.claimed
    );
    assert_eq!(
        account["joining"].as_bool().unwrap_or_default(),
        expected.joining
    );
    let warm = test.run("start");
    assert!(
        warm.status.success(),
        "{}",
        String::from_utf8_lossy(&warm.stderr)
    );
    assert_eq!(
        String::from_utf8(warm.stdout)
            .unwrap()
            .replace(&origin, "$ORIGIN")
            .trim_end(),
        expected.warm.trim_end()
    );
    test.replay.check_budget(ENTRYPOINT);
}

const SCHEDULER: &str = "TestRustGatewayTaskSchedulerGoParity";

#[derive(Deserialize)]
struct ScheduledStep {
    action: String,
    #[serde(default)]
    output: String,
    error: String,
}

struct Scheduler {
    gateway: WindowsGateway,
    steps: Vec<ScheduledStep>,
}

impl Scheduler {
    fn new() -> Option<Self> {
        let mut gateway = WindowsGateway::new("home & Snow's 雪")?;
        let script = gateway.replay.root().join("scheduler.ps1");
        fs::write(
            &script,
            &windows_recording::<String>(SCHEDULER, "scheduler-script.json")[0],
        )
        .unwrap();
        let source = gateway.replay.root().join("scheduler-shim.cs");
        fs::write(&source, include_str!("windows_scheduler_shim.cs")).unwrap();
        let compiler = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("Microsoft.NET/Framework64/v4.0.30319/csc.exe");
        let mut build = Command::new(compiler);
        build.env_clear().envs(
            gateway
                .command()
                .get_envs()
                .filter_map(|(key, value)| value.map(|value| (key, value))),
        );
        let shim = gateway.bin.join("powershell.exe");
        let built = build
            .arg("/nologo")
            .arg("/optimize+")
            .arg(format!("/out:{}", shim.display()))
            .arg(source)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "{} {}",
            String::from_utf8_lossy(&built.stdout),
            String::from_utf8_lossy(&built.stderr)
        );
        let steps = windows_recording(SCHEDULER, "observations.json");
        gateway.scheduler_script = Some(script);
        Some(Self { gateway, steps })
    }

    fn step(&self, index: usize, home: &std::path::Path, offline: bool) {
        let step = &self.steps[index];
        let actual = self
            .gateway
            .command()
            .env("AGENTPACK_HOME", home)
            .env(
                "AGENTPACK_TEST_SCHEDULER_OFFLINE",
                if offline { "1" } else { "" },
            )
            .args(["gateway", &step.action])
            .output()
            .unwrap();
        let out = format!(
            "{}{}",
            String::from_utf8_lossy(&actual.stdout),
            String::from_utf8_lossy(&actual.stderr)
        );
        if step.error.is_empty() {
            assert!(actual.status.success(), "{}: {out}", step.action);
            if step.output.contains("$ORIGIN") {
                let node = self.gateway.node();
                assert!(out.contains("Gateway starts at login"), "{out}");
                assert!(
                    out.contains(&format!("UNCLAIMED: open http://{} now", node.address)),
                    "{out}"
                );
            }
        } else {
            assert!(!actual.status.success(), "{}: {out}", step.action);
            assert!(
                out.to_lowercase().contains(&step.error.to_lowercase()),
                "{}: {out}",
                step.action
            );
        }
    }
}

#[test]
fn recorded_integration_windows_task_scheduler() {
    let Some(test) = Scheduler::new() else { return };
    let home = &test.gateway.replay.home;
    let root = test.gateway.replay.root();
    let task = root.join("task.json");
    let node = home.join("network/node.json");
    test.step(0, home, true);
    assert!(!task.exists());
    test.step(1, home, false);
    test.step(2, home, false);
    assert!(!node.exists());
    test.step(3, home, false);
    let before = fs::read(&task).unwrap();
    let foreign = root.join("other home");
    test.step(4, &foreign, false);
    assert!(!foreign.exists());
    assert_eq!(fs::read(&task).unwrap(), before);
    let unrecognized =
        String::from_utf8(before.clone())
            .unwrap()
            .replacen("-EncodedCommand", "-Command", 1);
    assert_ne!(unrecognized.as_bytes(), before);
    fs::write(&task, &unrecognized).unwrap();
    test.step(5, home, false);
    assert_eq!(fs::read(&task).unwrap(), unrecognized.as_bytes());
    fs::write(&task, &before).unwrap();
    assert_eq!(test.gateway.node().request("GET", "/healthz").status(), 200);
    test.step(6, home, false);
    assert!(home.join("network/disabled").exists());
    assert!(!node.exists());
    test.step(7, home, false);
    test.step(8, home, false);
    test.step(9, home, false);
    assert!(!task.exists());
    assert!(!node.exists());
    assert!(home.join("network/disabled").exists());
    let calls = fs::read_to_string(root.join("calls")).unwrap();
    assert_eq!(
        calls
            .trim_start_matches('\u{feff}')
            .split_whitespace()
            .collect::<Vec<_>>(),
        windows_recording::<String>(SCHEDULER, "calls.json")
    );
    test.gateway.replay.check_budget(SCHEDULER);
}
