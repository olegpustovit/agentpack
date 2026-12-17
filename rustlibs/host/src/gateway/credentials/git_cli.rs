//! CLI commands for WP11 Git identities:
//!   ap git
//!   ap git identity [list | add LABEL --name --email [--key | --no-key] | default ID | delete ID [--yes]]
//!   ap git bind TARGET ID
//!   ap git unbind TARGET
//!   ap git which [DIR]

use super::git_identities::{
    parse_git_identity_remote_binding, GitIdentityInfo, ResolvedGitIdentity,
};
use super::vault_fence::local_gateway_call;
use serde::Deserialize;
use serde_json::json;
use std::ffi::OsString;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::Path;

const GIT_HELP: &str = "Manage Git identities for agent sessions

Usage:
  ap git [command]

Available Commands:
  bind        Bind a folder, repository or owner to a Git identity
  identity    Manage Vault Git identities
  unbind      Remove a folder, repository or owner binding
  which       Show the Git identity that applies in a folder
";

const GIT_IDENTITY_HELP: &str = "Manage Vault Git identities

Usage:
  ap git identity [command]

Available Commands:
  add         Create a Git identity
  default     Set the default Git identity (pass an empty ID to clear it)
  delete      Delete a Git identity and its bindings
  list        List Git identities
";

#[derive(Deserialize)]
struct GitIdentityList {
    #[serde(default)]
    default: String,
    #[serde(default)]
    identities: Vec<GitIdentityInfo>,
}

pub(crate) fn run(args: &[OsString]) -> Result<(), String> {
    let strs: Vec<String> = args
        .iter()
        .map(|s| {
            s.to_str()
                .map(str::to_owned)
                .ok_or_else(|| "invalid UTF-8 argument".to_owned())
        })
        .collect::<Result<_, _>>()?;
    let slice: Vec<&str> = strs.iter().map(String::as_str).collect();
    match slice.as_slice() {
        [] | ["-h"] | ["--help"] => {
            print!("{GIT_HELP}");
            Ok(())
        }
        ["identity"] | ["identity", "-h"] | ["identity", "--help"] => {
            print!("{GIT_IDENTITY_HELP}");
            Ok(())
        }
        ["identity", "list"] => run_list(),
        ["identity", "add", rest @ ..] => run_add(rest),
        ["identity", "default", id] => run_default(id),
        ["identity", "delete", rest @ ..] => run_delete(rest),
        ["bind", target, id] => run_bind(target, id),
        ["unbind", target] => run_unbind(target),
        ["which"] => run_which("."),
        ["which", dir] => run_which(dir),
        _ => Err("unknown or invalid git command; run 'ap git --help'".into()),
    }
}

fn fetch_list() -> Result<GitIdentityList, String> {
    let body = local_gateway_call("GET", "/api/git-identities", None)?;
    serde_json::from_str(&body).map_err(|e| format!("decode git identities: {e}"))
}

fn run_list() -> Result<(), String> {
    let list = fetch_list()?;
    for item in list.identities {
        let mut fields = vec![
            item.id.clone(),
            item.label.clone(),
            format!("{} <{}>", item.name, item.email),
        ];
        if item.id == list.default {
            fields.push("(default)".into());
        }
        if let Some(key) = &item.key {
            fields.push(key.fingerprint.clone());
        }
        if let Some(gh) = &item.github {
            fields.push(format!("GitHub: {}", gh.login));
        }
        println!("{}", fields.join("\t"));
    }
    Ok(())
}

fn run_add(args: &[&str]) -> Result<(), String> {
    let mut label: Option<String> = None;
    let mut name = String::new();
    let mut email = String::new();
    let mut key_file: Option<String> = None;
    let mut no_key = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i];
        if let Some(v) = a.strip_prefix("--name=") {
            name = v.to_owned();
        } else if a == "--name" {
            i += 1;
            name = (*args.get(i).ok_or("--name requires a value")?).to_owned();
        } else if let Some(v) = a.strip_prefix("--email=") {
            email = v.to_owned();
        } else if a == "--email" {
            i += 1;
            email = (*args.get(i).ok_or("--email requires a value")?).to_owned();
        } else if let Some(v) = a.strip_prefix("--key=") {
            key_file = Some(v.to_owned());
        } else if a == "--key" {
            i += 1;
            key_file = Some((*args.get(i).ok_or("--key requires a value")?).to_owned());
        } else if a == "--no-key" {
            no_key = true;
        } else if a.starts_with('-') {
            return Err(format!("unknown flag {a}"));
        } else if label.is_none() {
            label = Some(a.to_owned());
        } else {
            return Err(format!("unexpected argument {a}"));
        }
        i += 1;
    }
    let label = label.ok_or("expected LABEL for 'ap git identity add'")?;
    if name.is_empty() || email.is_empty() {
        return Err("--name and --email are required".into());
    }
    if no_key && key_file.is_some() {
        return Err("--key and --no-key are mutually exclusive".into());
    }
    let (key_mode, private_key) = if no_key {
        ("none", String::new())
    } else if let Some(path) = key_file {
        let raw = fs::read_to_string(&path).map_err(|e| format!("read SSH private key: {e}"))?;
        ("paste", raw)
    } else {
        ("create", String::new())
    };
    let payload = serde_json::to_vec(&json!({
        "label": label,
        "name": name,
        "email": email,
        "key": key_mode,
        "private_key": private_key,
    }))
    .map_err(|e| e.to_string())?;
    let body = local_gateway_call("POST", "/api/git-identities", Some(&payload))?;
    let added: GitIdentityInfo = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    if let Some(key) = added.key {
        println!("{}", key.public_key);
    } else {
        println!("{}", added.id);
    }
    Ok(())
}

