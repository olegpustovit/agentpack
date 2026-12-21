use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

pub const STORAGE: super::TokenStorage = super::TokenStorage { save, load };

fn read(path: &Path) -> io::Result<BTreeMap<String, String>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o777 != 0o600 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut buffer = Vec::new();
    file.take(1024 * 1024).read_to_end(&mut buffer)?;
    Ok(serde_json::from_slice(&buffer)?)
}

fn write(path: &Path, gateway: &str, token: Option<&str>) -> io::Result<()> {
    let mut tokens = read(path)?;
    if let Some(token) = token {
        tokens.insert(gateway.into(), token.into());
    } else if tokens.remove(gateway).is_none() {
        return Ok(());
    }
    if tokens.is_empty() {
        fs::remove_file(path)
    } else {
        crate::disk::replace(path, &serde_json::to_vec(&tokens)?)
    }
}

fn save(gateway: &str, token: Option<&str>) -> io::Result<()> {
    write(
        &crate::gateway::config_dir()?.join("tokens.json"),
        gateway,
        token,
    )
}

fn load(gateway: &str) -> io::Result<Option<String>> {
    Ok(read(&crate::gateway::config_dir()?.join("tokens.json"))?.remove(gateway))
}

#[cfg(test)]
#[test]
fn auth_token_file_is_private_and_removes_only_the_signed_out_gateway() {
    let path = std::env::temp_dir().join(format!("ap-auth-{}.json", std::process::id()));
    write(&path, "gateway-a", Some("fixture-a")).unwrap();
    write(&path, "gateway-b", Some("fixture-b")).unwrap();
    write(&path, "gateway-a", None).unwrap();
    assert_eq!(
        read(&path).unwrap(),
        BTreeMap::from([("gateway-b".into(), "fixture-b".into())])
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        read(&path).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    write(&path, "gateway-b", None).unwrap();
    assert!(!path.exists());
}
