pub mod upgrade;
#[cfg(feature = "autocode")]
mod jcode_pin;
#[cfg(feature = "autocode")]
pub use jcode_pin::{jcode_pin_sha256, jcode_pin_version};

mod db_borrowed;

use crate::platform::Library;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub fn probe(directory: &Path) -> ExitCode {
    let directory = match std::path::absolute(directory) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("agentpack: {error}");
            return ExitCode::FAILURE;
        }
    };

    let mut status = ExitCode::SUCCESS;
    let harnesses = crate::launch::registry::ALL_HARNESSES.map(|kind| kind.lib_name());
    let services = if cfg!(feature = "autocode") {
        &["secrets", "codemode"][..]
    } else {
        &[]
    };
    for library in ["pm", "db"].into_iter().chain(harnesses).chain(services.iter().copied()) {
        let name = format!("libap_{library}");
        let path = directory.join(format!("{name}{}", std::env::consts::DLL_SUFFIX));
        #[cfg(windows)]
        let path = if path.exists() {
            path
        } else {
            directory.join(format!("{}.dll", name.trim_start_matches("lib")))
        };
        match Library::open(&path)
            .and_then(|lib| check_abi(&lib, &name, &[]).map(|(_, info)| info.abi_major))
        {
            Ok(major) => println!("{name} abi_major={major}"),
            Err(error) => {
                println!("{name} abi_major=- error={error:?}");
                status = ExitCode::FAILURE;
            }
        }
    }
    status
}
fn check_abi<'a>(
    lib: &Library,
    name: &'a str,
    required: &[&str],
) -> Result<(&'a str, ap_abi::AbiInfo), String> {
    use std::ffi::CString;

    for prefix in [name.trim_start_matches("lib"), name] {
        let symbol = CString::new(format!("{prefix}_abi")).unwrap();
        let address = lib.symbol(&symbol);
        if !address.is_null() {
            // Matches ap_abi_info in rustlibs/ap_abi.h.
            let mut info = ap_abi::info();
            info.abi_major = 0;
            let abi: unsafe extern "C" fn(*mut ap_abi::AbiInfo) -> i32 =
                unsafe { std::mem::transmute(address) };
            let status = unsafe { abi(&mut info) };
            if status != ap_abi::ERR_OK
                || info.abi_major != ap_abi::ABI_MAJOR
                || info.size != std::mem::size_of::<ap_abi::AbiInfo>() as u32
            {
                return Err(format!(
                    "incompatible ABI: status {status}, major {}, size {}",
                    info.abi_major, info.size
                ));
            }
            for operation in required {
                let symbol = CString::new(format!("{prefix}_{operation}")).unwrap();
                if lib.symbol(&symbol).is_null() {
                    return Err(format!("missing {}", symbol.to_string_lossy()));
                }
            }
            return Ok((prefix, info));
        }
    }
    Err(format!("missing ABI symbol for {name}"))
}

const PRODUCT_MANIFEST: &str = if cfg!(feature = "autocode") {
    "autocode-libs.json"
} else {
    "release-manifest.json"
};
const LIBRARY_DIR: &str = if cfg!(feature = "autocode") { "autocode-libs" } else { "agentpack-libs" };
const LIBRARY_LOCK: &str = if cfg!(feature = "autocode") { "autocode-libs.lock" } else { "libs.lock" };
const MAX_MANIFEST: u64 = 256 << 10;
const JCODE: &str = "harness_jcode";
const JCODE_PREFIX: &str = "ap_harness_jcode";
const JCODE_CAP_STREAMING: u64 = 1;
const JCODE_MAX_BYTES: u64 = 32 << 20;

pub fn verify_installed(root: Option<&Path>) -> Result<(), String> {
    let roots = match root {
        Some(root) => vec![root.to_owned()],
        None => crate::install_roots().map_err(|error| error.to_string())?,
    };
    for root in roots {
        let manifest = root.join(PRODUCT_MANIFEST);
        match read_pins(&manifest) {
            Ok(pins) => return load_pins(&root, pins, false),
            Err(error) if root_missing(&manifest) && error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", manifest.display())),
        }
    }
    Err(format!("missing {PRODUCT_MANIFEST} in the installation"))
}

