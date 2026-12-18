use crate::launch::files::{lock_file, private_dir, read_regular, write_private};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const MAX_AUTH: u64 = 8 << 20;
pub(super) const LOGGED_OUT: &str = "logged-out";

pub(in crate::launch) fn import(native: &Path, shared: &Path) -> Result<Option<PathBuf>, String> {
    materialize(native, shared, read_keyring)
}

pub(in crate::launch) fn existing(native: &Path, shared: &Path) -> Option<PathBuf> {
    [native.join("auth.json"), shared.to_owned()]
        .into_iter()
        .find(|path| path.is_file())
}

fn account_hash(native: &Path) -> String {
    let canonical = native.canonicalize().unwrap_or_else(|_| native.to_owned());
    #[cfg(windows)]
    let canonical = crate::platform::staging::without_verbatim(canonical);
    crate::pm::frozen::provenance::hex(
        &Sha256::digest(canonical.as_os_str().as_encoded_bytes())[..8],
    )
}

pub(super) fn read_login(home: &Path) -> Option<Zeroizing<Vec<u8>>> {
    read_keyring("Codex Auth", &format!("cli|{}", account_hash(home)))
        .ok()
        .flatten()
        .map(Zeroizing::new)
}

pub(super) fn forget_login(home: &Path) {
    delete_keyring("Codex Auth", &format!("cli|{}", account_hash(home)));
}

fn materialize(
    native: &Path,
    shared: &Path,
    lookup: impl Fn(&str, &str) -> Result<Option<Vec<u8>>, String>,
) -> Result<Option<PathBuf>, String> {
    let directory = shared.parent().unwrap();
    let marker = directory.join(LOGGED_OUT);
    if logged_out(&marker)? {
        return Ok(None);
    }
    let hash = account_hash(native);
    let mut credential = None;
    if let Some(ciphertext) = read_regular(&native.join("secrets/codex_auth.age"))? {
        if let Some(passphrase) = lookup("codex", &format!("secrets|{hash}"))?.map(Zeroizing::new) {
            credential = decrypt(&ciphertext, &passphrase)?;
        }
    }
    let credential = credential.or_else(|| {
        lookup("Codex Auth", &format!("cli|{hash}"))
            .ok()
            .flatten()
            .map(Zeroizing::new)
    });
    let Some(credential) = credential else {
        return Ok(None);
    };
    if credential.len() as u64 > MAX_AUTH
        || !crate::gateway::credentials::harnesses::HarnessKind::Codex.valid_credential(&credential)
    {
        return Err("invalid legacy Codex auth".into());
    }
    private_dir(directory)?;
    let lock = lock_file(&directory.join("auth.lock"))?;
    lock.lock()
        .map_err(|error| format!("lock Codex auth import: {error}"))?;
    if let Some(path) = existing(native, shared) {
        return Ok(Some(path));
    }
    if logged_out(&marker)? {
        return Ok(None);
    }
    write_private(shared, &credential)?;
    Ok(Some(shared.to_owned()))
}

fn logged_out(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("check Codex logout marker: {error}")),
    }
}

fn decrypt(ciphertext: &[u8], passphrase: &[u8]) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    let passphrase =
        std::str::from_utf8(passphrase).map_err(|_| "invalid Codex encrypted auth key")?;
    let identity =
        age::scrypt::Identity::new(age::secrecy::SecretString::from(passphrase.to_owned()));
    let decryptor = age::Decryptor::new_buffered(ciphertext)
        .map_err(|_| "invalid Codex encrypted auth store")?;
    if !decryptor.is_scrypt() {
        return Err("Codex encrypted auth requires a passphrase".into());
    }
    let stream = decryptor
        .decrypt(std::iter::once(&identity as &dyn age::Identity))
        .map_err(|_| "decrypt Codex auth store")?;
    let mut data = Zeroizing::new(Vec::new());
    stream
        .take(MAX_AUTH + 1)
        .read_to_end(&mut data)
        .map_err(|_| "read Codex encrypted auth store")?;
    if data.len() as u64 > MAX_AUTH {
        return Err("Codex encrypted auth store exceeds the file size limit".into());
    }
    #[derive(Deserialize)]
    struct Store<'a> {
        #[serde(default)]
        version: u64,
        #[serde(borrow)]
        secrets: Secrets<'a>,
    }
    #[derive(Deserialize)]
    struct Secrets<'a> {
        #[serde(rename = "global/CODEX_AUTH", borrow)]
        auth: Option<std::borrow::Cow<'a, str>>,
    }
    let store: Store<'_> = serde_json::from_slice(&data).map_err(|_| "decode Codex auth store")?;
    if store.version > 1 {
        return Err("unsupported Codex auth store version".into());
    }
    Ok(store
        .secrets
        .auth
        .filter(|auth| !auth.is_empty())
        .map(|auth| Zeroizing::new(auth.into_owned().into_bytes())))
}

