pub mod apps;
pub mod artifacts;
pub mod drafts;
pub mod git;
pub mod packages;
pub mod snapshots;

use super::{decode, sessions::Project, system_panes::Connection};
use crate::client::{Client, Error, ErrorKind, Options, Timeout};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fmt::Write;
use std::time::Duration;
use ureq::http::Method;

#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, Eq, PartialEq)]
pub struct Target {
    pub machine: Box<str>,
    pub directory: Box<str>,
}

impl Target {
    pub fn matches(&self, machine: &str, directory: &str) -> bool {
        self.machine.as_ref() == machine && self.directory.as_ref() == directory
    }

    fn path(&self, route: &str) -> String {
        let separator = if route.contains('?') { '&' } else { '?' };
        format!("{route}{separator}directory={}", encode(&self.directory))
    }
}

#[derive(Clone, serde::Serialize, Default, Deserialize)]
#[serde(default)]
pub struct Apps {
    pub source: Box<str>,
    pub apps: Vec<apps::App>,
    pub env: Vec<Variable>,
}

impl Apps {
    pub fn read_only(&self) -> bool {
        self.source.as_ref() == "snapshot"
    }
}

#[derive(serde::Serialize, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Variable {
    pub name: Box<str>,
    pub value: Option<Box<str>>,
    pub secret: bool,
    pub optional: bool,
    pub bound: bool,
}

#[derive(Clone)]
pub enum EnvChange {
    Set {
        name: Box<str>,
        value: Box<str>,
    },
    Declare(Box<str>),
    Remove(Box<str>),
    Bind {
        name: Box<str>,
        credential: Box<str>,
    },
}

pub fn valid_env_name(name: &str) -> bool {
    name.len() <= 128
        && name
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(crate) fn encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            write!(encoded, "%{byte:02X}").unwrap();
        }
    }
    encoded
}

impl Client {
    pub fn project(&mut self, target: &Target) -> Result<Option<Project>, Error> {
        let rows: Option<Vec<Project>> = decode(self.read(
            &format!("{}&view=selected", target.path("/api/projects")),
            Some(&target.machine),
            Timeout::Minute,
        )?)?;
        Ok(rows
            .unwrap_or_default()
            .into_iter()
            .find(|row| row.directory == target.directory))
    }

    pub fn project_apps(&mut self, target: &Target) -> Result<Apps, Error> {
        let mut apps: Apps = decode(self.read(
            &target.path("/api/projects/apps"),
            Some(&target.machine),
            Timeout::Default,
        )?)?;
        for entry in &mut apps.env {
            if entry.secret {
                entry.value = None;
            }
        }
        for app in &mut apps.apps {
            if let Some(instance) = &mut app.instance {
                instance.check_url();
            }
            for copy in &mut app.instances {
                copy.instance.check_url();
            }
        }
        Ok(apps)
    }

    pub fn project_connections(&mut self) -> Result<Vec<Connection>, Error> {
        Ok(self.connections()?.credentials.unwrap_or_default())
    }

    pub fn change_project_env(&mut self, target: &Target, change: &EnvChange) -> Result<(), Error> {
        let (name, suffix, mut body) = match change {
            EnvChange::Set { name, value } => (name, "", json!({"entry":{"value":value}})),
            EnvChange::Declare(name) => (name, "", json!({"entry":{"secret":true}})),
            EnvChange::Remove(name) => (name, "", json!({"entry":null})),
            EnvChange::Bind { name, credential } => {
                (name, "/binding", json!({"credential_id":credential}))
            }
        };
        if !valid_env_name(name) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        body["directory"] = json!(target.directory);
        self.project_write(
            target,
            Method::PUT,
            &format!("/api/projects/app-env/{name}{suffix}"),
            body,
        )
    }

    fn project_write(
        &mut self,
        target: &Target,
        method: Method,
        path: &str,
        body: Value,
    ) -> Result<(), Error> {
        self.project_request(target, method, path, body)?;
        Ok(())
    }

    fn project_request(
        &mut self,
        target: &Target,
        method: Method,
        path: &str,
        body: Value,
    ) -> Result<crate::client::Body<'_>, Error> {
        self.project_request_with_receipt(target, method, path, body, None)
    }

    fn project_request_with_receipt(
        &mut self,
        target: &Target,
        method: Method,
        path: &str,
        body: Value,
        id: Option<&str>,
    ) -> Result<crate::client::Body<'_>, Error> {
        let body = body.to_string();
        self.request(
            method,
            path,
            Some(body.as_bytes()),
            Options {
                node: Some(&target.machine),
                timeout: Some(Duration::from_secs(60)),
                idempotency_key: id,
                ..Options::default()
            },
        )
    }
}

#[test]
fn project_environment_uses_checkout_and_never_retains_secret_values() {
    use crate::{auth::TokenStorage, gateway::Gateway};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = Gateway::new(
        &format!("http://{}", server.local_addr().unwrap()),
        "",
        "test",
    )
    .unwrap();
    let checkout = "/git/a & b";
    let net = std::thread::spawn(move || {
        for (request, reply) in [
            (
                "GET /api/projects/apps?directory=%2Fgit%2Fa%20%26%20b&node=desk HTTP/1.1",
                r#"{"source":"snapshot","env":[{"name":"TOKEN","secret":true,"value":"discard"}]}"#,
            ),
            (
                "PUT /api/projects/app-env/TOKEN/binding?node=desk HTTP/1.1",
                "{}",
            ),
        ] {
            let (mut socket, _) = server.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line.trim_end(), request);
            let mut len = 0;
            loop {
                line.clear();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((key, value)) = line.split_once(':') {
                    if key.eq_ignore_ascii_case("content-length") {
                        len = value.trim().parse().unwrap();
                    }
                }
            }
            if request.starts_with("PUT") {
                let mut body = vec![0; len];
                reader.read_exact(&mut body).unwrap();
                assert_eq!(
                    serde_json::from_slice::<Value>(&body).unwrap(),
                    json!({"directory":checkout,"credential_id":"vault"})
                );
            }
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
    });
    let mut client = Client::new(
        gateway,
        TokenStorage {
            save: |_, _| Ok(()),
            load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        },
    )
    .unwrap();
    let target = Target {
        machine: "desk".into(),
        directory: checkout.into(),
    };
    let snap = client.project_apps(&target).unwrap();
    assert!(snap.read_only());
    assert_eq!(snap.env[0].value, None);
    client
        .change_project_env(
            &target,
            &EnvChange::Bind {
                name: "TOKEN".into(),
                credential: "vault".into(),
            },
        )
        .unwrap();
    assert!(!valid_env_name("1KEY"));
    assert!(!valid_env_name("../a"));
    net.join().unwrap();
}
