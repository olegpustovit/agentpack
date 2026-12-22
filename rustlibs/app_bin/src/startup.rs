use app_core::auth::{Auth, AuthError, Token, TokenStorage};
use app_core::client::{Client, ErrorKind};
use app_core::conversation::Wake;
use app_core::gateway::{self, Gateway};
use app_core::readers::status::Status;
use app_core::snapshot::Cache;
use app_core::store::{SessionRow, Store};
use app_ui::Route;
use app_ui::gateway::{GatewayAction, GatewayForm};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

const BOOT_TIMEOUT: f64 = 10.0;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) const TOKEN_STORAGE: app_core::auth::TokenStorage = crate::apple::keychain::STORAGE;
#[cfg(target_os = "linux")]
pub(super) const TOKEN_STORAGE: app_core::auth::TokenStorage = app_core::auth::linux::STORAGE;

#[derive(Default)]
pub(super) struct SignOutWorker(Option<mpsc::Sender<Gateway>>);

impl SignOutWorker {
    pub fn start(&mut self, data: Option<PathBuf>) -> std::io::Result<()> {
        if self.0.is_some() {
            return Ok(());
        }
        let (send, receive) = mpsc::channel::<Gateway>();
        std::thread::Builder::new().name("gateway-sign-out".into()).spawn(move || {
            let mut pending = data.and_then(|data| gateway::load(&data).ok()).unwrap_or_default();
            let mut wait = Duration::from_secs(30);
            loop {
                pending.retain(|gateway| app_core::auth::finish_sign_outs(gateway, TOKEN_STORAGE).is_err());
                let next = if pending.is_empty() {
                    receive.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
                } else {
                    receive.recv_timeout(wait)
                };
                match next {
                    Ok(gateway) => {
                        wait = Duration::from_secs(30);
                        if !pending.iter().any(|entry| entry.origin() == gateway.origin()) { pending.push(gateway); }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => wait = (wait * 2).min(Duration::from_secs(3600)),
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })?;
        self.0 = Some(send);
        Ok(())
    }

    pub fn schedule(&mut self, gateway: Gateway) -> std::io::Result<()> {
        self.start(None)?;
        self.0.as_ref().unwrap().send(gateway).map_err(std::io::Error::other)
    }
}

#[derive(Clone)]
pub(super) struct Setup {
    pub gateway: Gateway,
    pub data: PathBuf,
    pub snapshot_sign_in: Option<Token>,
}

pub(super) fn restore(fixtures: bool) -> (Store, Option<Setup>) {
    #[cfg(feature = "fixtures")]
    if fixtures {
        return (app_core::fixtures::store(), None);
    }
    #[cfg(not(feature = "fixtures"))]
    let _ = fixtures;
    let saved = || {
        let data = gateway::config_dir().ok()?;
        let gateway = gateway::load(&data).ok()?.into_iter().next()?;
        let snapshot_sign_in = TOKEN_STORAGE.token(gateway.origin()).ok().flatten();
        let store = snapshot_sign_in
            .as_ref()
            .and_then(|token| {
                let mut cache = Cache::system(gateway.origin()).ok()?;
                cache.bind_to(token);
                cache.load().ok().map(Store::from_snapshot)
            })
            .unwrap_or_default();
        Some((store, Some(Setup { gateway, data, snapshot_sign_in })))
    };
    saved().unwrap_or_default()
}

#[derive(Default)]
pub(super) struct Connection {
    pub form: GatewayForm,
    pub visible: bool,
    pub destination: Option<Route>,
    pub discard_snapshot: bool,
    selected: Option<Setup>,
    cached_gateway: Option<Box<str>>,
    worker: Option<Receiver<Outcome>>,
    boot_until: Option<f64>,
    probe_at: Option<f64>,
    wake: Option<Wake>,
}

enum Job {
    #[cfg(not(target_os = "ios"))]
    Startup(Option<Setup>),
    Probe(Option<Setup>),
    Address(String),
    Authenticate(Setup, String, String, String),
}

struct Outcome {
    selected: Option<Setup>,
    status: Option<Status>,
    ready: Option<Ready>,
    error: Option<AuthError>,
    unreachable: bool,
    discard_snapshot: bool,
}

pub(super) struct Ready {
    pub client: Client,
    pub storage: TokenStorage,
    pub sessions: Option<Vec<SessionRow>>,
}

pub(super) struct Probe {
    outcome: Receiver<Outcome>,
    wake: Arc<OnceLock<Wake>>,
}

#[cfg(not(target_os = "ios"))]
impl Probe {
    pub fn spawn(
        restore: impl FnOnce() -> (Store, Option<Setup>) + Send + 'static,
        storage: TokenStorage,
        snapshot: Option<Cache>,
    ) -> std::io::Result<(Receiver<(Store, Option<Setup>)>, Self)> {
        let (send_store, store) = mpsc::sync_channel(1);
        let (send_outcome, outcome) = mpsc::sync_channel(1);
        let wake = Arc::new(OnceLock::<Wake>::new());
        let window = wake.clone();
        std::thread::Builder::new()
            .name("gateway-startup".into())
            .spawn(move || {
                let (store, setup) = restore();
                if send_store.send((store, setup.clone())).is_ok() {
                    let ready = connect(Job::Startup(setup), storage, snapshot);
                    if send_outcome.send(ready).is_ok() {
                        if let Some(wake) = window.get() {
                            wake();
                        }
                    }
                }
            })?;
        Ok((store, Self { outcome, wake }))
    }
}

impl Connection {
    pub fn start(
        &mut self,
        setup: Option<Setup>,
        cached: bool,
        now: f64,
        wake: Wake,
        probe: Option<Probe>,
    ) {
        self.visible = !cached;
        self.cached_gateway = setup
            .as_ref()
            .filter(|_| cached)
            .map(|setup| setup.gateway.origin().into());
        #[cfg(target_os = "ios")]
        if setup.is_none() {
            return;
        }
        self.begin(Job::Probe(setup), now, wake, probe);
    }

    pub fn action(&mut self, action: GatewayAction, now: f64, wake: Wake) {
        if matches!(action, GatewayAction::Redraw) {
            return;
        }
        if matches!(action, GatewayAction::ViewSessions) {
            self.visible = false;
            return;
        }
        if self.worker.is_some() {
            return;
        }
        let job = match action {
            #[cfg(not(target_os = "ios"))]
            GatewayAction::Local => Job::Probe(None),
            GatewayAction::Connect(address) => Job::Address(address),
            GatewayAction::Retry => Job::Probe(self.selected.clone()),
            GatewayAction::Authenticate {
                email,
                password,
                confirm,
            } => {
                let Some(setup) = self.selected.clone() else {
                    return;
                };
                Job::Authenticate(setup, email, password, confirm)
            }
            GatewayAction::ViewSessions | GatewayAction::Redraw => unreachable!(),
        };
        self.begin(job, now, wake, None);
    }

    pub fn signed_out(&mut self, status: Option<Status>, route: &Route) {
        self.form = GatewayForm::default();
        self.form.status = status;
        self.visible = true;
        if !matches!(route, Route::Login { .. }) {
            self.destination = Some(route.clone());
        }
    }

    pub fn cached_gateway_changed(&mut self, gateway: &Gateway) -> bool {
        self.cached_gateway
            .take()
            .is_some_and(|origin| &*origin != gateway.origin())
    }

    pub fn deadline(&self) -> Option<f64> {
        [self.boot_until, self.probe_at]
            .into_iter()
            .flatten()
            .min_by(f64::total_cmp)
    }

    pub fn drain(&mut self, now: f64, redraw: &mut bool) -> Option<(Setup, Status, Ready)> {
        let timeout = self.boot_until.is_some_and(|until| now >= until);
        if timeout {
            self.boot_until = None;
            self.probe_at = None;
            self.form.since = None;
            self.form.unreachable = true;
            self.visible = true;
            *redraw = true;
        }
        if self.probe_at.is_some_and(|at| now >= at) {
            self.probe_at = None;
            self.spawn(Job::Probe(self.selected.clone()));
        }
        let outcome = match self.worker.as_ref()?.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Outcome {
                selected: self.selected.clone(),
                status: None,
                ready: None,
                error: Some("Couldn’t reach the gateway".into()),
                unreachable: true,
                discard_snapshot: false,
            },
        };
        self.worker = None;
        self.discard_snapshot = outcome.discard_snapshot;
        self.selected = outcome.selected;
        *redraw = true;
        self.form.error = outcome.error;
        if outcome.unreachable && !timeout && self.boot_until.is_some() {
            self.probe_at = Some(now + 1.0);
            return None;
        }
        self.boot_until = None;
        self.form.since = None;
        self.form.unreachable = outcome.unreachable;
        match (self.selected.as_ref(), outcome.status, outcome.ready) {
            (Some(setup), Some(status), Some(ready)) => {
                self.form = GatewayForm::default();
                self.visible = false;
                return Some((setup.clone(), status, ready));
            }
            (_, status, _) => self.form.status = status,
        }
        if self
            .form
            .status
            .as_ref()
            .is_some_and(|status| status.joining)
        {
            self.probe_at = Some(now + 1.0);
        }
        self.visible = true;
        None
    }

    fn begin(&mut self, job: Job, now: f64, wake: Wake, probe: Option<Probe>) {
        if !matches!(job, Job::Authenticate(..)) {
            let address = std::mem::take(&mut self.form.address);
            self.form = GatewayForm::default();
            self.form.address = address;
            self.boot_until = Some(now + BOOT_TIMEOUT);
        }
        self.form.since = Some(now);
        self.form.error = None;
        self.probe_at = None;
        self.wake = Some(wake.clone());
        if let Some(probe) = probe {
            let _ = probe.wake.set(wake);
            self.worker = Some(probe.outcome);
        } else {
            self.spawn(job);
        }
    }

    fn spawn(&mut self, job: Job) {
        let Some(wake) = self.wake.clone() else {
            return;
        };
        let (send, receive) = mpsc::sync_channel(1);
        let spawn = std::thread::Builder::new()
            .name("gateway-connect".into())
            .spawn(move || {
                let outcome = connect(job, TOKEN_STORAGE, None);
                let _ = send.send(outcome);
                wake();
            });
        if spawn.is_ok() {
            self.worker = Some(receive);
        } else {
            self.boot_until = None;
            self.form.since = None;
            self.form.unreachable = true;
            self.visible = true;
        }
    }
}

fn connect(job: Job, storage: TokenStorage, snapshot: Option<Cache>) -> Outcome {
    #[cfg(not(target_os = "ios"))]
    let (startup, configured) = (
        matches!(&job, Job::Startup(_)),
        matches!(&job, Job::Startup(Some(_))),
    );
    #[cfg(target_os = "ios")]
    let (startup, configured) = (false, false);
    let (selected, credentials) = match job {
        #[cfg(not(target_os = "ios"))]
        Job::Startup(setup) => (setup.map_or_else(local, Ok), None),
        Job::Probe(Some(setup)) => (Ok(setup), None),
        Job::Probe(None) => (local(), None),
        Job::Address(address) => (setup_for_address(&address), None),
        Job::Authenticate(setup, email, password, confirm) => {
            (Ok(setup), Some((email, password, confirm)))
        }
    };
    let mut outcome = Outcome {
        selected: None,
        status: None,
        ready: None,
        error: None,
        unreachable: false,
        discard_snapshot: false,
    };
    let setup = match selected {
        Ok(setup) => setup,
        Err(error) => {
            outcome.unreachable = error.message == "Couldn’t reach the gateway";
            outcome.error = Some(error);
            return outcome;
        }
    };
    outcome.selected = Some(setup.clone());
    let result = (|| {
        let mut client = Client::new(setup.gateway.clone(), storage)
            .map_err(|_| "Couldn't read your gateway sign-in.")?;
        if let Some(snapshot) = snapshot {
            client = client.with_snapshot(snapshot);
        }
        outcome.discard_snapshot = setup
            .snapshot_sign_in
            .as_ref()
            .is_some_and(|token| !client.uses_sign_in(token));
        let mut status = client.status();
        if matches!(&status, Err(error) if error.kind == ErrorKind::SignedOut) {
            status = client.status();
        }
        outcome.discard_snapshot |= client.auth() == Auth::SignedOut;
        let status = status.map_err(|error| {
            outcome.unreachable = error.kind == ErrorKind::Unreachable;
            AuthError {
                message: error
                    .kind
                    .unavailable_label()
                    .unwrap_or("Couldn't read gateway status."),
                trace: error.trace,
            }
        })?;
        outcome.status = Some(status);
        if !configured {
            let mut gateways =
                gateway::load(&setup.data).map_err(|_| "Couldn't read saved gateways.")?;
            gateways.retain(|candidate| {
                candidate.origin() != setup.gateway.origin()
                    && !(candidate.is_local() && setup.gateway.is_local())
            });
            gateways.insert(0, setup.gateway.clone());
            gateway::save(&setup.data, &gateways)
                .map_err(|_| "Couldn't save the gateway address.")?;
        }
        if let Some((email, password, confirm)) = credentials {
            let status = outcome.status.as_mut().expect("status was stored");
            if status.joining {
                return Err("Waiting for accounts".into());
            }
            if !status.claimed {
                client.claim(
                    &email,
                    &password,
                    &confirm,
                    status.legacy.then_some(password.as_str()),
                )?;
                status.claimed = true;
                status.legacy = false;
            }
            client.sign_in(&email, &password)?;
            outcome.status = Some(client.status().map_err(|error| {
                AuthError {
                    message: error
                        .kind
                        .unavailable_label()
                        .unwrap_or("Couldn't read gateway status."),
                    trace: error.trace,
                }
            })?);
        }
        let status = outcome.status.as_mut().expect("status was stored");
        if status.authenticated && client.auth() == Auth::SignedIn {
            let sessions = if startup {
                client.sessions().ok()
            } else {
                None
            };
            if client.auth() == Auth::SignedOut {
                outcome.discard_snapshot = true;
                status.authenticated = false;
                status.email = Box::default();
            } else if startup
                && !storage.token(setup.gateway.origin())
                    .is_ok_and(|saved| saved.is_some_and(|token| client.uses_sign_in(&token)))
            {
                outcome.discard_snapshot = true;
                outcome.unreachable = true;
                return Err("Couldn't read your gateway sign-in.".into());
            } else {
                outcome.ready = Some(Ready {
                    client,
                    storage,
                    sessions,
                });
            }
        }
        Ok(())
    })();
    outcome.error = result.err();
    if outcome.unreachable && setup.gateway.is_local() {
        if let Some(found) = local().ok().filter(|found| found.gateway.origin() != setup.gateway.origin()) {
            return if storage.move_sign_in(setup.gateway.origin(), found.gateway.origin()).is_ok() {
                connect(Job::Probe(Some(found)), storage, None)
            } else {
                outcome
            };
        }
    }
    outcome
}

fn setup_for_address(address: &str) -> Result<Setup, AuthError> {
    Ok(Setup {
        gateway: Gateway::new(address, "", "Gateway")?,
        data: gateway::config_dir().map_err(|_| "Couldn't open the app configuration.")?,
        snapshot_sign_in: None,
    })
}

fn local() -> Result<Setup, AuthError> {
    let data = gateway::config_dir().map_err(|_| "Couldn't open the app configuration.")?;
    let bundled = std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("ap"));
    let ap = bundled
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("ap"));
    let gateway = gateway::local(&ap).map_err(|_| "Couldn’t reach the gateway")?;
    Ok(Setup {
        gateway,
        data,
        snapshot_sign_in: None,
    })
}

