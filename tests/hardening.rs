#[cfg(windows)]
use anyhow::Result;
use std::{fs, path::Path};
use tempfile::TempDir;
use twintree::{
    Store,
    scanner::{ScanPoint, scan_into},
};

fn setup() -> (TempDir, Store) {
    let temp = TempDir::new().unwrap();
    for side in ["local", "remote"] {
        fs::create_dir(temp.path().join(side)).unwrap();
        fs::create_dir(temp.path().join(side).join("folder")).unwrap();
        fs::write(temp.path().join(side).join("folder/file"), b"original").unwrap();
    }
    let store = Store::initialize(
        &temp.path().join("state.db"),
        &temp.path().join("local"),
        &temp.path().join("remote"),
    )
    .unwrap();
    (temp, store)
}

#[test]
fn deterministic_failures_at_every_boundary_keep_both_observations() {
    for side in ["local", "remote"] {
        for point in [
            ScanPoint::BeforeDirectoryRead,
            ScanPoint::BeforeOpen,
            ScanPoint::AfterOpen,
            ScanPoint::AfterReadChunk,
            ScanPoint::AfterRead,
            ScanPoint::BeforeDirectoryValidation,
        ] {
            let (_temp, mut store) = setup();
            store.record_scan().unwrap();
            store.record_scan().unwrap();
            let mut injected = false;
            assert!(
                store
                    .record_scan_with_hook(|s, p, _| {
                        if s == side && p == point {
                            injected = true;
                            return Err(
                                std::io::Error::from(std::io::ErrorKind::PermissionDenied).into()
                            );
                        }
                        Ok(())
                    })
                    .is_err()
            );
            assert!(injected);
            assert!(store.changes().unwrap().is_empty());
            store.record_scan().unwrap();
            assert!(store.changes().unwrap().is_empty());
        }
    }
}

#[test]
fn replacing_same_length_file_after_open_is_rejected() {
    let (temp, mut store) = setup();
    store.record_scan().unwrap();
    store.record_scan().unwrap();
    let mut injected = false;
    let result = store.record_scan_with_hook(|side, point, path| {
        if side == "local" && point == ScanPoint::AfterOpen && path == Path::new("folder/file") {
            let file = temp.path().join("local/folder/file");
            let modified = fs::metadata(&file)?.modified()?;
            fs::rename(&file, temp.path().join("displaced"))?;
            fs::write(&file, b"original")?;
            fs::OpenOptions::new()
                .write(true)
                .open(&file)?
                .set_times(fs::FileTimes::new().set_modified(modified))?;
            injected = true;
        }
        Ok(())
    });
    assert!(injected && result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("File changed during scan")
    );
    assert!(store.changes().unwrap().is_empty());
}

#[test]
fn mutation_after_hash_is_rejected() {
    let (temp, mut store) = setup();
    store.record_scan().unwrap();
    store.record_scan().unwrap();
    let mut injected = false;
    let result = store.record_scan_with_hook(|side, point, path| {
        if side == "remote" && point == ScanPoint::AfterRead && path == Path::new("folder/file") {
            fs::write(temp.path().join("remote/folder/file"), b"modified")?;
            injected = true;
        }
        Ok(())
    });
    assert!(injected, "file mutation hook was not reached");
    let error = result.expect_err("scan accepted a file mutation after hashing");
    assert!(
        error.to_string().contains("File changed during scan"),
        "{error:#}"
    );
    assert!(store.changes().unwrap().is_empty());
}

#[test]
fn directory_replacement_is_rejected_or_prevented() {
    let (temp, mut store) = setup();
    store.record_scan().unwrap();
    store.record_scan().unwrap();
    let folder = temp.path().join("remote/folder");
    let displaced = temp.path().join("old-folder");
    let mut attempted = false;
    let result = store.record_scan_with_hook(|side, point, path| {
        if side == "remote"
            && point == ScanPoint::BeforeDirectoryValidation
            && path == Path::new("folder")
        {
            attempted = true;
            fs::rename(&folder, &displaced)?;
            fs::create_dir(&folder)?;
        }
        Ok(())
    });
    assert!(attempted, "directory mutation hook was not reached");
    let error = result.expect_err("directory replacement must fail or abort the scan");
    #[cfg(unix)]
    assert!(error.to_string().contains("Directory"), "{error:#}");
    #[cfg(windows)]
    {
        // cap-std opens directories without FILE_SHARE_DELETE on Windows.
        // The OS prevents the rename while the traversal holds that directory open.
        let io_error = error.downcast_ref::<std::io::Error>().unwrap();
        assert_eq!(
            io_error.raw_os_error(),
            Some(windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32),
            "{error:#}"
        );
        assert!(!displaced.exists());
        assert_eq!(fs::read(folder.join("file")).unwrap(), b"original");
        // Traversal must release its handles even when the hook fails.
        fs::rename(&folder, &displaced).unwrap();
        fs::rename(&displaced, &folder).unwrap();
    }
    assert!(store.changes().unwrap().is_empty());
}

