mod archive;
mod lock;
mod marketplace;
mod normalize;
mod output;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
mod package_inventory;
mod prepare;
mod project_lock;
mod project_manifest;
mod project_text;
mod resolve;
mod sha256;
#[cfg(any(
    windows,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
mod staged_manifest;
mod staging;
mod tree;
#[cfg(windows)]
mod windows_fs;

pub use lock::{check_lock_pin, project_hash, LockPin, LockPinError, ProjectHash};
#[cfg(any(unix, windows))]
pub use marketplace::materialize_linked_marketplace;
pub use marketplace::{materialize_marketplace, MarketplaceError};
pub use prepare::{
    prepare_tree, prepare_tree_with_project, PrepareTreeError, PreparedKind, PreparedTree,
    ProjectMetadata,
};
pub use project_lock::{decode_project_lock, ProjectLockDecodeError};
pub use project_manifest::{decode_project_manifest, ProjectManifestDecodeError};
pub use tree::{tree_files_digest, Digest, TreeFile};

use ap_abi::output::{publish, reclaim};
use ap_abi::OP_PM_STAGE_SEED;
use ap_abi::{
    AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED, OP_PM_ARCHIVE_ENTRY, OP_PM_ARCHIVE_HEADER,
    OP_PM_ARCHIVE_LINK, OP_PM_ARCHIVE_PACKAGE_ROOT, OP_PM_CACHE_VERIFY, OP_PM_DECODE_PROJECT_LOCK,
    OP_PM_DECODE_PROJECT_MANIFEST, OP_PM_DIGEST, OP_PM_GITHUB_CACHE_KEY, OP_PM_GIT_REF,
    OP_PM_GIT_TAGS, OP_PM_LOCK_CHECK, OP_PM_LOCK_PINS, OP_PM_MANIFEST_STUBS,
    OP_PM_MATERIALIZE_LINKED_MARKETPLACE, OP_PM_MATERIALIZE_MARKETPLACE,
    OP_PM_MATERIALIZE_WINDOWS_LINKS, OP_PM_NORMALIZE_TREE, OP_PM_PEER_ARCHIVE_ENTRY,
    OP_PM_PREPARE_PROJECT_TREE, OP_PM_PREPARE_TREE, OP_PM_PROJECT_MANIFEST_STUBS,
    OP_PM_RESOLVE_CANDIDATE, OP_PM_RESOLVE_EDGE, OP_PM_RESOLVE_WAVE, OP_PM_STAGED_MANIFEST,
    OP_PM_STAGE_CLASSIFY, OP_PM_STAGE_FILES, OP_PM_STAGE_OVERLAY, OP_PM_STAGE_SNAPSHOT,
};
pub use staging::{overlay_decisions, OverlayPackage, OverlayPackageKind};
use std::{
    ffi::c_void,
    path::Path,
    ptr, slice,
    sync::{
        atomic::{AtomicBool, Ordering},
        LazyLock, Mutex,
    },
};

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

// 1.33 preserves unpaired UTF-16 surrogates in Windows filesystem inputs.
const PM_ABI_MINOR: u16 = 33;
const PM_WINDOWS_EXECUTABLE_STREAM: u64 = 1 << 32;
const PM_WINDOWS_STAGE_FILES: u64 = 1 << 33;
const PM_CONCURRENT_HANDLE: u64 = 1 << 34;
const ARCHIVE_HEADER_BYTES: usize = 9;
const PM_CAPS: u64 = (((1 << OP_PM_STAGE_SEED) - 1)
    & !(if cfg!(windows) {
        0
    } else {
        1 << (OP_PM_MATERIALIZE_WINDOWS_LINKS - 1)
    })
    & !(if cfg!(unix) {
        0
    } else {
        1 << (OP_PM_MATERIALIZE_LINKED_MARKETPLACE - 1)
    })
    & !(if cfg!(any(
        windows,
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )) {
        0
    } else {
        (1 << (OP_PM_STAGED_MANIFEST - 1)) | (1 << (OP_PM_STAGE_SEED - 1))
    }))
    | PM_CONCURRENT_HANDLE
    | if cfg!(windows) {
        PM_WINDOWS_EXECUTABLE_STREAM | PM_WINDOWS_STAGE_FILES
    } else {
        0
    };

