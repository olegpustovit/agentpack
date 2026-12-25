use super::super::{fs, libraries, recording, Deserialize, Duration, Instant, Replay};
use super::mesh::FakeServer;
use super::{db_value, gateway_db, open_db, peer_http, pin_home, serve, sql};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    net::SocketAddr,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Command,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::SystemTime,
};
use tiny_http::Response;

const NAME: &str = "TestRustCredentialsGoParity";
const AUTH: &str = "AuthPoliciesAndVaultReadiness/http.json";
const GIT: &str = "GitIdentitiesHTTPAndCLIParity/http.json";
const MCP: &str = "MCPCredentialsEnvOAuthBridgeAndVaultCLIParity/http.json";

#[derive(Deserialize)]
struct Exchange {
    method: String,
    path: String,
    #[serde(default)]
    cookie: String,
    #[serde(default)]
    local: bool,
    #[serde(default)]
    input: String,
    status: u16,
    #[serde(default)]
    produces: String,
    #[serde(default)]
    fields: Option<Value>,
    #[serde(default)]
    contains: String,
}

struct Gateway {
    replay: Replay,
    library: PathBuf,
    bin: PathBuf,
    user: PathBuf,
}

impl Gateway {
    fn new(node: &str) -> Option<(Self, libraries::Handle)> {
        let mut replay = Replay::new();
        let root = replay.root().canonicalize().unwrap();
        replay.home = root.join("gateway");
        let library = pin_home(&replay.home, "db")?;
        pin_home(&replay.home, "secrets")?;
        let mut db = gateway_db(&replay, &library);
        let since = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let repo = replay.home.join("repo");
        for path in [repo.join("nested/leaf"), replay.home.join("repo-sibling")] {
            fs::create_dir_all(path).unwrap();
        }
        sql(
            &mut db,
            &format!(
                r#"UPDATE local_node SET node_id='{node}',account_email='owner@example.com' WHERE id=1;
            INSERT INTO mesh_settings(key,value) VALUES ('main_node','{node}'),('main_epoch','1') ON CONFLICT(key) DO UPDATE SET value=excluded.value;
            INSERT INTO node_settings(node_id,key,value) VALUES ('{node}','sharing','{{"enabled":false}}');
            INSERT INTO sessions(id,node_id,directory,harness,mode,transport,started_at,last_used,started_by)
                VALUES ('sess-cred-1','{node}','{}','codex','dev','acp',{since},{since},
                '{{"kind":"browser","user":"owner@example.com","incarnation":"owner-incarnation"}}')"#,
                repo.display()
            ),
        );
        for role in ["owner", "member"] {
            let hash: String = Sha256::digest(role)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            sql(
                &mut db,
                &format!(
                    r#"INSERT INTO users(email,role,incarnation) VALUES ('{role}@example.com','{role}','{role}-fixture');
                INSERT INTO auth_sessions(token_hash,email,created_at,expires_at) VALUES (x'{hash}','{role}@example.com',1,9000000000000);"#
                ),
            );
        }
        let bin = root.join("bin");
        let user = root.join("HOME");
        fs::create_dir(&bin).unwrap();
        std::os::unix::fs::symlink("/usr/bin/ssh-keygen", bin.join("ssh-keygen")).unwrap();
        Some((
            Self {
                replay,
                library,
                bin,
                user,
            },
            db,
        ))
    }

    fn command(&self) -> Command {
        let mut command = self.replay.command();
        let root = self.replay.root();
        command
            .env("HOME", &self.user)
            .env("USERPROFILE", &self.user)
            .env("CODEX_HOME", self.user.join(".codex"))
            .env("CLAUDE_CONFIG_DIR", self.user.join(".claude"))
            .env("GROK_HOME", self.user.join(".grok"))
            .env("XDG_DATA_HOME", self.user.join(".local/share"))
            .env("OPENCODE_DATA_DIR", self.user.join(".local/share/opencode"))
            .env("PATH", &self.bin)
            .env("TS_SOCKET", root.join("no-tailscale"));
        command
    }

    fn serve(&self, env: &[(&str, &str)]) -> (super::super::http::Server, SocketAddr, String) {
        let mut command = self.command();
        command
            .envs(env.iter().copied())
            .args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
        let (server, address) = serve(command);
        let record: Value =
            serde_json::from_slice(&fs::read(self.replay.home.join("network/node.json")).unwrap())
                .unwrap();
        (
            server,
            address,
            record["secret"].as_str().unwrap().to_owned(),
        )
    }

