use crate::desktop::App;
#[cfg(target_os = "macos")]
use crate::desktop::{open_startup_window, reveal_startup};
use crate::startup::{Probe, Setup};
use app_core::auth::TokenStorage;
use app_core::client::Client;
use app_core::gateway::Gateway;
use app_core::store::Store;
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

static TOKEN: Mutex<Option<String>> = Mutex::new(None);
const STORAGE: TokenStorage = TokenStorage {
    save: |_, token| {
        *TOKEN.lock().unwrap() = token.map(str::to_owned);
        Ok(())
    },
    load: |_| Ok(TOKEN.lock().unwrap().clone()),
};

struct GatewayProcess(Child);

impl Drop for GatewayProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn serve(home: &Path) -> Result<(GatewayProcess, Gateway), String> {
    let binary = std::env::var_os("AP_NATIVE_TEST_HOST")
        .ok_or("Set AP_NATIVE_TEST_HOST to a local ap-host build")?;
    let binary = std::fs::canonicalize(binary).map_err(|error| error.to_string())?;
    let mut command = Command::new(binary);
    command.env_clear().current_dir(home);
    for key in ["HOME", "AGENTPACK_HOME", "AGENTPACK_TEST_HOME", "TMPDIR"] {
        command.env(key, home);
    }
    for (key, name) in [
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_RUNTIME_DIR", "runtime"),
        ("AGENTPACK_STAGING_ROOT", "staging"),
        ("TS_SOCKET", "no-tailscale.sock"),
    ] {
        command.env(key, home.join(name));
    }
    let mut process = GatewayProcess(
        command
            .env("AGENTPACK_ACTIVE_PROBES", "0")
            .args(["serve-browser", "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| error.to_string())?,
    );
    let stdout = process.0.stdout.take().unwrap();
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut address = String::new();
        let _ = send.send(reader.read_line(&mut address).map(|_| address));
        let _ = io::copy(&mut reader, &mut io::sink());
    });
    let address = receive
        .recv_timeout(Duration::from_secs(15))
        .map_err(|error| format!("Waiting for the isolated gateway timed out ({error})"))?
        .map_err(|error| error.to_string())?;
    let gateway = Gateway::new(address.trim(), "", "Idle performance gateway")
        .map_err(|error| error.to_string())?;
    Ok((process, gateway))
}

fn process_cpu() -> Result<f64, String> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // The process clock includes the network and layout workers.
    if unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut time) } != 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(time.tv_sec as f64 + time.tv_nsec as f64 / 1e9)
}

pub(super) fn run() -> Result<(), String> {
    let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
    let (_gateway_process, gateway) = serve(scratch.path())?;
    let mut client = Client::new(gateway.clone(), STORAGE).map_err(|error| error.to_string())?;
    let email = "idle-perf@example.invalid";
    let password = "synthetic idle performance password";
    client
        .claim(email, password, password, None)
        .map_err(|error| error.message)?;
    client
        .sign_in(email, password)
        .map_err(|error| error.message)?;
    // This loopback fixture has no Tailscale service.
    client.change_sharing(false).map_err(|error| format!("Disable mesh discovery for the idle fixture: {error:?}"))?;
    drop(client);

    mem_sys::set_peer(pxui::library_counter);
    let setup = Setup {
        gateway,
        data: scratch.path().join("app"),
        snapshot_sign_in: None,
    };
    let (restore, probe) = Probe::spawn(move || (Store::default(), Some(setup)), STORAGE, None)
        .map_err(|error| error.to_string())?;
    #[cfg(target_os = "macos")]
    let mut window = open_startup_window()?;
    #[cfg(target_os = "linux")]
    let mut window = pxui_host::Window::open("Agentpack", 1200, 800)?;
    let mut app = App::open(&mut window, Store::default(), None)?;
    let (_, setup) = restore.recv().map_err(|_| "Idle startup probe stopped")?;
    app.start_connection(&window, setup, Some(probe));
    #[cfg(target_os = "macos")]
    reveal_startup(&mut app, &mut window)?;

    let settle_by = window.time() + 15.0;
    loop {
        let quiet_until = (window.time() + 1.0).min(settle_by);
        let before = mem_sys::alloc_count();
        app.wait_for_work(&mut window, Some(quiet_until));
        let now = window.time();
        if !app.pump(&mut window)? {
            return Err("The idle window closed during startup".into());
        }
        let frame = app.frame(&mut window, now, false)?;
        if now >= quiet_until
            && frame.is_none()
            && mem_sys::alloc_count() == before
            && app.app.shell().alerts.events_connected()
            && app.next_wake(now, None).is_none()
        {
            break;
        }
        if now >= settle_by {
            return Err(format!("The signed-in app did not settle: events connected {}, drew {}, allocations {}, next wake {:?}",
                app.app.shell().alerts.events_connected(), frame.is_some(), mem_sys::alloc_count() - before, app.next_wake(now, None).map(|at| at - now)));
        }
    }

    let cpu_before = process_cpu()?;
    let before = mem_sys::alloc_count();
    let started = Instant::now();
    let deadline = window.time() + 600.0;
    let mut frames = 0;
    let mut wakes = 0;
    loop {
        app.wait_for_work(&mut window, Some(deadline));
        let now = window.time();
        if !app.pump(&mut window)? {
            return Err("The idle window closed during measurement".into());
        }
        frames += usize::from(app.frame(&mut window, now, false)?.is_some());
        if !app.app.shell().alerts.events_connected() || app.next_wake(now, None).is_some() {
            return Err("The idle app lost its event stream or scheduled work".into());
        }
        if now >= deadline {
            break;
        }
        wakes += 1;
    }
    let elapsed = started.elapsed().as_secs_f64();
    let allocs = mem_sys::alloc_count() - before;
    let cpu = 100.0 * (process_cpu()? - cpu_before) / elapsed;
    println!("PERF idle-600 seconds={elapsed:.3} frames={frames} allocs={allocs} wakes={wakes} cpu_pct={cpu:.4}");
    check_budget(frames, allocs, cpu)
}

fn check_budget(frames: usize, allocs: u64, cpu: f64) -> Result<(), String> {
    if frames != 0 || allocs != 0 || cpu >= 0.2 {
        return Err("The signed-in idle app exceeded its frame, allocation or CPU budget".into());
    }
    Ok(())
}

#[test]
fn live_idle_budget_rejects_work_and_cpu_at_the_limit() {
    assert!(check_budget(0, 0, 0.199).is_ok());
    assert!(check_budget(1, 0, 0.0).is_err());
    assert!(check_budget(0, 1, 0.0).is_err());
    assert!(check_budget(0, 0, 0.2).is_err());
}
