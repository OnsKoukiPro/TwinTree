//! Handle-relative, streaming traversal. This is not an atomic filesystem snapshot.
use crate::Entry;
use anyhow::{Context, Result, ensure};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions, ReadDir};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

/// Deterministic fault points. Hooks run synchronously, without sleeps or races.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScanPoint {
    BeforeDirectoryRead,
    BeforeOpen,
    AfterOpen,
    AfterReadChunk,
    AfterRead,
    BeforeDirectoryValidation,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Stamp {
    identity: Identity,
    length: u64,
    modified: std::time::SystemTime,
    directory: bool,
    #[cfg(unix)]
    changed: (i64, i64),
}

#[cfg(unix)]
type Identity = (u64, u64);
#[cfg(windows)]
type Identity = (u64, [u8; 16]);

pub(crate) fn stamp(file: &fs::File) -> Result<Stamp> {
    let metadata = file.metadata()?;
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino())
    };
    #[cfg(windows)]
    let identity = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
        };
        let mut info = std::mem::MaybeUninit::<FILE_ID_INFO>::uninit();
        // SAFETY: the handle is live and the buffer has the API's exact type and size.
        let success = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                info.as_mut_ptr().cast(),
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            )
        };
        if success == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        // SAFETY: successful API calls initialize the complete structure.
        let info = unsafe { info.assume_init() };
        (info.VolumeSerialNumber, info.FileId.Identifier)
    };
    Ok(Stamp {
        identity,
        length: metadata.len(),
        modified: metadata.modified()?,
        directory: metadata.is_dir(),
        #[cfg(unix)]
        changed: {
            use std::os::unix::fs::MetadataExt;
            (metadata.ctime(), metadata.ctime_nsec())
        },
    })
}

fn dir_stamp(dir: &Dir) -> Result<Stamp> {
    stamp(&dir.try_clone()?.into_std_file())
}

fn identity_bytes(identity: &Identity) -> Vec<u8> {
    let mut bytes = identity.0.to_le_bytes().to_vec();
    #[cfg(unix)]
    bytes.extend_from_slice(&identity.1.to_le_bytes());
    #[cfg(windows)]
    bytes.extend_from_slice(&identity.1);
    bytes
}

pub(crate) fn open_root(root: &Path) -> Result<(Dir, PathBuf, Dir)> {
    let absolute = std::path::absolute(root)?;
    ensure!(
        absolute.file_name().is_some() || absolute.parent().is_none(),
        "Root path must end in a normal component or be a filesystem root"
    );
    let parent_path = absolute.parent().unwrap_or(&absolute);
    let name = PathBuf::from(absolute.file_name().unwrap_or(std::ffi::OsStr::new(".")));
    let parent = Dir::open_ambient_dir(parent_path, cap_std::ambient_authority())?;
    ensure!(check_type(&parent, &name)?, "Root must be a directory");
    let root_dir = parent.open_dir_nofollow(&name)?;
    Ok((parent, name, root_dir))
}

pub(crate) fn root_identity(root: &Path) -> Result<Vec<u8>> {
    let (_, _, dir) = open_root(root)?;
    Ok(identity_bytes(&dir_stamp(&dir)?.identity))
}

pub(crate) fn open_file(dir: &Dir, name: &Path) -> Result<fs::File> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        // A replacement FIFO must not block the scanner before type validation.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = dir.open_with(name, &options)?.into_std();
    ensure!(
        file.metadata()?.is_file(),
        "Not a regular file: {}",
        name.display()
    );
    Ok(file)
}

