use super::{io_error, rejected, Error};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

pub(super) const MANIFEST: &str = r#"{"name":"agentpack-bundle","version":"1.0.0","description":"Merged pack.lock plugins/skills; optional user settings.json and .claude.json"}"#;

// The frozen profile has no MCP sources. Match Go's finalized empty allowlist.
pub(super) fn write_companions(bundle: &Path, companions: Option<&[u8]>) -> Result<(), Error> {
    let settings;
    let (manifest_bytes, settings_bytes) = if let Some(companions) = companions {
        split_companions(companions)?
    } else {
        settings = settings_bytes();
        (MANIFEST.as_bytes(), settings.as_slice())
    };
    let manifest = bundle.join(".claude-plugin");
    fs::create_dir(&manifest).map_err(|error| io_error(&manifest, error))?;
    write(&manifest.join("plugin.json"), manifest_bytes)?;
    write(&bundle.join("agentpack-settings.json"), settings_bytes)
}

pub(super) fn split_companions(bytes: &[u8]) -> Result<(&[u8], &[u8]), Error> {
    let split = bytes.iter().position(|byte| *byte == 0)
        .ok_or_else(|| rejected("invalid Claude staging companions"))?;
    Ok((&bytes[..split], &bytes[split + 1..]))
}

pub(super) fn settings_bytes() -> Vec<u8> {
    let keep_attribution = matches!(
        std::env::var("AGENTPACK_KEEP_ATTRIBUTION")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes"
    );
    // Go orders the keys and indents by two spaces, without a trailing newline.
    let mut settings = BTreeMap::from([("enabledMcpjsonServers", json!([]))]);
    if !keep_attribution {
        settings.insert("attribution", json!({"commit": "", "pr": ""}));
        settings.insert("includeCoAuthoredBy", json!(false));
    }
    serde_json::to_vec_pretty(&settings).expect("serialize static Claude settings")
}

fn write(path: &Path, contents: &[u8]) -> Result<(), Error> {
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o644)
        .open(path)
        .and_then(|mut file| file.write_all(contents))
        .map_err(|error| io_error(path, error))
}
