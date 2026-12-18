use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Component, Path, PathBuf},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES, FILETIME, GENERIC_READ, GENERIC_WRITE, HANDLE,
        INVALID_HANDLE_VALUE,
    },
    Storage::FileSystem::{
        CreateDirectoryW, CreateFileW, DeleteFileW, FileAttributeTagInfo, FindClose,
        FindFirstFileW, FindNextFileW, GetFileAttributesExW, GetFileExInfoStandard,
        GetFileInformationByHandle, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
        GetFullPathNameW, BY_HANDLE_FILE_INFORMATION, CREATE_ALWAYS, CREATE_NEW,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING, VOLUME_NAME_DOS, WIN32_FILE_ATTRIBUTE_DATA, WIN32_FIND_DATAW,
    },
    System::{
        Ioctl::FSCTL_GET_REPARSE_POINT, SystemServices::IO_REPARSE_TAG_SYMLINK, IO::DeviceIoControl,
    },
};

const SEP: u16 = b'\\' as u16;
const COLON: u16 = b':' as u16;
const VERBATIM: &[u16] = &[SEP, SEP, b'?' as u16, SEP];
const NT: &[u16] = &[SEP, b'?' as u16, b'?' as u16, SEP];
const DEVICE: &[u16] = &[SEP, SEP, b'.' as u16, SEP];
const UNC: &[u16] = &[
    SEP,
    SEP,
    b'?' as u16,
    SEP,
    b'U' as u16,
    b'N' as u16,
    b'C' as u16,
    SEP,
];
const EXEC_STREAM: &str = ":agentpack-executable:$DATA";
const NO_FOLLOW: u32 = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;

pub(crate) fn is_dos_device(name: &OsStr) -> bool {
    let mut name_wide = [0; 256];
    for (index, word) in name.encode_wide().enumerate() {
        if index == name_wide.len() - 1 {
            return true;
        }
        name_wide[index] = word;
    }
    // The local buffer includes a zero terminator.
    unsafe { windows_sys::Wdk::Storage::FileSystem::RtlIsDosDeviceName_U(name_wide.as_ptr()) != 0 }
}

pub(crate) fn push_component(path: &mut PathBuf, name: &OsStr) {
    debug_assert!(Path::new(name).components().eq([Component::Normal(name)]));
    if matches!(path.components().next(), Some(Component::Prefix(prefix)) if prefix.kind().is_verbatim())
    {
        // The name is already one normal component, so PathBuf's verbatim normalization is unnecessary.
        let path = path.as_mut_os_string();
        if !path.as_encoded_bytes().ends_with(b"\\") {
            path.push("\\");
        }
        path.push(name);
    } else {
        path.push(name);
    }
}

#[derive(Default)]
struct WidePaths {
    path: Vec<u16>,
    resolved: Vec<u16>,
    utf8: Vec<u8>,
}

thread_local! {
    static WIDE: RefCell<WidePaths> = RefCell::default();
}

fn with_path<T>(
    path: &Path,
    suffix: &str,
    run: impl FnOnce(*const u16) -> io::Result<T>,
) -> io::Result<T> {
    WIDE.with_borrow_mut(
        |WidePaths {
             path: wide,
             resolved,
             ..
         }| {
            wide.clear();
            wide.extend(path.as_os_str().encode_wide());
            if wide.contains(&0) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let len = wide.len();
            wide.extend(suffix.encode_utf16());
            wide.push(0);
            if len == 0
                || wide.starts_with(VERBATIM)
                || wide.starts_with(NT)
                || (path.is_absolute() && wide.len() < 248)
            {
                return run(wide.as_ptr());
            }
            let absolute = wide_result(resolved, |buffer, size| unsafe {
                GetFullPathNameW(wide.as_ptr(), size, buffer, ptr::null_mut())
            })?;
            let (prefix, rest) = match absolute {
                [_, COLON, SEP, ..] => (VERBATIM, absolute),
                value if value.starts_with(DEVICE) => (VERBATIM, &value[4..]),
                value if value.starts_with(VERBATIM) || value.starts_with(NT) => (&[][..], value),
                [SEP, SEP, ..] => (UNC, &absolute[2..]),
                _ => (&[][..], absolute),
            };
            wide.clear();
            wide.extend_from_slice(prefix);
            wide.extend_from_slice(rest);
            wide.push(0);
            run(wide.as_ptr())
        },
    )
}