// Op 3 takes the expected digest in in[1] and returns this status on mismatch.
pub const ERR_CACHE_MISMATCH: i32 = 3;
pub const ERR_PACKAGE_LAYOUT: i32 = 4;
pub const ERR_NEEDS_PROJECT_MANIFEST: i32 = 5;
pub const ERR_NEEDS_MARKETPLACE: i32 = 6;

/// # Safety
/// out must be null or writable for one AbiInfo.
#[no_mangle]
pub unsafe extern "C" fn ap_pm_abi(out: *mut AbiInfo) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    unsafe {
        out.write(AbiInfo {
            abi_minor: PM_ABI_MINOR,
            caps: PM_CAPS,
            ..ap_abi::info()
        });
    }
    ERR_OK
}

#[derive(Default)]
struct Scratch {
    lock: project_lock::LockScratch,
    manifest: project_manifest::ManifestScratch,
    output: String,
    tags: resolve::Tags,
    overlay: staging::OverlayScratch,
    #[cfg(any(
        windows,
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    staged: staged_manifest::Manifest,
}

#[derive(Default)]
struct Handle {
    in_use: AtomicBool,
    scratch: Mutex<Scratch>,
}

static HANDLES: LazyLock<[Handle; 8]> =
    LazyLock::new(|| std::array::from_fn(|_| Handle::default()));

/// # Safety
/// out must be null or writable for one handle pointer.
#[no_mangle]
pub unsafe extern "C" fn ap_pm_open(out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    for handle in HANDLES.iter() {
        if handle
            .in_use
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            unsafe { out.write(ptr::from_ref(handle).cast_mut().cast()) };
            return ERR_OK;
        }
    }
    unsafe { out.write(Box::into_raw(Box::<Handle>::default()).cast()) };
    ERR_OK
}

