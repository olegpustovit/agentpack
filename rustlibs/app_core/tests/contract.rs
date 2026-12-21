//! Run with AP_NATIVE_TEST_HOST pointing to a local, pinned development build of ap-host.
use app_core::auth::{Auth, TokenStorage};
use app_core::client::{Client, ErrorKind};
use app_core::gateway::Gateway;
use std::io::{self, BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

const EMAIL: &str = "native-fixture@example.com";
const PASSWORD: &str = "synthetic native fixture password";

struct GatewayProcess(Child);

impl Drop for GatewayProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

static SAVED: Mutex<Option<String>> = Mutex::new(None);

const STORAGE: TokenStorage = TokenStorage {
    save: |_, token| {
        *SAVED.lock().unwrap() = token.map(str::to_owned);
        Ok(())
    },
    load: |_| Ok(SAVED.lock().unwrap().clone()),
};

fn serve() -> Option<(GatewayProcess, Gateway)> {
    let binary = std::env::var_os("AP_NATIVE_TEST_HOST")?;
    // cargo t supplies temporary HOME, AGENTPACK_HOME and XDG paths. Refuse a standalone run.
    let root = std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t");
    assert_eq!(std::env::var_os("AGENTPACK_HOME").as_ref(), Some(&root));
    let root = std::path::PathBuf::from(root).join(format!("contract-{}", std::process::id()));
    let mut command = Command::new(binary);
    command.env_clear().env("AGENTPACK_ACTIVE_PROBES", "0");
    for key in [
        "HOME",
        "AGENTPACK_HOME",
        "AGENTPACK_TEST_HOME",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_RUNTIME_DIR",
        "TS_SOCKET",
    ] {
        command.env(
            key,
            std::env::var_os(key).expect("isolated cargo t environment"),
        );
    }
    command.env("AGENTPACK_HOME", root);
    let mut process = GatewayProcess(
        command
            .args(["serve-browser", "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let stdout = process.0.stdout.take().unwrap();
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let result = reader.read_line(&mut line).map(|_| line);
        let _ = send.send(result);
        let _ = io::copy(&mut reader, &mut io::sink());
    });
    let address = receive
        .recv_timeout(Duration::from_millis(1500))
        .unwrap()
        .unwrap();
    let gateway = Gateway::new(&address, "", "Contract gateway").unwrap();
    Some((process, gateway))
}

#[test]
fn auth_contract_claim_sign_in_and_revoke() {
    let Some((_process, gateway)) = serve() else {
        eprintln!("AP_NATIVE_TEST_HOST is required for the live gateway contract");
        return;
    };
    let mut client = Client::new(gateway.clone(), STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let mut prior = Client::new(gateway, STORAGE).unwrap();
    assert_eq!(prior.auth(), Auth::SignedIn);
    assert!(client.get("/api/sessions").is_ok());
    client.sign_out().unwrap();
    assert_eq!(
        client.get("/api/sessions").unwrap_err().kind,
        ErrorKind::SignedOut
    );
    assert_eq!(
        prior.get("/api/sessions").unwrap_err().kind,
        ErrorKind::SignedOut
    );
    assert_eq!(prior.auth(), Auth::SignedOut);
    assert!(SAVED.lock().unwrap().is_none());
}

#[test]
fn readers_contract_live_gateway() {
    let Some((_process, gateway)) = serve() else {
        eprintln!("AP_NATIVE_TEST_HOST is required for the live gateway contract");
        return;
    };
    let mut client = Client::new(gateway, STORAGE).unwrap();
    assert!(!client.status().unwrap().claimed);
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let status = client.status().unwrap();
    assert!(status.claimed && status.authenticated);
    assert_eq!(&*status.email, EMAIL);
    assert!(client.sessions().unwrap().is_empty());
    assert!(client.projects(None).unwrap().is_empty());
    assert!(client
        .nodes()
        .unwrap()
        .iter()
        .all(|node| !node.id.is_empty()));
    assert!(client.limits(None).unwrap().is_empty());
}