fn wide_result(
    buffer: &mut Vec<u16>,
    mut call: impl FnMut(*mut u16, u32) -> u32,
) -> io::Result<&[u16]> {
    buffer.resize(buffer.len().max(512), 0);
    loop {
        let length = call(buffer.as_mut_ptr(), buffer.len() as u32) as usize;
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        if length < buffer.len() {
            return Ok(&buffer[..length]);
        }
        buffer.resize(length + 1, 0);
    }
}

fn open(
    path: &Path,
    suffix: &str,
    access: u32,
    disposition: u32,
    flags: u32,
) -> io::Result<OwnedHandle> {
    with_path(path, suffix, |wide| {
        let handle = unsafe {
            CreateFileW(
                wide,
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                disposition,
                flags,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
        }
    })
}

pub(crate) fn open_read(path: &Path) -> io::Result<File> {
    open(path, "", GENERIC_READ, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL).map(File::from)
}

pub(crate) fn open_regular(path: &Path) -> io::Result<File> {
    let file = File::from(open(path, "", GENERIC_READ, OPEN_EXISTING, NO_FOLLOW)?);
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

pub(crate) fn hard_link_identity(path: &Path) -> io::Result<Option<(u64, u64)>> {
    let handle = open(path, "", 0, OPEN_EXISTING, NO_FOLLOW)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    bool_result(unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) })?;
    Ok((info.nNumberOfLinks > 1).then_some((
        u64::from(info.dwVolumeSerialNumber),
        u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
    )))
}

pub(crate) fn create_file(path: &Path, overwrite: bool) -> io::Result<File> {
    let disposition = if overwrite { CREATE_ALWAYS } else { CREATE_NEW };
    open(path, "", GENERIC_WRITE, disposition, FILE_ATTRIBUTE_NORMAL).map(File::from)
}

pub(crate) fn create_directory(path: &Path) -> io::Result<()> {
    with_path(path, "", |wide| {
        bool_result(unsafe { CreateDirectoryW(wide, ptr::null()) })
    })
}

