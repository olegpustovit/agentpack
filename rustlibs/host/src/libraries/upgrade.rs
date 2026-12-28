use super::{
    agentpack_home, open_pin, open_verified, read_manifest, release_target, root_missing,
    upgrade_pin, Pin, VerifiedLibrary, JCODE, LIBRARY_DIR, LIBRARY_LOCK,
};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

#[cfg(all(test, feature = "autocode"))]
mod tests;
mod transport;
use transport::ReleaseClient;

const RELEASES: &str = "https://github.com/olegpustovit/agentpack/releases/download/";
const MANIFEST_LIMIT: u64 = 64 << 10;
const LIBRARY_LIMIT: u64 = 32 << 20;

pub fn run(args: &[OsString]) -> Result<(), String> {
    run_upgrade(
        args,
        None::<fn(&VerifiedLibrary, &str) -> Result<(), String>>,
    )
}

/// Probe the verified jcode candidate and return the exclusive turn admission guard.
/// The guard stays held through durable pin publication. Other libraries skip the probe.
#[cfg(feature = "autocode")]
pub fn run_with_jcode_probe<G>(
    args: &[OsString],
    probe: impl FnOnce(&VerifiedLibrary, &str) -> Result<G, String>,
) -> Result<(), String> {
    run_upgrade(args, Some(probe))
}

fn run_upgrade<G>(
    args: &[OsString],
    probe: Option<impl FnOnce(&VerifiedLibrary, &str) -> Result<G, String>>,
) -> Result<(), String> {
    let usage = if cfg!(feature = "autocode") {
        "usage: autocode lib upgrade LIBRARY VERSION"
    } else {
        "usage: agentpack lib upgrade LIBRARY VERSION"
    };
    let [command, name, version] = args else {
        return Err(usage.into());
    };
    if command != "upgrade" {
        return Err(usage.into());
    }
    let name = name.to_str().ok_or("invalid library name")?;
    let version = version.to_str().ok_or("invalid library version")?;
    let component = match name {
        "pm" | "db" => name.to_owned(),
        #[cfg(feature = "autocode")]
        "secrets" | "codemode" => name.to_owned(),
        #[cfg(feature = "autocode")]
        JCODE if probe.is_some() => "harness%2Fjcode".to_owned(),
        #[cfg(feature = "autocode")]
        JCODE => return Err("jcode upgrade requires an Autocode engine probe".into()),
        "harness_agy" | "harness_omp" | "harness_grok" | "harness_cursor" | "harness_claude"
        | "harness_opencode" | "harness_codex" => {
            format!("harness%2F{}", &name[8..])
        }
        _ => return Err(format!("unknown native library {name:?}")),
    };
    semver::Version::parse(version)
        .map_err(|error| format!("invalid {name} release version {version:?}: {error}"))?;
    let target = release_target(std::env::consts::OS, std::env::consts::ARCH);
    if !matches!(
        target.as_str(),
        "linux/amd64" | "linux/arm64" | "darwin/amd64" | "darwin/arm64" | "windows/amd64"
    ) {
        return Err(format!(
            "native {name} releases are unavailable for {target}"
        ));
    }
    let home = agentpack_home().ok_or("cannot resolve Agentpack home; set AGENTPACK_HOME")?;
    let home = std::path::absolute(home).map_err(|error| error.to_string())?;
    let filename = format!("libap_{name}{}", std::env::consts::DLL_SUFFIX);
    let asset = format!(
        "libap_{name}-{}{}",
        target.replace('/', "_"),
        std::env::consts::DLL_SUFFIX
    );
    // Go escapes the slash-separated release tag as one path segment.
    let releases =
        if cfg!(feature = "autocode") && matches!(name, "db" | "secrets" | "codemode" | JCODE) {
            "https://github.com/olegpustovit/autocode/releases/download/"
        } else {
            RELEASES
        };
    let release = format!("{releases}lib%2F{component}%2Fv{version}/");
    let client = ReleaseClient::new()?;
    let data = client.fetch(&release, "release-manifest.json", MANIFEST_LIMIT)?;
    let manifest: Value = serde_json::from_slice(&data)
        .map_err(|error| format!("parse native release manifest: {error}"))?;
    let pin = upgrade_pin(&manifest, name).map_err(|error| error.to_string())?;
    if pin.version != version {
        return Err(format!(
            "{name} release manifest pins {}, want {version}",
            pin.version
        ));
    }
    install(
        &home,
        &filename,
        &pin,
        &manifest,
        &client.fetch(&release, &asset, LIBRARY_LIMIT)?,
        probe,
    )?;
    println!("Installed libap_{name} {version} for new processes");
    Ok(())
}

