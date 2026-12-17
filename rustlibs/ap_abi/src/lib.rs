pub mod output;

pub const ABI_MAJOR: u16 = 1;
pub const ABI_MINOR: u16 = 0;
pub const ERR_OK: i32 = 0;
pub const ERR_UNSUPPORTED: i32 = 1;
pub const ERR_FAILED: i32 = 2;

pub const OP_PM_DIGEST: u32 = 1;
pub const OP_PM_LOCK_CHECK: u32 = 2;
pub const OP_PM_CACHE_VERIFY: u32 = 3;
pub const OP_PM_STAGE_FILES: u32 = 4;
pub const OP_PM_ARCHIVE_LINK: u32 = 5;
pub const OP_PM_RESOLVE_WAVE: u32 = 6;
pub const OP_PM_RESOLVE_EDGE: u32 = 7;
pub const OP_PM_ARCHIVE_ENTRY: u32 = 8;
pub const OP_PM_STAGE_CLASSIFY: u32 = 9;
pub const OP_PM_STAGE_SNAPSHOT: u32 = 10;
pub const OP_PM_RESOLVE_CANDIDATE: u32 = 11;
pub const OP_PM_ARCHIVE_PACKAGE_ROOT: u32 = 12;
pub const OP_PM_ARCHIVE_HEADER: u32 = 13;
pub const OP_PM_MANIFEST_STUBS: u32 = 14;
pub const OP_PM_PROJECT_MANIFEST_STUBS: u32 = 15;
pub const OP_PM_STAGE_OVERLAY: u32 = 16;
pub const OP_PM_LOCK_PINS: u32 = 17;
pub const OP_PM_PREPARE_TREE: u32 = 18;
pub const OP_PM_PREPARE_PROJECT_TREE: u32 = 19;
pub const OP_PM_MATERIALIZE_MARKETPLACE: u32 = 20;
pub const OP_PM_MATERIALIZE_LINKED_MARKETPLACE: u32 = 21;
pub const OP_PM_MATERIALIZE_WINDOWS_LINKS: u32 = 22;
pub const OP_PM_DECODE_PROJECT_LOCK: u32 = 23;
pub const OP_PM_DECODE_PROJECT_MANIFEST: u32 = 24;
pub const OP_PM_NORMALIZE_TREE: u32 = 25;
pub const OP_PM_PEER_ARCHIVE_ENTRY: u32 = 26;
pub const OP_PM_GIT_REF: u32 = 27;
pub const OP_PM_GITHUB_CACHE_KEY: u32 = 28;
pub const OP_PM_GIT_TAGS: u32 = 29;
pub const OP_PM_STAGED_MANIFEST: u32 = 30;
pub const OP_PM_STAGE_SEED: u32 = 31;

#[repr(C)]
pub struct ApBuf {
    pub ptr: *mut u8,
    pub len: usize,
}

#[repr(C)]
pub struct AbiInfo {
    pub size: u32,
    pub abi_major: u16,
    pub abi_minor: u16,
    pub caps: u64,
}

pub fn info() -> AbiInfo {
    AbiInfo {
        size: core::mem::size_of::<AbiInfo>() as u32,
        abi_major: ABI_MAJOR,
        abi_minor: ABI_MINOR,
        caps: 0,
    }
}

#[doc(hidden)]
pub mod output;