/// # Safety
/// h must be an open handle. The input and output arrays and input byte ranges
/// must be valid for the supplied lengths. The output must not alias the inputs.
#[no_mangle]
pub unsafe extern "C" fn ap_pm_call(
    h: *mut c_void,
    op: u32,
    inn: *const ApBuf,
    nin: usize,
    out: *mut ApBuf,
    nout: usize,
) -> i32 {
    let (need_in, need_out) = match op {
        OP_PM_DIGEST | OP_PM_MANIFEST_STUBS | OP_PM_LOCK_PINS => (1, 1),
        OP_PM_STAGE_FILES => match nin {
            1 | 2 | 4 => (nin, 1),
            _ => return ERR_FAILED,
        },
        OP_PM_RESOLVE_WAVE
        | OP_PM_GIT_TAGS
        | OP_PM_RESOLVE_CANDIDATE
        | OP_PM_DECODE_PROJECT_LOCK => (if nin == 2 { 2 } else { 1 }, 1),
        OP_PM_STAGED_MANIFEST
            if cfg!(any(
                windows,
                target_os = "macos",
                all(
                    target_os = "linux",
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            )) =>
        {
            (if nin == 3 { 3 } else { 2 }, 1)
        }
        OP_PM_STAGE_SEED
            if cfg!(any(
                windows,
                target_os = "macos",
                all(
                    target_os = "linux",
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            )) =>
        {
            (3, 1)
        }
        OP_PM_LOCK_CHECK => (1, 0),
        OP_PM_STAGE_SNAPSHOT => (if nin == 2 { 2 } else { 1 }, 1),
        OP_PM_DECODE_PROJECT_MANIFEST => (if nin == 3 { 3 } else { 2 }, 1),
        OP_PM_CACHE_VERIFY | OP_PM_ARCHIVE_LINK => (2, 0),
        OP_PM_ARCHIVE_HEADER | OP_PM_PROJECT_MANIFEST_STUBS | OP_PM_MATERIALIZE_MARKETPLACE => {
            (3, 1)
        }
        OP_PM_MATERIALIZE_LINKED_MARKETPLACE if cfg!(unix) => (3, 1),
        OP_PM_MATERIALIZE_WINDOWS_LINKS if cfg!(windows) => (3, 1),
        OP_PM_PREPARE_PROJECT_TREE if matches!(nin, 3 | 5 | 6) => (nin, 1),
        OP_PM_NORMALIZE_TREE if matches!(nin, 1 | 2 | 4 | 5) => (nin, 1),
        OP_PM_STAGE_OVERLAY if nin == 3 => (3, 1),
        OP_PM_GITHUB_CACHE_KEY => (4, 1),
        OP_PM_RESOLVE_EDGE
        | OP_PM_GIT_REF
        | OP_PM_ARCHIVE_ENTRY
        | OP_PM_PEER_ARCHIVE_ENTRY
        | OP_PM_STAGE_CLASSIFY
        | OP_PM_STAGE_OVERLAY
        | OP_PM_PREPARE_TREE
        | OP_PM_PREPARE_PROJECT_TREE
        | OP_PM_ARCHIVE_PACKAGE_ROOT => (2, 1),
        _ => return ERR_UNSUPPORTED,
    };
    if h.is_null()
        || nin != need_in
        || nout != need_out
        || inn.is_null()
        || (nout != 0 && out.is_null())
    {
        return ERR_FAILED;
    }
    if nout != 0 {
        unsafe {
            out.write(ApBuf {
                ptr: ptr::null_mut(),
                len: 0,
            });
        }
    }
    let input = unsafe { slice::from_raw_parts(inn, nin) };
    let Some(first) = (unsafe { bytes(&input[0]) }) else {
        return ERR_FAILED;
    };
    if op == OP_PM_GITHUB_CACHE_KEY {
        let (Some(repo), Some(path), Some(commit)) =
            (unsafe { (bytes(&input[1]), bytes(&input[2]), bytes(&input[3])) })
        else {
            return ERR_FAILED;
        };
        let key = lock::github_cache_key(first, repo, path, commit);
        unsafe { write_fixed_output(out, key) };
        return ERR_OK;
    }
    if matches!(op, OP_PM_GIT_REF | OP_PM_GIT_TAGS) {
        if op == OP_PM_GIT_REF {
            let Some(name) = (unsafe { bytes(&input[1]) }) else {
                return ERR_FAILED;
            };
            if let Some(sha) = resolve::git_ref(first, name) {
                unsafe { write_fixed_output(out, sha) };
            }
        } else {
            let scratch = unsafe { &(*h.cast::<Handle>()).scratch };
            let Ok(mut scratch) = scratch.lock() else {
                return ERR_FAILED;
            };
            let sized = match input.get(1).and_then(|arg| unsafe { bytes(arg) }) {
                None if nin == 1 => false,
                Some(b"sized") => true,
                _ => return ERR_FAILED,
            };
            let Some(tags) = scratch.tags.write(first, sized) else {
                return ERR_UNSUPPORTED;
            };
            unsafe { write_output(out, tags) };
        }
        return ERR_OK;
    }
    if op == OP_PM_LOCK_CHECK {
        return if lock::check_lock(first).is_some() {
            ERR_OK
        } else {
            ERR_FAILED
        };
    }
    if matches!(
        op,
        OP_PM_DECODE_PROJECT_LOCK | OP_PM_DECODE_PROJECT_MANIFEST
    ) {
        let scratch = unsafe { &(*h.cast::<Handle>()).scratch };
        let Ok(mut scratch) = scratch.lock() else {
            return ERR_FAILED;
        };
        let Scratch {
            lock,
            manifest,
            output,
            ..
        } = &mut *scratch;
        let status = if op == OP_PM_DECODE_PROJECT_MANIFEST {
            let Some(directory_name) = (unsafe { bytes(&input[1]) }) else {
                return ERR_FAILED;
            };
            let (project_config, diagnostics) =
                match input.get(2).and_then(|arg| unsafe { bytes(arg) }) {
                    None if nin == 2 => (false, false),
                    Some(b"project-config") => (true, false),
                    Some(b"project-config-diagnostics") => (true, true),
                    _ => return ERR_FAILED,
                };
            let directory_name = std::str::from_utf8(directory_name).ok();
            let status = match manifest.decode(first, directory_name, project_config, output) {
                Ok(()) => ERR_OK,
                Err(ProjectManifestDecodeError::Unsupported) if diagnostics => {
                    project_text::syntax_error(first, output);
                    ERR_FAILED
                }
                Err(ProjectManifestDecodeError::Unsupported) => ERR_UNSUPPORTED,
                Err(
                    ProjectManifestDecodeError::InvalidDependency(_)
                    | ProjectManifestDecodeError::InvalidDependencyField { .. }
                    | ProjectManifestDecodeError::UnknownLibraryField(_),
                ) if !diagnostics => ERR_UNSUPPORTED,
                Err(error) => {
                    error.json(output);
                    ERR_FAILED
                }
            };
            manifest.clear();
            status
        } else {
            let (drop_legacy, diagnostics) =
                match input.get(1).and_then(|arg| unsafe { bytes(arg) }) {
                    None if nin == 1 => (true, false),
                    Some(b"library-snapshot") => (false, false),
                    Some(b"project-diagnostics") => (true, true),
                    Some(b"library-snapshot-diagnostics") => (false, true),
                    _ => return ERR_FAILED,
                };
            let status = match lock.decode(first, drop_legacy, output) {
                Ok(()) => ERR_OK,
                Err(ProjectLockDecodeError::UnsupportedSyntax) if diagnostics => {
                    project_lock::structural_error(first, output);
                    ERR_FAILED
                }
                Err(ProjectLockDecodeError::UnsupportedSyntax) => ERR_UNSUPPORTED,
                Err(error) => {
                    error.json(output);
                    ERR_FAILED
                }
            };
            lock.clear();
            status
        };
        if status != ERR_UNSUPPORTED {
            unsafe { write_variable_output(out, output.as_bytes()) };
        }
        project_text::erase(output);
        return status;
    }
    if op == OP_PM_LOCK_PINS {
        return match lock::pins_wire(first) {
            Some(result) => {
                unsafe { write_output(out, result) };
                ERR_OK
            }
            None => ERR_FAILED,
        };
    }
    if matches!(op, OP_PM_MANIFEST_STUBS | OP_PM_PROJECT_MANIFEST_STUBS) {
        let stubs = if op == OP_PM_MANIFEST_STUBS {
            normalize::manifest_stubs(first)
        } else {
            let (Some(version), Some(description)) =
                (unsafe { (bytes(&input[1]), bytes(&input[2])) })
            else {
                return ERR_FAILED;
            };
            normalize::project_manifest_stubs(first, version, description)
        };
        let Some(stubs) = stubs else {
            return ERR_UNSUPPORTED;
        };
        unsafe { write_output(out, stubs) };
        return ERR_OK;
    }
    if op == OP_PM_ARCHIVE_LINK {
        let Some(target) = (unsafe { bytes(&input[1]) }) else {
            return ERR_FAILED;
        };
        return if archive::link_stays_inside(first, target) {
            ERR_OK
        } else {
            ERR_CACHE_MISMATCH
        };
    }
    if op == OP_PM_RESOLVE_CANDIDATE {
        let first_on_tie = match input.get(1).and_then(|arg| unsafe { bytes(arg) }) {
            None if nin == 1 => false,
            Some(b"first-on-tie") => true,
            _ => return ERR_FAILED,
        };
        return match resolve::candidate(first, first_on_tie) {
            Ok(Some(index)) => {
                unsafe { write_fixed_output(out, index.to_le_bytes()) };
                ERR_OK
            }
            Ok(None) => ERR_UNSUPPORTED,
            Err(()) => ERR_FAILED,
        };
    }
    if op == OP_PM_RESOLVE_EDGE {
        let Some(current) = (unsafe { bytes(&input[1]) }) else {
            return ERR_FAILED;
        };
        let Some((&flags, exact)) = first.split_first() else {
            return ERR_FAILED;
        };
        let decision = resolve::edge(flags, exact, current);
        unsafe { write_fixed_output(out, [decision]) };
        return ERR_OK;
    }
    if op == OP_PM_ARCHIVE_PACKAGE_ROOT {
        let Some(entries) = (unsafe { bytes(&input[1]) }) else {
            return ERR_FAILED;
        };
        let Some(index) = archive::package_root(first, entries) else {
            return ERR_FAILED;
        };
        unsafe { write_fixed_output(out, (index as u64).to_le_bytes()) };
        return ERR_OK;
    }
    if matches!(op, OP_PM_ARCHIVE_ENTRY | OP_PM_PEER_ARCHIVE_ENTRY) {
        let Some(target) = (unsafe { bytes(&input[1]) }) else {
            return ERR_FAILED;
        };
        let Some((&flags, parent)) = first.split_first() else {
            return ERR_FAILED;
        };
        let decision = if op == OP_PM_PEER_ARCHIVE_ENTRY {
            archive::peer_entry(flags, parent, target)
        } else {
            archive::entry(flags, parent, target)
        };
        unsafe { write_fixed_output(out, [decision]) };
        return ERR_OK;
    }
    if op == OP_PM_ARCHIVE_HEADER {
        let Some((&flags, name)) = first.split_first() else {
            return ERR_FAILED;
        };
        let (Some(prefix), Some(target)) = (unsafe { (bytes(&input[1]), bytes(&input[2])) }) else {
            return ERR_FAILED;
        };
        let Some((offset, action)) = archive::header(flags, name, prefix, target) else {
            return ERR_UNSUPPORTED;
        };
        let mut result = [action; ARCHIVE_HEADER_BYTES];
        result[1..].copy_from_slice(&(offset as u64).to_le_bytes());
        unsafe { write_fixed_output(out, result) };
        return ERR_OK;
    }
    if op == OP_PM_RESOLVE_WAVE {
        let sized = match input.get(1).and_then(|arg| unsafe { bytes(arg) }) {
            None if nin == 1 => false,
            Some(b"sized") => true,
            _ => return ERR_FAILED,
        };
        let Some(wave) = resolve::wave(first, sized) else {
            return ERR_FAILED;
        };
        unsafe { write_output(out, wave) };
        return ERR_OK;
    }
    if op == OP_PM_STAGE_CLASSIFY {
        let Some(bare_skill) = (unsafe { bytes(&input[1]) }) else {
            return ERR_FAILED;
        };
        let Some(classes) = staging::classify(first, bare_skill) else {
            return ERR_FAILED;
        };
        unsafe { write_output(out, classes) };
        return ERR_OK;
    }
    if op == OP_PM_STAGE_OVERLAY {
        let Some(disabled) = (unsafe { bytes(&input[1]) }) else {
            return ERR_FAILED;
        };
        let scratch = unsafe { &(*h.cast::<Handle>()).scratch };
        let Ok(mut scratch) = scratch.lock() else {
            return ERR_FAILED;
        };
        let sized = match input.get(2).and_then(|arg| unsafe { bytes(arg) }) {
            None if nin == 2 => false,
            Some(b"sized") => true,
            _ => return ERR_FAILED,
        };
        let Some(decisions) = scratch.overlay.wire(first, disabled, sized) else {
            return ERR_FAILED;
        };
        unsafe { write_output(out, decisions) };
        return ERR_OK;
    }
    let Some(path) = path_bytes(first) else {
        return ERR_FAILED;
    };
    let path: &Path = path.as_ref();
    #[cfg(any(
        windows,
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    if op == OP_PM_STAGED_MANIFEST {
        let Some(roots) = (unsafe { bytes(&input[1]) }) else {
            return ERR_FAILED;
        };
        let hash = match input.get(2).and_then(|arg| unsafe { bytes(arg) }) {
            None if nin == 2 => true,
            Some(b"metadata") => false,
            _ => return ERR_FAILED,
        };
        let scratch = unsafe { &(*h.cast::<Handle>()).scratch };
        let Ok(mut scratch) = scratch.lock() else {
            return ERR_FAILED;
        };
        let Scratch { staged, output, .. } = &mut *scratch;
        let result = staged.write(path, roots, hash, output);
        if result.is_ok() {
            unsafe { write_variable_output(out, output.as_bytes()) };
        }
        project_text::erase(output);
        return if result.is_ok() {
            ERR_OK
        } else {
            ERR_UNSUPPORTED
        };
    }
    if matches!(
        op,
        OP_PM_MATERIALIZE_MARKETPLACE
            | OP_PM_MATERIALIZE_LINKED_MARKETPLACE
            | OP_PM_MATERIALIZE_WINDOWS_LINKS
            | OP_PM_STAGE_SEED
    ) {
        let Some(destination) = (unsafe { bytes(&input[1]) }).and_then(path_bytes) else {
            return ERR_FAILED;
        };
        let Some(sources) = (unsafe { bytes(&input[2]) }) else {
            return ERR_FAILED;
        };
        let sources = sources.split(|&byte| byte == 0).map(path_bytes);
        if !sources.clone().all(|source| source.is_some()) {
            return ERR_UNSUPPORTED;
        }
        let result = if op == OP_PM_STAGE_SEED {
            #[cfg(any(
                windows,
                target_os = "macos",
                all(
                    target_os = "linux",
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            ))]
            {
                marketplace::seed(path, destination.as_ref(), sources.flatten())
            }
            #[cfg(not(any(
                windows,
                target_os = "macos",
                all(
                    target_os = "linux",
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            )))]
            return ERR_UNSUPPORTED;
        } else {
            let follow = op != OP_PM_MATERIALIZE_MARKETPLACE;
            marketplace::materialize(path, destination.as_ref(), sources.flatten(), follow)
        };
        return match result {
            Ok(()) => ERR_OK,
            Err(MarketplaceError::Unsupported) => ERR_UNSUPPORTED,
            Err(MarketplaceError::Io(error)) => {
                unsafe { write_output(out, error.to_string().into_bytes()) };
                ERR_FAILED
            }
        };
    }
    if matches!(
        op,
        OP_PM_NORMALIZE_TREE | OP_PM_PREPARE_TREE | OP_PM_PREPARE_PROJECT_TREE
    ) {
        let normalize_only = op == OP_PM_NORMALIZE_TREE;
        let mut offset = if normalize_only { 1 } else { 2 };
        let marketplace = matches!(nin - offset, 1 | 4);
        if marketplace {
            if unsafe { bytes(&input[offset]) } != Some(b"materialize-marketplace") {
                return ERR_FAILED;
            }
            offset += 1;
        }
        let needs_marketplace = if marketplace {
            ERR_NEEDS_MARKETPLACE
        } else {
            ERR_UNSUPPORTED
        };
        let project = if nin == offset + 3 {
            let mut fields = [&b""[..]; 3];
            for (field, buffer) in fields.iter_mut().zip(&input[offset..]) {
                let Some(raw) = (unsafe { bytes(buffer) }) else {
                    return ERR_FAILED;
                };
                *field = raw;
            }
            Some(fields)
        } else {
            None
        };
        if normalize_only {
            return match prepare::normalize_tree(path, project) {
                Ok(_) | Err(PrepareTreeError::InvalidLayout) => ERR_OK,
                Err(PrepareTreeError::NeedsProjectManifest) => ERR_NEEDS_PROJECT_MANIFEST,
                Err(PrepareTreeError::NeedsMarketplace) => needs_marketplace,
                Err(PrepareTreeError::Unsupported) => ERR_UNSUPPORTED,
                Err(PrepareTreeError::Io(error)) => {
                    unsafe { write_output(out, error.to_string().into_bytes()) };
                    ERR_FAILED
                }
                Err(PrepareTreeError::Mismatch(_)) => ERR_FAILED,
            };
        }
        let Some(expected) = (unsafe { bytes(&input[1]) }) else {
            return ERR_FAILED;
        };
        let prepared = if op == OP_PM_PREPARE_TREE {
            prepare_tree(path, expected)
        } else {
            prepare::prepare_raw_tree(path, expected, project)
        };
        let (tree, status) = match prepared {
            Ok(tree) => (tree, ERR_OK),
            Err(PrepareTreeError::Mismatch(tree)) => (tree, ERR_CACHE_MISMATCH),
            Err(PrepareTreeError::InvalidLayout) => return ERR_PACKAGE_LAYOUT,
            Err(PrepareTreeError::Unsupported) => return ERR_UNSUPPORTED,
            Err(PrepareTreeError::NeedsProjectManifest) => return ERR_NEEDS_PROJECT_MANIFEST,
            Err(PrepareTreeError::NeedsMarketplace) => return needs_marketplace,
            Err(PrepareTreeError::Io(error)) => {
                unsafe { write_output(out, error.to_string().into_bytes()) };
                return ERR_FAILED;
            }
        };
        let mut output = [0; 1 + size_of::<Digest>()];
        output[0] = tree.kind as u8;
        output[1..].copy_from_slice(&tree.digest);
        unsafe { write_fixed_output(out, output) };
        return status;
    }
    if op == OP_PM_STAGE_SNAPSHOT {
        let metadata_only_ok = match input.get(1).and_then(|arg| unsafe { bytes(arg) }) {
            None if nin == 1 => false,
            Some(b"metadata") => true,
            _ => return ERR_FAILED,
        };
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        if let Ok(snapshot) =
            tree::with_scratch(|scratch| scratch.stage_snapshot(path, metadata_only_ok))
        {
            unsafe { write_output(out, snapshot) };
            return ERR_OK;
        }
        return ERR_UNSUPPORTED;
    }
    let expected = if op == OP_PM_CACHE_VERIFY {
        let Some(expected) = (unsafe { bytes(&input[1]) }) else {
            return ERR_FAILED;
        };
        Some(expected)
    } else {
        None
    };
    if op == OP_PM_STAGE_FILES {
        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        if nin != 1 {
            let mode = unsafe { bytes(&input[1]) };
            let result = match (mode, nin) {
                (Some(b"bare" | b"plugin"), 2) => tree::with_scratch(|scratch| {
                    scratch.package_inventory(path, mode == Some(b"plugin"))
                }),
                (Some(b"follow"), 4) => {
                    let (Some(source), Some(virtual_path)) =
                        (unsafe { (bytes(&input[2]).and_then(path_bytes), bytes(&input[3])) })
                    else {
                        return ERR_FAILED;
                    };
                    if virtual_path.contains(&0) {
                        return ERR_FAILED;
                    }
                    tree::with_scratch(|scratch| {
                        scratch.package_follow(path, source.as_ref(), virtual_path)
                    })
                }
                _ => return ERR_FAILED,
            };
            return match result {
                Ok(inventory) => {
                    unsafe { write_output(out, inventory) };
                    ERR_OK
                }
                Err(error) => {
                    unsafe { write_output(out, error.to_string().into_bytes()) };
                    ERR_FAILED
                }
            };
        }
        return match tree::with_scratch(|scratch| scratch.stage_files(path)) {
            Ok(files) => {
                unsafe { write_output(out, files) };
                ERR_OK
            }
            Err(_) => ERR_UNSUPPORTED,
        };
    }
    let Ok(digest) = tree::with_scratch(|scratch| scratch.digest(path)) else {
        return ERR_FAILED;
    };
    if let Some(expected) = expected {
        return if digest == expected {
            ERR_OK
        } else {
            ERR_CACHE_MISMATCH
        };
    }
    unsafe { write_fixed_output(out, digest) };
    ERR_OK
}