fn bool_result(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(crate) fn executable(path: &Path) -> io::Result<bool> {
    let mut file = match open(
        path,
        EXEC_STREAM,
        GENERIC_READ,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
    ) {
        Ok(handle) => File::from(handle),
        Err(error) if no_stream(&error) => return Ok(false),
        Err(error) => return Err(error),
    };
    let mut value = [0; 2];
    if file.read(&mut value)? != 1 || value[0] != b'x' || file.read(&mut value[..1])? != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(true)
}

pub(crate) fn set_executable(path: &Path, executable: bool, overwrite: bool) -> io::Result<()> {
    if executable {
        File::from(open(
            path,
            EXEC_STREAM,
            GENERIC_WRITE,
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
        )?)
        .write_all(b"x")
    } else if overwrite {
        match with_path(path, EXEC_STREAM, |wide| {
            bool_result(unsafe { DeleteFileW(wide) })
        }) {
            Err(error) if no_stream(&error) => Ok(()),
            result => result,
        }
    } else {
        Ok(())
    }
}

fn no_stream(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || matches!(error.raw_os_error(), Some(50 | 123))
}

#[derive(Clone, Copy)]
pub(crate) struct Metadata {
    attributes: u32,
    tag: u32,
    len: u64,
    mtime: FILETIME,
}

impl Metadata {
    pub(crate) fn is_dir(self) -> bool {
        !self.is_symlink() && self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
    }
    pub(crate) fn is_file(self) -> bool {
        !self.is_symlink() && self.attributes & FILE_ATTRIBUTE_DIRECTORY == 0
    }
    pub(crate) fn is_symlink(self) -> bool {
        // A junction is a name surrogate too, as in std::fs::FileType.
        self.is_reparse() && self.tag & 0x20000000 != 0
    }
    pub(crate) fn is_reparse(self) -> bool {
        self.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    pub(crate) fn len(self) -> u64 {
        self.len
    }
    pub(crate) fn mtime(self) -> i64 {
        let ticks =
            i64::from(self.mtime.dwHighDateTime) << 32 | i64::from(self.mtime.dwLowDateTime);
        ticks
            .wrapping_sub(116_444_736_000_000_000)
            .wrapping_mul(100)
    }
    pub(crate) fn permissions(self) -> u32 {
        if self.attributes & FILE_ATTRIBUTE_READONLY != 0 {
            0o444
        } else {
            0o666
        }
    }
    pub(crate) fn mode_type(self) -> &'static str {
        match self.tag {
            _ if !self.is_reparse() => "",
            IO_REPARSE_TAG_SYMLINK => "L",
            0x80000023 => "S", // IO_REPARSE_TAG_AF_UNIX
            0x80000013 => "",  // IO_REPARSE_TAG_DEDUP
            _ => "?",
        }
    }
}

pub(crate) fn symlink_metadata(path: &Path) -> io::Result<Metadata> {
    let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
    with_path(path, "", |wide| {
        bool_result(unsafe {
            GetFileAttributesExW(
                wide,
                GetFileExInfoStandard,
                (&mut data as *mut WIN32_FILE_ATTRIBUTE_DATA).cast(),
            )
        })
    })?;
    let mut tag = 0;
    if data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        let handle = open(path, "", 0, OPEN_EXISTING, NO_FOLLOW)?;
        let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
        bool_result(unsafe {
            GetFileInformationByHandleEx(
                handle.as_raw_handle(),
                FileAttributeTagInfo,
                (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
                size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        })?;
        tag = info.ReparseTag;
    }
    Ok(Metadata {
        attributes: data.dwFileAttributes,
        tag,
        len: u64::from(data.nFileSizeHigh) << 32 | u64::from(data.nFileSizeLow),
        mtime: data.ftLastWriteTime,
    })
}

pub(crate) fn is_file(path: &Path) -> bool {
    symlink_metadata(path).is_ok_and(|meta| {
        if !meta.is_symlink() {
            return meta.is_file();
        }
        open(path, "", 0, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS)
            .and_then(|handle| File::from(handle).metadata())
            .is_ok_and(|target| target.is_file())
    })
}

thread_local! {
    static NAME_BUFFERS: RefCell<Vec<OsString>> = RefCell::default();
    static SURROGATES: RefCell<HashMap<u16, OsString>> = RefCell::default();
}

#[derive(Default)]
pub(crate) struct WindowsName(OsString);

impl WindowsName {
    pub(crate) fn from_wtf8(mut bytes: &[u8]) -> Option<Self> {
        let mut name = Self::default();
        let output = name.buffer();
        loop {
            match std::str::from_utf8(bytes) {
                Ok(text) => {
                    output.push(text);
                    return Some(name);
                }
                Err(error) => {
                    let (valid, rest) = bytes.split_at(error.valid_up_to());
                    output.push(std::str::from_utf8(valid).unwrap());
                    // Go encodes each unpaired UTF-16 surrogate as three WTF-8 bytes.
                    let [0xed, second @ 0xa0..=0xbf, third @ 0x80..=0xbf, remainder @ ..] = rest
                    else {
                        return None;
                    };
                    let surrogate =
                        0xd000 | u16::from(second & 0x3f) << 6 | u16::from(third & 0x3f);
                    push_surrogate(output, surrogate);
                    bytes = remainder;
                }
            }
        }
    }

    pub(crate) fn as_os_str(&self) -> &OsStr {
        &self.0
    }

    fn buffer(&mut self) -> &mut OsString {
        if self.0.capacity() == 0 {
            self.0 = NAME_BUFFERS.with_borrow_mut(Vec::pop).unwrap_or_default();
        }
        self.0.clear();
        &mut self.0
    }
}

impl Drop for WindowsName {
    fn drop(&mut self) {
        if self.0.capacity() != 0 {
            let _ = NAME_BUFFERS.try_with(|buffers| {
                let mut buffers = buffers.borrow_mut();
                if buffers.len() < 128 && self.0.capacity() <= 128 * 1024 {
                    buffers.push(std::mem::take(&mut self.0));
                }
            });
        }
    }
}

fn push_surrogate(output: &mut OsString, surrogate: u16) {
    // Reuse the standard library's native encoding of each surrogate.
    SURROGATES.with_borrow_mut(|names| {
        let name = names
            .entry(surrogate)
            .or_insert_with(|| OsString::from_wide(&[surrogate]));
        output.push(name);
    });
}

fn extend_wide_name(wide: &[u16], output: &mut OsString) {
    let mut buffer = [0; 4];
    for unit in char::decode_utf16(wide.iter().copied()) {
        match unit {
            Ok(character) => output.push(character.encode_utf8(&mut buffer)),
            Err(error) => push_surrogate(output, error.unpaired_surrogate()),
        }
    }
}

pub(crate) struct Directory {
    handle: HANDLE,
    first: bool,
    data: WIN32_FIND_DATAW,
    name: [u8; 780],
    unusual_name: WindowsName,
}

impl Directory {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let mut data = WIN32_FIND_DATAW::default();
        let suffix = if path.as_os_str().as_encoded_bytes().ends_with(b"\\")
            || path.as_os_str().as_encoded_bytes().ends_with(b"/")
        {
            "*"
        } else {
            "\\*"
        };
        let handle = match with_path(path, suffix, |pattern| {
            let handle = unsafe { FindFirstFileW(pattern, &mut data) };
            if handle == INVALID_HANDLE_VALUE {
                Err(io::Error::last_os_error())
            } else {
                Ok(handle)
            }
        }) {
            Ok(handle) => handle,
            Err(error)
                if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32)
                    && symlink_metadata(path)?.is_dir() =>
            {
                INVALID_HANDLE_VALUE
            }
            Err(error) => return Err(error),
        };
        Ok(Self {
            handle,
            first: true,
            data,
            name: [0; 780],
            unusual_name: WindowsName::default(),
        })
    }

    pub(crate) fn next_name(&mut self) -> io::Result<Option<&OsStr>> {
        Ok(self.next_entry()?.map(|(name, _)| name))
    }

    pub(crate) fn next_entry(&mut self) -> io::Result<Option<(&OsStr, Metadata)>> {
        if self.handle == INVALID_HANDLE_VALUE {
            return Ok(None);
        }
        loop {
            if !std::mem::take(&mut self.first)
                && unsafe { FindNextFileW(self.handle, &mut self.data) } == 0
            {
                let error = io::Error::last_os_error();
                return if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                    Ok(None)
                } else {
                    Err(error)
                };
            }
            let wide = self
                .data
                .cFileName
                .split(|&unit| unit == 0)
                .next()
                .unwrap_or_default();
            if matches!(wide, [46] | [46, 46]) {
                continue;
            }
            let name = match utf8_name(wide, &mut self.name) {
                Some(name) => OsStr::new(name),
                None => {
                    extend_wide_name(wide, self.unusual_name.buffer());
                    self.unusual_name.as_os_str()
                }
            };
            return Ok(Some((
                name,
                Metadata {
                    attributes: self.data.dwFileAttributes,
                    tag: self.data.dwReserved0,
                    len: u64::from(self.data.nFileSizeHigh) << 32
                        | u64::from(self.data.nFileSizeLow),
                    mtime: self.data.ftLastWriteTime,
                },
            )));
        }
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        if self.handle != INVALID_HANDLE_VALUE {
            unsafe { FindClose(self.handle) };
        }
    }
}

