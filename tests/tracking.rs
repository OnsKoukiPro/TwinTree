use std::{fs, path::Path};
use tempfile::TempDir;
use twintree::{Store, scan};

fn setup() -> (TempDir, Store) {
    let directory = TempDir::new().unwrap();
    fs::create_dir(directory.path().join("local")).unwrap();
    fs::create_dir(directory.path().join("remote")).unwrap();
    let store = Store::initialize(
        &directory.path().join("state.db"),
        &directory.path().join("local"),
        &directory.path().join("remote"),
    )
    .unwrap();
    (directory, store)
}

#[test]
fn detects_content_changes_and_deletions_across_restart() {
    let (directory, mut store) = setup();
    let file = directory.path().join("local/hello.txt");
    fs::write(&file, b"one").unwrap();
    store.record_scan().unwrap();
    assert_eq!(store.changes().unwrap()[0].kind, "added");
    drop(store);
    let mut store = Store::open(&directory.path().join("state.db")).unwrap();
    fs::write(&file, b"two").unwrap();
    store.record_scan().unwrap();
    assert_eq!(store.changes().unwrap()[0].kind, "modified");
    store.record_scan().unwrap();
    assert!(store.changes().unwrap().is_empty());
    fs::remove_file(file).unwrap();
    store.record_scan().unwrap();
    assert_eq!(store.changes().unwrap()[0].kind, "deleted");
}

#[test]
fn incomplete_scan_preserves_both_previous_snapshots() {
    let (directory, mut store) = setup();
    fs::write(directory.path().join("local/a"), b"safe").unwrap();
    store.record_scan().unwrap();
    fs::remove_file(directory.path().join("local/a")).unwrap();
    fs::remove_dir(directory.path().join("remote")).unwrap();
    assert!(store.record_scan().is_err());
    let changes = store.changes().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].kind, "added");
}

#[test]
fn records_directories_empty_files_and_unicode() {
    let directory = TempDir::new().unwrap();
    fs::create_dir(directory.path().join("folder")).unwrap();
    fs::write(directory.path().join("folder/é文.txt"), []).unwrap();
    let entries = scan(directory.path()).unwrap();
    assert!(entries[Path::new("folder")].directory);
    assert_eq!(entries[Path::new("folder/é文.txt")].size, 0);
}

#[test]
fn rejects_overlap_and_database_inside_root() {
    let directory = TempDir::new().unwrap();
    fs::create_dir(directory.path().join("nested")).unwrap();
    assert!(
        Store::initialize(
            &directory.path().join("state.db"),
            directory.path(),
            &directory.path().join("nested")
        )
        .is_err()
    );
    let (other, store) = setup();
    drop(store);
    assert!(
        Store::initialize(
            &other.path().join("local/state.db"),
            &other.path().join("local"),
            &other.path().join("remote")
        )
        .is_err()
    );
}

#[test]
fn refuses_second_process_and_existing_initialization() {
    let (directory, store) = setup();
    assert!(Store::open(&directory.path().join("state.db")).is_err());
    assert!(
        Store::initialize(
            &directory.path().join("state.db"),
            &directory.path().join("local"),
            &directory.path().join("remote")
        )
        .is_err()
    );
    drop(store);
    assert!(Store::open(&directory.path().join("state.db")).is_ok());
}

#[cfg(unix)]
#[test]
fn rejects_links_and_roundtrips_non_utf8_names() {
    use std::{
        ffi::OsString,
        os::unix::{ffi::OsStringExt, fs::symlink},
    };
    let (directory, mut store) = setup();
    let name = OsString::from_vec(vec![0xff]);
    fs::write(directory.path().join("local").join(&name), b"content").unwrap();
    store.record_scan().unwrap();
    assert_eq!(store.changes().unwrap()[0].path.as_os_str(), name);
    symlink(
        directory.path().join("remote"),
        directory.path().join("local/link"),
    )
    .unwrap();
    assert!(store.record_scan().is_err());
}
