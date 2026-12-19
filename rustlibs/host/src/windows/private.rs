use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{LocalFree, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SetSecurityInfo, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    EqualSid, GetAce, GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetTokenInformation,
    TokenOwner, TokenUser, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, CONTAINER_INHERIT_ACE,
    DACL_SECURITY_INFORMATION, INHERITED_ACE, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES, SE_DACL_PROTECTED,
    TOKEN_INFORMATION_CLASS, TOKEN_OWNER, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, CreateFileW, GetFileType, CREATE_NEW, FILE_ALL_ACCESS,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
    READ_CONTROL, WRITE_DAC,
};

pub(crate) fn private_directory(path: &Path) -> Result<(), String> {
    if std::path::absolute(path)
        .map_err(|error| error.to_string())?
        .parent()
        .is_none()
    {
        return Err("a volume root cannot be an Agentpack private directory".into());
    }
    protect(path, true, true, false)
        .map_err(|error| format!("protect private directory {}: {error}", path.display()))
}

pub(crate) fn private_file(path: &Path, create: bool) -> Result<(), String> {
    protect(path, false, create, false)
        .map_err(|error| format!("protect private file {}: {error}", path.display()))
}

pub(crate) fn private_sqlite_sidecar(path: &Path) -> Result<(), String> {
    protect(path, false, false, true)
        .map_err(|error| format!("protect SQLite sidecar {}: {error}", path.display()))
}

pub(crate) fn validate_private(file: &File, directory: bool) -> io::Result<()> {
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || metadata.is_dir() != directory
        || unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK
        || !has_private_permissions(file, User::current()?.sid(), directory, false, false)?
    {
        return Err(io::Error::other("expected a private regular file or directory"));
    }
    Ok(())
}

struct Allocation(*mut c_void);

impl Drop for Allocation {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

struct User(Vec<usize>);

fn token_information(class: TOKEN_INFORMATION_CLASS, minimum: usize) -> io::Result<Vec<usize>> {
    // GetCurrentProcessToken is a pseudohandle and needs no close.
    let token = -4isize as *mut c_void;
    let mut length = 0;
    unsafe { GetTokenInformation(token, class, null_mut(), 0, &mut length) };
    if (length as usize) < minimum {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0usize; (length as usize).div_ceil(size_of::<usize>())];
    check(unsafe {
        GetTokenInformation(token, class, buffer.as_mut_ptr().cast(), length, &mut length)
    })?;
    Ok(buffer)
}

impl User {
    fn current() -> io::Result<Self> {
        token_information(TokenUser, size_of::<TOKEN_USER>()).map(Self)
    }

    fn sid(&self) -> PSID {
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    fn descriptor(&self, directory: bool) -> io::Result<Allocation> {
        let mut sid = null_mut();
        check(unsafe { ConvertSidToStringSidW(self.sid(), &mut sid) })?;
        let _sid = Allocation(sid.cast());
        let n = (0..).find(|n| unsafe { *sid.add(*n) == 0 }).unwrap();
        let sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sid, n) });
        let inheritance = if directory { "OICI" } else { "" };
        let sddl: Vec<_> = format!("O:{sid}D:P(A;{inheritance};FA;;;{sid})")
            .encode_utf16()
            .chain([0])
            .collect();
        let mut descriptor = null_mut();
        check(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut descriptor,
                null_mut(),
            )
        })?;
        Ok(Allocation(descriptor))
    }
}

fn protect(path: &Path, directory: bool, create: bool, sqlite_sidecar: bool) -> io::Result<()> {
    let user = User::current()?;
    let open = || {
        OpenOptions::new()
            .access_mode(READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES)
            .custom_flags(
                FILE_FLAG_OPEN_REPARSE_POINT
                    | if directory {
                        FILE_FLAG_BACKUP_SEMANTICS
                    } else {
                        0
                    },
            )
            .open(path)
    };
    let file = match open() {
        Ok(file) => file,
        Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
            match create_private(path, directory, &user) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error),
            }
            open()?
        }
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || metadata.is_dir() != directory
        || unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK
    {
        return Err(io::Error::other(
            "expected a regular file or directory without a reparse point",
        ));
    }
    if has_private_permissions(&file, user.sid(), directory, directory, sqlite_sidecar)? {
        return Ok(());
    }
    let security = user.descriptor(directory)?;
    let mut dacl = null_mut();
    let mut present = 0;
    let mut defaulted = 0;
    check(unsafe {
        GetSecurityDescriptorDacl(security.0, &mut present, &mut dacl, &mut defaulted)
    })?;
    if present == 0 || dacl.is_null() {
        return Err(io::Error::other("could not construct a private DACL"));
    }
    win32(unsafe {
        SetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            dacl,
            null(),
        )
    })?;
    if !has_private_permissions(&file, user.sid(), directory, directory, sqlite_sidecar)? {
        return Err(io::Error::other(
            "filesystem did not retain the private DACL",
        ));
    }
    Ok(())
}