fn run_default(id: &str) -> Result<(), String> {
    let payload = serde_json::to_vec(&json!({"id": id})).map_err(|e| e.to_string())?;
    local_gateway_call("PUT", "/api/git-identities/default", Some(&payload))?;
    Ok(())
}

fn run_delete(args: &[&str]) -> Result<(), String> {
    let mut id: Option<String> = None;
    let mut yes = false;
    for &a in args {
        if a == "--yes" {
            yes = true;
        } else if a.starts_with('-') {
            return Err(format!("unknown flag {a}"));
        } else if id.is_none() {
            id = Some(a.to_owned());
        } else {
            return Err(format!("unexpected argument {a}"));
        }
    }
    let id = id.ok_or("expected ID for 'ap git identity delete'")?;
    if !yes {
        if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return Err("deleting a Git identity without a terminal requires --yes".into());
        }
        let list = fetch_list()?;
        let item = list
            .identities
            .iter()
            .find(|it| it.id == id)
            .ok_or_else(|| format!("Git identity {id:?} is unavailable"))?;
        eprint!("Type {:?} to delete this Git identity: ", item.label);
        let _ = io::stderr().flush();
        let mut line = String::new();
        io::stdin()
            .read_line(&mut line)
            .map_err(|e| format!("read confirmation: {e}"))?;
        if line.trim_end_matches(&['\r', '\n'][..]) != item.label {
            return Err("Git identity label did not match".into());
        }
    }
    let enc = percent_encoding::utf8_percent_encode(&id, percent_encoding::NON_ALPHANUMERIC);
    local_gateway_call("DELETE", &format!("/api/git-identities/{enc}"), None)?;
    Ok(())
}

fn git_binding_target(spec: &str) -> Result<(&'static str, String), String> {
    if let Some((scope, target)) = parse_git_identity_remote_binding(spec) {
        return Ok((scope, target));
    }
    if spec.is_empty() {
        return Err("a binding target is required".into());
    }
    let abs = std::path::absolute(Path::new(spec)).map_err(|e| e.to_string())?;
    Ok(("folder", abs.to_string_lossy().into_owned()))
}

fn run_bind(spec: &str, id: &str) -> Result<(), String> {
    let (scope, target) = git_binding_target(spec)?;
    let payload = serde_json::to_vec(&json!({
        "scope": scope,
        "target": target,
        "identity": id,
    }))
    .map_err(|e| e.to_string())?;
    local_gateway_call("PUT", "/api/git-identity-bindings/target", Some(&payload))?;
    Ok(())
}

fn run_unbind(spec: &str) -> Result<(), String> {
    let (scope, target) = git_binding_target(spec)?;
    let payload = serde_json::to_vec(&json!({
        "scope": scope,
        "target": target,
    }))
    .map_err(|e| e.to_string())?;
    local_gateway_call("DELETE", "/api/git-identity-bindings/target", Some(&payload))?;
    Ok(())
}

fn run_which(dir: &str) -> Result<(), String> {
    let abs = std::path::absolute(Path::new(dir)).map_err(|e| e.to_string())?;
    let abs_str = abs.to_string_lossy();
    let q = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("path", &abs_str)
        .finish();
    let body = local_gateway_call("GET", &format!("/api/git-identity?{q}"), None)?;
    let resolved: ResolvedGitIdentity = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let reason = git_identity_reason(&resolved);
    if !resolved.identity.is_empty() {
        let list = fetch_list()?;
        if let Some(item) = list.identities.iter().find(|i| i.id == resolved.identity) {
            println!("{} <{}> via {reason}", item.label, item.email);
            return Ok(());
        }
    }
    println!("{reason}");
    Ok(())
}

fn git_identity_reason(resolved: &ResolvedGitIdentity) -> String {
    match resolved.via.as_str() {
        "session" => "Chosen for this session".into(),
        "repo" => {
            if resolved.target.is_empty() {
                "Set for this repository".into()
            } else {
                format!("Set for {}", resolved.target)
            }
        }
        "owner" => {
            let owner = resolved
                .target
                .split_once('/')
                .map_or(resolved.target.as_str(), |(_, o)| o);
            format!("From All {owner} repositories")
        }
        "folder" => "Set for this folder".into(),
        "default" => "Your default".into(),
        _ => "No identity: the machine's own git settings apply".into(),
    }
}