#[cfg(test)]
#[test]
fn gateway_boot_waits_ten_seconds_before_showing_retry() {
    let mut connection = Connection {
        boot_until: Some(12.0),
        ..Connection::default()
    };
    let mut redraw = false;
    assert!(connection.drain(11.999, &mut redraw).is_none());
    assert!(!redraw && !connection.form.unreachable);
    assert!(connection.drain(12.0, &mut redraw).is_none());
    assert!(redraw && connection.form.unreachable);
    assert_eq!(connection.deadline(), None);
}

#[cfg(test)]
#[test]
fn gateway_claim_connects_and_keeps_the_chosen_address() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    let temp = std::env::temp_dir().join(format!("ap-p4-claim-{}", std::process::id()));
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    let served = std::thread::spawn(move || {
        for (request, response) in [
            ("GET /api/status", r#"{"claimed":false}"#.to_owned()),
            ("POST /api/claim", "{}".to_owned()),
            (
                "POST /api/login",
                format!(r#"{{"token":"app-{}"}}"#, "a".repeat(64)),
            ),
            (
                "GET /api/status",
                r#"{"claimed":true,"authenticated":true,"email":"owner@example.test"}"#.to_owned(),
            ),
        ] {
            let (mut wire, _) = server.accept().unwrap();
            wire.set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let mut reader = BufReader::new(&mut wire);
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            assert!(first.starts_with(&format!("{request} ")));
            let mut length = 0;
            for line in reader.by_ref().lines() {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                if let Some((header, value)) = line.split_once(':') {
                    if header.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap();
                    }
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            write!(wire, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
        }
    });
    let gateway = Gateway::new(&address, "", "Fixture").unwrap();
    let result = connect(
        Job::Authenticate(
            Setup {
                gateway,
                data: temp.clone(),
                snapshot_sign_in: None,
            },
            "owner@example.test".into(),
            "fixture-owner-password".into(),
            "fixture-owner-password".into(),
        ),
        app_core::auth::TokenStorage {
            save: |_, _| Ok(()),
            load: |_| Ok(None),
        },
        None,
    );
    assert!(result.error.is_none());
    assert!(
        result
            .status
            .is_some_and(|status| status.claimed && status.authenticated)
    );
    assert_eq!(gateway::load(&temp).unwrap()[0].origin(), address);
    served.join().unwrap();
    std::fs::remove_dir_all(temp).unwrap();
}

#[cfg(test)]
#[test]
#[cfg(not(target_os = "ios"))]
fn startup_fetches_sessions_on_the_status_connection() {
    let (connection, ready) = startup_session_response(200, SignInChange::None);
    let (_, status, ready) = ready.expect("authenticated startup outcome");
    assert!(status.authenticated && !connection.visible && !connection.discard_snapshot);
    assert_eq!(ready.sessions.unwrap()[0].id.as_ref(), "live");
}

#[cfg(all(test, not(target_os = "ios")))]
#[test]
fn startup_keeps_the_snapshot_on_a_read_failure_and_discards_it_on_revocation() {
    let (connection, ready) = startup_session_response(503, SignInChange::None);
    assert!(!connection.discard_snapshot);
    assert!(ready.expect("runtime can retry the failed read").2.sessions.is_none());

    let (connection, ready) = startup_session_response(401, SignInChange::None);
    assert!(connection.discard_snapshot && connection.visible && ready.is_none());
    assert!(!connection.form.status.unwrap().authenticated);

    let (connection, ready) = startup_session_response(503, SignInChange::BeforeConnect);
    assert!(connection.discard_snapshot && ready.is_some());

    let (connection, ready) = startup_session_response(200, SignInChange::DuringRead);
    assert!(connection.discard_snapshot && ready.is_none());
    assert!(connection.probe_at.is_some());
}

#[cfg(all(test, not(target_os = "ios")))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum SignInChange {
    None,
    BeforeConnect,
    DuringRead,
}

#[cfg(all(test, not(target_os = "ios")))]
fn startup_session_response(
    sessions_status: u16,
    sign_in_change: SignInChange,
) -> (Connection, Option<(Setup, Status, Ready)>) {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    static REPLACED: AtomicBool = AtomicBool::new(false);
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    let worker = std::thread::spawn(move || {
        let (wire, _) = server.accept().unwrap();
        wire.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut wire = BufReader::new(wire);
        for (path, code, body) in [
            ("/api/status", 200, r#"{"authenticated":true,"claimed":true,"email":"owner@example.test"}"#),
            ("/api/sessions", sessions_status, r#"[{"id":"live","node_id":"desk"}]"#),
        ] {
            let mut line = String::new();
            wire.read_line(&mut line).unwrap();
            assert!(line.starts_with(&format!("GET {path} ")));
            let mut authorized = false;
            loop {
                line.clear();
                assert!(wire.read_line(&mut line).unwrap() > 0);
                if line.trim().is_empty() {
                    break;
                }
                authorized |= line
                    .to_ascii_lowercase()
                    .starts_with("authorization: bearer app-");
            }
            assert!(authorized);
            if sign_in_change == SignInChange::DuringRead && path == "/api/sessions" {
                REPLACED.store(true, Ordering::Release);
            }
            let reply = format!(
                "HTTP/1.1 {code} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            wire.get_mut().write_all(reply.as_bytes()).unwrap();
        }
    });
    let mut storage = TokenStorage {
        save: |_, _| Ok(()),
        load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
    };
    let snapshot_storage = if sign_in_change == SignInChange::BeforeConnect {
        TokenStorage { load: |_| Ok(Some(format!("app-{}", "b".repeat(64)))), ..storage }
    } else {
        storage
    };
    let setup = Setup {
        gateway: Gateway::new(&address, "", "Fixture").unwrap(),
        data: PathBuf::new(),
        snapshot_sign_in: snapshot_storage.token(&address).unwrap(),
    };
    if sign_in_change == SignInChange::DuringRead {
        REPLACED.store(false, Ordering::Relaxed);
        storage.load = |_| {
            let digit = if REPLACED.load(Ordering::Acquire) { "b" } else { "a" };
            Ok(Some(format!("app-{}", digit.repeat(64))))
        };
    }
    let (store, probe) = Probe::spawn(|| (Store::default(), Some(setup)), storage, None).unwrap();
    let (_, setup) = store.recv_timeout(Duration::from_secs(2)).unwrap();
    worker.join().unwrap();
    let (awake, signaled) = mpsc::sync_channel(1);
    let mut connection = Connection::default();
    connection.start(
        setup,
        true,
        1.0,
        Arc::new(move || {
            let _ = awake.try_send(());
        }),
        Some(probe),
    );
    let mut redraw = false;
    let mut ready = connection.drain(1.0, &mut redraw);
    if !redraw {
        signaled.recv_timeout(Duration::from_secs(2)).unwrap();
        ready = connection.drain(1.0, &mut redraw);
    }
    assert!(redraw, "startup outcome should trigger a redraw");
    (connection, ready)
}

#[cfg(test)]
#[test]
fn cached_gateway_is_retained_only_for_the_initial_origin() {
    let mut connection = Connection {
        cached_gateway: Some("https://first.example".into()),
        ..Connection::default()
    };
    let first = Gateway::new("https://first.example", "", "First").unwrap();
    let second = Gateway::new("https://second.example", "", "Second").unwrap();
    assert!(!connection.cached_gateway_changed(&first));
    connection.cached_gateway = Some(first.origin().into());
    assert!(connection.cached_gateway_changed(&second));
    assert!(!connection.cached_gateway_changed(&second));
}