fn install<G>(
    home: &Path,
    filename: &str,
    pin: &Pin,
    manifest: &Value,
    bytes: &[u8],
    probe: Option<impl FnOnce(&VerifiedLibrary, &str) -> Result<G, String>>,
) -> Result<(), String> {
    if crate::pack::sha256(bytes) != pin.sha256 {
        return Err(format!(
            "{} release {} library SHA-256 mismatch",
            pin.name, pin.version
        ));
    }
    fs::create_dir_all(home).map_err(|error| error.to_string())?;
    let home = home.canonicalize().map_err(|error| error.to_string())?;
    let mut version_dir = home.clone();
    for segment in [LIBRARY_DIR, pin.name.as_str(), pin.version.as_str()] {
        let next = version_dir.join(segment);
        match fs::create_dir(&next) {
            Ok(()) => sync_dir(&version_dir).map_err(|error| error.to_string())?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("{}: {error}", next.display())),
        }
        version_dir = next.canonicalize().map_err(|error| error.to_string())?;
        if !version_dir.starts_with(&home) || !version_dir.is_dir() {
            return Err("native library directory must be inside Agentpack home".into());
        }
    }
    let stage = tempfile::Builder::new()
        .prefix(".library-")
        .tempdir_in(&version_dir)
        .map_err(|error| error.to_string())?;
    let staged = stage.path().join(filename);
    write_new(&staged, bytes).map_err(|error| format!("stage {filename}: {error}"))?;
    let name = format!("libap_{}", pin.name);
    let library = open_verified(&staged, &name)
        .map_err(|error| format!("check {name} release {} ABI: {error}", pin.version))?;
    if matches!(pin.name.as_str(), "db" | "secrets") && library.info.caps & 1 == 0 {
        return Err(format!("incompatible {name} ABI capabilities"));
    }
    if pin.name == "db" {
        let symbol = std::ffi::CString::new(format!("{}_cancel", library.prefix)).unwrap();
        if library.library.symbol(&symbol).is_null() {
            return Err(format!("missing {}", symbol.to_string_lossy()));
        }
    }
    if !matches!(pin.name.as_str(), "pm" | "codemode") {
        library.allocate()?;
    }
    let _admission = if pin.name == JCODE {
        let probe = probe.ok_or("jcode upgrade requires an Autocode engine probe")?;
        Some(probe(&library, &pin.sha256)?)
    } else {
        None
    };
    drop(library);

    let lock_path = home.join(LIBRARY_LOCK);
    let guard = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join(format!("{LIBRARY_LOCK}.guard")))
        .map_err(|error| format!("open native library pin guard: {error}"))?;
    guard
        .lock()
        .map_err(|error| format!("lock native library pins: {error}"))?;
    let mut lock = match read_manifest(&lock_path) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound && root_missing(&lock_path) => {
            json!({"abi_major":0,"libraries":null})
        }
        Err(error) => return Err(format!("{}: {error}", lock_path.display())),
    };
    if (!lock["pins"].is_null() && !lock["pins"].is_object())
        || (!lock["abi_major"].is_null()
            && lock["abi_major"]
                .as_u64()
                .is_none_or(|major| major > u16::MAX as u64))
        || (!lock["libraries"].is_null() && !lock["libraries"].is_array())
    {
        return Err(format!(
            "{}: invalid native library lock",
            lock_path.display()
        ));
    }
    if pin.name == "pm" {
        lock["abi_major"] = manifest["abi_major"].clone();
        lock["libraries"] = manifest["libraries"].clone();
    } else {
        if lock["pins"].is_null() {
            lock["pins"] = json!({});
        }
        lock["pins"]
            .as_object_mut()
            .ok_or("pins must be an object")?
            .insert(pin.name.clone(), manifest.clone());
    }
    let destination = version_dir.join(&pin.sha256);
    if root_missing(&destination) {
        sync_dir(stage.path()).map_err(|error| error.to_string())?;
        if let Err(error) = rename_durable(stage.path(), &destination, false) {
            // Go can publish these same bytes before it acquires the pin guard.
            if open_pin(&home, pin, true).is_err() {
                return Err(format!("publish {filename}: {error}"));
            }
            sync_dir(&version_dir).map_err(|error| error.to_string())?;
        }
    } else {
        open_pin(&home, pin, true)?;
    }
    let mut pending = tempfile::Builder::new()
        .prefix(".libs.lock-")
        .tempfile_in(&home)
        .map_err(|error| error.to_string())?;
    serde_json::to_writer(&mut pending, &lock).map_err(|error| error.to_string())?;
    pending
        .as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    let path = pending.into_temp_path();
    rename_durable(&path, &lock_path, true)
        .map_err(|error| format!("activate native library: {error}"))
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o755);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(unix)]
fn sync_dir(path: &Path) -> io::Result<()> {
    fs::File::open(path)?.sync_all()
}

#[cfg(windows)]
fn sync_dir(_: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn rename_durable(source: &Path, target: &Path, _: bool) -> io::Result<()> {
    fs::rename(source, target)?;
    sync_dir(target.parent().unwrap())
}

#[cfg(windows)]
fn rename_durable(source: &Path, target: &Path, replace: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(source: *const u16, target: *const u16, flags: u32) -> i32;
    }
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let source = wide(source);
    let target = wide(target);
    let flags = 0x8 | u32::from(replace); // WRITE_THROUGH | optional REPLACE_EXISTING
    if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), flags) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