#[derive(Default)]
pub(crate) struct WalkScratch(PathBuf);

impl WalkScratch {
    pub(crate) fn walk(
        &mut self,
        root: &Path,
        mut visit: impl FnMut(&Path, Metadata) -> io::Result<()>,
    ) -> io::Result<()> {
        fn directory(
            path: &mut PathBuf,
            visit: &mut impl FnMut(&Path, Metadata) -> io::Result<()>,
        ) -> io::Result<()> {
            let mut entries = Directory::open(path)?;
            while let Some((name, meta)) = entries.next_entry()? {
                push_component(path, name);
                if meta.is_dir() {
                    directory(path, visit)?;
                } else {
                    visit(path, meta)?;
                }
                path.pop();
            }
            Ok(())
        }
        self.0.clear();
        self.0.push(root);
        directory(&mut self.0, &mut visit)
    }
}

fn utf8_name<'a>(wide: &[u16], output: &'a mut [u8]) -> Option<&'a str> {
    let mut size = 0;
    for unit in char::decode_utf16(wide.iter().copied()) {
        let unit = unit.ok()?;
        let end = size + unit.len_utf8();
        unit.encode_utf8(output.get_mut(size..end)?);
        size = end;
    }
    std::str::from_utf8(&output[..size]).ok()
}

