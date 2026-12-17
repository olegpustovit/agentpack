use super::{document, fs, json, string, Value};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(super) fn lock_tree(record: &mut Value, server: &Value, quiet: bool) {
    let command = string(server, "command");
    let name = command
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !matches!(name.as_str(), "npx" | "npx.cmd" | "npx.exe" | "npx.bat")
        || record["status"] != "pinned"
        || record["launcher"] != "npm"
        || record["tree"]
            .as_array()
            .is_some_and(|tree| !tree.is_empty())
    {
        return;
    }
    let name = string(record, "package");
    let version = string(record, "version");
    match resolve(string(record, "registry"), name, version, string(record, "integrity")) {
        Ok((tree, bin, digest)) => {
            record["tree"] = json!(tree);
            record["bin"] = json!(bin);
            record["treeDigest"] = json!(digest);
        }
        Err(error) if !quiet => println!("MCP server {:?}: pinned to {name}@{version}, but its dependency tree is not locked ({error}); its dependencies resolve when it starts", string(record, "name")),
        Err(_) => {}
    }
}

fn resolve(
    registry: &str,
    name: &str,
    version: &str,
    integrity: &str,
) -> Result<(Vec<Value>, String, String), String> {
    let dir = tempfile::Builder::new()
        .prefix("agentpack-npm-tree-")
        .tempdir()
        .map_err(|error| error.to_string())?;
    let manifest =
        json!({"name":"agentpack-mcp-tree","private":true,"dependencies":{name:version}});
    fs::write(dir.path().join("package.json"), manifest.to_string())
        .map_err(|error| error.to_string())?;
    let mut command = if cfg!(windows) {
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/d", "/c", "npm.cmd"]);
        cmd
    } else {
        Command::new("npm")
    };
    if cfg!(windows)
        && !registry.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'/' | b'.' | b'-' | b'_')
        })
    {
        return Err("unsupported npm registry for the Windows launcher".into());
    }
    let output = tempfile::tempfile_in(dir.path()).map_err(|error| error.to_string())?;
    let mut child = command
        .args([
            "install",
            "--package-lock-only",
            "--ignore-scripts",
            "--no-audit",
            "--no-fund",
            "--registry",
            registry,
        ])
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(output.try_clone().map_err(|error| error.to_string())?)
        .stderr(output.try_clone().map_err(|error| error.to_string())?)
        .spawn()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                "npm is not on PATH".to_owned()
            } else {
                error.to_string()
            }
        })?;
    let deadline = Instant::now() + Duration::from_secs(300);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "npm could not resolve the dependencies of {name}@{version}: timed out"
                ));
            }
        }
    };
    if !status.success() {
        return Err(format!(
            "npm could not resolve the dependencies of {name}@{version}: {status}"
        ));
    }
    let path = dir.path().join("package-lock.json");
    let mut bytes = Vec::new();
    fs::File::open(&path)
        .and_then(|file| file.take((32 << 20) + 1).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    if bytes.len() > 32 << 20 {
        return Err("package-lock.json exceeds size limit".into());
    }
    let lock: Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("unreadable package-lock.json: {error}"))?;
    parse_tree(&lock, name, version, integrity)
}

fn parse_tree(
    lock: &Value,
    name: &str,
    version: &str,
    integrity: &str,
) -> Result<(Vec<Value>, String, String), String> {
    let lock_version = lock["lockfileVersion"].as_u64().unwrap_or(0);
    let packages = &lock["packages"];
    if lock_version < 2 || !packages.is_object() {
        return Err(format!("package-lock.json version {lock_version} has no packages map; npm 7 or newer is needed"));
    }
    let path = format!("node_modules/{name}");
    let root = &packages[&path];
    if root["version"] != version {
        return Err(format!(
            "npm resolved {name} to a different version than {version}"
        ));
    }
    if !integrity.is_empty() && root["integrity"] != integrity {
        return Err(format!(
            "npm reports integrity {} for {name}@{version}, but the lock records {integrity}",
            string(root, "integrity")
        ));
    }
    let mut tree = Vec::new();
    let mut hash = Sha256::new();
    for (key, pkg) in document::table(packages) {
        if key.is_empty() || pkg["dev"] == true {
            continue;
        }
        if pkg["link"] == true {
            return Err(format!(
                "{key} is a link in the resolved tree; only registry packages can be locked"
            ));
        }
        if !key.starts_with("node_modules/")
            || key.contains("..")
            || key.contains(['\\', '\0', ':'])
        {
            return Err(format!(
                "unexpected package path {key:?} in the resolved tree"
            ));
        }
        let version = string(pkg, "version");
        let integrity = string(pkg, "integrity");
        if version.is_empty() || integrity.is_empty() {
            return Err(format!(
                "{key} has no version or integrity in the resolved tree"
            ));
        }
        let mut item = json!({"path":key,"version":version,"integrity":integrity});
        for field in ["resolved", "optional", "os", "cpu"] {
            if let Some(value) = pkg.get(field) {
                item[field] = value.clone();
            }
        }
        hash.update(format!("{key}\0{version}\0{integrity}\n"));
        tree.push(item);
    }
    let bin = pick_bin(name, &root["bin"])?;
    Ok((
        tree,
        bin,
        format!("sha256-npm-tree-v1:{}", super::super::hex(&hash.finalize())),
    ))
}

fn pick_bin(name: &str, bins: &Value) -> Result<String, String> {
    let base = name.rsplit('/').next().unwrap_or(name);
    let target = if bins.is_null() {
        return Err(format!("{name} declares no executable"));
    } else if let Some(target) = bins.as_str() {
        target
    } else if let Some(bins) = bins.as_object() {
        let target = if bins.len() == 1 {
            bins.values().next()
        } else {
            bins.get(base)
        };
        target.and_then(Value::as_str).ok_or_else(|| format!("{name} has {} executables and none is named {base}; npx would not know which to run either", bins.len()))?
    } else {
        return Err(format!("{name} has an unreadable bin field"));
    };
    let mut parts = Vec::new();
    let unsafe_path = || format!("executable path {target:?} leaves its package");
    if Path::new(target).has_root() || target.contains(['\\', ':', '\0']) {
        return Err(unsafe_path());
    }
    for part in target.split('/').filter(|part| !matches!(*part, "" | ".")) {
        if part == ".." {
            if parts.pop().is_none() {
                return Err(unsafe_path());
            }
        } else {
            parts.push(part);
        }
    }
    if parts.is_empty() {
        return Err(unsafe_path());
    }
    Ok(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npm_tree_pins_root_integrity_and_binary() {
        let data = json!({"lockfileVersion":3,"packages":{"":{},"node_modules/@scope/root":{"version":"1.0.0","integrity":"sha512-root","bin":{"other":"other.js","root":"./bin/start.js"}},"node_modules/dependency":{"version":"0.1.0","integrity":"sha512-child","optional":true}}});
        let (tree, bin, digest) = parse_tree(&data, "@scope/root", "1.0.0", "sha512-root").unwrap();
        assert_eq!(tree.len(), 2);
        assert_eq!(bin, "bin/start.js");
        assert!(digest.starts_with("sha256-npm-tree-v1:"));
        assert!(parse_tree(&data, "@scope/root", "1.0.0", "sha512-different").is_err());
        assert!(pick_bin("root", &json!("../outside")).is_err());
    }
}
