//! Focused unit tests for WP11 credentials modules.

use super::agent_login::{is_loopback_http_url, strip_ansi};
use super::agent_sync::{renewal_turn, sync_all_agent_credentials, MainRoles, Settled};
use super::git_identities::{
    git_remote_key, parse_git_identity_remote_binding, ssh_key_fingerprint,
};
use super::harnesses::{borrow_opencode_into, claude_shell_env, AgentLoans, HarnessKind};
use super::secrets::{
    hmac_sha256, load_mesh_secret_key, mesh_secret_capability, secret_context, SecretRecord,
    SecretsCodec,
};
use super::vault_fence::{
    oauth_exchange_operation, vault_history_reader, Authority, Kind, Member, Operation, Phase,
    Reader,
};
use crate::libraries;
use crate::state::{execute, text_param, DB_EXEC};
use chrono::{DateTime, Utc};
use serde_json::json;
use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

fn debug_lib_path(name: &str) -> Option<PathBuf> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let target_dir = manifest_dir.parent()?.join("target").join("debug");
    let fname = if cfg!(target_os = "macos") {
        format!("libap_{name}.dylib")
    } else if cfg!(windows) {
        format!("ap_{name}.dll")
    } else {
        format!("libap_{name}.so")
    };
    let p = target_dir.join(fname);
    p.is_file().then_some(p)
}

#[test]
fn secrets_aad_and_hmac_match_spec() {
    let rec = SecretRecord {
        table: "mcp_credentials",
        account: "owner@example.com",
        row: "cred-1",
        revision: 7,
    };
    let key = [0x42u8; 32];
    let (header, aad) = secret_context(&rec, &key).unwrap();
    assert_eq!(header[0], 1);
    assert!(aad.starts_with(b"agentpack:mesh-secret\x00"));
    assert!(aad.windows(15).any(|w| w == b"mcp_credentials"));
    assert!(secret_context(&rec, &[0u8; 32]).is_err());
    // RFC 4231 Test Case 2
    let mac = hmac_sha256(b"Jefe", &[b"what do ya want for nothing?"]);
    let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
}

#[test]
fn mesh_secret_key_enforces_private_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    // Missing key must fail closed (never invent silently)
    assert!(load_mesh_secret_key(home).is_err());

    let net_dir = home.join("vault-keys");
    std::fs::create_dir_all(&net_dir).unwrap();
    let key_path = net_dir.join("mesh.key");
    let raw_key = [0x5Au8; 32];
    std::fs::write(&key_path, raw_key).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&net_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let loaded = load_mesh_secret_key(home).expect("load private key");
    assert_eq!(&*loaded, &raw_key);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(load_mesh_secret_key(home).is_err());

        std::fs::remove_file(&key_path).unwrap();
        let target = home.join("other");
        std::fs::write(&target, [1u8; 32]).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&target, &key_path).unwrap();
        assert!(load_mesh_secret_key(home).is_err());
    }
}

#[test]
fn agent_login_ansi_loopback_and_redaction() {
    let raw = b"\x1b[32mOpen:\x1b[0m https://example.com/auth\r\nCode: ABCD-1234\x1b]0;title\x07\n";
    let clean = strip_ansi(raw);
    assert!(clean.contains("https://example.com/auth"));
    assert!(clean.contains("ABCD-1234"));
    assert!(!clean.contains('\x1b'));

    assert!(is_loopback_http_url(
        "http://127.0.0.1:4321/callback?code=abc"
    ));
    assert!(is_loopback_http_url("http://localhost:8080/cb"));
    assert!(is_loopback_http_url("http://[::1]:9000/cb"));
    assert!(!is_loopback_http_url("https://127.0.0.1:4321/cb"));
    assert!(!is_loopback_http_url("http://192.168.1.5:8080/cb"));
    assert!(!is_loopback_http_url("https://example.com/cb"));
    assert!(!is_loopback_http_url("not a url"));
}