fn root_missing(path: &Path) -> bool {
    // A dangling manifest symlink is a broken installation, not an absent pin.
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

pub fn verify_upgrade(home: &Path) -> Result<(), String> {
    let lock = home.join(LIBRARY_LOCK);
    let read = || -> io::Result<Vec<Pin>> {
        let manifest = read_manifest(&lock)?;
        let mut pins = Vec::new();
        if has_pm_pin(&manifest) {
            pins.push(upgrade_pin(&manifest, "pm")?);
        }
        if let Some(entries) = manifest.get("pins").filter(|pins| !pins.is_null()) {
            let entries = entries
                .as_object()
                .ok_or_else(|| invalid("pins must be an object"))?;
            for (name, entry) in entries {
                if name == "pm" {
                    return Err(invalid("PM pin belongs at the top level"));
                }
                pins.push(upgrade_pin(entry, name)?);
            }
        }
        if pins.is_empty() {
            return Err(invalid(&format!("{LIBRARY_LOCK} has no active pins")));
        }
        Ok(pins)
    };
    load_pins(
        home,
        read().map_err(|error| format!("{}: {error}", lock.display()))?,
        true,
    )
}

fn has_pm_pin(lock: &Value) -> bool {
    let major = &lock["abi_major"];
    (!major.is_null() && major.as_u64() != Some(0))
        || match &lock["libraries"] {
            Value::Null => false,
            Value::Array(entries) => !entries.is_empty(),
            _ => true,
        }
}

fn upgrade_pin(manifest: &Value, name: &str) -> io::Result<Pin> {
    let mut pins = manifest_pins(manifest)?;
    if pins.len() != 1 || pins[0].name != name {
        return Err(invalid(
            "upgrade manifest must contain one pin matching its library name",
        ));
    }
    Ok(pins.remove(0))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

struct Pin {
    name: String,
    version: String,
    sha256: String,
}

fn read_pins(path: &Path) -> io::Result<Vec<Pin>> {
    manifest_pins(&read_manifest(path)?)
}

fn read_manifest(path: &Path) -> io::Result<Value> {
    if !fs::metadata(path)?.is_file() {
        return Err(invalid("manifest must be a regular file"));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_MANIFEST + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(invalid("manifest exceeds 256 KiB"));
    }
    let manifest: Value = serde_json::from_slice(&bytes)?;
    if !manifest.is_object() {
        return Err(invalid("manifest must be a JSON object"));
    }
    Ok(manifest)
}

fn manifest_pins(manifest: &Value) -> io::Result<Vec<Pin>> {
    if manifest["abi_major"].as_u64() != Some(u64::from(ap_abi::ABI_MAJOR)) {
        return Err(invalid("incompatible manifest ABI major"));
    }
    let libraries = manifest["libraries"]
        .as_array()
        .filter(|entries| !entries.is_empty())
        .ok_or_else(|| invalid("manifest must pin at least one library"))?;
    let target = release_target(std::env::consts::OS, std::env::consts::ARCH);
    let mut seen = BTreeSet::new();
    let mut pins = Vec::new();
    for entry in libraries {
        // Manifests written before Oh My Pi support was removed still pin its library.
        if entry["name"] == "harness_omp" {
            continue;
        }
        let name = entry["name"]
            .as_str()
            .filter(|name| {
                cfg!(feature = "autocode") && *name == JCODE
                    || matches!(
                        *name,
                        "pm" | "db"
                            | "secrets"
                            | "codemode"
                            | "harness_agy"
                            | "harness_grok"
                            | "harness_cursor"
                            | "harness_claude"
                            | "harness_opencode"
                            | "harness_codex"
                    )
            })
            .ok_or_else(|| invalid("unknown manifest library name"))?;
        if !seen.insert(name) {
            return Err(invalid("duplicate library pin"));
        }
        let version = entry["version"]
            .as_str()
            .filter(|version| {
                version
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                    && !version.ends_with('.')
                    && version
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-+_".contains(&b))
            })
            .ok_or_else(|| invalid("invalid library version directory"))?;
        let sha256 = entry["sha256"][&target]
            .as_str()
            .filter(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("missing or invalid SHA-256 for {name} {version} on {target}"),
                )
            })?;
        pins.push(Pin {
            name: name.into(),
            version: version.into(),
            sha256: sha256.to_ascii_lowercase(),
        });
    }
    Ok(pins)
}

