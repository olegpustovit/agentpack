use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Component, Path, PathBuf, Prefix},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
            RtlIsDosDeviceName_U,
        },
    },
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, OBJ_CASE_INSENSITIVE,
            RtlNtStatusToDosError, UNICODE_STRING,
        },
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, FILE_TYPE_DISK, GetFileInformationByHandle, GetFileType,
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        },
        System::{
            IO::{DeviceIoControl, IO_STATUS_BLOCK},
            Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT},
            SystemServices::{IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK},
        },
    },
};

const EXECUTABLE_STREAM: &str = ":agentpack-executable:$DATA";
const NO_FOLLOW: u32 = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;

pub(crate) fn create_private(path: &Path, exclusive: bool) -> io::Result<File> {
    let file = super::private::open_private(path, true, exclusive)?;
    if !exclusive {
        file.set_len(0)?;
    }
    Ok(file)
}

pub(crate) fn private_temp(directory: &Path) -> io::Result<tempfile::NamedTempFile> {
    // An elevated Windows token can otherwise assign Administrators ownership.
    tempfile::Builder::new().make_in(directory, |path| create_private(path, true))
}

pub(crate) fn check_regular(file: &File, directory: bool) -> io::Result<()> {
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || metadata.is_dir() != directory
        || unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK
    {
        return Err(io::Error::other(
            "expected a regular file or directory without a reparse point",
        ));
    }
    Ok(())
}

pub(crate) fn open(path: &Path, directory: bool) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(NO_FOLLOW)
        .open(path)?;
    check_regular(&file, directory)?;
    Ok(file)
}

pub(crate) fn open_for_sync(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .custom_flags(NO_FOLLOW)
        .open(path)?;
    check_regular(&file, false)?;
    Ok(file)
}

pub(crate) fn open_relative(directory: &File, name: &OsStr) -> io::Result<File> {
    if !Path::new(name).components().eq([Component::Normal(name)]) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut name: Vec<_> = name.encode_wide().collect();
    if name.contains(&0) || name.contains(&(b':' as u16)) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let size = u16::try_from(name.len() * 2).map_err(|_| io::ErrorKind::InvalidInput)?;
    name.push(0);
    if unsafe { RtlIsDosDeviceName_U(name.as_ptr()) } != 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut name = UNICODE_STRING {
        Length: size,
        MaximumLength: size,
        Buffer: name.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: directory.as_raw_handle(),
        ObjectName: &mut name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: null_mut(),
        SecurityQualityOfService: null_mut(),
    };
    // Opening one component relative to an already-open directory prevents a replaced
    // parent or a junction from redirecting the rest of the walk.
    let mut handle = null_mut();
    let mut status = IO_STATUS_BLOCK::default();
    let result = unsafe {
        NtCreateFile(
            &mut handle,
            FILE_GENERIC_READ,
            &attributes,
            &mut status,
            null(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN,
            FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            null(),
            0,
        )
    };
    if result < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) } as i32,
        ));
    }
    Ok(unsafe { File::from_raw_handle(handle) })
}

pub(crate) fn relative_link(file: &File) -> io::Result<PathBuf> {
    let mut raw = [0u16; 8192];
    let mut written = 0;
    let result = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_GET_REPARSE_POINT,
            null(),
            0,
            raw.as_mut_ptr().cast(),
            size_of_val(&raw) as u32,
            &mut written,
            null_mut(),
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    let data = &raw[..written as usize / 2];
    if let [
        tag_lo,
        tag_hi,
        len,
        _,
        offset,
        size,
        _,
        _,
        flags,
        _,
        payload @ ..,
    ] = data
    {
        let tag = u32::from(*tag_lo) | (u32::from(*tag_hi) << 16);
        let (offset, size) = (usize::from(*offset), usize::from(*size));
        if tag == IO_REPARSE_TAG_SYMLINK
            && flags & 1 != 0
            && (offset | size) & 1 == 0
            && offset + size + 12 <= usize::from(*len)
        {
            if let Some(target) = payload.get(offset / 2..(offset + size) / 2) {
                return Ok(PathBuf::from(OsString::from_wide(target)));
            }
        }
    }
    Err(io::Error::other(
        "expected a relative package symbolic link",
    ))
}

fn handle_info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

pub(crate) fn link_count(file: &File) -> io::Result<u32> {
    Ok(handle_info(file)?.nNumberOfLinks)
}

pub(crate) fn identity(file: &File) -> io::Result<(u64, u64)> {
    let info = handle_info(file)?;
    Ok((
        u64::from(info.dwVolumeSerialNumber),
        u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
    ))
}

pub(crate) fn same_file(left: &Path, right: &Path) -> bool {
    let id = |path| {
        OpenOptions::new()
            .access_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .and_then(|file| identity(&file))
            .ok()
    };
    id(left)
        .zip(id(right))
        .is_some_and(|(left, right)| left == right)
}

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    // Use the canonical parent to get an extended-length Win32 path without resolving
    // the final entry, which can itself be the junction being moved.
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let path = parent.canonicalize()?.join(name);
    let mut wire: Vec<_> = path.as_os_str().encode_wide().collect();
    if wire.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    wire.push(0);
    Ok(wire)
}