#[test]
fn git_remote_key_and_bindings() {
    assert_eq!(
        git_remote_key("https://GitHub.com/OlegPustovit/AgentPack.git"),
        "github.com/OlegPustovit/AgentPack"
    );
    assert_eq!(
        git_remote_key("git@GitHub.com:OlegPustovit/AgentPack.git"),
        "github.com/OlegPustovit/AgentPack"
    );
    assert_eq!(
        git_remote_key("ssh://git@GitHub.com/OlegPustovit/AgentPack"),
        "github.com/OlegPustovit/AgentPack"
    );
    assert_eq!(
        parse_git_identity_remote_binding("GitHub.com/olegpustovit/*"),
        Some(("owner", "github.com/olegpustovit".into()))
    );
    assert_eq!(
        parse_git_identity_remote_binding("GitHub.com/OlegPustovit/AgentPack"),
        Some(("repo", "github.com/OlegPustovit/AgentPack".into()))
    );
    assert_eq!(parse_git_identity_remote_binding("../evil"), None);
    assert_eq!(parse_git_identity_remote_binding(""), None);
}

#[test]
fn ssh_key_fingerprint_matches_ssh_keygen() {
    let dir = tempfile::tempdir().unwrap();
    let key_path = dir.path().join("id_ed25519");
    let status = std::process::Command::new("ssh-keygen")
        .args([
            "-t",
            "ed25519",
            "-N",
            "",
            "-C",
            "test@example.com",
            "-f",
            key_path.to_str().unwrap(),
        ])
        .output();
    let Ok(out) = status else { return };
    if !out.status.success() {
        return;
    }
    let pub_key = std::fs::read_to_string(dir.path().join("id_ed25519.pub")).unwrap();
    let got = ssh_key_fingerprint(&pub_key);
    let verify = std::process::Command::new("ssh-keygen")
        .args(["-lf", key_path.to_str().unwrap(), "-E", "sha256"])
        .output()
        .unwrap();
    let verify_out = String::from_utf8_lossy(&verify.stdout);
    assert!(
        verify_out.contains(&got),
        "fingerprint {got} not in ssh-keygen output {verify_out}"
    );
}

#[test]
fn lending_transfers_access_token_only_and_keeps_borrower_signin() {
    let codex_cred = serde_json::to_vec(&json!({
        "tokens": {
            "access_token": "eyJhbGciOiJub25lIn0.eyJleHAiOjQxMDI0NDQ4MDB9.",
            "refresh_token": "rt_MUST_NEVER_BE_LENT",
            "account_id": "acct-123"
        }
    }))
    .unwrap();
    let (provider, lent) = HarnessKind::Codex.lend(&codex_cred).expect("codex lends");
    assert_eq!(provider, "openai");
    assert_eq!(
        lent.access.as_str(),
        "eyJhbGciOiJub25lIn0.eyJleHAiOjQxMDI0NDQ4MDB9."
    );
    assert!(!lent.access.contains("rt_MUST_NEVER_BE_LENT"));

    let mut loans = AgentLoans::default();
    loans.by_provider.insert(provider, lent.clone());
    let now = DateTime::<Utc>::from(SystemTime::now());

    let dir = tempfile::tempdir().unwrap();
    let oc_path = dir.path().join("auth.json");
    assert!(borrow_opencode_into(&loans, &oc_path, now).unwrap());
    let written = std::fs::read_to_string(&oc_path).unwrap();
    assert!(written.contains(lent.access.as_str()));
    assert!(!written.contains("rt_MUST_NEVER_BE_LENT"));
    let parsed: serde_json::Value = serde_json::from_str(&written).unwrap();
    assert_eq!(parsed["openai"]["refresh"].as_str().unwrap_or(""), "");

    // Borrower's own working sign-in (with its own refresh token) is NOT overwritten
    let own = serde_json::to_vec(&json!({
        "openai": {
            "type": "oauth",
            "access": "own-access",
            "refresh": "own-refresh",
            "expires": 4102444800000i64
        }
    }))
    .unwrap();
    std::fs::write(&oc_path, &own).unwrap();
    assert!(!borrow_opencode_into(&loans, &oc_path, now).unwrap());
    let still_own = std::fs::read_to_string(&oc_path).unwrap();
    assert!(still_own.contains("own-access"));

    // Grok lends xai access token only
    let grok_cred = serde_json::to_vec(&json!({
        "https://auth.x.ai::api": {
            "key": "grok-access-xyz",
            "refresh_token": "grok-refresh-secret",
            "expires_at": "2099-01-01T00:00:00Z"
        }
    }))
    .unwrap();
    let (gprov, glent) = HarnessKind::Grok.lend(&grok_cred).expect("grok lends");
    assert_eq!(gprov, "xai");
    assert_eq!(glent.access.as_str(), "grok-access-xyz");
}