#[cfg(target_os = "macos")]
fn read_keyring(service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
    let data = match security_framework::passwords::get_generic_password(service, account) {
        Ok(data) => Zeroizing::new(data),
        Err(error) if error.code() == -25300 => return Ok(None),
        Err(_) => return Err("read Codex Keychain credential".into()),
    };
    decode_keychain(&data).map(Some)
}

#[cfg(target_os = "macos")]
fn delete_keyring(service: &str, account: &str) {
    let _ = security_framework::passwords::delete_generic_password(service, account);
}

#[cfg(any(target_os = "macos", all(unix, test)))]
fn decode_keychain(data: &[u8]) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let error = || "invalid legacy Codex Keychain credential".to_owned();
    if let Some(encoded) = data.strip_prefix(b"go-keyring-base64:") {
        return base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| error());
    }
    if let Some(encoded) = data.strip_prefix(b"go-keyring-encoded:") {
        if encoded.len() % 2 != 0 {
            return Err(error());
        }
        return encoded
            .chunks_exact(2)
            .map(|pair| {
                std::str::from_utf8(pair)
                    .ok()
                    .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                    .ok_or_else(error)
            })
            .collect();
    }
    Ok(data.to_vec())
}

#[cfg(target_os = "linux")]
fn read_keyring(service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
    use secret_service::{blocking::SecretService, EncryptionType};
    let error = |_| "read Codex Secret Service credential".to_owned();
    let keyring = SecretService::connect(EncryptionType::Dh).map_err(error)?;
    let results = keyring
        .search_items([("service", service), ("username", account)].into())
        .map_err(error)?;
    if let Some(item) = results.unlocked.first() {
        return item.get_secret().map(Some).map_err(error);
    }
    if let Some(item) = results.locked.first() {
        item.unlock().map_err(error)?;
        return item.get_secret().map(Some).map_err(error);
    }
    Ok(None)
}

#[cfg(target_os = "linux")]
fn delete_keyring(service: &str, account: &str) {
    use secret_service::{blocking::SecretService, EncryptionType};
    if let Ok(keyring) = SecretService::connect(EncryptionType::Dh) {
        if let Ok(results) =
            keyring.search_items([("service", service), ("username", account)].into())
        {
            for item in results.unlocked.into_iter().chain(results.locked) {
                let _ = item.delete();
            }
        }
    }
}

#[cfg(windows)]
fn read_keyring(service: &str, account: &str) -> Result<Option<Vec<u8>>, String> {
    use windows_sys::Win32::{
        Foundation::ERROR_NOT_FOUND,
        Security::Credentials::{CredFree, CredReadW, CRED_TYPE_GENERIC},
    };
    for (name, utf16) in [(format!("{account}.{service}"), true), (format!("{service}:{account}"), false)] {
        let name: Vec<_> = name.encode_utf16().chain([0]).collect();
        let mut credential = std::ptr::null_mut();
        if unsafe { CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
                continue;
            }
            return Err(format!("read Codex Windows credential: {error}"));
        }
        let record = unsafe { &*credential };
        let mut data = Zeroizing::new(Vec::new());
        if record.CredentialBlobSize != 0 {
            let blob = unsafe { std::slice::from_raw_parts_mut(record.CredentialBlob, record.CredentialBlobSize as usize) };
            data.extend_from_slice(blob);
            zeroize::Zeroize::zeroize(blob);
        }
        unsafe { CredFree(credential.cast()) };
        if !utf16 {
            return Ok(Some(std::mem::take(&mut *data)));
        }
        if data.len() % 2 != 0 {
            return Err("invalid Codex Windows keyring password length".into());
        }
        let units = Zeroizing::new(data.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect::<Vec<_>>());
        return Ok(Some(String::from_utf16_lossy(&units).into_bytes()));
    }
    Ok(None)
}