pub(crate) fn canonical(path: &Path, output: &mut PathBuf) -> io::Result<()> {
    let handle = open(path, "", 0, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS)?;
    WIDE.with_borrow_mut(|WidePaths { resolved, utf8, .. }| {
        let name = wide_result(resolved, |buffer, size| unsafe {
            GetFinalPathNameByHandleW(handle.as_raw_handle(), buffer, size, VOLUME_NAME_DOS)
        })?;
        // Canonical Windows paths usually contain Unicode scalars. Preserve unpaired surrogates verbatim.
        utf8.resize(3 * name.len(), 0);
        output.clear();
        if let Some(name) = utf8_name(name, utf8) {
            output.push(name);
        } else {
            extend_wide_name(name, output.as_mut_os_string());
        }
        Ok(())
    })
}

pub(crate) fn with_link_target<T>(path: &Path, read: impl FnOnce(&Path) -> T) -> io::Result<T> {
    let handle = open(path, "", 0, OPEN_EXISTING, NO_FOLLOW)?;
    let mut raw = [0u16; 8192];
    let mut written = 0;
    bool_result(unsafe {
        DeviceIoControl(
            handle.as_raw_handle(),
            FSCTL_GET_REPARSE_POINT,
            ptr::null(),
            0,
            raw.as_mut_ptr().cast(),
            size_of_val(&raw) as u32,
            &mut written,
            ptr::null_mut(),
        )
    })?;
    let data = &raw[..written as usize / 2];
    // The flags and substitute name are available for relative symbolic links.
    if let [tag_lo, tag_hi, len, _, offset, size, _, _, flags, _, payload @ ..] = data {
        let tag = u32::from(*tag_lo) | (u32::from(*tag_hi) << 16);
        if tag == IO_REPARSE_TAG_SYMLINK && flags & 1 != 0 {
            let offset = usize::from(*offset);
            let size = usize::from(*size);
            if (offset | size) & 1 != 0 || offset + size + 12 > usize::from(*len) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let target = payload
                .get(offset / 2..(offset + size) / 2)
                .ok_or(io::ErrorKind::InvalidData)?;
            let mut buffer = [0; 3 * 8192];
            if let Some(name) = utf8_name(target, &mut buffer) {
                return Ok(read(Path::new(name)));
            }
            let mut name = WindowsName::default();
            extend_wide_name(target, name.buffer());
            return Ok(read(Path::new(name.as_os_str())));
        }
    }
    // std normalizes absolute NT and UNC link targets before exposing their bytes.
    fs::read_link(path).map(|target| read(&target))
}
