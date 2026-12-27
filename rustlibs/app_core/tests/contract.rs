//! Run with cargo t -p app_core, which builds an isolated, pinned gateway fixture.
use app_core::auth::{Auth, TokenStorage};
use app_core::client::{Client, ErrorKind};
use app_core::gateway::Gateway;
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicU32, Ordering},
    Mutex,
};
use std::time::Duration;

const EMAIL: &str = "native-fixture@example.com";
const PASSWORD: &str = "synthetic native fixture password";

struct GatewayProcess {
    child: Child,
    home: PathBuf,
}

fn isolated_host(binary: impl AsRef<std::ffi::OsStr>, home: &Path) -> Command {
    let mut command = Command::new(binary);
    command.env_clear().env("AGENTPACK_ACTIVE_PROBES", "0");
    for key in [
        "HOME",
        "AGENTPACK_TEST_HOME",
        "AGENTPACK_STAGING_ROOT",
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
    command.env("AGENTPACK_HOME", home);
    command
}

impl Drop for GatewayProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

static SAVED: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
static HOME_NUMBER: AtomicU32 = AtomicU32::new(0);

const STORAGE: TokenStorage = TokenStorage {
    save: |gateway, token| {
        let mut saved = SAVED.lock().unwrap();
        if let Some(token) = token {
            saved.insert(gateway.to_owned(), token.to_owned());
        } else {
            saved.remove(gateway);
        }
        Ok(())
    },
    load: |gateway| Ok(SAVED.lock().unwrap().get(gateway).cloned()),
};

fn serve() -> Option<(GatewayProcess, Gateway)> {
    serve_with_agent(false)
}

fn serve_with_agent(synthetic_agent: bool) -> Option<(GatewayProcess, Gateway)> {
    serve_fixture(synthetic_agent, None)
}

fn serve_fixture(
    synthetic_agent: bool,
    legacy_fixture_hash: Option<&str>,
) -> Option<(GatewayProcess, Gateway)> {
    let Some(binary) = std::env::var_os("AP_NATIVE_TEST_HOST") else {
        assert!(
            std::env::var("AP_T_ALLOW_SKIP").as_deref() == Ok("1"),
            "AP_NATIVE_TEST_HOST is required for live gateway contracts. Run cargo t -p app_core."
        );
        eprintln!("Skipping live gateway contract because AP_T_ALLOW_SKIP=1 and AP_NATIVE_TEST_HOST is unset");
        return None;
    };
    // cargo t supplies temporary HOME, AGENTPACK_HOME and XDG paths. Refuse a standalone run.
    let root = std::env::var_os("AGENTPACK_TEST_HOME").expect("run with cargo t");
    assert_eq!(std::env::var_os("AGENTPACK_HOME").as_ref(), Some(&root));
    let root = std::path::PathBuf::from(root).join(format!(
        "contract-{}-{}",
        std::process::id(),
        HOME_NUMBER.fetch_add(1, Ordering::Relaxed)
    ));
    if let Some(hash) = legacy_fixture_hash {
        let network = root.join("network");
        std::fs::create_dir_all(&network).unwrap();
        std::fs::write(network.join("root-password"), hash).unwrap();
    }
    let mut command = isolated_host(binary, &root);
    #[cfg(unix)]
    if synthetic_agent {
        use std::{fs, os::unix::fs::PermissionsExt};
        let bin = root.join("synthetic-bin");
        fs::create_dir_all(&bin).unwrap();
        let claude = bin.join("claude");
        fs::write(&claude, concat!(
            "#!/bin/sh\n",
            "if [ \"$2\" = status ]; then\n",
            "  if test -f \"$0.signed-in\"; then echo '{\"loggedIn\":true}'; else echo '{\"loggedIn\":false}'; fi\n",
            "  exit 0\n",
            "fi\n",
            "printf '%s\\n' 'Open: https://auth.example.invalid/device'\n",
            "IFS= read -r value\n",
            "test \"$value\" = 'synthetic-approval' || exit 1\n",
            ": > \"$0.signed-in\"\n",
        )).unwrap();
        fs::set_permissions(claude, fs::Permissions::from_mode(0o700)).unwrap();
        command.env(
            "PATH",
            std::env::join_paths([
                bin.as_path(),
                std::path::Path::new("/usr/bin"),
                std::path::Path::new("/bin"),
            ])
            .unwrap(),
        );
    }
    command
        .env("AGENTPACK_TEST_STATE_POLL", "15ms")
        .env("AGENTPACK_TEST_ACP", "2")
        .env(
            "AGENTPACK_TEST_ACP_FIXTURE",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/acp/full.jsonl"),
        );
    let mut process = GatewayProcess {
        child: command
            .args(["serve-browser", "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
        home: root,
    };
    let stdout = process.child.stdout.take().unwrap();
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let result = reader.read_line(&mut line).map(|_| line);
        let _ = send.send(result);
        let _ = io::copy(&mut reader, &mut io::sink());
    });
    let address = receive
        .recv_timeout(Duration::from_secs(15))
        .unwrap()
        .unwrap();
    let gateway = Gateway::new(&address, "", "Contract gateway").unwrap();
    Some((process, gateway))
}

#[test]
fn auth_contract_claim_sign_in_and_revoke() {
    use app_core::readers::system_actions::{MutationKind, mutation_id};
    let Some((_process, gateway)) = serve() else {
        return;
    };
    let mut client = Client::new(gateway.clone(), STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let cache = app_core::snapshot::Cache::system(gateway.origin()).unwrap();
    let mut prior = Client::new(gateway.clone(), STORAGE).unwrap();
    assert_eq!(prior.auth(), Auth::SignedIn);
    let row = [app_core::store::SessionRow::default()];
    client
        .write_snapshot(std::time::Instant::now(), &row, &[], &Default::default())
        .unwrap();
    assert_eq!(cache.load().unwrap().sessions.len(), 1);
    assert!(client.get("/api/sessions").is_ok());
    client.sign_out().unwrap();
    assert!(cache.load().unwrap().sessions.is_empty());
    prior
        .write_snapshot(std::time::Instant::now(), &row, &[], &Default::default())
        .unwrap();
    assert_eq!(cache.load().unwrap().sessions.len(), 1);
    assert_eq!(
        client.get("/api/sessions").unwrap_err().kind,
        ErrorKind::SignedOut
    );
    assert_eq!(
        prior.get("/api/sessions").unwrap_err().kind,
        ErrorKind::SignedOut
    );
    assert_eq!(prior.auth(), Auth::SignedOut);
    assert!(cache.load().unwrap().sessions.is_empty());
    assert!(!SAVED.lock().unwrap().contains_key(gateway.origin()));

    client.sign_in(EMAIL, PASSWORD).unwrap();
    prior.sign_in(EMAIL, PASSWORD).unwrap();
    client.write_snapshot(std::time::Instant::now(), &row, &[], &Default::default()).unwrap();
    assert!(prior.get("/api/sessions").is_ok());
    let receipt = mutation_id().unwrap();
    let unrelated = mutation_id().unwrap();
    client.sign_out_everywhere_with_receipt(Some(&receipt)).unwrap();
    assert_eq!(client.auth(), Auth::SignedOut);
    client.check_mutation(MutationKind::SignOutEverywhere, None, &receipt).unwrap();
    assert_eq!(client.check_mutation(MutationKind::SignOutEverywhere, None, &unrelated).unwrap_err().kind, ErrorKind::OutcomeUnconfirmed);
    assert!(cache.load().unwrap().sessions.is_empty());
    match prior.status() {
        Ok(status) => assert!(!status.authenticated),
        Err(error) => assert_eq!(error.kind, ErrorKind::SignedOut),
    }
    assert_eq!(prior.auth(), Auth::SignedOut);
    assert!(!SAVED.lock().unwrap().contains_key(gateway.origin()));
    client.sign_in(EMAIL, PASSWORD).unwrap();
    assert_eq!(client.sign_out_everywhere_with_receipt(Some(&receipt)).unwrap_err().kind, ErrorKind::Status(409));
    assert!(client.get("/api/sessions").is_ok());
}

#[test]
fn locally_retired_sign_in_stops_an_in_flight_start_from_falling_back_to_post() {
    use app_core::readers::launch::Start;
    use std::io::Write;
    use std::net::TcpListener;

    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "Sign-out fixture").unwrap();
    (STORAGE.save)(gateway.origin(), Some(&format!("app-{}", "a".repeat(64)))).unwrap();
    let mut client = Client::new(gateway, STORAGE).unwrap();
    let sign_in = client.sign_in_session().unwrap();
    let mut input = Start { transport: "acp".into(), ..Start::default() };
    input.assign_id().unwrap();
    let id = input.id.clone();
    let worker = std::thread::spawn(move || {
        let (mut wire, _) = server.accept().unwrap();
        wire.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut lines = BufReader::new(&mut wire).lines();
        assert_eq!(lines.next().unwrap().unwrap(), format!("GET /api/sessions/{id} HTTP/1.1"));
        while !lines.next().unwrap().unwrap().is_empty() {}
        sign_in.end(false, None).unwrap();
        write!(wire, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        // Closing the listener turns any erroneous follow-up request into Unreachable.
    });
    let error = client.retry_start_session("local", &input).err().unwrap();
    worker.join().unwrap();
    assert_eq!(error.kind, ErrorKind::SignedOut);
}

#[test]
fn deferred_sign_out_survives_failure_restart_and_a_replacement_login() {
    use app_core::auth::finish_sign_outs;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    for (everywhere, with_push, path) in [
        (false, false, "/api/logout"),
        (true, false, "/api/logout-all"),
        (false, true, "/api/logout/push"),
        (true, true, "/api/logout-all/push"),
    ] {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "Sign-out fixture").unwrap();
        let endpoint = with_push.then(|| format!("apns:production:{}", "01".repeat(32)).into_boxed_str());
        let old_token = format!("app-{}", "a".repeat(64));
        (STORAGE.save)(gateway.origin(), Some(&old_token)).unwrap();
        let prior = Client::new(gateway.clone(), STORAGE).unwrap();
        prior.sign_in_session().unwrap().end(everywhere, endpoint.clone()).unwrap();
        drop(prior);
        let mut restarted = Client::new(gateway.clone(), STORAGE).unwrap();
        assert_eq!(restarted.auth(), Auth::SignedOut);

        let worker = std::thread::spawn(move || {
            let expected_authorization = format!("Bearer {old_token}");
            let login = serde_json::json!({"token": format!("app-{}", "b".repeat(64))}).to_string();
            let retry = if everywhere { "401 Unauthorized" } else { "204 No Content" };
            for (route, status, reply) in [(path, "500 Unavailable", ""), ("/api/login", "200 OK", login.as_str()), (path, retry, "")] {
                let (mut wire, _) = server.accept().unwrap();
                wire.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut reader = BufReader::new(&mut wire);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line, format!("POST {route} HTTP/1.1\r\n"));
                let mut length = 0;
                let mut authorized = false;
                loop {
                    line.clear();
                    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" { break; }
                    if let Some((name, value)) = line.split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") {
                            length = value.trim().parse().unwrap();
                        } else if name.eq_ignore_ascii_case("authorization") {
                            authorized = value.trim() == expected_authorization;
                        }
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                assert_eq!(authorized, route == path);
                if route == path {
                    if let Some(endpoint) = &endpoint {
                        assert_eq!(serde_json::from_slice::<serde_json::Value>(&body).unwrap()["endpoint"], endpoint.as_ref());
                    } else {
                        assert!(body.is_empty());
                    }
                }
                write!(wire, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
            }
        });
        assert_eq!(finish_sign_outs(&gateway, STORAGE).unwrap_err().kind, ErrorKind::Status(500));
        restarted.sign_in("replacement@example.com", PASSWORD).unwrap();
        let replacement = STORAGE.token(gateway.origin()).unwrap().unwrap();
        finish_sign_outs(&gateway, STORAGE).unwrap();
        assert!(Client::new(gateway.clone(), STORAGE).unwrap().uses_sign_in(&replacement));
        worker.join().unwrap();
        // The listener has stopped. A retained request would fail here.
        finish_sign_outs(&gateway, STORAGE).unwrap();
    }
}

#[test]
fn deferred_sign_out_revokes_the_login_on_a_gateway_without_the_combined_route() {
    use std::io::Write;
    use std::net::TcpListener;

    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "Older gateway fixture").unwrap();
    (STORAGE.save)(gateway.origin(), Some(&format!("app-{}", "c".repeat(64)))).unwrap();
    let endpoint = format!("apns:production:{}", "01".repeat(32));
    Client::new(gateway.clone(), STORAGE).unwrap().sign_in_session().unwrap().end(false, Some(endpoint.into())).unwrap();
    let worker = std::thread::spawn(move || {
        for (route, status) in [
            ("POST /api/logout/push", "404 Not Found"),
            ("DELETE /api/push/subscription", "204 No Content"),
            ("POST /api/logout", "204 No Content"),
        ] {
            let (mut wire, _) = server.accept().unwrap();
            wire.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut reader = BufReader::new(&mut wire);
            let (mut line, mut length) = (String::new(), 0);
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, format!("{route} HTTP/1.1\r\n"));
            while line != "\r\n" {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            std::io::Read::read_exact(&mut reader, &mut vec![0; length]).unwrap();
            write!(wire, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        }
    });
    app_core::auth::finish_sign_outs(&gateway, STORAGE).unwrap();
    worker.join().unwrap();
}

#[test]
fn gateway_sign_out_removes_the_apns_subscription_and_revokes_the_requested_logins() {
    use app_core::auth::finish_sign_outs;
    use app_core::intents::{Kind, Queue};

    let Some((process, gateway)) = serve() else {
        return;
    };
    let mut client = Client::new(gateway.clone(), STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    let mut queue = Queue::open(&process.home).unwrap();
    for (everywhere, byte) in [(false, "01"), (true, "02")] {
        let endpoint = format!("apns:production:{}", byte.repeat(32));
        client.sign_in(EMAIL, PASSWORD).unwrap();
        let mut other = Client::new(gateway.clone(), STORAGE).unwrap();
        client.sign_in(EMAIL, PASSWORD).unwrap();
        let mut old = Client::new(gateway.clone(), STORAGE).unwrap();
        let subscribe = app_core::push::enqueue(&mut queue, &client, EMAIL, Kind::SubscribePush, &endpoint).unwrap();
        queue.dispatch(&mut client, EMAIL, subscribe).unwrap();
        client.sign_in_session().unwrap().end(everywhere, Some(endpoint.clone().into())).unwrap();
        finish_sign_outs(&gateway, STORAGE).unwrap();
        assert!(matches!(old.sessions(), Err(error) if error.kind == ErrorKind::SignedOut));
        if everywhere {
            assert!(matches!(other.sessions(), Err(error) if error.kind == ErrorKind::SignedOut));
            client.sign_in(EMAIL, PASSWORD).unwrap();
        } else {
            assert!(other.sessions().is_ok());
        }
        let active = if everywhere { &mut client } else { &mut other };
        let preferences = app_core::push::enqueue(&mut queue, active, EMAIL, Kind::SetPushEvents { preferences: [false, true] }, &endpoint).unwrap();
        assert_eq!(queue.dispatch(active, EMAIL, preferences).unwrap_err().kind, ErrorKind::NeedsUpdate);
    }
}

#[test]
fn readers_contract_live_gateway() {
    let Some((_process, gateway)) = serve() else {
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

#[cfg(unix)]
#[test]
fn native_settings_agent_login_contract() {
    use app_core::readers::settings::DefaultSetting;
    use app_core::readers::system_actions::{AgentLogin, LoginState};
    let Some((_process, gateway)) = serve_with_agent(true) else {
        return;
    };
    let mut client = Client::new(gateway, STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();

    let before = client.agent_defaults().unwrap();
    let updated = client.change_agent_default(DefaultSetting::Tools, !before.agentpack_tools).unwrap();
    assert_eq!(updated.agentpack_tools, !before.agentpack_tools);
    assert_eq!(updated.code_mode, before.code_mode);
    assert_eq!(client.agent_defaults().unwrap().agentpack_tools, updated.agentpack_tools);

    let start = client
        .agent_login("claude", None, AgentLogin::Start("claudeai"))
        .unwrap()
        .unwrap();
    assert!(start.state == LoginState::Waiting);
    assert!(start.expires_at.is_some());
    assert_eq!(start.input.as_ref(), "code");
    assert_eq!(start.url.as_ref(), "https://auth.example.invalid/device");
    client
        .agent_login(
            "claude",
            None,
            AgentLogin::Submit(&start.id, "synthetic-approval"),
        )
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let current = client
            .agent_login("claude", None, AgentLogin::Status(&start.id))
            .unwrap()
            .unwrap();
        if current.state == LoginState::Done {
            break;
        }
        assert!(current.state == LoginState::Waiting && std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(client
        .agents(None, true)
        .unwrap()
        .iter()
        .any(|row| row.harness.as_ref() == "claude" && row.signed_in));
    client.sign_out_everywhere().unwrap();
    assert_eq!(client.auth(), Auth::SignedOut);
}

#[test]
fn settings_defaults_and_expired_login_wire_contract() {
    use app_core::readers::{settings::DefaultSetting, system_actions::{AgentLogin, LoginState}};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "Settings fixture").unwrap();
    let worker = std::thread::spawn(move || {
        for (request, payload, response) in [
            ("PUT /api/agents/defaults", r#"{"agentpack_tools":false}"#,
                r#"{"agentpack_tools":false,"code_mode":true}"#),
            ("GET /api/agents/claude/login/attempt?node=peer", "",
                r#"{"id":"attempt","state":"failed","error":"sign-in timed out","code":"expired","url":"https://login.example.test","expires_at":"2026-12-22T12:34:00Z"}"#),
        ] {
            let (mut wire, _) = server.accept().unwrap();
            wire.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut reader = BufReader::new(&mut wire);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, format!("{request} HTTP/1.1\r\n"));
            let mut length = 0;
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap();
                    }
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            assert_eq!(body, payload.as_bytes());
            write!(wire, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
        }
    });
    let mut client = Client::new(gateway, TokenStorage {
        save: |_, _| Ok(()),
        load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
    }).unwrap();
    let defaults = client.change_agent_default(DefaultSetting::Tools, false).unwrap();
    assert!(!defaults.agentpack_tools);
    assert_eq!(defaults.code_mode, Some(true));
    let step = client.agent_login("claude", Some("peer"), AgentLogin::Status("attempt"))
        .unwrap().unwrap();
    assert!(step.state == LoginState::Expired);
    assert!(step.code.is_empty() && step.url.is_empty());
    assert_eq!(step.expires_at.as_deref(), Some("2026-12-22T12:34:00Z"));
    worker.join().unwrap();
}

#[test]
fn native_crew_contract_creates_a_thread_and_deduplicates_a_post() {
    use app_core::intents::Queue;
    use app_core::readers::system_panes::AgentDraft;
    let Some((_process, gateway)) = serve() else {
        return;
    };
    let mut client = Client::new(gateway, STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let traits = Default::default();
    let mut draft = AgentDraft {
        id: None,
        rev: 0,
        name: "Fixture",
        job: "Review builds",
        instructions: "",
        builds: "never",
        builds_max: 1,
        seed: 7,
        traits: &traits,
        handles: Vec::new(),
        hands_off: "",
        done_when: "",
        projects: &[],
        exclude_projects: &[],
        exclude_machines: &[],
    };
    let agent = client.save_crew_agent(&draft).unwrap();
    draft.name = "Fixture two";
    let second = client.save_crew_agent(&draft).unwrap();
    let thread = client
        .create_crew_thread(None, &[agent.id.clone(), second.id.clone()], "Native test thread")
        .unwrap();
    assert_eq!(thread.lead, agent.id);
    assert_eq!(thread.members.as_ref().map(Vec::len), Some(2));
    let forced = client
        .set_crew_thread_harness(&thread.id, thread.rev, "codex")
        .unwrap();
    assert_eq!(forced.harness.as_ref(), "codex");
    let auto = client
        .set_crew_thread_harness(&thread.id, forced.rev, "")
        .unwrap();
    assert!(auto.harness.is_empty());
    let mut wake = app_core::readers::crew::WakeDraft {
        id: None,
        agent_id: agent.id.clone(),
        thread_id: thread.id.clone(),
        name: "Review completed builds".into(),
        kind: "build_finished".into(),
        spec: Default::default(),
        enabled: true,
        rev: 0,
    };
    let created = client.save_crew_wake(&wake).unwrap();
    assert!(created.enabled);
    wake.id = Some(created.id.clone());
    wake.rev = created.rev;
    wake.enabled = false;
    let updated = client.save_crew_wake(&wake).unwrap();
    assert!(!updated.enabled && updated.rev > created.rev);
    assert!(client.delete_crew_wake(&updated.id, created.rev).is_err());
    client.delete_crew_wake(&updated.id, updated.rev).unwrap();
    let root = std::path::PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").unwrap())
        .join("crew-outbox");
    let mut queue = Queue::open(&root).unwrap();
    let text = "Synthetic Crew post";
    let id = queue
        .enqueue_crew_post(&client, EMAIL, Some(&thread.id), text, &[], Some(&agent.id), &[])
        .unwrap();
    queue.dispatch(&mut client, EMAIL, id).unwrap();
    assert!(queue.pending().is_empty());
    let operation = id
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    client
        .post_crew_item(&thread.id, &operation, text, Some(&agent.id))
        .unwrap();
    let items = client.crew_items(&thread.id, None).unwrap().items.unwrap();
    assert_eq!(items.iter().filter(|item| item.author_kind.as_ref() == "owner").count(), 1);
    let note = app_core::images::Attachment::Bytes { name: "note.txt".into(), contents: std::sync::Arc::new(b"synthetic".to_vec()) };
    let id = queue.enqueue_crew_post(&client, EMAIL, Some(&thread.id), "With a file", &[note], Some(&agent.id), &[]).unwrap();
    queue.dispatch(&mut client, EMAIL, id).unwrap();
    let items = client.crew_items(&thread.id, None).unwrap().items.unwrap();
    let posted = items.iter().find(|item| item.body["text"] == "With a file").unwrap();
    assert_eq!(posted.body["images"][0]["name"], "note.txt");

    let id = queue.enqueue_crew_post(&client, EMAIL, None, text, &[], Some(&agent.id), &[agent.id.clone(), second.id.clone()]).unwrap();
    let stable = queue.crew_target(id).unwrap();
    // The gateway committed the first PUT before the app recorded its response.
    let created = client.create_crew_thread(Some(&stable), &[agent.id.clone(), second.id.clone()], "First title").unwrap();
    drop(queue);
    let mut queue = Queue::open(&root).unwrap();
    let mut replays = 0;
    queue.replay(&mut client, EMAIL, &mut |seen, result| {
        assert_eq!(id, seen);
        result.unwrap();
        replays += 1;
    });
    assert_eq!(replays, 1);
    assert!(queue.pending().is_empty());
    let replayed = client.create_crew_thread(Some(&stable), &[agent.id.clone()], "Ignored title").unwrap();
    assert_eq!(replayed.id, stable);
    assert_eq!(replayed.title, created.title);
    assert_eq!(replayed.members.as_ref().map(Vec::len), Some(2));
    let operation = stable.as_ref();
    client.post_crew_item(&stable, operation, text, Some(&agent.id)).unwrap();
    let items = client.crew_items(&stable, None).unwrap().items.unwrap();
    assert_eq!(items.iter().filter(|item| item.author_kind.as_ref() == "owner").count(), 1);
    client.delete_crew_thread(&thread.id).unwrap();
    let threads = client.crew_threads().unwrap().threads.unwrap_or_default();
    assert!(!threads.iter().any(|row| row.id == thread.id && row.archived_at.is_none()));
}

#[test]
fn native_memory_edits_and_forgets_a_scoped_fact() {
    let Some((_process, gateway)) = serve() else {
        return;
    };
    let mut client = Client::new(gateway.clone(), STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let auth = format!("Bearer {}", &SAVED.lock().unwrap()[gateway.origin()]);
    let agent = ureq::Agent::config_builder().proxy(None).timeout_global(Some(Duration::from_secs(5))).build().new_agent();
    let response = agent.post(format!("{}/api/crew/memories", gateway.origin()))
        .header("Content-Type", "application/json")
        .header("Authorization", &auth)
        .send(br#"{"scope":"project","scope_id":"test-project","kind":"fact","text":"Run focused tests"}"#.as_slice()).unwrap()
        .body_mut().read_to_string().unwrap();
    let created: serde_json::Value = serde_json::from_str(&response).unwrap();
    let id = created["id"].as_str().unwrap();
    client.edit_memory(id, "edit", Some("Run the contract tests")).unwrap();
    let facts = client.crew_memories().unwrap().memories.unwrap();
    let updated = facts.iter().find(|row| row.text.as_ref() == "Run the contract tests").unwrap();
    assert!(updated.stated && updated.source_thread.is_empty());
    assert_eq!((&*updated.scope, &*updated.scope_id), ("project", "test-project"));
    assert!(facts.iter().any(|row| row.id.as_ref() == id && row.status.as_ref() == "superseded"));
    client.edit_memory(&updated.id, "forget", None).unwrap();
    let facts = client.crew_memories().unwrap().memories.unwrap();
    assert!(facts.iter().any(|row| row.id == updated.id && row.status.as_ref() == "forgotten"));
}

#[test]
fn native_terminal_promotes_the_existing_child_shell() {
    use app_core::readers::launch::Start;
    let Some((_process, gateway)) = serve() else {
        return;
    };
    let mut client = Client::new(gateway, STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let mut request = Start {
        directory: std::env::var("HOME").unwrap().into(),
        harness: "codex".into(),
        mode: "default".into(),
        transport: "acp".into(),
        ..Start::default()
    };
    request.assign_id().unwrap();
    let parent = client.start_session("local", &request).unwrap();
    let promoted = client
        .open_child_shell("local", &parent.id, app_core::terminal::ShellPlace::Chat)
        .and_then(|child| {
            let rows = (|| {
                let listed = client.child_shells("local", &parent.id)?;
                assert!(listed.iter().any(|row| row.id == child.id && row.running));
                client.promote_child_shell("local", &child.id)?;
                assert!(client.child_shells("local", &parent.id)?.is_empty());
                client.sessions()
            })();
            let _ = client.stop_session("local", &child.id);
            rows.map(|rows| (child, rows))
        });
    let _ = client.stop_session("local", &parent.id);
    let (child, rows) = promoted.unwrap();
    assert_eq!(child.parent_id, parent.id);
    let detached = rows.iter().find(|row| row.id == child.id).unwrap();
    assert!(detached.parent_id.is_empty() && detached.transport.as_ref() == "shell");
}

#[test]
fn native_machine_maintenance_reads_resources_and_saves_cleanup_policy() {
    use app_core::readers::machines::WorktreeAction;
    use app_core::readers::system_actions::{MutationKind, mutation_id};
    let Some((_process, gateway)) = serve() else {
        return;
    };
    let mut client = Client::new(gateway, STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let node = "local";
    let resources = client.machine_info(Some(node), false).unwrap();
    assert!(resources.cores > 0);
    assert_eq!(client.machine_update(node).unwrap().state.as_ref(), "idle");
    assert!(client.machine_worktrees(node).unwrap().worktrees.is_empty());
    let before = client.machine_worktree_settings(node).unwrap();
    assert!(!before.folder.is_empty());
    client
        .change_worktrees(node, WorktreeAction::SetCleanup("never"))
        .unwrap();
    let after = client.machine_worktree_settings(node).unwrap();
    assert_eq!(after.folder, before.folder);
    assert_eq!(after.clean_after.as_ref(), "never");
    let id = mutation_id().unwrap();
    assert_eq!(client.check_mutation(MutationKind::Clean, Some(node), &id).unwrap_err().kind, ErrorKind::OutcomeUnconfirmed);
    client.change_worktrees_with_receipt(node, WorktreeAction::Clean, Some(&id)).unwrap();
    client.check_mutation(MutationKind::Clean, Some(node), &id).unwrap();
    assert_eq!(client.change_worktrees_with_receipt(node, WorktreeAction::Clean, Some(&id)).unwrap_err().kind, ErrorKind::Status(409));
}

#[test]
fn events_contract_session_creation_refetches_only_sessions() {
    use app_core::events::{refetch, EventStream, Queries, Update};
    let Some((_process, gateway)) = serve() else {
        return;
    };
    let mut client = Client::new(gateway.clone(), STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let mut stream = EventStream::open(&mut client).unwrap();
    while stream.next_change().unwrap() != Some(Queries::ALL) {}
    use app_core::readers::settings::DefaultSetting;
    let mut writer = Client::new(gateway.clone(), STORAGE).unwrap();
    let on = !writer.agent_defaults().unwrap().agentpack_tools;
    writer.change_agent_default(DefaultSetting::Tools, on).unwrap();
    loop {
        let topics = stream.next_change().unwrap().expect("gateway stream closed");
        if topics.contains(Queries::DEFAULTS) {
            // A diagnostic the gateway records at the same moment arrives in the same event.
            assert_eq!(topics.union(Queries::ISSUES), Queries::DEFAULTS.union(Queries::ISSUES));
            assert_eq!(client.agent_defaults().unwrap().agentpack_tools, on);
            break;
        }
    }
    let directory = std::env::var("HOME").unwrap();
    let id = "session-0123456789abcdef0123456789abcdef";
    let body = serde_json::json!({"id": id, "directory": directory, "transport":"acp", "harness":"codex", "tools": false}).to_string();
    let agent = ureq::Agent::config_builder()
        .proxy(None)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .new_agent();
    let authorization = format!("Bearer {}", &SAVED.lock().unwrap()[gateway.origin()]);
    let response = agent
        .post(format!("{}/api/sessions", gateway.origin()))
        .header("Content-Type", "application/json")
        .header("Authorization", &authorization)
        .send(body.as_bytes())
        .map_err(|error| match error {
            ureq::Error::StatusCode(status) => format!("fixture session creation HTTP {status}"),
            ureq::Error::Timeout(phase) => {
                format!("fixture session creation timed out during {phase:?}")
            }
            _ => "fixture session creation failed".into(),
        })
        .unwrap();
    assert!(response.status().is_success());
    let dirty = loop {
        let queries = stream
            .next_change()
            .unwrap()
            .expect("gateway stream closed");
        if queries.contains(Queries::SESSIONS) {
            break queries;
        }
    };
    assert_eq!(dirty.union(Queries::ISSUES), Queries::SESSIONS.union(Queries::ISSUES));
    let mut reads = 0;
    refetch(&mut client, Queries::SESSIONS, &mut |update| {
        reads += 1;
        let Update::Sessions(rows) = update else {
            panic!("refetched another reader")
        };
        assert!(rows.unwrap().iter().any(|row| row.id.as_ref() == id));
    });
    assert_eq!(reads, 1);
    agent
        .post(format!("{}/api/sessions/{id}/stop", gateway.origin()))
        .header("Authorization", &authorization)
        .send_empty()
        .ok();
}

#[test]
fn native_launch_contract_browses_and_replays_the_same_chat_claim() {
    use app_core::readers::launch::{FirstImage, Start};

    let Some((_process, gateway)) = serve() else {
        return;
    };
    let mut client = Client::new(gateway, STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let directory = std::env::var("HOME").unwrap();
    let child = std::path::Path::new(&directory).join("fixture & subfolder");
    let folder = client
        .create_start_folder("local", &directory, "fixture & subfolder")
        .unwrap();
    assert_eq!(folder.path.as_ref(), child.to_str().unwrap());
    let mut request = Start {
        directory: folder.path,
        harness: "codex".into(),
        mode: "default".into(),
        transport: "acp".into(),
        first_message: "Review the attachment".into(),
        first_images: vec![FirstImage { name: "example.txt".into(), data: std::sync::Arc::new(b"abc".to_vec()) }],
        ..Start::default()
    };
    request.assign_id().unwrap();
    let first = client.start_session("local", &request);
    let ret = client.start_session("local", &request);
    let attachment = client.get(&format!("/api/sessions/{}/blobs/ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", request.id)).map(<[u8]>::to_vec);
    let sessions = client.sessions();
    let _ = client.stop_session("local", &request.id);
    let first = first.unwrap();
    let ret = ret.unwrap();
    assert_eq!(first.launch_step, app_core::store::LaunchStep::Startup);
    assert_eq!(first.id, ret.id);
    assert_eq!(request.id, ret.id);
    assert_eq!(attachment.unwrap(), b"abc");
    assert_eq!(
        sessions
            .unwrap()
            .iter()
            .filter(|row| row.id == ret.id)
            .count(),
        1
    );
}

#[test]
fn native_launch_contract_connects_a_full_terminal() {
    use app_core::{readers::launch::Start, terminal::{TermWorker, TerminalStatus}};
    let Some((_process, gateway)) = serve_with_agent(true) else {
        return;
    };
    let mut client = Client::new(gateway, STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let mut request = Start {
        directory: std::env::var("HOME").unwrap().into(),
        harness: "claude".into(),
        mode: "default".into(),
        transport: "terminal".into(),
        ..Start::default()
    };
    request.assign_id().unwrap();
    let row = client.start_session("local", &request).unwrap();
    assert_eq!(row.transport.as_ref(), "terminal");
    let worker = TermWorker::spawn(1, client.terminal_target("local", &row.id).unwrap(), std::sync::Arc::new(|| {})).unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(2);
    let mut ready = false;
    while std::time::Instant::now() < until {
        if let Some(damage) = worker.try_damage() {
            ready = damage.status == TerminalStatus::Ready;
            worker.recycle(damage);
            if ready { break; }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = client.stop_session("local", &row.id);
    assert!(ready, "the main terminal did not accept live input");
}

#[test]
fn native_github_checkout_contract_previews_the_new_folder_without_contacting_github() {
    use app_core::readers::github::Repository;
    let Some((_process, gateway)) = serve() else {
        return;
    };
    let mut client = Client::new(gateway, STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let preview = client
        .github_checkout(
            "local",
            &Repository {
                owner: "fixture".into(),
                name: "fixture-native-preview".into(),
                ..Repository::default()
            },
        )
        .unwrap();
    assert!(!preview.reuse);
    assert!(preview.path.ends_with("/fixture-native-preview"));
}

#[test]
fn native_local_items_move_out_and_put_back_in_the_selected_checkout() {
    use app_core::readers::{
        launch::Start,
        project::{Target, artifacts::{ArtifactAction, ArtifactReply, Selection}},
    };

    // A precomputed hash of PASSWORD for the isolated legacy-claim fixture.
    const FIXTURE_HASH: &str = "$2a$04$IgmoIgmoIgmoIgmoIgmoIeV9Xcebyni3ibxm4/Q.P6WZ69cH4rbEi";
    let Some((_process, gateway)) = serve_fixture(true, Some(FIXTURE_HASH)) else {
        return;
    };
    let mut client = Client::new(gateway, STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, Some(PASSWORD)).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let checkout = std::path::PathBuf::from(std::env::var_os("HOME").unwrap())
        .join("local items checkout");
    let skill = checkout.join(".agents/skills/fixture/SKILL.md");
    let contents = "---\nname: fixture\ndescription: A local fixture skill.\n---\nKeep this file.\n";
    clone_local_items_checkout(&checkout);
    let mut chat = Start {
        directory: checkout.to_str().unwrap().into(),
        harness: "codex".into(),
        mode: "default".into(),
        transport: "acp".into(),
        ..Start::default()
    };
    chat.assign_id().unwrap();
    let row = client.start_session("local", &chat).unwrap();
    let place = Target { machine: "local".into(), directory: row.directory };
    let ArtifactReply::List(inventory) = client.project_artifacts(&place, ArtifactAction::List).unwrap() else { panic!("expected inventory") };
    assert!(inventory.extraction.allowed);
    let item = inventory.items.into_iter().find(|item| item.name.as_ref() == "fixture").unwrap();
    let selection = Selection {
        items: vec![(item.id, item.content_hash.unwrap())], name: "fixture-local".into(), saved: None, operation: None,
    };
    let ArtifactReply::Review { selection, digest, paths } = client.project_artifacts(&place, ArtifactAction::ReviewMove(selection)).unwrap() else { panic!("expected move review") };
    assert_eq!(paths.as_slice(), [Box::<str>::from(".agents/skills/fixture/SKILL.md")]);
    assert!(skill.is_file(), "review must leave the checkout intact");
    let ArtifactReply::List(inventory) = client.project_artifacts(&place, ArtifactAction::Move { selection, digest }).unwrap() else { panic!("expected moved receipt") };
    assert_eq!(inventory.extracted.len(), 1);
    assert!(!skill.exists());
    let receipt = inventory.extracted.into_iter().next().unwrap();
    let ArtifactReply::List(inventory) = client.project_artifacts(&place, ArtifactAction::PutBack(receipt.id)).unwrap() else { panic!("expected refreshed inventory") };
    assert!(inventory.extracted.is_empty());
    assert_eq!(std::fs::read_to_string(skill).unwrap(), contents);
    client.stop_session("local", &chat.id).unwrap();
}

fn clone_local_items_checkout(checkout: &Path) {
    let clone = Command::new("git")
        .args(["clone", "--quiet", "--template=", "--"])
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/local-items-checkout.bundle"
        ))
        .arg(checkout)
        .output()
        .unwrap();
    assert!(
        clone.status.success(),
        "git clone: {}",
        String::from_utf8_lossy(&clone.stderr)
    );
}

#[cfg(unix)]
fn start_project(
    client: &mut Client,
    directory: &Path,
) -> (app_core::readers::project::Target, Box<str>) {
    use app_core::readers::{launch::Start, project::Target};
    std::fs::create_dir_all(directory).unwrap();
    std::fs::write(directory.join("agentpack.toml"), "[dependencies]\n").unwrap();
    std::fs::write(directory.join("pack.lock"), "lockfile_version = 3\n").unwrap();
    let mut chat = Start {
        directory: directory.to_str().unwrap().into(),
        harness: "codex".into(),
        mode: "default".into(),
        transport: "acp".into(),
        ..Start::default()
    };
    chat.assign_id().unwrap();
    let row = client.start_session("local", &chat).unwrap();
    (
        Target {
            machine: "local".into(),
            directory: row.directory,
        },
        chat.id,
    )
}

#[cfg(unix)]
#[test]
fn native_project_saves_installs_syncs_and_removes_a_library_skill() {
    use app_core::readers::project::{
        artifacts::{ArtifactAction, ArtifactReply, Selection},
        packages::{PackageAction, PackageReply},
    };
    let Some((process, gateway)) = serve_with_agent(true) else {
        return;
    };
    let mut client = Client::new(gateway, STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let source = home.join("source project");
    clone_local_items_checkout(&source);
    let skill = source.join(".agents/skills/fixture/SKILL.md");
    let contents = std::fs::read(&skill).unwrap();
    let (source, source_chat) = start_project(&mut client, &source);
    let ArtifactReply::List(inventory) = client
        .project_artifacts(&source, ArtifactAction::List)
        .unwrap()
    else {
        panic!("expected inventory")
    };
    let item = inventory
        .items
        .into_iter()
        .find(|item| item.name.as_ref() == "fixture")
        .unwrap();
    let selection = Selection {
        items: vec![(item.id, item.content_hash.unwrap())],
        name: "fixture-saved".into(),
        saved: None,
        operation: None,
    };
    let ArtifactReply::List(inventory) = client
        .project_artifacts(&source, ArtifactAction::Save(selection))
        .unwrap()
    else {
        panic!("expected saved inventory")
    };
    let saved = &inventory.items[0].saved[0];
    assert_eq!(saved.name.as_ref(), "fixture-saved");
    assert_eq!(std::fs::read(&skill).unwrap(), contents);
    let module: Box<str> = format!("library/{}", saved.id).into();

    let destination = home.join("destination project");
    let (place, destination_chat) = start_project(&mut client, &destination);
    let PackageReply::Installed(Ok(Some(project))) = client
        .project_package_action(&place, PackageAction::Install(module.clone()))
        .unwrap()
    else {
        panic!("expected installed package")
    };
    assert!(project
        .packages
        .unwrap()
        .into_iter()
        .any(|pin| pin.module == module && !pin.content_hash.is_empty()));
    let lock = destination.join("pack.lock");
    let installed = std::fs::read(&lock).unwrap();
    let binary = std::env::var_os("AP_NATIVE_TEST_HOST").unwrap();
    let sync = isolated_host(binary, &process.home)
        .current_dir(&destination)
        .arg("sync")
        .output()
        .unwrap();
    assert!(
        sync.status.success(),
        "sync: {}",
        String::from_utf8_lossy(&sync.stderr)
    );
    assert_eq!(std::fs::read(&lock).unwrap(), installed);
    let PackageReply::Removed(removed) = client
        .project_package_action(&place, PackageAction::Remove(module.clone()))
        .unwrap()
    else {
        panic!("expected updated package list")
    };
    assert!(removed.undo.is_some_and(|id| !id.is_empty()));
    let project = removed.project.expect("row after removal");
    assert!(!project
        .packages
        .unwrap_or_default()
        .into_iter()
        .any(|pin| pin.module == module));
    assert_ne!(std::fs::read(&lock).unwrap(), installed);
    client.stop_session("local", &destination_chat).unwrap();
    client.stop_session("local", &source_chat).unwrap();
}

#[cfg(unix)]
#[test]
fn native_project_apps_use_saved_environment_and_report_logs() {
    use app_core::readers::project::{
        apps::{AppAction, AppReply, Spec},
        EnvChange,
    };
    let Some((_process, gateway)) = serve_with_agent(true) else {
        return;
    };
    let mut client = Client::new(gateway, STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let directory = PathBuf::from(std::env::var_os("HOME").unwrap()).join("apps project");
    let (place, chat) = start_project(&mut client, &directory);
    let variable: Box<str> = "PROJECT_FIXTURE".into();
    let value = "synthetic project variable";
    client
        .change_project_env(
            &place,
            &EnvChange::Set {
                name: variable.clone(),
                value: value.into(),
            },
        )
        .unwrap();
    client
        .change_project_env(&place, &EnvChange::Declare("FIXTURE_SECRET".into()))
        .unwrap();
    let apps = client.project_apps(&place).unwrap();
    assert!(apps
        .env
        .iter()
        .any(|entry| entry.name == variable && entry.value.as_deref() == Some(value)));
    assert!(apps
        .env
        .iter()
        .any(|entry| entry.name.as_ref() == "FIXTURE_SECRET"
            && entry.secret
            && entry.value.is_none()
            && !entry.bound));
    client
        .change_project_env(&place, &EnvChange::Remove("FIXTURE_SECRET".into()))
        .unwrap();

    let name: Box<str> = "fixture-app".into();
    let run = |start| AppAction::Run {
        name: name.clone(),
        directory: place.directory.clone(),
        start,
    };
    let edit = |spec| AppAction::Edit {
        name: name.clone(),
        spec,
    };
    let spec = Spec {
        run: r#"printf '%s\n' "$PROJECT_FIXTURE"; exec cat"#.into(),
        ..Spec::default()
    };
    client.project_app_action(&place, edit(Some(spec))).unwrap();
    let AppReply::Changed(apps) = client.project_app_action(&place, run(true)).unwrap() else {
        panic!("expected started app")
    };
    let instance = apps.apps[0].instance.as_ref().unwrap();
    let run_id = instance.run_id.clone().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut received = false;
    while std::time::Instant::now() < deadline {
        let AppReply::Logs { lines, .. } = client
            .project_app_action(
                &place,
                AppAction::Logs {
                    name: name.clone(),
                    directory: place.directory.clone(),
                    run_id: Some(run_id.clone()),
                },
            )
            .unwrap()
        else {
            panic!("expected app logs")
        };
        if lines.iter().any(|line| line.trim_end() == value) {
            received = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let AppReply::Changed(apps) = client.project_app_action(&place, run(false)).unwrap() else {
        panic!("expected stopped app")
    };
    assert!(
        received,
        "app must receive and log the project environment value"
    );
    assert!(apps.apps[0]
        .instance
        .as_ref()
        .is_none_or(|instance| instance.state.as_ref() == "stopped"));
    let AppReply::Changed(apps) = client.project_app_action(&place, edit(None)).unwrap() else {
        panic!("expected updated apps")
    };
    assert!(apps.apps.is_empty());
    assert!(apps
        .env
        .iter()
        .all(|entry| entry.name.as_ref() != "FIXTURE_SECRET"));
    let AppReply::Logs { lines, .. } = client
        .project_app_action(
            &place,
            AppAction::Logs {
                name: name.clone(),
                directory: place.directory.clone(),
                run_id: Some(run_id),
            },
        )
        .unwrap()
    else {
        panic!("expected retained logs")
    };
    assert!(lines.iter().any(|line| line.trim_end() == value));
    client.stop_session("local", &chat).unwrap();
}

#[test]
fn native_vault_replacement_preserves_id_and_approvals() {
    use app_core::readers::system_panes::{AGENT_APPROVAL, SecretKind};
    let Some((_process, gateway)) = serve() else {
        return;
    };
    let mut client = Client::new(gateway, STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let created = client.save_secret(None, SecretKind::Variable, "", "Build fixture", &[("BUILD_TOKEN".into(), "before".into())]).unwrap();
    client.change_connection_approval(&created.id, AGENT_APPROVAL, true).unwrap();
    let refused = client.save_secret(Some(&created.id), SecretKind::Variable, "", &created.label, &[("HOME".into(), "blocked-value".into())]);
    assert!(matches!(refused, Err(error) if error.kind == ErrorKind::Status(400)));
    let changed = client.save_secret(Some(&created.id), SecretKind::Variable, "", &created.label, &[("NEW_BUILD_TOKEN".into(), "after".into())]).unwrap();
    assert_eq!(changed.id, created.id);
    assert_eq!(changed.label, created.label);
    assert_eq!(changed.names.unwrap(), [Box::<str>::from("NEW_BUILD_TOKEN")]);
    assert_eq!(changed.plugins.unwrap(), [Box::<str>::from(AGENT_APPROVAL)]);
    let other = client.save_secret(None, SecretKind::Variable, "", "Other", &[("OTHER".into(), "x".into())]).unwrap();
    assert!(matches!(client.rename_connection(&other.id, "build FIXTURE"), Err(error) if error.kind == ErrorKind::Status(409)));
    client.rename_connection(&created.id, " Renamed ").unwrap();
    let rows = client.connections().unwrap().credentials.unwrap();
    assert_eq!(rows.len(), 2);
    let row = rows.iter().find(|row| row.id == created.id).unwrap();
    assert_eq!((&*row.label, row.names.as_deref().unwrap()), ("Renamed", &["NEW_BUILD_TOKEN".into()][..]));
    assert_eq!(row.plugins.as_deref().unwrap(), [Box::<str>::from(AGENT_APPROVAL)]);
}

#[test]
fn native_pending_package_reconnects_to_review_the_exact_pin_and_checkout() {
    use app_core::readers::{launch::Start, project::{Target, drafts::{Action, Reply}}};
    let Some((_process, gateway)) = serve_with_agent(true) else {
        return;
    };
    let mut client = Client::new(gateway.clone(), STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let directory = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("draft checkout");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("agentpack.toml"), "[dependencies]\n").unwrap();
    let lock = "lockfile_version = 3\n";
    std::fs::write(directory.join("pack.lock"), lock).unwrap();
    let mut chat = Start {
        directory: directory.to_str().unwrap().into(), harness: "codex".into(),
        mode: "default".into(), transport: "acp".into(), ..Start::default()
    };
    chat.assign_id().unwrap();
    let row = client.start_session("local", &chat).unwrap();
    let place = Target { machine: "local".into(), directory: row.directory };
    let spec = "github.com/fixture/settings@0000000000000000000000000000000000000001";
    let Reply::List(rows) = client.project_drafts(&place, Action::Save(spec.into())).unwrap()
        else { panic!("expected a persisted draft") };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].item.as_ref(), spec);
    let id = rows[0].id.clone();
    drop(client);
    let mut client = Client::new(gateway, STORAGE).unwrap();
    let Reply::List(rows) = client.project_drafts(&place, Action::List).unwrap()
        else { panic!("expected a recovered package draft") };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, id);
    assert_eq!(rows[0].item.as_ref(), spec);
    let Reply::Review(review) = client.project_drafts(&place, Action::Review(id.clone())).unwrap()
        else { panic!("expected current checkout review") };
    assert!(review.digest().is_some(), "{}", review.reason);
    assert_eq!(review.diff.unwrap().add, [Box::<str>::from("github.com/fixture/settings")]);
    let Reply::List(rows) = client.project_drafts(&place, Action::Discard(id)).unwrap()
        else { panic!("expected updated drafts") };
    assert!(rows.is_empty());
    assert_eq!(std::fs::read_to_string(directory.join("pack.lock")).unwrap(), lock);
    client.stop_session("local", &chat.id).unwrap();
}

#[test]
fn native_pending_restore_recovers_and_reconfirms_after_checkout_changes() {
    use app_core::readers::{launch::Start, project::{
        Target, drafts::{Action, Reply}, snapshots::{SnapshotAction, SnapshotReply},
    }};
    use serde_json::json;
    const FIXTURE_HASH: &str = "$2a$04$IgmoIgmoIgmoIgmoIgmoIeV9Xcebyni3ibxm4/Q.P6WZ69cH4rbEi";
    let Some((_process, gateway)) = serve_fixture(true, Some(FIXTURE_HASH)) else {
        return;
    };
    let mut client = Client::new(gateway.clone(), STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, Some(PASSWORD)).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let checkout = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("recover draft checkout");
    std::fs::create_dir(&checkout).unwrap();
    let manifest = checkout.join("agentpack.toml");
    let saved = "[dependencies]\n# saved revision\n";
    std::fs::write(&manifest, saved).unwrap();
    std::fs::write(checkout.join("pack.lock"), "lockfile_version = 3\n").unwrap();
    let mut chat = Start { directory: checkout.to_str().unwrap().into(), harness: "codex".into(),
        mode: "default".into(), transport: "acp".into(), ..Start::default() };
    chat.assign_id().unwrap();
    let row = client.start_session("local", &chat).unwrap();
    let place = Target { machine: "local".into(), directory: row.directory };
    let SnapshotReply::History(history) = client.project_snapshots(&place, SnapshotAction::Save {
        name: "Fixture pending restore".into(), existing: None,
    }).unwrap() else { panic!("expected a persisted snapshot") };
    let folder = client.project(&place).unwrap().unwrap().folder_id;
    let bearer = (STORAGE.load)(gateway.origin()).unwrap().unwrap();
    // This restore draft is what another client could leave in the gateway's pending list.
    ureq::post(&format!("{}/api/library/drafts", gateway.origin()))
        .header("Authorization", &format!("Bearer {bearer}"))
        .header("Content-Type", "application/json")
        .send(json!({"item":history.agentpack.name,"pack_id":history.agentpack.id,"revision":history.revisions[0].id,
            "node":"local","directory":place.directory,"reason":"Saved for review","folder_identity":folder,"expected_pins":{}}).to_string())
        .unwrap();

    let mut client = Client::new(gateway, STORAGE).unwrap();
    let Reply::List(rows) = client.project_drafts(&place, Action::List).unwrap() else { panic!("expected recovered draft") };
    assert_eq!(rows.len(), 1);
    let Reply::Review(accepted) = client.project_drafts(&place, Action::Review(rows[0].id.clone())).unwrap() else { panic!("expected review") };
    let old = accepted.digest().unwrap().to_owned();
    let edited = "[dependencies]\n# changed after review\n";
    std::fs::write(&manifest, edited).unwrap();
    let Reply::ReviewChanged(fresh) = client.project_drafts(&place, Action::Apply { review: accepted, restart: false }).unwrap() else { panic!("stale approval must request review again") };
    assert_ne!(fresh.digest().unwrap(), old);
    assert_eq!(std::fs::read_to_string(&manifest).unwrap(), edited);
    let Reply::Applied { cleanup, .. } = client.project_drafts(&place, Action::Apply { review: fresh, restart: false }).unwrap() else { panic!("expected confirmed restore to apply") };
    assert!(cleanup.is_none());
    assert_eq!(std::fs::read_to_string(&manifest).unwrap(), saved);
    assert!(matches!(client.project_drafts(&place, Action::List).unwrap(), Reply::List(rows) if rows.is_empty()));
    client.stop_session("local", &chat.id).unwrap();
}

#[test]
fn native_checkout_git_contract_reads_the_branch_of_the_selected_chat() {
    use app_core::readers::launch::Start;
    let Some((_process, gateway)) = serve_with_agent(true) else {
        return;
    };
    let mut client = Client::new(gateway, STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let dir = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("chat worktree");
    std::fs::create_dir_all(&dir).unwrap();
    let git = |args: &[&str]| {
        assert!(Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(args)
            .output()
            .unwrap()
            .status
            .success())
    };
    git(&["init", "--initial-branch=fixture-branch"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--allow-empty",
        "-m",
        "Fixture",
    ]);
    let mut start = Start {
        directory: dir.to_str().unwrap().into(),
        harness: "codex".into(),
        mode: "default".into(),
        transport: "acp".into(),
        ..Start::default()
    };
    start.assign_id().unwrap();
    let started = client.start_session("local", &start);
    let git = client.session_git("local", &start.id, true);
    let apps = client.checkout_app_links("local", &start.directory);
    let _ = client.stop_session("local", &start.id);
    assert_eq!(started.unwrap().directory, start.directory);
    let git = git.unwrap();
    assert!(git.available);
    assert_eq!(git.branch.as_ref(), "fixture-branch");
    assert!(!git.writable_worktree());
    assert!(apps.unwrap().is_empty());
}

#[test]
fn native_session_close_and_reopen_round_trips_the_gateway_flag() {
    use app_core::readers::launch::Start;
    let Some((_process, gateway)) = serve() else {
        return;
    };
    let mut client = Client::new(gateway, STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    let mut input = Start {
        directory: std::env::var("HOME").unwrap().into(),
        harness: "codex".into(),
        mode: "default".into(),
        transport: "acp".into(),
        first_message: "Keep this fixture chat in history.".into(),
        ..Start::default()
    };
    input.assign_id().unwrap();
    let started = client.start_session("local", &input).unwrap();
    assert_eq!(started.id, input.id);
    let history = format!("/api/sessions/{}/conversation", input.id);
    let until = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let persisted = client.get(&history).unwrap().split(|byte| *byte == b'\n')
            .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
            .any(|event| event["kind"] == "prompt");
        if persisted {
            let ready = client.session_row(None, &input.id).unwrap().unwrap();
            assert_eq!(ready.launch_step, app_core::store::LaunchStep::None);
            break;
        }
        assert!(std::time::Instant::now() < until, "first prompt was not recorded");
        std::thread::sleep(Duration::from_millis(10));
    }
    let closed = client.set_session_closed("local", &input.id, true);
    let closed_row = client.session_row(None, &input.id);
    let reopened = client.set_session_closed("local", &input.id, false);
    let reopened_row = client.session_row(None, &input.id);
    let _ = client.stop_session("local", &input.id);
    closed.unwrap();
    assert!(closed_row.unwrap().unwrap().closed_at.is_some());
    reopened.unwrap();
    assert!(reopened_row.unwrap().unwrap().closed_at.is_none());
}

#[test]
fn native_empty_chat_stays_in_history_when_closed_in_either_order() {
    use app_core::readers::launch::Start;
    let Some((_process, gateway)) = serve() else {
        return;
    };
    let mut client = Client::new(gateway, STORAGE).unwrap();
    client.claim(EMAIL, PASSWORD, PASSWORD, None).unwrap();
    client.sign_in(EMAIL, PASSWORD).unwrap();
    for close_first in [true, false] {
        let mut input = Start {
            directory: std::env::var("HOME").unwrap().into(),
            harness: "codex".into(),
            mode: "default".into(),
            transport: "acp".into(),
            ..Start::default()
        };
        input.assign_id().unwrap();
        client.start_session("local", &input).unwrap();
        if close_first {
            client.set_session_closed("local", &input.id, true).unwrap();
        } else {
            client.stop_session("local", &input.id).unwrap();
        }
        let until = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            match client.session_row(None, &input.id) {
                Ok(Some(row)) if row.ended_at.is_some() => {
                    assert!(close_first, "an unclosed empty chat stayed visible");
                    break;
                }
                Err(error) if error.kind == ErrorKind::NeedsUpdate => {
                    assert!(!close_first, "a closed empty chat disappeared");
                    break;
                }
                Ok(Some(_)) => (),
                Err(error) => panic!("unexpected session error: {error:?}"),
                Ok(None) => panic!("session detail returned no row"),
            }
            assert!(std::time::Instant::now() < until, "worker did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
        if !close_first {
            assert!(!client.session_history(None).unwrap().sessions.iter().any(|row| row.id == input.id));
            client.set_session_closed("local", &input.id, true).unwrap();
        }
        assert!(client.session_history(None).unwrap().sessions.iter().any(|row| row.id == input.id && row.closed_at.is_some()));
        assert!(client.session_row(None, &input.id).unwrap().unwrap().closed_at.is_some());
        client.set_session_closed("local", &input.id, false).unwrap();
        assert!(client.session_row(None, &input.id).unwrap().unwrap().closed_at.is_none());
        if !close_first {
            use app_core::intents::{Kind, Queue};
            let directory = std::path::PathBuf::from(std::env::var_os("AGENTPACK_TEST_HOME").unwrap()).join("close-receipt");
            let mut queue = Queue::open(&directory).unwrap();
            let id = queue.enqueue_for_client(&client, EMAIL, "local", Kind::Close { session: input.id.clone() }, r#"{"closed":true}"#).unwrap();
            let journal = directory.join("intents.jsonl");
            let pending = std::fs::read(&journal).unwrap();
            queue.dispatch(&mut client, EMAIL, id).unwrap();
            drop(queue);
            client.set_session_closed("local", &input.id, false).unwrap();
            // Restore the journal a client would have if it lost the successful response.
            std::fs::write(&journal, pending).unwrap();
            let mut restarted = Queue::open(&directory).unwrap();
            restarted.replay(&mut client, EMAIL, &mut |key, result| {
                assert_eq!(key, id);
                result.unwrap();
            });
            assert!(restarted.pending().is_empty());
            assert!(client.session_row(None, &input.id).unwrap().unwrap().closed_at.is_none());
        }
    }
}

#[test]
fn crew_wake_retry_reuses_its_key_and_access_updates_only_connectors() {
    use app_core::auth::TokenStorage;
    use app_core::readers::{crew::WakeRun, threads::ThreadAnswer};
    use std::io::{BufRead, BufReader, Read, Write};

    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "Crew fixture").unwrap();
    let worker = std::thread::spawn(move || {
        let mut wake_key = String::new();
        let mut answer_id = None;
        for (request, payload, status, response) in [
            ("POST /api/crew/wakes/wake/run", "{}", "503 Unavailable", "{}"),
            ("POST /api/crew/wakes/wake/run", "{}", "202 Accepted", ""),
            ("PATCH /api/crew/agents/agent", r#"{"connectors":["server"],"rev":2}"#,
                "200 OK", r#"{"id":"agent","connectors":["server"],"rev":3}"#),
            ("POST /api/crew/threads/thread/items/9/answer", "", "503 Unavailable", "{}"),
            ("POST /api/crew/threads/thread/items/9/answer", "", "200 OK", "{}"),
        ] {
            let (mut wire, _) = server.accept().unwrap();
            wire.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut reader = BufReader::new(&mut wire);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, format!("{request} HTTP/1.1\r\n"));
            let mut length = 0;
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" { break; }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap();
                    }
                    if name.eq_ignore_ascii_case("idempotency-key") {
                        if wake_key.is_empty() {
                            wake_key = value.trim().to_owned();
                        } else {
                            assert_eq!(value.trim(), wake_key);
                        }
                    }
                }
            }
            if request.starts_with("POST") { assert_eq!(wake_key.len(), 32); }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            if request.ends_with("/answer") {
                let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(body["value"], "start");
                let key = body["op_id"].as_str().unwrap();
                assert_eq!(key.len(), 32);
                assert_eq!(answer_id.get_or_insert_with(|| key.to_owned()), key);
            } else {
                assert_eq!(body, payload.as_bytes());
            }
            write!(wire, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
        }
    });
    let mut client = Client::new(gateway, TokenStorage {
        save: |_, _| Ok(()), load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
    }).unwrap();
    let mut wake = WakeRun::new("wake".into());
    assert!(client.run_crew_wake(&mut wake).is_err());
    client.run_crew_wake(&mut wake).unwrap();
    let agent = client.set_crew_connectors("agent", 2, &["server".into()]).unwrap();
    assert_eq!(agent.rev, 3);
    assert_eq!(agent.connectors.unwrap()[0].as_ref(), "server");
    let mut answer = ThreadAnswer::new("thread".into(), 9, "start".into());
    assert!(client.answer_crew_thread(&mut answer).is_err());
    client.answer_crew_thread(&mut answer).unwrap();
    worker.join().unwrap();
}