unsafe fn write_fixed_output<const N: usize>(out: *mut ApBuf, result: [u8; N]) {
    if let Some(buf) = output::take(&result) {
        unsafe { out.write(buf) };
    } else {
        let mut bytes = output::VARIABLE.with(ap_abi::output::Output::take);
        bytes.reserve(N + size_of::<usize>());
        bytes.extend_from_slice(&result);
        unsafe { write_output(out, bytes) };
    }
}

unsafe fn write_variable_output(out: *mut ApBuf, data: &[u8]) {
    let mut bytes = output::VARIABLE.with(ap_abi::output::Output::take);
    bytes.extend_from_slice(data);
    unsafe { write_output(out, bytes) };
}

unsafe fn write_output(out: *mut ApBuf, bytes: Vec<u8>) {
    let buffer = if bytes.is_empty() {
        output::VARIABLE.with(|slot| slot.recycle(bytes));
        // The Go host distinguishes an empty successful result from an absent result.
        ApBuf {
            ptr: ptr::dangling_mut(),
            len: 0,
        }
    } else {
        publish(bytes)
    };
    unsafe { out.write(buffer) };
}

#[cfg(windows)]
enum InputPath<'a> {
    Utf8(&'a Path),
    Wide(windows_fs::WindowsName),
}

#[cfg(windows)]
impl AsRef<Path> for InputPath<'_> {
    fn as_ref(&self) -> &Path {
        match self {
            Self::Utf8(path) => path,
            Self::Wide(name) => Path::new(name.as_os_str()),
        }
    }
}

