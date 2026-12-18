use super::super::{fs, recording, Deserialize, Replay};
use super::moves::{git, git_bin, git_env};
use super::replication::browser;
use super::{gateway_db, open_db, pin_home, seed_mesh_owner, serve, sql};
use std::os::unix::fs::PermissionsExt;

#[derive(Deserialize)]
struct Checkout {
    query: String,
    status: u16,
    body: String,
}

#[test]
fn recorded_integration_github_checkout() {
    let name = "TestRustGitHubCheckoutGoParity";
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    let cache = replay.home.join("cache");
    fs::create_dir(&cache).unwrap();
    let mut index = open_db(&library, &cache.join("index.db"));
    sql(
        &mut index,
        r#"CREATE TABLE github_metadata(bucket BLOB, key BLOB, body BLOB, PRIMARY KEY(bucket,key));
        INSERT INTO github_metadata VALUES (CAST('github_repo_name' AS BLOB),CAST('prior-owner'||char(0)||'prior-repo' AS BLOB),CAST('{"name":"new-owner/new-repo","checked_at_unix":2000000000}' AS BLOB));"#,
    );
    drop(index);

    let bin = git_bin(&replay);
    let ssh = bin.join("ssh");
    fs::write(&ssh, &recording::<String>(name, "ssh.json")[0]).unwrap();
    fs::set_permissions(ssh, fs::Permissions::from_mode(0o700)).unwrap();
    let checkout = replay.root().join("HOME/projects/existing");
    fs::create_dir_all(&checkout).unwrap();
    let checkout = checkout.canonicalize().unwrap();
    git(&replay, &bin, &checkout, &["init", "-q"]);
    git(
        &replay,
        &bin,
        &checkout,
        &[
            "remote",
            "add",
            "origin",
            "git@fixture-ssh:prior-owner/prior-repo.git",
        ],
    );
    let mut command = replay.command();
    git_env(&mut command, &bin);
    command
        .env("HOME", replay.root().join("HOME").canonicalize().unwrap())
        .env("TS_SOCKET", replay.root().join("no-tailscale"))
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, address) = serve(command);
    for want in recording::<Checkout>(name, "checkout.json") {
        let reply = browser(
            "GET",
            &format!("/api/github/checkout?{}", want.query),
            "",
            address,
            want.status,
        );
        assert_eq!(
            String::from_utf8(reply).unwrap(),
            want.body.replace("$CHECKOUT", checkout.to_str().unwrap())
        );
    }
    drop(server);
    replay.check_budget(name);
}