    fn cli(&self, args: &[&str]) -> String {
        let output = self
            .command()
            .current_dir(self.replay.home.join("repo"))
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }
}

fn api(
    address: SocketAddr,
    secret: &str,
    cookie: &str,
    method: &str,
    path: &str,
    input: &str,
) -> super::super::http::HttpReply {
    let mut headers = json!({"Content-Type":"application/json"});
    if !secret.is_empty() {
        headers["Authorization"] = format!("Bearer {secret}").into();
    }
    if !cookie.is_empty() {
        headers["Cookie"] = format!("agentpack_session={cookie}").into();
        headers["Origin"] = "$ORIGIN".into();
    }
    peer_http(method, path, headers, input).request(address)
}

fn exchanges(
    test: &Gateway,
    address: SocketAddr,
    secret: &str,
    file: &str,
    oauth: &str,
    range: std::ops::Range<usize>,
) {
    let home = test.replay.home.to_str().unwrap();
    let encoded = url::form_urlencoded::byte_serialize(home.as_bytes()).collect::<String>();
    let mut replacements = vec![
        ("$HOME_QUERY".to_owned(), encoded),
        ("$HOME".to_owned(), home.into()),
        ("$OAUTH".to_owned(), oauth.into()),
    ];
    for (i, step) in recording::<Exchange>(NAME, file).into_iter().enumerate() {
        if i >= range.end {
            break;
        }
        let expand = |text: &str| {
            replacements
                .iter()
                .fold(text.to_owned(), |text, (key, value)| {
                    text.replace(key, value)
                })
        };
        let path = expand(&step.path);
        let input = expand(&step.input);
        let local = if step.local { secret } else { "" };
        let call = || api(address, local, &step.cookie, &step.method, &path, &input);
        let reply = if path.starts_with("/api/mcp/logins/") && step.method == "GET" {
            observe_until(test, || {
                let reply = call();
                let status: Value = serde_json::from_slice(&reply.body).unwrap_or_default();
                (status["status"] != "pending").then_some(reply)
            })
        } else {
            call()
        };
        let body = String::from_utf8(reply.body).unwrap();
        if range.contains(&i) {
            let equivalent =
                matches!((step.status, reply.status), (200, 201 | 204)) && step.method != "GET";
            assert!(
                step.status == reply.status || equivalent,
                "{} {} returned {}: {body}",
                step.method,
                step.path,
                reply.status
            );
            if !step.contains.is_empty() {
                assert!(
                    body.contains(&expand(&step.contains)),
                    "{} {}: {body}",
                    step.method,
                    step.path
                );
            }
            if let Some(fields) = step.fields {
                let result: Value = serde_json::from_str(&body).unwrap();
                for (field, want) in fields.as_object().unwrap() {
                    let got = result[field].as_str().unwrap_or_default();
                    assert_eq!(got, expand(want.as_str().unwrap()));
                }
            }
        }
        if !step.produces.is_empty() {
            let result: Value = serde_json::from_str(&body).unwrap();
            let id = result["identity"]["id"]
                .as_str()
                .or_else(|| result["id"].as_str())
                .or_else(|| result["login"].as_str())
                .unwrap();
            assert!(!id.is_empty());
            replacements.push((step.produces, id.to_owned()));
            if path == "/api/mcp/logins" {
                let url = url::Url::parse(result["authorize_url"].as_str().unwrap()).unwrap();
                let state = url
                    .query_pairs()
                    .find(|(k, _)| k == "state")
                    .unwrap()
                    .1
                    .into_owned();
                replacements.insert(0, ("$OAUTH_STATE".into(), state));
            }
        }
    }
}