#[cfg(windows)]
fn delete_keyring(service: &str, account: &str) {
    use windows_sys::Win32::{Foundation::ERROR_NOT_FOUND, Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC}};
    for name in [format!("{account}.{service}"), format!("{service}:{account}")] {
        let name: Vec<_> = name.encode_utf16().chain([0]).collect();
        if unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0
            && io::Error::last_os_error().raw_os_error() != Some(ERROR_NOT_FOUND as i32)
        {
            crate::state::obs::command_failure(&["codex".into()]);
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn read_keyring(_: &str, _: &str) -> Result<Option<Vec<u8>>, String> {
    Ok(None)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn delete_keyring(_: &str, _: &str) {}

#[cfg(all(unix, test))]
mod tests {
    use super::*;
    use std::{io::Write, os::unix::fs::PermissionsExt};

    #[test]
    fn legacy_proxy_auth_materializes_only_the_selected_fixture() {
        let directory = tempfile::tempdir().unwrap();
        let native = directory.path().join("native");
        fs::create_dir_all(native.join("secrets")).unwrap();
        let shared = directory.path().join("shared/auth.json");
        let fixture = br#"{"tokens":{"access_token":"synthetic-only","account_id":"fixture"}}"#;
        let canonical = native.canonicalize().unwrap();
        let hash = crate::pm::frozen::provenance::hex(
            &Sha256::digest(canonical.as_os_str().as_encoded_bytes())[..8],
        );
        let passphrase = "synthetic-password";
        let pass = age::secrecy::SecretString::from(passphrase.to_owned());
        let mut recipient = age::scrypt::Recipient::new(pass);
        recipient.set_work_factor(2);
        let encryptor =
            age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
                .unwrap();
        let mut encrypted = Vec::new();
        let mut writer = encryptor.wrap_output(&mut encrypted).unwrap();
        serde_json::to_writer(&mut writer, &serde_json::json!({"version":1,"secrets":{"global/CODEX_AUTH":std::str::from_utf8(fixture).unwrap()}})).unwrap();
        writer.flush().unwrap();
        writer.finish().unwrap();
        let ciphertext = native.join("secrets/codex_auth.age");
        fs::write(&ciphertext, &encrypted).unwrap();
        let result = materialize(&native, &shared, |service, account| {
            assert_eq!(service, "codex");
            assert_eq!(account, format!("secrets|{hash}"));
            Ok(Some(passphrase.as_bytes().to_vec()))
        })
        .unwrap();
        assert_eq!(result.as_deref(), Some(shared.as_path()));
        assert_eq!(fs::read(&shared).unwrap(), fixture);
        assert_eq!(
            shared.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read(&ciphertext).unwrap(), encrypted);
        assert!(!native.join("auth.json").exists());

        fs::remove_file(&shared).unwrap();
        let marker = shared.with_file_name("logged-out");
        fs::write(&marker, "fixture").unwrap();
        assert_eq!(
            materialize(&native, &shared, |_, _| panic!(
                "logged-out clone attempted lookup"
            ))
            .unwrap(),
            None
        );
        assert!(!shared.exists());
        fs::remove_file(&marker).unwrap();
        fs::remove_file(&ciphertext).unwrap();

        let legacy = b"go-keyring-encoded:7b7d";
        assert_eq!(decode_keychain(legacy).unwrap(), b"{}");
        assert_eq!(decode_keychain(b"go-keyring-base64:e30=").unwrap(), b"{}");
        assert_eq!(
            materialize(&native, &shared, |service, account| {
                assert_eq!(service, "Codex Auth");
                assert_eq!(account, format!("cli|{hash}"));
                Ok(Some(fixture.to_vec()))
            })
            .unwrap(),
            Some(shared.clone())
        );
        assert_eq!(fs::read(&shared).unwrap(), fixture);
    }
}
