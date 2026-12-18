use super::{
    db::{init_db, sql},
    fixture, fs,
    http::{serve, HttpObservation},
    Deserialize, Replay,
};
use serde_json::Value;

#[test]
fn recorded_usage() {
    #[derive(Deserialize)]
    struct Step {
        path: String,
        user: String,
        status: u16,
        value: Value,
    }
    #[derive(Deserialize)]
    struct Usage {
        sql: Vec<String>,
        requests: Vec<Step>,
    }
    let name = "TestRustUsageGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let usage: Usage =
        serde_json::from_slice(&fs::read(fixture(name).join("usage.json")).unwrap()).unwrap();
    assert!(!usage.requests.is_empty());
    let mut db = init_db(&replay, &library);
    for query in &usage.sql {
        sql(&mut db, query);
    }
    drop(db);
    let mut command = replay.command();
    command.arg("serve-browser");
    let (gateway, address) = serve(command);
    for step in usage.requests {
        let mut request = HttpObservation {
            method: "GET".into(),
            path: step.path,
            request: [("Origin".into(), "$ORIGIN".into())].into(),
            ..Default::default()
        };
        if !step.user.is_empty() {
            request
                .request
                .insert("Cookie".into(), format!("agentpack_session={}", step.user));
        }
        let reply = request.request(address);
        assert_eq!(
            reply.status, step.status,
            "{} as {}",
            request.path, step.user
        );
        if step.status == 200 {
            assert_eq!(
                serde_json::from_slice::<Value>(&reply.body).unwrap(),
                step.value,
                "{} as {}",
                request.path,
                step.user
            );
        }
    }
    drop(gateway);
    replay.check_budget(name);
}
