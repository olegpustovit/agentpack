use super::super::{recording, Deserialize, Duration, Instant, Replay};
use super::integration_update::{accept, header, provider, seed, tunnel};
use super::{peer_http, serve};
use serde_json::{json, Value};
use std::io::{BufReader, Write};
use std::net::SocketAddr;
use std::process::Command;

const NAME: &str = "TestRustMeshSettingsGoParity";

#[derive(Deserialize)]
struct Setting {
    path: String,
    input: String,
    cookie: String,
    public: bool,
    echo: bool,
    status: u16,
    response: Value,
}

fn settings(seed_replay: &Replay, command: &mut Command) {
    let missing = seed_replay.root().join("missing");
    for key in [
        "CLAUDE_CODE_PATH",
        "CURSOR_AGENT_PATH",
        "CODEX_PATH",
        "OPENCODE_PATH",
        "GROK_PATH",
        "AGY_PATH",
        "OMP_PATH",
    ] {
        command.env(key, &missing);
    }
    command
        .env("TS_SOCKET", seed_replay.root().join("no-tailscale"))
        .args(["serve-browser", "127.0.0.1:0"]);
}

fn call(address: SocketAddr, step: &Setting) {
    let method = if step.input.is_empty() { "GET" } else { "POST" };
    let mut headers =
        json!({"Origin":"$ORIGIN", "Cookie":step.cookie, "Content-Type":"application/json"});
    if step.public {
        headers["Origin"] = json!("https://github.com");
        headers["X-Forwarded-Host"] = json!("github.com");
        headers["X-Forwarded-Proto"] = json!("https");
    }
    let response = peer_http(method, &step.path, headers, &step.input).request(address);
    assert_eq!(
        response.status,
        step.status,
        "{}: {}",
        step.path,
        String::from_utf8_lossy(&response.body)
    );
    if response.status != 200 {
        return;
    }
    let mut bodies: Vec<Value> = serde_json::Deserializer::from_slice(&response.body)
        .into_iter()
        .map(Result::unwrap)
        .collect();
    let mut want = step.response.clone();
    let (os, arch) = super::pin::target().split_once('/').unwrap();
    match step.path.as_str() {
        "/api/machine" => {
            let machine = bodies[0].as_object_mut().unwrap();
            for name in ["cores", "memory", "disk_total"] {
                assert!(machine.remove(name).unwrap().as_u64().unwrap() > 0);
            }
            for name in ["disk_free", "version"] {
                machine.remove(name);
            }
            want[0]["os"] = json!(os);
            want[0]["arch"] = json!(arch);
        }
        "/api/settings" => want[0]["platform"] = json!(os),
        "/api/status" => {
            assert_eq!(want[0]["node_name"], "$HOSTNAME");
            want[0]["node_name"] = json!(hostname::get().unwrap().to_string_lossy());
        }
        _ => {}
    }
    assert_eq!(json!(bodies), want, "{}", step.path);
}

#[test]
fn recorded_integration_mesh_settings_local() {
    let replay = Replay::new();
    let Some(()) = seed(&replay, true) else {
        return;
    };
    let mut gateway = replay.command();
    settings(&replay, &mut gateway);
    let (gateway, address) = serve(gateway);
    let steps = recording::<Setting>(NAME, "settings.json");
    for step in &steps[..11] {
        call(address, step);
    }
    drop(gateway);
    replay.check_budget(NAME);
}

#[test]
fn recorded_integration_mesh_settings_public() {
    let replay = Replay::new();
    let Some(()) = seed(&replay, false) else {
        return;
    };
    let (tls, proxy, mut gateway) = provider(&replay);
    settings(&replay, &mut gateway);
    let (gateway, address) = serve(gateway);
    let steps = recording::<Setting>(NAME, "settings.json");
    for index in [5, 7] {
        call(address, &steps[index]);
    }
    std::thread::scope(|scope| {
        let probes = &steps[11..14];
        let upstream = scope.spawn(move || {
            let deadline = Instant::now()+Duration::from_secs(1);
            for step in probes {
                let socket = accept(&proxy,deadline);
                let (_,_,mut stream) = tunnel(socket,&tls,&["github.com:443"]);
                let (request, fields) = header(&mut BufReader::new(&mut stream));
                let path = request.strip_prefix("GET ").unwrap().split_ascii_whitespace().next().unwrap();
                assert_eq!(path, "/.well-known/oauth-protected-resource/mcp");
                let probe = fields.lines().filter_map(|line| line.split_once(':')).find(|(name,_)| name.eq_ignore_ascii_case("X-Agentpack-Probe")).unwrap().1.trim();
                assert_eq!(probe.len(),64);
                let reply = if step.echo { None } else {
                    Some(peer_http("GET",path,json!({"X-Forwarded-Host":"github.com","X-Forwarded-Proto":"https","X-Agentpack-Probe":probe}),"").request(address))
                };
                let (proof, data) = match reply.as_ref() {
                    Some(reply) => {
                        assert_eq!(reply.status,200);
                        let header = reply.header("X-Agentpack-Probe");
                        assert!(!header.is_empty() && header != probe);
                        (header,reply.body.as_slice())
                    }
                    None => (probe,&[][..]),
                };
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nX-Agentpack-Probe: {proof}\r\n\r\n",data.len()).unwrap();
                stream.write_all(data).unwrap();
                stream.conn.send_close_notify();
                let _ = stream.flush();
            }
        });
        for step in &steps[11..] {
            call(address, step);
        }
        upstream.join().unwrap();
    });
    drop(gateway);
    replay.check_budget(NAME);
}