#[test]
fn claude_shell_env_does_not_leak_keychain_secret() {
    let dir = tempfile::tempdir().unwrap();
    let synced = dir.path().join(".claude").join(".credentials.json");
    std::fs::create_dir_all(synced.parent().unwrap()).unwrap();
    std::fs::write(&synced, b"{}").unwrap();
    let env = claude_shell_env(dir.path(), &mut None);
    if let Some((k, v)) = env {
        assert_eq!(k, "CLAUDE_CONFIG_DIR");
        assert_eq!(v, synced.parent().unwrap().to_string_lossy());
    }
}

#[test]
fn vault_history_reader_and_oauth_operation() {
    assert!(oauth_exchange_operation("bad-id").is_err());
    let op = oauth_exchange_operation("0123456789abcdef01234567").unwrap();
    assert_eq!(op.kind, Kind::OAuthExchange);
    assert_eq!(op.subject, "0123456789abcdef01234567");
    assert_eq!(op.generation, 0);

    let plain = br#"[{"table":"agent_credentials","column":"value","value":{"type":"text","data":"{\"data\":\"e30=\"}"}}]"#;
    let cap = vault_history_reader(plain).unwrap();
    assert_eq!(cap.version, 0);

    let bad_sealed = br#"[{"table":"mcp_credentials","column":"state","value":{"type":"text","data":"{\"seal_format\":\"wrong\",\"revision\":1,\"payload\":\"\"}"}}]"#;
    assert!(vault_history_reader(bad_sealed).is_err());
}

#[test]
fn renewal_turn_and_vault_authority_on_ap_db() {
    let Some(db_path) = debug_lib_path("db") else {
        return;
    };
    let lib = libraries::open_test_lib(&db_path, "libap_db").unwrap();
    let dir = tempfile::tempdir().unwrap();

    // 1. Test renewal_turn across 3 nodes in mesh_nodes
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut db = crate::state::bootstrap::open(&home, &lib).unwrap();
    for nid in ["node-a", "node-b", "node-c"] {
        execute(
            &mut db,
            DB_EXEC,
            &[
                b"INSERT INTO mesh_nodes(node_id, name) VALUES (?, ?)",
                &text_param(nid),
                &text_param(nid),
            ],
        )
        .unwrap();
    }
    let roles_b = MainRoles {
        main_node: "node-b".into(),
        acting_main: true,
    };
    let roles_other = MainRoles {
        main_node: "node-b".into(),
        acting_main: false,
    };
    assert_eq!(
        renewal_turn(&mut db, &roles_b, "node-a", "node-b").unwrap(),
        Duration::ZERO
    );
    assert_eq!(
        renewal_turn(&mut db, &roles_other, "node-a", "node-a").unwrap(),
        Duration::from_secs(300)
    );
    assert_eq!(
        renewal_turn(&mut db, &roles_other, "node-a", "node-c").unwrap(),
        Duration::from_secs(600)
    );

    let no_main = MainRoles::default();
    assert_eq!(
        renewal_turn(&mut db, &no_main, "node-c", "node-c").unwrap(),
        Duration::ZERO
    );
    assert_eq!(
        renewal_turn(&mut db, &no_main, "node-c", "node-a").unwrap(),
        Duration::from_secs(300)
    );
    assert_eq!(
        renewal_turn(&mut db, &no_main, "node-c", "node-b").unwrap(),
        Duration::from_secs(600)
    );

    // 2. Test Vault Authority lifecycle & single-operation exclusion
    let auth_home = dir.path().join("authority");
    std::fs::create_dir_all(&auth_home).unwrap();
    let auth_handle = crate::state::bootstrap::open(&auth_home, &lib).unwrap();
    let key = [7u8; 32];
    let reader = Reader {
        capability: mesh_secret_capability(&key, true),
        revision: 1,
    };
    let mut auth = Authority::initialize(auth_handle, "auth-1", reader.clone()).unwrap();
    auth.replace_members(
        1,
        &[Member {
            id: "node-a".into(),
            reader: reader.clone(),
        }],
    )
    .unwrap();
    let op1 = Operation::new(Kind::Write, "cred-1", 0).unwrap();
    let grant = auth.begin("node-a", op1.clone(), &reader, 0).unwrap();
    assert_eq!(grant.phase, Phase::Reserved);
    let op2 = Operation::new(Kind::Write, "cred-2", 0).unwrap();
    assert!(auth.begin("node-a", op2.clone(), &reader, 0).is_err());
    let g_start = auth
        .transition("node-a", &op1, grant.epoch, "start")
        .unwrap();
    assert_eq!(g_start.phase, Phase::Started);
    let g_fin = auth
        .transition("node-a", &op1, grant.epoch, "finish")
        .unwrap();
    assert_eq!(g_fin.phase, Phase::Finished);
    assert!(auth.begin("node-a", op2, &reader, 0).is_ok());

    // 3. Test libap_secrets ops 5 and 7 when built
    if let Some(secrets_path) = debug_lib_path("secrets") {
        let slib = libraries::open_test_lib(&secrets_path, "libap_secrets").unwrap();
        let mut codec = SecretsCodec::from_verified(&slib).unwrap();
        let attrs = b"keychain: \"login.keychain-db\"\nattributes:\n    \"mdat\"<timedate>=0x32303236303431373132303030305A00  \"20260417120000Z\\000\"\n";
        let ts = codec.keychain_modified(attrs).unwrap();
        assert!(ts.is_some());
        let redacted = codec
            .redact_github(
                "token gho_secretToken1234567890 failed",
                "gho_secretToken1234567890",
            )
            .unwrap();
        assert!(!redacted.contains("gho_secretToken1234567890"));
    }
}