fn check_type(dir: &Dir, name: &Path) -> Result<bool> {
    let metadata = dir.symlink_metadata(name)?;
    #[cfg(windows)]
    let linked = {
        use cap_std::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let linked = metadata.file_type().is_symlink();
    ensure!(
        !linked,
        "Links and reparse points are unsupported: {}",
        name.display()
    );
    ensure!(
        metadata.is_dir() || metadata.is_file(),
        "Special files are unsupported: {}",
        name.display()
    );
    Ok(metadata.is_dir())
}

struct Frame {
    dir: Dir,
    entries: ReadDir,
    before: Stamp,
    path: PathBuf,
}

fn frame(
    dir: Dir,
    path: PathBuf,
    hook: &mut impl FnMut(ScanPoint, &Path) -> Result<()>,
) -> Result<Frame> {
    let before = dir_stamp(&dir)?;
    hook(ScanPoint::BeforeDirectoryRead, &path)?;
    let entries = dir
        .entries()
        .with_context(|| format!("Reading {}", path.display()))?;
    Ok(Frame {
        dir,
        entries,
        before,
        path,
    })
}

/// Sends entries to a sink as they are observed. A sink must discard all entries on failure.
/// Memory and open handles scale with directory depth, not total entry count.
/// The root's parent path is resolved once using ambient authority; descendants use handles.
pub fn scan_into(
    root: &Path,
    emit: impl FnMut(&Path, &Entry) -> Result<()>,
    hook: impl FnMut(ScanPoint, &Path) -> Result<()>,
) -> Result<usize> {
    scan_with_identity(root, None, emit, hook)
}

pub(crate) fn scan_with_identity(
    root: &Path,
    expected_identity: Option<&[u8]>,
    mut emit: impl FnMut(&Path, &Entry) -> Result<()>,
    mut hook: impl FnMut(ScanPoint, &Path) -> Result<()>,
) -> Result<usize> {
    let (parent, root_name, root_dir) = open_root(root)?;
    let name = root_name.as_path();
    if let Some(expected) = expected_identity {
        ensure!(
            identity_bytes(&dir_stamp(&root_dir)?.identity) == expected,
            "Root identity changed: {}",
            root.display()
        );
    }
    let mut stack = vec![frame(root_dir, PathBuf::new(), &mut hook)?];
    let mut count = 0;
    while let Some(current) = stack.last_mut() {
        if let Some(item) = current.entries.next() {
            let name = PathBuf::from(item?.file_name());
            let path = current.path.join(&name);
            let directory = check_type(&current.dir, &name)?;
            hook(ScanPoint::BeforeOpen, &path)?;
            if directory {
                let child = current.dir.open_dir_nofollow(&name)?;
                hook(ScanPoint::AfterOpen, &path)?;
                ensure!(check_type(&current.dir, &name)?, "Directory changed type");
                let named = current.dir.open_dir_nofollow(&name)?;
                ensure!(
                    dir_stamp(&child)? == dir_stamp(&named)?,
                    "Directory identity changed"
                );
                emit(
                    &path,
                    &Entry {
                        directory: true,
                        size: 0,
                        hash: vec![],
                    },
                )?;
                count += 1;
                stack.push(frame(child, path, &mut hook)?);
            } else {
                let mut file = open_file(&current.dir, &name)?;
                let before = stamp(&file)?;
                hook(ScanPoint::AfterOpen, &path)?;
                let mut hasher = blake3::Hasher::new();
                let mut buffer = [0; 64 * 1024];
                let mut bytes = 0u64;
                loop {
                    let read = file.read(&mut buffer)?;
                    if read == 0 {
                        break;
                    }
                    bytes += read as u64;
                    ensure!(
                        bytes <= before.length,
                        "File grew during scan: {}",
                        path.display()
                    );
                    hasher.update(&buffer[..read]);
                    hook(ScanPoint::AfterReadChunk, &path)?;
                }
                hook(ScanPoint::AfterRead, &path)?;
                ensure!(!check_type(&current.dir, &name)?, "File changed type");
                let named = open_file(&current.dir, &name)?;
                ensure!(
                    bytes == before.length && before == stamp(&file)? && before == stamp(&named)?,
                    "File changed during scan: {}",
                    path.display()
                );
                emit(
                    &path,
                    &Entry {
                        directory: false,
                        size: bytes,
                        hash: hasher.finalize().as_bytes().to_vec(),
                    },
                )?;
                count += 1;
            }
        } else {
            let done = stack.pop().expect("nonempty traversal stack");
            hook(ScanPoint::BeforeDirectoryValidation, &done.path)?;
            ensure!(
                done.before == dir_stamp(&done.dir)?,
                "Directory changed during scan: {}",
                done.path.display()
            );
            let (owner, name) = if let Some(owner) = stack.last() {
                (
                    &owner.dir,
                    Path::new(done.path.file_name().expect("child name")),
                )
            } else {
                (&parent, name)
            };
            ensure!(check_type(owner, name)?, "Directory changed type");
            let named = owner.open_dir_nofollow(name)?;
            ensure!(
                done.before == dir_stamp(&named)?,
                "Directory identity changed: {}",
                done.path.display()
            );
        }
    }
    Ok(count)
}