fn has_private_permissions(
    file: &File,
    user: PSID,
    directory: bool,
    protected: bool,
    sqlite_sidecar: bool,
) -> io::Result<bool> {
    let mut owner = null_mut();
    let mut dacl = null_mut();
    let mut security = null_mut();
    win32(unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut security,
        )
    })?;
    let _security = Allocation(security);
    if !owner.is_null() && unsafe { EqualSid(owner, user) } == 0 && sqlite_sidecar {
        // SQLite uses the token's default owner and inherits the private database directory's DACL.
        let token = token_information(TokenOwner, size_of::<TOKEN_OWNER>())?;
        let default_owner = unsafe { (*token.as_ptr().cast::<TOKEN_OWNER>()).Owner };
        if unsafe { EqualSid(owner, default_owner) } != 0 && already_private(dacl, user, false, true)? {
            return Ok(true);
        }
    }
    if owner.is_null() || unsafe { EqualSid(owner, user) } == 0 {
        return Err(io::Error::other("path must be owned by the current user"));
    }
    if protected {
        let mut control = 0;
        let mut revision = 0;
        check(unsafe { GetSecurityDescriptorControl(security, &mut control, &mut revision) })?;
        if control & SE_DACL_PROTECTED == 0 {
            return Ok(false);
        }
    }
    already_private(dacl, user, directory, false)
}

fn already_private(dacl: *const ACL, user: PSID, directory: bool, inherited: bool) -> io::Result<bool> {
    if dacl.is_null() || unsafe { (*dacl).AceCount } != 1 {
        return Ok(false);
    }
    let mut entry = null_mut();
    check(unsafe { GetAce(dacl, 0, &mut entry) })?;
    let header = unsafe { &*entry.cast::<ACE_HEADER>() };
    if header.AceType != 0 || (header.AceSize as usize) < size_of::<ACCESS_ALLOWED_ACE>() {
        // ACCESS_ALLOWED_ACE_TYPE has the SID immediately after the mask.
        return Ok(false);
    }
    let ace = unsafe { &*entry.cast::<ACCESS_ALLOWED_ACE>() };
    let expected = if directory {
        OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
    } else {
        0
    };
    Ok(ace.Mask == FILE_ALL_ACCESS
        && (!inherited || ace.Header.AceFlags as u32 & INHERITED_ACE != 0)
        && (ace.Header.AceFlags as u32 & !INHERITED_ACE) == expected
        && unsafe { EqualSid((&raw const ace.SidStart).cast_mut().cast(), user) } != 0)
}

fn create_private(path: &Path, directory: bool, user: &User) -> io::Result<()> {
    let path = std::path::absolute(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("path requires a parent directory"))?;
    if directory {
        fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("path requires a final component"))?;
    let path: Vec<u16> = parent
        .canonicalize()?
        .join(name)
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    if path[..path.len() - 1].contains(&0) {
        return Err(io::Error::other("path contains a null character"));
    }
    let descriptor = user.descriptor(directory)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    if directory {
        check(unsafe { CreateDirectoryW(path.as_ptr(), &attributes) })
    } else {
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                FILE_ALL_ACCESS,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                &attributes,
                CREATE_NEW,
                FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            drop(unsafe { File::from_raw_handle(handle) });
            Ok(())
        }
    }
}

pub(crate) fn create_directory_exclusive(path: &Path) -> io::Result<()> {
    create_private(path, true, &User::current()?)
}

pub(crate) fn open_private(path: &Path, create: bool, exclusive: bool) -> io::Result<File> {
    if create {
        match create_private(path, false, &User::current()?) {
            Ok(()) => (),
            Err(error) if !exclusive && error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    validate_private(&file, false)?;
    Ok(file)
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn win32(result: u32) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(result as i32))
    }
}