fn load_pins(root: &Path, pins: Vec<Pin>, upgraded: bool) -> Result<(), String> {
    let mut loaded = Vec::new();
    for pin in pins {
        let name = format!("libap_{}", pin.name);
        let lib = open_pin(root, &pin, upgraded)?;
        loaded.push((lib, name, pin));
    }
    for (lib, name, pin) in loaded {
        println!(
            "{name} version={} sha256={} abi_major={}",
            pin.version, pin.sha256, lib.info.abi_major
        );
    }
    Ok(())
}

pub struct VerifiedLibrary {
    pub library: std::rc::Rc<Library>,
    pub prefix: String,
    pub info: ap_abi::AbiInfo,
    db_borrowed: Option<Call>,
}

fn open_pin(root: &Path, pin: &Pin, upgraded: bool) -> Result<VerifiedLibrary, String> {
    let root = root
        .canonicalize()
        .map_err(|error| format!("{}: {error}", root.display()))?;
    let name = format!("libap_{}", pin.name);
    let mut dir = root
        .join(LIBRARY_DIR)
        .join(&pin.name)
        .join(&pin.version);
    if upgraded {
        dir.push(&pin.sha256);
    }
    let path = library_path(&dir, &name);
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !canonical.starts_with(&root) || !canonical.is_file() {
        return Err(format!(
            "{} is outside the installation or is not a regular file",
            path.display()
        ));
    }
    let mut file = File::open(&canonical).map_err(|e| format!("{}: {e}", path.display()))?;
    if pin.name == JCODE
        && !(1..=JCODE_MAX_BYTES).contains(&file.metadata().map_err(|e| e.to_string())?.len())
    {
        return Err(format!(
            "{}: managed engine must be between 1 byte and 32 MiB",
            path.display()
        ));
    }
    let mut digest = Sha256::new();
    let mut buffer = [0; 32 * 1024];
    loop {
        let n = file
            .read(&mut buffer)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
    }
    let actual: String = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if actual != pin.sha256 {
        return Err(format!(
            "{}: SHA-256 {actual}, want {}",
            path.display(),
            pin.sha256
        ));
    }
    open_verified(&canonical, &name).map_err(|e| format!("{}: {e}", path.display()))
}

fn open_verified(path: &Path, name: &str) -> Result<VerifiedLibrary, String> {
    let lib = Library::open(path)?;
    let required: &[&str] = if name == "libap_harness_jcode" {
        &["open", "call", "free", "close", "poll", "set_waker"]
    } else if name == "libap_codemode" {
        &[
            "guest_open",
            "guest_call",
            "guest_memory",
            "guest_cancel",
            "guest_close",
        ]
    } else {
        &["open", "call", "free", "close"]
    };
    let (prefix, info) = check_abi(&lib, name, required)?;
    if name == "libap_harness_jcode"
        && (prefix != JCODE_PREFIX || info.caps & JCODE_CAP_STREAMING == 0)
    {
        return Err("incompatible libap_harness_jcode streaming ABI".into());
    }
    let db_borrowed = db_borrowed::load(&lib, name, prefix, info.caps)?;
    if name == "libap_codemode" && info.caps & 1 == 0 {
        return Err("incompatible libap_codemode guest ABI".into());
    }
    Ok(VerifiedLibrary {
        library: std::rc::Rc::new(lib),
        prefix: prefix.into(),
        info,
        db_borrowed,
    })
}

#[cfg(any(test, feature = "test-libraries"))]
pub fn open_test_lib(path: &Path, expected_name: &str) -> Result<VerifiedLibrary, String> {
    open_verified(path, expected_name)
}

pub fn load_pinned(name: &str) -> Result<VerifiedLibrary, String> {
    let (root, pin, upgraded) =
        selected_pin(name, agentpack_home(), crate::install_roots, read_manifest)?;
    open_pin(&root, &pin, upgraded)
}