#[cfg(not(windows))]
type InputPath<'a> = &'a Path;

fn path_bytes(bytes: &[u8]) -> Option<InputPath<'_>> {
    if bytes.is_empty() || bytes.contains(&0) {
        return None;
    }
    #[cfg(unix)]
    {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        Some(Path::new(OsStr::from_bytes(bytes)))
    }
    #[cfg(windows)]
    {
        if let Ok(path) = std::str::from_utf8(bytes) {
            return Some(InputPath::Utf8(Path::new(path)));
        }
        windows_fs::WindowsName::from_wtf8(bytes).map(InputPath::Wide)
    }
    #[cfg(not(any(unix, windows)))]
    std::str::from_utf8(bytes).ok().map(Path::new)
}

unsafe fn bytes(buf: &ApBuf) -> Option<&[u8]> {
    if buf.len == 0 {
        return Some(&[]);
    }
    if buf.ptr.is_null() || buf.len > isize::MAX as usize {
        return None;
    }
    Some(unsafe { slice::from_raw_parts(buf.ptr, buf.len) })
}

/// # Safety
/// buf must be an outstanding output from ap_pm_call, or an empty buffer.
#[no_mangle]
pub unsafe extern "C" fn ap_pm_free(buf: ApBuf) {
    if buf.len != 0 && !buf.ptr.is_null() && !unsafe { output::release(&buf) } {
        let mut bytes = unsafe { reclaim(buf) };
        bytes.fill(0);
        let _ = output::VARIABLE.try_with(|slot| slot.recycle(bytes));
    }
}

/// # Safety
/// h must be null or an open handle with no concurrent or future callers.
#[no_mangle]
pub unsafe extern "C" fn ap_pm_close(h: *mut c_void) {
    if h.is_null() {
        return;
    }
    let handle = h.cast::<Handle>();
    if let Some(slot) = HANDLES.iter().find(|slot| ptr::eq(*slot, handle)) {
        // Callers finish all work before closing, so no operation can race with the reset.
        *slot.scratch.lock().unwrap() = Scratch::default();
        slot.in_use.store(false, Ordering::Release);
    } else {
        drop(unsafe { Box::from_raw(handle) });
    }
}

#[no_mangle]
pub extern "C" fn ap_pm_alloc_count() -> u64 {
    ap_mem::alloc_count()
}

#[cfg(test)]
mod tests;