#[test]
fn recorded_integration_credentials_access() {
    let Some((test, db)) = Gateway::new("cred-auth-node") else {
        return;
    };
    drop(db);
    let (server, address, secret) = test.serve(&[]);
    exchanges(&test, address, &secret, AUTH, "", 0..9);
    drop(server);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_credentials_git_bindings() {
    let Some((test, db)) = Gateway::new("git-node") else {
        return;
    };
    drop(db);
    let (server, address, secret) = test.serve(&[]);
    exchanges(&test, address, &secret, GIT, "", 0..13);
    drop(server);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_credentials_git_cli() {
    let Some((test, db)) = Gateway::new("git-node") else {
        return;
    };
    drop(db);
    let (server, address, secret) = test.serve(&[]);
    exchanges(&test, address, &secret, GIT, "", 0..5);
    assert!(test
        .cli(&["git", "identity", "list"])
        .contains("work-updated"));
    assert!(test.cli(&["git", "which"]).contains("work-updated"));
    let added = test.cli(&[
        "git",
        "identity",
        "add",
        "personal",
        "--name",
        "Bob",
        "--email",
        "bob@example.com",
        "--no-key",
    ]);
    assert!(!added.trim().is_empty());
    test.cli(&["git", "identity", "delete", added.trim(), "--yes"]);
    drop(server);
    test.replay.check_budget(NAME);
}

fn oauth_server() -> (FakeServer, String) {
    let (server, address) = FakeServer::tcp(move |request| {
        let host = request
            .headers()
            .iter()
            .find(|header| header.field.equiv("Host"))
            .unwrap();
        let origin = format!("http://{}", host.value);
        let (status, body) = match request.url() {
            "/mcp" => {
                request.respond(Response::empty(401).with_header(tiny_http::Header::from_bytes("WWW-Authenticate",
                    format!("Bearer resource_metadata=\"{origin}/.well-known/oauth-protected-resource/mcp\"")).unwrap())).unwrap();
                return;
            }
            "/.well-known/oauth-protected-resource/mcp" => (
                200,
                json!({"resource":format!("{origin}/mcp"),"authorization_servers":[origin]}),
            ),
            "/.well-known/oauth-authorization-server" => (
                200,
                json!({"issuer":origin,
                "authorization_endpoint":format!("{origin}/authorize"),"token_endpoint":format!("{origin}/token"),
                "revocation_endpoint":format!("{origin}/revoke"),"registration_endpoint":format!("{origin}/register"),
                "response_types_supported":["code"], "code_challenge_methods_supported":["S256"],
                "grant_types_supported":["authorization_code","refresh_token"]}),
            ),
            "/register" => (201, json!({"client_id":"dyn-client-1"})),
            "/token" => (
                200,
                json!({"access_token":"mcp_access_tok_v2","refresh_token":"mcp_refresh_tok_v2","token_type":"Bearer","expires_in":3600}),
            ),
            "/revoke" => (200, Value::Null),
            _ => (404, Value::Null),
        };
        request
            .respond(
                Response::from_string(body.to_string())
                    .with_status_code(status)
                    .with_header(
                        tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap(),
                    ),
            )
            .unwrap();
    });
    (server, format!("http://{address}"))
}

#[test]
fn recorded_integration_credentials_mcp() {
    let Some((test, db)) = Gateway::new("mcp-node") else {
        return;
    };
    drop(db);
    let (oauth, origin) = oauth_server();
    let (server, address, secret) = test.serve(&[]);
    exchanges(&test, address, &secret, MCP, &origin, 0..usize::MAX);
    drop((server, oauth));
    test.replay.check_budget(NAME);
}

#[test]
fn mcp_oauth_reconnect_preserves_binding_and_prefers_connected() {
    let Some((test, mut db)) = Gateway::new("mcp-reconnect-node") else { return };
    let (_oauth, origin) = oauth_server();
    let url = format!("{origin}/mcp");
    sql(&mut db, &format!(r#"INSERT INTO mcp_credentials(id,match,kind,label,account,state,created_at)
        VALUES ('old-binding','{url}','oauth','Fixture','owner@example.com','{{"status":"expired","generation":5}}',1),
               ('recent-connection','{url}','oauth','Fixture','owner@example.com','{{"status":"connected","generation":1}}',2);
        INSERT INTO mcp_credential_approvals(credential_id,module,created_at) VALUES('old-binding','fixture/module',1);"#));
    let (_server, address, secret) = test.serve(&[]);
    let index = || -> Value {
        serde_json::from_slice(&fs::read(test.replay.home.join("mcp-credentials.json")).unwrap()).unwrap()
    };
    assert_eq!(index()["credentials"][0]["id"], "recent-connection");

    let started = api(address, &secret, "", "POST", "/api/mcp/logins",
        &json!({"url":url,"label":"fixture"}).to_string());
    assert_eq!(started.status, 200);
    let started: Value = serde_json::from_slice(&started.body).unwrap();
    let authorize = url::Url::parse(started["authorize_url"].as_str().unwrap()).unwrap();
    let state = authorize.query_pairs().find(|(key, _)| key == "state").unwrap().1;
    let callback = api(address, "", "", "GET", &format!("/mcp-oauth/callback?state={state}&code=fixture-code"), "");
    assert_eq!(callback.status, 200);
    let login = api(address, &secret, "", "GET", &format!("/api/mcp/logins/{}", started["login"].as_str().unwrap()), "");
    let login: Value = serde_json::from_slice(&login.body).unwrap();
    assert_eq!(login["credential_id"], "old-binding");
    assert_eq!(db_value(&mut db, "SELECT json_array(json_extract(state,'$.status'),json_extract(state,'$.generation'),created_at) FROM mcp_credentials WHERE id='old-binding'"), json!(["connected",6,1]));
    let index = index();
    assert_eq!(index["credentials"].as_array().unwrap().len(), 2);
    assert_eq!(index["credentials"][0]["id"], "old-binding");
    assert_eq!(index["credentials"][0]["plugins"], json!(["fixture/module"]));
}

#[test]
fn recorded_integration_credentials_bridge() {
    let Some((test, db)) = Gateway::new("mcp-node") else {
        return;
    };
    drop(db);
    let (server, address, secret) = test.serve(&[]);
    let reply = api(address, &secret, "", "POST", "/api/mcp/credentials", &json!({"url":"", "label":"bridge-env", "kind":"env", "values":{"BRIDGE_INJECTED_VAR":"bridge-val-99"}}).to_string());
    assert!(matches!(reply.status, 200 | 201));
    let value: Value = serde_json::from_slice(&reply.body).unwrap();
    let id = value["id"].as_str().unwrap();
    assert_eq!(
        test.cli(&[
            "mcp-bridge",
            id,
            "--",
            "/bin/sh",
            "-c",
            "printf '%s' \"$BRIDGE_INJECTED_VAR\""
        ]),
        "bridge-val-99"
    );
    assert!(test.cli(&["mcp", "connections"]).contains("bridge-env"));
    drop(server);
    test.replay.check_budget(NAME);
}

fn observe_until<T>(test: &Gateway, mut observe: impl FnMut() -> Option<T>) -> T {
    let deadline = test.replay.started + Duration::from_millis(1850);
    loop {
        if let Some(value) = observe() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "credential update did not arrive"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn recorded_integration_credentials_hidden_login() {
    let Some((test, db)) = Gateway::new("login-node") else {
        return;
    };
    drop(db);
    let fixture = recording::<Value>(NAME, "HiddenLoginTerminalAndRedaction/login.json")
        .pop()
        .unwrap();
    let grok = test.bin.join("grok");
    fs::write(&grok, fixture["script"].as_str().unwrap()).unwrap();
    fs::set_permissions(&grok, fs::Permissions::from_mode(0o700)).unwrap();
    let (server, address, secret) = test.serve(&[]);
    let reply = api(address, &secret, "", "POST", "/api/agents/grok/login", "{}");
    assert_eq!(reply.status, 200);
    let step: Value = serde_json::from_slice(&reply.body).unwrap();
    assert_eq!(step["url"], fixture["url"]);
    let url = format!("/api/agents/grok/login/{}", step["id"].as_str().unwrap());
    assert_eq!(
        api(
            address,
            &secret,
            "",
            "POST",
            &url,
            &json!({"input":fixture["input"]}).to_string()
        )
        .status,
        200
    );
    let result = observe_until(&test, || {
        let reply = api(address, &secret, "", "GET", &url, "");
        let step: Value = serde_json::from_slice(&reply.body).ok()?;
        (reply.status == 200 && step["state"] != "waiting").then_some(step)
    });
    assert_eq!(result["state"], fixture["terminal_state"]);
    let error = result["error"].as_str().unwrap();
    for key in ["url", "code", "input"] {
        assert!(!error.contains(fixture[key].as_str().unwrap()));
    }
    assert!(!error.contains("SUPER_SECRET_URL_TOKEN"));
    assert!(matches!(
        api(address, &secret, "", "DELETE", &url, "").status,
        200 | 204
    ));
    assert!(matches!(
        api(address, &secret, "", "POST", "/api/agents/grok/logout", "").status,
        200 | 204
    ));
    drop(server);
    test.replay.check_budget(NAME);
}

#[test]
fn native_settings_agent_sign_in_reaches_signed_in() {
    check_native_sign_in(true);
    check_native_sign_in(false);
}

fn check_native_sign_in(writes_file: bool) {
    let Some((test, db)) = Gateway::new("native-login") else {
        return;
    };
    drop(db);
    let claude = test.bin.join("claude");
    fs::create_dir_all(test.user.join(".claude")).unwrap();
    if !writes_file {
        fs::write(test.user.join(".claude/.credentials.json"), br#"{"claudeAiOauth":{"accessToken":"older-file"}}"#).unwrap();
    }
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
        "if [ \"$AP_TEST_FILE_LOGIN\" = 1 ]; then\n",
        "  printf '%s\\n' '{\"claudeAiOauth\":{\"accessToken\":\"new-file\",\"expiresAt\":4102444800000}}' > \"$HOME/.claude/.credentials.json\"\n",
        "fi\n",
    )).unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    let (_server, address, secret) = test.serve(&[("AP_TEST_FILE_LOGIN", if writes_file { "1" } else { "0" })]);
    let start = api(address, &secret, "", "POST", "/api/agents/claude/login", r#"{"method":"claudeai"}"#);
    assert_eq!(start.status, 200);
    let attempt: Value = serde_json::from_slice(&start.body).unwrap();
    assert_eq!(attempt["state"], "waiting");
    assert_eq!(attempt["url"], "https://auth.example.invalid/device");
    assert_eq!(attempt["input"], "code");
    let path = format!("/api/agents/claude/login/{}", attempt["id"].as_str().unwrap());
    assert_eq!(api(address, &secret, "", "POST", &path, r#"{"input":"synthetic-approval"}"#).status, 200);
    let state = observe_until(&test, || {
        let response = api(address, &secret, "", "GET", &path, "");
        let step: Value = serde_json::from_slice(&response.body).ok()?;
        (response.status == 200 && step["state"] != "waiting").then_some(step)
    });
    assert_eq!(state["state"], "done");
    assert_eq!(state["vault"], if writes_file { "saved" } else { "local" });
    if writes_file {
        let response = api(address, &secret, "", "GET", "/api/agents/shared", "");
        let shared: Value = serde_json::from_slice(&response.body).unwrap();
        assert!(shared["agents"].as_array().unwrap().iter().any(|row| row["harness"] == "claude" && row["state"] == "shared"));
    }
    let accounts = api(address, &secret, "", "GET", "/api/agents?fresh=1", "");
    assert_eq!(accounts.status, 200);
    let accounts: Value = serde_json::from_slice(&accounts.body).unwrap();
    assert!(accounts["agents"].as_array().unwrap().iter().any(|row| row["harness"] == "claude" && row["signed_in"] == true));
}

fn jwt(exp: i64) -> String {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(
        json!({"exp":exp,"https://api.openai.com/profile":{"email":"owner@example.com"}})
            .to_string(),
    );
    format!("{header}.{payload}.sig")
}

fn renew(peer: bool) {
    let node = if peer { "node-peer" } else { "node-main" };
    let Some((test, mut db)) = Gateway::new(node) else {
        return;
    };
    let fixture = recording::<Value>(
        NAME,
        "AgentSignInRenewalNoDoubleRefreshAndLending/renewal.json",
    )
    .pop()
    .unwrap();
    let now = DateTime::<Utc>::from(SystemTime::now());
    let old = jwt(now.timestamp() + 7200);
    let new = jwt(now.timestamp() + 172800);
    let codex = json!({"tokens":{"access_token":old,"refresh_token":"rt_initial_1","account_id":"acct-codex-1"},
        "last_refresh":(now-chrono::Duration::days(8)).to_rfc3339()});
    let value = json!({"data":STANDARD.encode(codex.to_string()),"modified":(now-chrono::Duration::hours(1)).timestamp_nanos_opt().unwrap(),"rev":1,"node":"node-main"});
    sql(
        &mut db,
        &format!(
            r#"INSERT INTO mesh_nodes(node_id,name) VALUES ('node-main','main'),('node-peer','peer');
        UPDATE mesh_settings SET value='node-main' WHERE key='main_node';
        INSERT INTO agent_credentials(key,value) VALUES ('codex/auth.json','{value}');"#
        ),
    );
    drop(db);
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let renewed = new.clone();
    let (token, endpoint) = FakeServer::tcp(move |request| {
        assert_eq!(request.url(), "/token");
        count.fetch_add(1, Ordering::SeqCst);
        request.respond(Response::from_string(json!({"access_token":renewed,"refresh_token":"rt_rotated_fresh_2","id_token":renewed}).to_string())
            .with_header(tiny_http::Header::from_bytes("Content-Type","application/json").unwrap())).unwrap();
    });
    let endpoint = format!("http://{endpoint}/token");
    let (server, address, secret) = test.serve(&[
        ("AGENTPACK_CATCHUP_SECONDS", "0"),
        ("AGENTPACK_AGENT_SYNC_INTERVAL_MS", "100"),
        ("AGENTPACK_CODEX_TOKEN_URL", &endpoint),
    ]);
    let installed = test.user.join(".codex/auth.json");
    let mut db = open_db(&test.library, &test.replay.home.join("state.db"));
    if peer {
        let _ = observe_until(&test, || {
            fs::read_to_string(&installed)
                .ok()
                .filter(|body| body.contains(&old))
        });
        assert_eq!(
            requests.load(Ordering::SeqCst) != 0,
            fixture["peer_refreshed"]
        );
        assert_eq!(db_value(&mut db, "SELECT json_quote(json_extract(value,'$.rev')) FROM agent_credentials WHERE key='codex/auth.json'"),1);
    } else {
        let borrower = test.user.join(".local/share/opencode/auth.json");
        let access = observe_until(&test, || {
            fs::read_to_string(&borrower)
                .ok()
                .filter(|body| body.contains(&new))
        });
        assert_eq!(
            access.contains("rt_initial_1") || access.contains("rt_rotated_fresh_2"),
            fixture["borrower_has_refresh"]
        );
        assert!(fs::read_to_string(&installed).unwrap().contains(&new));
        let revision = observe_until(&test, || {
            let revision = db_value(&mut db, "SELECT json_quote(json_extract(value,'$.rev')) FROM agent_credentials WHERE key='codex/auth.json'");
            (revision.as_i64().unwrap() >= 2).then_some(revision)
        });
        assert_eq!(revision, fixture["revision"]);
        assert_eq!(
            requests.load(Ordering::SeqCst),
            fixture["refresh_count"].as_u64().unwrap() as usize
        );
        let reply = api(address, &secret, "", "GET", "/api/agents/shared", "");
        assert_eq!(reply.status, fixture["status"].as_u64().unwrap() as u16);
        assert!(String::from_utf8(reply.body)
            .unwrap()
            .contains(&fixture["harness"].to_string()));
    }
    drop((db, server, token));
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_credentials_peer_renewal() {
    renew(true);
}

#[test]
fn recorded_integration_credentials_main_renewal() {
    renew(false);
}

#[test]
fn slow_git_identity_lookup_leaves_the_gateway_responsive() {
    let Some((test, _db)) = Gateway::new("slow-git-node") else {
        return;
    };
    let started = test.bin.join("git-started");
    let release = test.bin.join("git-release");
    let git = test.bin.join("git");
    fs::write(&git, r#"#!/bin/sh
case "$*" in
  *remote.origin.url*)
    : > "$AP_TEST_GIT_STARTED"
    i=0
    while [ ! -f "$AP_TEST_GIT_RELEASE" ] && [ "$i" -lt 600 ]; do
        /bin/sleep .01
        i=$((i + 1))
    done
    ;;
esac
"#).unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
    let (_server, address, secret) = test.serve(&[
        ("AP_TEST_GIT_STARTED", started.to_str().unwrap()),
        ("AP_TEST_GIT_RELEASE", release.to_str().unwrap()),
    ]);
    std::thread::scope(|scope| {
        let env = scope.spawn(|| {
            let agent = ureq::Agent::new_with_config(ureq::Agent::config_builder()
                .proxy(None)
                .timeout_global(Some(Duration::from_secs(8)))
                .build());
            let mut reply = agent.get(format!("http://{address}/api/sessions/sess-cred-1/agent-env?git=1"))
                .header("Authorization", format!("Bearer {secret}"))
                .call().unwrap();
            assert_eq!(reply.status(), 200);
            reply.body_mut().read_to_string().unwrap()
        });
        let deadline = Instant::now() + Duration::from_secs(4);
        while !started.is_file() {
            assert!(Instant::now() < deadline, "Git lookup did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
        let health = peer_http("GET", "/healthz", json!({}), "").request(address);
        assert_eq!(health.status, 200);
        assert!(!env.is_finished(), "the Git request should still be waiting");
        fs::write(&release, []).unwrap();
        let env = env.join().unwrap();
        assert_eq!(serde_json::from_str::<Value>(&env).unwrap(), json!({"env":{},"masked":[]}));
    });
}