fn selected_pin(
    name: &str,
    home: Option<PathBuf>,
    roots: impl FnOnce() -> io::Result<Vec<PathBuf>>,
    mut read: impl FnMut(&Path) -> io::Result<Value>,
) -> Result<(PathBuf, Pin, bool), String> {
    if let Some(home) = home {
        let lock = home.join(LIBRARY_LOCK);
        match read(&lock) {
            Ok(value) => {
                let manifest = if name == "pm" {
                    has_pm_pin(&value).then_some(&value)
                } else {
                    value["pins"].get(name)
                };
                if let Some(manifest) = manifest {
                    let pin = upgrade_pin(manifest, name)
                        .map_err(|error| format!("{}: {error}", lock.display()))?;
                    return Ok((home, pin, true));
                }
            }
            Err(error) if root_missing(&lock) && error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", lock.display())),
        }
    }
    for root in roots().map_err(|error| error.to_string())? {
        let manifest = root.join(PRODUCT_MANIFEST);
        match read(&manifest).and_then(|value| manifest_pins(&value)) {
            Ok(pins) => {
                if let Some(pin) = pins.into_iter().find(|pin| pin.name == name) {
                    return Ok((root, pin, false));
                }
            }
            Err(error) if root_missing(&manifest) && error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", manifest.display())),
        }
    }
    Err(format!(
        "no verified {name} pin in {LIBRARY_LOCK} or {PRODUCT_MANIFEST}"
    ))
}

pub fn agentpack_home() -> Option<PathBuf> {
    trimmed_path("AGENTPACK_HOME").or_else(default_agentpack_home)
}

/// Where agents' files are staged unless AGENTPACK_STAGING_ROOT says otherwise.
/// macOS deletes files unused for three days from its temp directory, also under a running agent.
// shortcut: Linux cleans its temp directory after ten days or more; move it too when a chat there loses files.
pub fn staging_parent() -> PathBuf {
    agentpack_home()
        .filter(|home| cfg!(target_os = "macos") && home.is_absolute())
        .map_or_else(std::env::temp_dir, |home| home.join("staging"))
}

fn trimmed_path(key: &str) -> Option<PathBuf> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// The home a gateway uses when AGENTPACK_HOME is unset.
pub fn default_agentpack_home() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        trimmed_path("LOCALAPPDATA")
            .map(|path| path.join("agentpack"))
            .or_else(|| {
                trimmed_path("USERPROFILE").map(|path| path.join("AppData/Local/agentpack"))
            })
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|value| !value.is_empty())
            .map(|path| PathBuf::from(path).join("agentpack"))
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|value| !value.is_empty())
                    .map(|path| PathBuf::from(path).join(".local/share/agentpack"))
            })
    }
}

fn library_path(directory: &Path, name: &str) -> PathBuf {
    let path = directory.join(format!("{name}{}", std::env::consts::DLL_SUFFIX));
    #[cfg(windows)]
    if root_missing(&path) {
        return directory.join(format!("{}.dll", name.trim_start_matches("lib")));
    }
    path
}