pub(crate) fn rename(source: &Path, target: &Path, replace: bool) -> io::Result<()> {
    let (source, target) = (wide(source)?, wide(target)?);
    let mut flags = MOVEFILE_WRITE_THROUGH;
    if replace {
        flags |= MOVEFILE_REPLACE_EXISTING;
    }
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), flags) } != 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if !matches!(
            error.raw_os_error().map(|code| code as u32),
            Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
        ) || Instant::now() >= deadline
        {
            return Err(error);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn directory_link(source: &Path, target: &Path) -> io::Result<()> {
    if std::os::windows::fs::symlink_dir(source, target).is_ok() {
        return Ok(());
    }
    let source = source.canonicalize()?;
    if !matches!(source.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
    {
        return Err(io::Error::other(
            "a directory junction requires an absolute local path",
        ));
    }
    let name: Vec<_> = source.as_os_str().encode_wide().skip(4).collect();
    let print_bytes = name.len() * 2;
    let substitute_bytes = print_bytes + 8;
    let payload_bytes = u16::try_from(substitute_bytes + print_bytes + 12)
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut data = vec![
        IO_REPARSE_TAG_MOUNT_POINT as u16,
        (IO_REPARSE_TAG_MOUNT_POINT >> 16) as u16,
        payload_bytes,
        0,
        0,
        substitute_bytes as u16,
        substitute_bytes as u16 + 2,
        print_bytes as u16,
    ];
    data.extend(r"\??\".encode_utf16());
    data.extend(&name);
    data.push(0);
    data.extend(name);
    data.push(0);
    fs::create_dir(target)?;
    let install = || {
        let dir = OpenOptions::new()
            .write(true)
            .custom_flags(NO_FOLLOW)
            .open(target)?;
        let mut written = 0;
        let result = unsafe {
            DeviceIoControl(
                dir.as_raw_handle(),
                FSCTL_SET_REPARSE_POINT,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
                null_mut(),
                0,
                &mut written,
                null_mut(),
            )
        };
        if result == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    };
    let result = install();
    if result.is_err() {
        let _ = fs::remove_dir(target);
    }
    result
}

fn stream(path: &Path) -> OsString {
    let mut stream = path.as_os_str().to_owned();
    stream.push(EXECUTABLE_STREAM);
    stream
}

pub(crate) fn executable(path: &Path) -> io::Result<bool> {
    match File::open(stream(path)) {
        Ok(mut file) => {
            let mut value = [0];
            file.read_exact(&mut value)?;
            let mut trailing = [0];
            if value != *b"x" || file.read(&mut trailing)? != 0 {
                return Err(io::Error::other(format!(
                    "invalid package executable record for {}",
                    path.display()
                )));
            }
            Ok(true)
        }
        Err(error) if stream_absent(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) fn set_executable(path: &Path, executable: bool) -> io::Result<()> {
    if executable {
        File::create(stream(path))?.write_all(b"x")
    } else {
        match fs::remove_file(stream(path)) {
            Err(error) if stream_absent(&error) => Ok(()),
            result => result,
        }
    }
}

pub(crate) fn retain_package_execute(source: &Path, target: &Path) -> io::Result<()> {
    match fs::metadata(source) {
        Ok(info) if info.is_dir() => {
            for entry in fs::read_dir(source)? {
                let entry = entry?;
                retain_package_execute(&entry.path(), &target.join(entry.file_name()))?;
            }
            Ok(())
        }
        Ok(info) if info.is_file() => set_executable(target, executable(source)?),
        Ok(_) => Err(io::Error::other("nonregular staging input")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn stream_absent(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || matches!(error.raw_os_error(), Some(50 | 123))
}

pub(crate) fn without_verbatim(path: PathBuf) -> PathBuf {
    match path.components().next() {
        Some(Component::Prefix(prefix))
            if matches!(
                prefix.kind(),
                Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(_, _)
            ) =>
        {
            let wide: Vec<_> = path.as_os_str().encode_wide().collect();
            if matches!(prefix.kind(), Prefix::VerbatimDisk(_)) {
                PathBuf::from(OsString::from_wide(&wide[4..]))
            } else {
                let mut unc = vec![b'\\' as u16; 2];
                unc.extend_from_slice(&wide[8..]);
                PathBuf::from(OsString::from_wide(&unc))
            }
        }
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confined_walk_and_durable_rename_preserve_execute_stream() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let directory = open(root, true).unwrap();
        let private = private_temp(root).unwrap();
        assert!(super::super::private::validate_private(private.as_file(), false).is_ok());
        let original = root.join("program.cmd");
        let renamed = root.join("renamed.cmd");
        fs::write(&original, b"@echo fixture\n").unwrap();
        set_executable(&original, true).unwrap();
        let file = open_relative(&directory, OsStr::new("program.cmd")).unwrap();
        check_regular(&file, false).unwrap();
        assert_eq!(
            identity(&file).unwrap(),
            identity(&open(&original, false).unwrap()).unwrap()
        );
        assert!(open_relative(&directory, OsStr::new("../program.cmd")).is_err());
        assert!(open_relative(&directory, OsStr::new("NUL")).is_err());
        rename(&original, &renamed, false).unwrap();
        assert!(executable(&renamed).unwrap());
        let staged = root.join("staged.cmd");
        fs::write(&staged, b"@echo fixture\n").unwrap();
        retain_package_execute(&renamed, &staged).unwrap();
        assert!(executable(&staged).unwrap());
        assert!(!original.exists());
        fs::write(&original, b"second").unwrap();
        assert!(rename(&original, &renamed, false).is_err());
        assert!(same_file(&renamed, &renamed));
        assert!(!same_file(&original, &renamed));
        retain_package_execute(&original, &staged).unwrap();
        assert!(!executable(&staged).unwrap());
        let source = root.join("source");
        let link = root.join("linked");
        fs::create_dir(&source).unwrap();
        directory_link(&source, &link).unwrap();
        assert!(same_file(&source, &link));
        let reparse = open_relative(&directory, OsStr::new("linked")).unwrap();
        assert!(check_regular(&reparse, true).is_err());
    }
}