#[test]
fn truncation_during_hashing_is_rejected() {
    let (temp, mut store) = setup();
    let path = temp.path().join("local/folder/file");
    fs::write(&path, vec![1; 128 * 1024]).unwrap();
    store.record_scan().unwrap();
    store.record_scan().unwrap();
    let mut injected = false;
    assert!(
        store
            .record_scan_with_hook(|side, point, relative| {
                if !injected
                    && side == "local"
                    && point == ScanPoint::AfterReadChunk
                    && relative == Path::new("folder/file")
                {
                    fs::OpenOptions::new().write(true).open(&path)?.set_len(0)?;
                    injected = true;
                }
                Ok(())
            })
            .is_err()
    );
    assert!(injected);
    assert!(store.changes().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn swapped_symlink_and_fifo_never_get_followed_or_block() {
    use std::os::unix::fs::symlink;
    for fifo in [false, true] {
        let (temp, mut store) = setup();
        let mut injected = false;
        let result = store.record_scan_with_hook(|side, point, path| {
            if side == "local" && point == ScanPoint::BeforeOpen && path == Path::new("folder/file")
            {
                let file = temp.path().join("local/folder/file");
                fs::remove_file(&file)?;
                if fifo {
                    use std::os::unix::ffi::OsStrExt;
                    let name = std::ffi::CString::new(file.as_os_str().as_bytes())?;
                    // SAFETY: name is a valid, NUL-terminated pathname.
                    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
                } else {
                    symlink(temp.path().join("remote/folder/file"), &file)?;
                }
                injected = true;
            }
            Ok(())
        });
        assert!(injected && result.is_err());
        assert_eq!(
            fs::read(temp.path().join("remote/folder/file")).unwrap(),
            b"original"
        );
    }
}

#[test]
fn sink_failure_aborts_traversal() {
    let (temp, _store) = setup();
    let result = scan_into(
        &temp.path().join("local"),
        |_, _| anyhow::bail!("disk full"),
        |_, _| Ok(()),
    );
    assert!(result.unwrap_err().to_string().contains("disk full"));
}

#[test]
fn replaced_root_after_restart_cannot_fabricate_deletions() {
    let (temp, mut store) = setup();
    store.record_scan().unwrap();
    store.record_scan().unwrap();
    drop(store);
    fs::rename(temp.path().join("remote"), temp.path().join("old-remote")).unwrap();
    fs::create_dir(temp.path().join("remote")).unwrap();
    let mut store = Store::open(&temp.path().join("state.db")).unwrap();
    assert!(
        store
            .record_scan()
            .unwrap_err()
            .to_string()
            .contains("Root identity changed")
    );
    assert!(store.changes().unwrap().is_empty());
}

#[test]
fn wide_tree_streams_to_sqlite_and_matches_memory_scan() {
    let (temp, mut store) = setup();
    for index in 0u32..2000 {
        fs::write(
            temp.path().join("local").join(format!("file-{index:04}")),
            index.to_le_bytes(),
        )
        .unwrap();
    }
    let expected = twintree::scan(&temp.path().join("local")).unwrap();
    assert_eq!(store.record_scan().unwrap(), (expected.len(), 2));
    let changes = store.changes().unwrap();
    assert_eq!(
        changes.iter().filter(|c| c.side == "local").count(),
        expected.len()
    );
    store.record_scan().unwrap();
    assert!(store.changes().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn inaccessible_directory_is_an_error() {
    use std::os::unix::{fs::PermissionsExt, process::CommandExt};
    if let Some(root) = std::env::var_os("TWINTREE_DENIED_ROOT") {
        let mut reached_denied = false;
        let result = scan_into(
            Path::new(&root),
            |_, _| Ok(()),
            |point, path| {
                if point == ScanPoint::BeforeOpen && path == Path::new("denied") {
                    reached_denied = true;
                }
                Ok(())
            },
        );
        assert!(reached_denied && result.is_err());
        return;
    }
    let temp = TempDir::new().unwrap();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let denied = temp.path().join("denied");
    fs::create_dir(&denied).unwrap();
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o0)).unwrap();
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "inaccessible_directory_is_an_error"])
        .env("TWINTREE_DENIED_ROOT", temp.path());
    // Root bypasses mode bits. Run the assertion as nobody instead.
    // SAFETY: geteuid has no arguments or pointer preconditions.
    if unsafe { libc::geteuid() } == 0 {
        command.gid(65534).uid(65534);
    }
    let result = command.status();
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(result.unwrap().success());
}

#[cfg(windows)]
#[test]
fn inaccessible_directory_is_an_error() -> Result<()> {
    use std::process::Command;
    let temp = TempDir::new()?;
    let denied = temp.path().join("denied");
    fs::create_dir(&denied)?;
    let who = Command::new("whoami")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()?;
    anyhow::ensure!(who.status.success(), "whoami failed");
    let user = String::from_utf8(who.stdout)?;
    let sid = user
        .trim()
        .rsplit(',')
        .next()
        .unwrap()
        .trim_matches('"')
        .to_string();
    struct Restore {
        path: std::path::PathBuf,
        sid: String,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = Command::new("icacls")
                .arg(&self.path)
                .arg("/remove:d")
                .arg(format!("*{}", self.sid))
                .output();
        }
    }
    let restore = Restore {
        path: denied.clone(),
        sid: sid.clone(),
    };
    let result = Command::new("icacls")
        .arg(&denied)
        .arg("/deny")
        .arg(format!("*{sid}:(RD)"))
        .output()?;
    anyhow::ensure!(result.status.success(), "icacls failed: {:?}", result);
    assert!(twintree::scan(temp.path()).is_err());
    drop(restore);
    assert!(twintree::scan(temp.path()).is_ok());
    Ok(())
}
