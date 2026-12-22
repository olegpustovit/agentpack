use super::super::Replay;
use super::{peer_http, serve};
use base64::Engine;
use ring::{rand::SystemRandom, signature};
use serde_json::json;

#[test]
fn apns_subscription_and_key_use_existing_tables() {
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut db = super::super::db::init_db(&replay, &library);
    super::seed_mesh_owner(&mut db);
    let mut command = replay.command();
    command.arg("serve-browser");
    let (_server, address) = serve(command);
    let endpoint = format!("apns:development:{}", "ab".repeat(32));
    let body = json!({"endpoint":endpoint}).to_string();
    let request = |method, path, body: &str| {
        peer_http(method, path, json!({
            "Origin":"$ORIGIN", "Cookie":"agentpack_session=viewer", "Content-Type":"application/json",
        }), body).request(address)
    };
    let call = |path| request("POST", path, &body);
    assert_eq!(request("GET", "/api/push/key", "").status, 404);
    assert_eq!(request("POST", "/api/push/subscription", r#"{"endpoint":"https://fcm.googleapis.com/device","keys":{"p256dh":"fixture","auth":"fixture"}}"#).status, 400);
    assert_eq!(
        request(
            "DELETE",
            "/api/push/subscription",
            r#"{"endpoint":"https://fcm.googleapis.com/device"}"#
        )
        .status,
        204
    );
    assert_eq!(call("/api/push/test").status, 410);
    assert_eq!(call("/api/push/subscription").status, 204);
    assert_eq!(
        super::db_value(
            &mut db,
            "SELECT json_array(endpoint,p256dh,auth,public_key) FROM push_subscriptions"
        ),
        json!([endpoint, "", "", ""])
    );
    assert_eq!(
        super::db_value(&mut db, "SELECT json(count(*)) FROM push_keys"),
        0
    );
    assert_eq!(call("/api/push/test").status, 502);
    for invalid in ["{}", r#"{"endpoint":"apns:development:invalid"}"#] {
        assert_eq!(request("POST", "/api/push/test", invalid).status, 400);
    }

    let rng = SystemRandom::new();
    let key =
        signature::EcdsaKeyPair::generate_pkcs8(&signature::ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .unwrap();
    let pem = tempfile::NamedTempFile::new_in(replay.root()).unwrap();
    let import = |id| {
        replay
            .command()
            .args([
                "gateway",
                "push",
                "apns-key",
                id,
                "TEAM123456",
                "space.microapps.agentpack",
            ])
            .stdin(std::fs::File::open(pem.path()).unwrap())
            .output()
            .unwrap()
    };
    std::fs::write(pem.path(), "invalid fixture PEM").unwrap();
    assert!(!import("KEY1234567").status.success());
    std::fs::write(
        pem.path(),
        format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            base64::engine::general_purpose::STANDARD.encode(key.as_ref())
        ),
    )
    .unwrap();
    assert!(import("KEY1234567").status.success());
    assert!(import("KEY9876543").status.success());
    assert_eq!(
        super::db_value(
            &mut db,
            "SELECT json_group_array(public_key) FROM push_keys"
        ),
        json!(["apns:KEY9876543:TEAM123456:space.microapps.agentpack"])
    );
}