fn release_target(os: &str, arch: &str) -> String {
    let os = if os == "macos" { "darwin" } else { os };
    let arch = match arch {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{os}/{arch}")
}

#[cfg(test)]
#[test]
fn release_target_uses_manifest_keys() {
    assert_eq!(release_target("macos", "aarch64"), "darwin/arm64");
    assert_eq!(release_target("macos", "x86_64"), "darwin/amd64");
    assert_eq!(release_target("windows", "x86_64"), "windows/amd64");
    assert_eq!(release_target("linux", "aarch64"), "linux/arm64");
}

#[test]
fn jcode_pin_is_autocode_only() {
    let target = release_target(std::env::consts::OS, std::env::consts::ARCH);
    let pin = serde_json::json!({"abi_major":1,"libraries":[{
        "name":JCODE,"version":"1.0.0","sha256":{target:"a".repeat(64)}
    }]});
    assert_eq!(manifest_pins(&pin).is_ok(), cfg!(feature = "autocode"));
}

type Open = unsafe extern "C" fn(*mut *mut std::ffi::c_void) -> i32;
type Call = unsafe extern "C" fn(
    *mut std::ffi::c_void,
    u32,
    *const ap_abi::ApBuf,
    usize,
    *mut ap_abi::ApBuf,
    usize,
) -> i32;
type Free = unsafe extern "C" fn(ap_abi::ApBuf);
type Close = unsafe extern "C" fn(*mut std::ffi::c_void);
type Context = *mut std::ffi::c_void;
type Poll = unsafe extern "C" fn(Context, *mut u8, usize, *mut usize) -> i32;
pub type ManagedWake = unsafe extern "C" fn(Context);
type SetWaker = unsafe extern "C" fn(Context, Option<ManagedWake>, Context) -> i32;

struct Managed {
    poll: Poll,
    set_waker: SetWaker,
}

pub struct Handle {
    _library: std::rc::Rc<Library>,
    raw: *mut std::ffi::c_void,
    call: Call,
    free: Free,
    close: Close,
    managed: Option<Managed>,
    db_borrowed: Option<Call>,
}

impl VerifiedLibrary {
    pub fn allocate(&self) -> Result<Handle, String> {
        let load = |name| {
            let symbol = std::ffi::CString::new(format!("{}_{name}", self.prefix)).unwrap();
            let address = self.library.symbol(&symbol);
            if address.is_null() {
                Err(format!("missing {}", symbol.to_string_lossy()))
            } else {
                Ok(address)
            }
        };
        // The major-version check and symbol check precede allocation.
        let open = unsafe { std::mem::transmute::<_, Open>(load("open")?) };
        let call = unsafe { std::mem::transmute::<_, Call>(load("call")?) };
        let free = unsafe { std::mem::transmute::<_, Free>(load("free")?) };
        let close = unsafe { std::mem::transmute::<_, Close>(load("close")?) };
        let managed = if self.prefix == JCODE_PREFIX && self.info.caps & JCODE_CAP_STREAMING != 0 {
            Some(Managed {
                poll: unsafe { std::mem::transmute::<_, Poll>(load("poll")?) },
                set_waker: unsafe { std::mem::transmute::<_, SetWaker>(load("set_waker")?) },
            })
        } else {
            None
        };
        let mut raw = std::ptr::null_mut();
        let status = unsafe { open(&mut raw) };
        if status != ap_abi::ERR_OK || raw.is_null() {
            if !raw.is_null() {
                unsafe { close(raw) };
            }
            return Err(format!("open {}: status {status}", self.prefix));
        }
        Ok(Handle {
            _library: self.library.clone(),
            raw,
            call,
            free,
            close,
            managed,
            db_borrowed: self.db_borrowed,
        })
    }
}

impl Handle {
    /// Reads one frame into caller-owned space. A zero length means the queue is empty.
    pub fn poll_managed(&mut self, frame: &mut [u8]) -> Result<usize, String> {
        let poll = self
            .managed
            .as_ref()
            .ok_or("library does not support managed streaming")?
            .poll;
        let mut size = 0;
        let status = unsafe { poll(self.raw, frame.as_mut_ptr(), frame.len(), &mut size) };
        if status != ap_abi::ERR_OK || size > frame.len() {
            return Err(format!(
                "managed engine poll failed: status {status}, length {size}"
            ));
        }
        Ok(size)
    }

    /// # Safety
    /// The callback may run on any producer thread and must never reenter this ABI.
    /// Its context must be valid until replacement or handle close returns.
    pub unsafe fn set_managed_waker(
        &mut self,
        wake: Option<ManagedWake>,
        data: Context,
    ) -> Result<(), String> {
        let set_waker = self
            .managed
            .as_ref()
            .ok_or("library does not support managed streaming")?
            .set_waker;
        let status = unsafe { set_waker(self.raw, wake, data) };
        if status != ap_abi::ERR_OK {
            return Err(format!("managed engine waker failed: status {status}"));
        }
        Ok(())
    }

    pub fn invoke<const N: usize>(
        &mut self,
        op: u32,
        input: &[&[u8]],
        max: usize,
    ) -> Result<(i32, [Vec<u8>; N]), String> {
        let input: Vec<_> = input
            .iter()
            .map(|bytes| ap_abi::ApBuf {
                ptr: bytes.as_ptr().cast_mut(),
                len: bytes.len(),
            })
            .collect();
        let mut buffers = [const {
            ap_abi::ApBuf {
                ptr: std::ptr::null_mut(),
                len: 0,
            }
        }; N];
        let status = unsafe {
            (self.call)(
                self.raw,
                op,
                input.as_ptr(),
                input.len(),
                buffers.as_mut_ptr(),
                N,
            )
        };
        let mut output = std::array::from_fn(|_| Vec::new());
        let mut valid = true;
        for (buffer, bytes) in buffers.into_iter().zip(&mut output) {
            if buffer.ptr.is_null() {
                valid &= buffer.len == 0;
                continue;
            }
            if buffer.len <= max {
                bytes.extend_from_slice(unsafe {
                    std::slice::from_raw_parts(buffer.ptr, buffer.len)
                });
            } else {
                valid = false;
            }
            unsafe { (self.free)(buffer) };
        }
        if !valid {
            return Err(format!("library operation {op} returned an invalid buffer"));
        }
        Ok((status, output))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { (self.close)(self.raw) };
    }
}
