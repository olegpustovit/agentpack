use app_core::auth::AuthError;
use app_core::client::{Client, ErrorKind};
use app_core::conversation::Wake;
use app_core::gateway::{self, Gateway};
use app_core::readers::status::Status;
use app_core::snapshot::Cache;
use app_core::store::Store;
use app_ui::gateway::{GatewayAction, GatewayForm};
use app_ui::Route;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

const BOOT_TIMEOUT: f64 = 10.0;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) const TOKEN_STORAGE: app_core::auth::TokenStorage = crate::apple::keychain::STORAGE;
#[cfg(target_os = "linux")]
pub(super) const TOKEN_STORAGE: app_core::auth::TokenStorage = app_core::auth::linux::STORAGE;

#[derive(Clone)]
pub(super) struct Setup {
    pub gateway: Gateway,
    pub data: PathBuf,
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
        let saved = (TOKEN_STORAGE.load)(gateway.origin()).ok().flatten();
        let store = if saved.is_some() {
            Cache::system(gateway.origin())
                .and_then(|cache| cache.load())
                .map(Store::from_snapshot)
                .unwrap_or_default()
        } else {
            Store::default()
        };
        Some((store, Some(Setup { gateway, data })))
    };
    saved().unwrap_or_default()
}

#[derive(Default)]
pub(super) struct Connection {
    pub form: GatewayForm,
    pub visible: bool,
    pub destination: Option<Route>,
    selected: Option<Setup>,
    cached_gateway: Option<Box<str>>,
    worker: Option<Receiver<Outcome>>,
    boot_until: Option<f64>,
    probe_at: Option<f64>,
    wake: Option<Wake>,
}

enum Job {
    Probe(Option<Setup>),
    Address(String),
    Authenticate(Setup, String, String, String),
}

struct Outcome {
    selected: Option<Setup>,
    status: Option<Status>,
    error: Option<AuthError>,
    unreachable: bool,
}

impl Connection {
    pub fn start(&mut self, setup: Option<Setup>, cached: bool, now: f64, wake: Wake) {
        self.visible = !cached;
        self.cached_gateway = setup.as_ref().filter(|_| cached).map(|setup| setup.gateway.origin().into());
        #[cfg(target_os = "ios")]
        if setup.is_none() {
            return;
        }
        self.begin(Job::Probe(setup), now, wake);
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
        self.begin(job, now, wake);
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
        self.cached_gateway.take().is_some_and(|origin| &*origin != gateway.origin())
    }

    pub fn deadline(&self) -> Option<f64> {
        [self.boot_until, self.probe_at]
            .into_iter()
            .flatten()
            .min_by(f64::total_cmp)
    }

    pub fn drain(&mut self, now: f64, redraw: &mut bool) -> Option<(Setup, Status)> {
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
                error: Some("Couldn’t reach the gateway".into()),
                unreachable: true,
            },
        };
        self.worker = None;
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
        if let (Some(setup), Some(status)) = (self.selected.as_ref(), outcome.status.as_ref()) {
            if status.authenticated {
                self.form = GatewayForm::default();
                self.visible = false;
                return Some((setup.clone(), status.clone()));
            }
        }
        self.form.status = outcome.status;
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

    fn begin(&mut self, job: Job, now: f64, wake: Wake) {
        if !matches!(job, Job::Authenticate(..)) {
            let address = std::mem::take(&mut self.form.address);
            self.form = GatewayForm::default();
            self.form.address = address;
            self.boot_until = Some(now + BOOT_TIMEOUT);
        }
        self.form.since = Some(now);
        self.form.error = None;
        self.probe_at = None;
        self.wake = Some(wake);
        self.spawn(job);
    }

    fn spawn(&mut self, job: Job) {
        let Some(wake) = self.wake.clone() else {
            return;
        };
        let (send, receive) = mpsc::sync_channel(1);
        let spawn = std::thread::Builder::new()
            .name("gateway-connect".into())
            .spawn(move || {
                let outcome = connect(job, TOKEN_STORAGE);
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

fn connect(job: Job, storage: app_core::auth::TokenStorage) -> Outcome {
    let (selected, credentials) = match job {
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
        error: None,
        unreachable: false,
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
        let status = client.status().map_err(|error| {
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
        let mut gateways =
            gateway::load(&setup.data).map_err(|_| "Couldn't read saved gateways.")?;
        gateways.retain(|candidate| candidate.origin() != setup.gateway.origin());
        gateways.insert(0, setup.gateway);
        gateway::save(&setup.data, &gateways).map_err(|_| "Couldn't save the gateway address.")?;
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
        Ok(())
    })();
    outcome.error = result.err();
    outcome
}

fn setup_for_address(address: &str) -> Result<Setup, AuthError> {
    Ok(Setup {
        gateway: Gateway::new(address, "", "Gateway")?,
        data: gateway::config_dir().map_err(|_| "Couldn't open the app configuration.")?,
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
    Ok(Setup { gateway, data })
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
            },
            "owner@example.test".into(),
            "fixture-owner-password".into(),
            "fixture-owner-password".into(),
        ),
        app_core::auth::TokenStorage {
            save: |_, _| Ok(()),
            load: |_| Ok(None),
        },
    );
    assert!(result.error.is_none());
    assert!(result
        .status
        .is_some_and(|status| status.claimed && status.authenticated));
    assert_eq!(gateway::load(&temp).unwrap()[0].origin(), address);
    served.join().unwrap();
    std::fs::remove_dir_all(temp).unwrap();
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