const DECOY_CHILD: &str = "AP_TEST_DECOY_HOME_CHILD";

fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.insert(path.clone(), std::fs::read(&path).unwrap_or_default());
            }
        }
    }
    files
}

/// A gateway in a temporary home leaves the sign-ins under the user's home alone: test gateways once
/// spent a developer's real Codex refresh token and deleted ~/.codex/auth.json. The round runs in a
/// child process whose HOME is a decoy outside its temporary directory, as a real home is.
#[test]
fn temporary_gateway_leaves_user_sign_ins_alone() {
    let Some(db_path) = debug_lib_path("db") else {
        return;
    };
    if let Some(root) = std::env::var_os(DECOY_CHILD) {
        let root = PathBuf::from(root);
        let home = root.join("tmp").join("gateway");
        assert!(
            !super::owns_agent_credentials(&home),
            "a fixture home owns the user's sign-ins"
        );
        assert!(super::owns_agent_credentials(&root.join("srv-agentpack")));
        assert!(super::owns_agent_credentials(
            &libraries::default_agentpack_home().unwrap()
        ));
        std::fs::create_dir_all(&home).unwrap();
        let lib = libraries::open_test_lib(&db_path, "libap_db").unwrap();
        let mut db = crate::state::bootstrap::open(&home, &lib).unwrap();
        let failed = Arc::new(Mutex::new(BTreeMap::new()));
        // Caught up: a gateway that owned these sign-ins would publish them, then renew both.
        for _ in 0..4 {
            sync_all_agent_credentials(&mut db, &home, &mut None, Settled::YES, &failed, None);
        }
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let user = root.path().join("user");
    let due =
        DateTime::<Utc>::from(SystemTime::now() - Duration::from_secs(30 * 86400)).to_rfc3339();
    for (name, data) in [
        (
            ".codex/auth.json",
            json!({"tokens": {"access_token": "decoy", "refresh_token": "decoy-refresh"}, "last_refresh": due}),
        ),
        (
            ".claude/.credentials.json",
            json!({"claudeAiOauth": {"accessToken": "decoy", "refreshToken": "decoy-refresh", "expiresAt": 1}}),
        ),
    ] {
        let path = user.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data.to_string()).unwrap();
    }
    let before = tree(&user);
    // Counts and refuses every token request: closing the connection fails the refresh at once.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/oauth/token", listener.local_addr().unwrap());
    let requests = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&requests);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            counted.fetch_add(1, Ordering::SeqCst);
            drop(stream);
        }
    });
    let temp = root.path().join("tmp");
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            "gateway::credentials::tests::temporary_gateway_leaves_user_sign_ins_alone",
        ])
        .env(DECOY_CHILD, root.path())
        .env("AGENTPACK_CODEX_TOKEN_URL", &url)
        .env("AGENTPACK_CLAUDE_TOKEN_URL", &url)
        .env_remove("AGENTPACK_HOME");
    for key in ["HOME", "USERPROFILE"] {
        child.env(key, &user);
    }
    for key in ["TMPDIR", "TMP", "TEMP"] {
        child.env(key, &temp);
    }
    for key in [
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
        "LOCALAPPDATA",
        "APPDATA",
    ] {
        child.env_remove(key);
    }
    let output = child.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(tree(&user) == before, "user sign-ins changed");
    assert_eq!(requests.load(Ordering::SeqCst), 0, "token refresh requests");
}
