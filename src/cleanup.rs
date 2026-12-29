//! Explicit, recoverable staging-link cleanup after baseline commit.
//! A private directory isolates the unlink from changes to the public staging name.
//! Other processes running as the same user must not modify this reserved directory.
use crate::{
    Store, decode, encode,
    executor::{file_identity, sync_directory},
    scanner,
};
use anyhow::{Context, Result, ensure};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

pub(crate) fn migrate(connection: &mut Connection) -> Result<()> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version == 7 {
        return Ok(());
    }
    if version == 6 {
        let tx = connection.transaction()?;
        tx.execute_batch(
            "CREATE TABLE execution_directories (
            plan INTEGER NOT NULL REFERENCES executions(plan), path BLOB NOT NULL,
            identity BLOB, PRIMARY KEY(plan,path)); PRAGMA user_version=7;",
        )?;
        tx.commit()?;
        return Ok(());
    }
    if version == 5 {
        let tx = connection.transaction()?;
        tx.execute_batch("ALTER TABLE executions ADD COLUMN destination TEXT NOT NULL DEFAULT 'remote' CHECK(destination IN ('local','remote')); PRAGMA user_version=6;")?;
        tx.commit()?;
        return migrate(connection);
    }
    ensure!(version == 4, "Unsupported cleanup database version");
    let tx = connection.transaction()?;
    tx.execute_batch(
        "CREATE TABLE cleanups (
        plan INTEGER PRIMARY KEY REFERENCES executions(plan),
        directory BLOB NOT NULL UNIQUE, identity BLOB,
        state TEXT NOT NULL CHECK(state IN ('intent','ready','deleting','done')));
        PRAGMA user_version=5;",
    )?;
    tx.commit()?;
    migrate(connection)
}

/// Fault boundaries cover directory ownership, quarantine, unlink, and completion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CleanupPoint {
    Intent,
    UnclaimedDirectory,
    DirectoryReady,
    BeforeMove,
    Moved,
    Deleting,
    BeforeUnlink,
    Unlinked,
    DirectoryFlushed,
    Done,
}

impl Store {
    pub fn cleanup_state(&self, plan: i64) -> Result<String> {
        self.connection
            .query_row("SELECT state FROM cleanups WHERE plan=?1", [plan], |r| {
                r.get(0)
            })
            .context("Cleanup does not exist")
    }

    /// Remove only the staging link of a completed execution. Empty private
    /// directories remain journaled; this avoids a pathname-based rmdir race.
    pub fn cleanup_execution(&mut self, plan: i64) -> Result<()> {
        self.cleanup_execution_with_hook(plan, |_| Ok(()))
    }

    pub fn cleanup_execution_with_hook(
        &mut self,
        plan: i64,
        mut hook: impl FnMut(CleanupPoint) -> Result<()>,
    ) -> Result<()> {
        ensure!(
            cfg!(unix),
            "Cleanup currently requires Unix directory durability"
        );
        let (stage, stage_identity, execution): (Vec<u8>, Option<Vec<u8>>, String) = self
            .connection
            .query_row(
                "SELECT stage,identity,state FROM executions WHERE plan=?1",
                [plan],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .context("Execution does not exist")?;
        ensure!(execution == "done", "Complete execution before cleanup");
        let stage = decode(stage)?;
        ensure!(
            stage.components().count() == 1 && stage.file_name().is_some(),
            "Invalid staging path"
        );
        let stage_identity = stage_identity.context("Missing staging identity")?;
        let directory = std::path::PathBuf::from(format!(".twintree-cleanup-{plan}"));
        let side = self.execution_destination(plan)?;
        let (local, remote) = self.roots()?;
        let root_path = if side == "local" { local } else { remote };
        let (_, _, root) = scanner::open_root(&root_path)?;
        let root_identity: Vec<u8> = self.connection.query_row(
            "SELECT identity FROM roots WHERE side=?1",
            [&side],
            |r| r.get(0),
        )?;
        check_root(&root_path, &root, &root_identity)?;
        let exists: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM cleanups WHERE plan=?1)",
            [plan],
            |r| r.get(0),
        )?;
        if !exists {
            self.connection.execute(
                "INSERT INTO cleanups VALUES (?1,?2,NULL,'intent')",
                params![plan, encode(&directory)],
            )?;
            hook(CleanupPoint::Intent)?;
        }
        let (stored, identity, mut state): (Vec<u8>, Option<Vec<u8>>, String) =
            self.connection.query_row(
                "SELECT directory,identity,state FROM cleanups WHERE plan=?1",
                [plan],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
        ensure!(decode(stored)? == directory, "Cleanup directory mismatch");
        if state == "done" {
            return Ok(());
        }
        let private = if let Some(ref identity) = identity {
            open_private(&root, &directory, identity)?
        } else {
            create_private(&root, &directory)?;
            sync_directory(&root)?;
            hook(CleanupPoint::UnclaimedDirectory)?;
            let private = root.open_dir_nofollow(&directory)?;
            check_permissions(&private)?;
            let identity = file_identity(&private.try_clone()?.into_std_file())?;
            self.connection.execute(
                "UPDATE cleanups SET identity=?1,state='ready' WHERE plan=?2",
                params![identity, plan],
            )?;
            state = "ready".into();
            private
        };
        let identity = file_identity(&private.try_clone()?.into_std_file())?;
        hook(CleanupPoint::DirectoryReady)?;
        check_root(&root_path, &root, &root_identity)?;
        open_private(&root, &directory, &identity)?;
        check_contents(&private, &stage_identity)?;
        if state == "ready" {
            if !has_name(&private, Path::new("stage"))? {
                hook(CleanupPoint::BeforeMove)?;
                check_root(&root_path, &root, &root_identity)?;
                open_private(&root, &directory, &identity)?;
                check_contents(&private, &stage_identity)?;
                let file = scanner::open_file(&root, &stage)?;
                ensure!(
                    file_identity(&file)? == stage_identity,
                    "Staging artifact was replaced; preserved"
                );
                // The private directory must have no other writers. Rename can capture
                // an external staging-name replacement; verify it before any unlink.
                root.rename(&stage, &private, "stage")?;
                hook(CleanupPoint::Moved)?;
            }
            check_contents(&private, &stage_identity)?;
            ensure!(
                has_name(&private, Path::new("stage"))?,
                "Quarantined staging link disappeared"
            );
            ensure!(
                !has_name(&root, &stage)?,
                "Staging name reappeared; preserve both artifacts"
            );
            // Persist both sides of the rename before recording permission to unlink.
            sync_directory(&private)?;
            sync_directory(&root)?;
            self.connection
                .execute("UPDATE cleanups SET state='deleting' WHERE plan=?1", [plan])?;
            hook(CleanupPoint::Deleting)?;
        }
        hook(CleanupPoint::BeforeUnlink)?;
        check_root(&root_path, &root, &root_identity)?;
        open_private(&root, &directory, &identity)?;
        check_contents(&private, &stage_identity)?;
        if has_name(&private, Path::new("stage"))? {
            // This pathname is inside the verified mode-0700 directory. Same-user
            // writers can bypass that isolation and are outside the cleanup contract.
            private.remove_file("stage")?;
        }
        hook(CleanupPoint::Unlinked)?;
        sync_directory(&private)?;
        sync_directory(&root)?;
        hook(CleanupPoint::DirectoryFlushed)?;
        check_root(&root_path, &root, &root_identity)?;
        open_private(&root, &directory, &identity)?;
        check_contents(&private, &stage_identity)?;
        ensure!(
            !has_name(&private, Path::new("stage"))?,
            "Artifact reappeared during cleanup"
        );
        self.connection
            .execute("UPDATE cleanups SET state='done' WHERE plan=?1", [plan])?;
        hook(CleanupPoint::Done)?;
        Ok(())
    }
}

fn check_root(path: &Path, root: &Dir, identity: &[u8]) -> Result<()> {
    ensure!(
        scanner::root_identity(path)? == identity
            && file_identity(&root.try_clone()?.into_std_file())? == identity,
        "Cleanup root was replaced"
    );
    Ok(())
}

fn open_private(root: &Dir, path: &Path, identity: &[u8]) -> Result<Dir> {
    let dir = root.open_dir_nofollow(path)?;
    ensure!(
        file_identity(&dir.try_clone()?.into_std_file())? == identity,
        "Cleanup directory was replaced"
    );
    check_permissions(&dir)?;
    Ok(dir)
}

#[cfg(unix)]
fn create_private(root: &Dir, path: &Path) -> Result<()> {
    use cap_std::fs::DirBuilderExt;
    let mut builder = cap_std::fs::DirBuilder::new();
    builder.mode(0o700);
    root.create_dir_with(path, &builder)
        .context("Cleanup directory exists or cannot be created; preserve it")?;
    Ok(())
}
#[cfg(not(unix))]
fn create_private(_: &Dir, _: &Path) -> Result<()> {
    anyhow::bail!("Unix cleanup required")
}

#[cfg(unix)]
fn check_permissions(dir: &Dir) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let metadata = dir.try_clone()?.into_std_file().metadata()?;
    // SAFETY: geteuid has no preconditions and does not access caller memory.
    let owner = unsafe { libc::geteuid() };
    ensure!(
        metadata.uid() == owner && metadata.mode() & 0o777 == 0o700,
        "Cleanup directory must be owned by this user with mode 0700"
    );
    Ok(())
}
#[cfg(not(unix))]
fn check_permissions(_: &Dir) -> Result<()> {
    anyhow::bail!("Unix cleanup required")
}

fn has_name(dir: &Dir, path: &Path) -> Result<bool> {
    match dir.symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn check_contents(private: &Dir, identity: &[u8]) -> Result<()> {
    for item in private.entries()? {
        let item = item?;
        ensure!(
            item.file_name() == "stage",
            "Unexpected cleanup entry; preserved"
        );
        let file = scanner::open_file(private, Path::new("stage"))?;
        ensure!(
            file_identity(&file)? == identity,
            "Quarantined artifact was replaced; preserved"
        );
    }
    Ok(())
}

/// Exclude only verified directories and their one owned artifact. Never hide
/// unclaimed directories, unexpected children, links, or identity replacements.
pub(crate) fn is_artifact(
    connection: &Connection,
    root: &Path,
    side: &str,
    path: &Path,
) -> Result<bool> {
    let Some(first) = path.components().next() else {
        return Ok(false);
    };
    let name = Path::new(first.as_os_str());
    let row: Option<(Option<Vec<u8>>, Vec<u8>, String)> = connection.query_row(
        "SELECT c.identity,e.identity,c.state FROM cleanups c JOIN executions e ON e.plan=c.plan
         WHERE c.directory=?1 AND e.destination=?2", params![encode(name), side], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let Some((identity, stage_identity, state)) = row else {
        return Ok(false);
    };
    let identity = identity.context("Unclaimed cleanup directory requires inspection")?;
    let (_, _, dir) = scanner::open_root(root)?;
    let private = open_private(&dir, name, &identity)?;
    check_contents(&private, &stage_identity)?;
    if path != name {
        ensure!(
            state != "done" && path == name.join("stage"),
            "Unexpected cleanup artifact; preserved"
        );
        let file = scanner::open_file(&private, Path::new("stage"))?;
        ensure!(
            file_identity(&file)? == stage_identity,
            "Cleanup artifact was replaced"
        );
    }
    Ok(true)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::executor::ExecutePoint;
    use std::{
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt},
        process::Command,
    };
    use tempfile::TempDir;

    const POINTS: &[CleanupPoint] = &[
        CleanupPoint::Intent,
        CleanupPoint::DirectoryReady,
        CleanupPoint::BeforeMove,
        CleanupPoint::Moved,
        CleanupPoint::Deleting,
        CleanupPoint::BeforeUnlink,
        CleanupPoint::Unlinked,
        CleanupPoint::DirectoryFlushed,
        CleanupPoint::Done,
    ];

    fn fixture() -> Result<(TempDir, Store, i64)> {
        fixture_direction(false)
    }

    fn fixture_direction(download: bool) -> Result<(TempDir, Store, i64)> {
        let dir = TempDir::new()?;
        fs::create_dir(dir.path().join("local"))?;
        fs::create_dir(dir.path().join("remote"))?;
        fs::write(
            dir.path().join(if download {
                "remote/file"
            } else {
                "local/file"
            }),
            b"owned contents",
        )?;
        let mut store = Store::initialize(
            &dir.path().join("state.db"),
            &dir.path().join("local"),
            &dir.path().join("remote"),
        )?;
        store.record_scan()?;
        let plan = store.save_plan()?.id;
        store.execute_new_file(plan)?;
        Ok((dir, store, plan))
    }

    fn completed(dir: &TempDir, store: &mut Store, plan: i64) -> Result<()> {
        let destination = dir.path().join(store.execution_destination(plan)?);
        assert_eq!(store.cleanup_state(plan)?, "done");
        assert_eq!(store.execution_state(plan)?, "done");
        assert!(!destination.join(".twintree-stage-1-0").exists());
        let private = destination.join(".twintree-cleanup-1");
        assert_eq!(fs::read_dir(&private)?.count(), 0);
        assert_eq!(fs::metadata(private)?.mode() & 0o777, 0o700);
        assert_eq!(fs::read(destination.join("file"))?, b"owned contents");
        assert_eq!(fs::metadata(destination.join("file"))?.nlink(), 1);
        store.cleanup_execution(plan)?;
        store.execute_new_file(plan)?;
        assert_eq!(store.record_scan()?, (1, 1));
        let saved = store.save_plan()?;
        store.validate_plan(saved.id)?;
        Ok(())
    }

    #[test]
    fn errors_at_each_boundary_resume() -> Result<()> {
        for (download, target) in [false, true]
            .into_iter()
            .flat_map(|d| POINTS.iter().map(move |p| (d, p)))
        {
            let (dir, mut store, plan) = fixture_direction(download)?;
            let mut hit = false;
            assert!(
                store
                    .cleanup_execution_with_hook(plan, |point| {
                        if point == *target {
                            hit = true;
                            anyhow::bail!("Injected interruption");
                        }
                        Ok(())
                    })
                    .is_err()
            );
            assert!(hit, "{target:?}");
            drop(store);
            let mut store = Store::open(&dir.path().join("state.db"))?;
            if *target == CleanupPoint::Moved {
                assert_eq!(store.record_scan()?, (1, 1));
            }
            store.cleanup_execution(plan)?;
            completed(&dir, &mut store, plan)?;
        }
        Ok(())
    }

    #[test]
    fn interrupted_cleanup_child() -> Result<()> {
        let Some(database) = std::env::var_os("TWINTREE_CLEANUP_DB") else {
            return Ok(());
        };
        let index: usize = std::env::var("TWINTREE_CLEANUP_POINT")?.parse()?;
        let target = if index == POINTS.len() {
            CleanupPoint::UnclaimedDirectory
        } else {
            POINTS[index]
        };
        Store::open(Path::new(&database))?.cleanup_execution_with_hook(1, |point| {
            if point == target {
                std::process::exit(75);
            }
            Ok(())
        })?;
        panic!("Child missed cleanup fault boundary")
    }

    #[test]
    fn process_exit_at_each_boundary_recovers() -> Result<()> {
        for (download, index) in [false, true]
            .into_iter()
            .flat_map(|d| (0..=POINTS.len()).map(move |i| (d, i)))
        {
            let (dir, store, plan) = fixture_direction(download)?;
            let destination = dir.path().join(store.execution_destination(plan)?);
            drop(store);
            let status = Command::new(std::env::current_exe()?)
                .args(["--exact", "cleanup::tests::interrupted_cleanup_child"])
                .env("TWINTREE_CLEANUP_DB", dir.path().join("state.db"))
                .env("TWINTREE_CLEANUP_POINT", index.to_string())
                .status()?;
            assert_eq!(status.code(), Some(75), "boundary {index}");
            let mut store = Store::open(&dir.path().join("state.db"))?;
            if index == POINTS.len() {
                assert!(store.cleanup_execution(plan).is_err());
                assert!(store.record_scan().is_err());
                assert_eq!(store.cleanup_state(plan)?, "intent");
                assert!(destination.join(".twintree-stage-1-0").is_file());
                assert!(destination.join(".twintree-cleanup-1").is_dir());
            } else {
                store.cleanup_execution(plan)?;
                completed(&dir, &mut store, plan)?;
            }
        }
        Ok(())
    }

    #[test]
    fn replacements_and_unexpected_entries_are_preserved() -> Result<()> {
        for (download, mutation) in [false, true]
            .into_iter()
            .flat_map(|d| (0..8).map(move |m| (d, m)))
        {
            let (dir, mut store, plan) = fixture_direction(download)?;
            let remote = dir.path().join(store.execution_destination(plan)?);
            let private = remote.join(".twintree-cleanup-1");
            let stage = remote.join(".twintree-stage-1-0");
            let boundary = match mutation {
                0 => CleanupPoint::BeforeMove,
                1 => CleanupPoint::Moved,
                _ => CleanupPoint::BeforeUnlink,
            };
            let mut hit = false;
            let result = store.cleanup_execution_with_hook(plan, |point| {
                if point != boundary {
                    return Ok(());
                }
                hit = true;
                match mutation {
                    0 => {
                        fs::rename(&stage, remote.join("retained"))?;
                        fs::write(&stage, b"foreign")?;
                    }
                    1 | 2 => {
                        fs::rename(private.join("stage"), private.join("retained"))?;
                        fs::write(private.join("stage"), b"foreign")?;
                    }
                    3 => {
                        fs::rename(&private, remote.join("retained-directory"))?;
                        fs::create_dir(&private)?;
                        fs::set_permissions(&private, fs::Permissions::from_mode(0o700))?;
                        fs::write(private.join("stage"), b"foreign")?;
                    }
                    4 => {
                        fs::rename(&remote, dir.path().join("retained-remote"))?;
                        fs::create_dir(&remote)?;
                        fs::write(remote.join("file"), b"foreign")?;
                    }
                    5 => fs::write(private.join("unexpected"), b"foreign")?,
                    6 => fs::set_permissions(&private, fs::Permissions::from_mode(0o755))?,
                    _ => {
                        fs::rename(private.join("stage"), private.join("retained"))?;
                        std::os::unix::fs::symlink("../file", private.join("stage"))?;
                    }
                }
                Ok(())
            });
            assert!(hit && result.is_err(), "mutation {mutation}");
            assert_ne!(store.cleanup_state(plan)?, "done");
            assert_eq!(store.execution_state(plan)?, "done");
            let foreign = match mutation {
                0 => stage,
                1..=3 => private.join("stage"),
                4 => remote.join("file"),
                5 => private.join("unexpected"),
                _ => continue,
            };
            assert_eq!(fs::read(foreign)?, b"foreign");
            assert!(store.cleanup_execution(plan).is_err());
        }
        Ok(())
    }

    #[test]
    fn missing_destination_does_not_prevent_reclaiming_staging_link() -> Result<()> {
        let (dir, mut store, plan) = fixture()?;
        let stage = fs::File::open(dir.path().join("remote/.twintree-stage-1-0"))?;
        fs::remove_file(dir.path().join("remote/file"))?;
        assert_eq!(stage.metadata()?.nlink(), 1);
        store.cleanup_execution(plan)?;
        assert_eq!(stage.metadata()?.nlink(), 0);
        assert_eq!(store.cleanup_state(plan)?, "done");
        assert_eq!(store.record_scan()?, (1, 0));
        Ok(())
    }

    #[test]
    fn unfinished_execution_and_directory_collisions_do_not_delete_files() -> Result<()> {
        let (dir, mut store, plan) = fixture()?;
        let private = dir.path().join("remote/.twintree-cleanup-1");
        fs::create_dir(&private)?;
        fs::write(private.join("foreign"), b"preserve")?;
        assert!(store.cleanup_execution(plan).is_err());
        assert_eq!(fs::read(private.join("foreign"))?, b"preserve");
        assert!(dir.path().join("remote/.twintree-stage-1-0").is_file());
        // Use a separate fresh database because this executor rejects incidental nodes.
        drop(store);
        let other = TempDir::new()?;
        fs::create_dir(other.path().join("local"))?;
        fs::create_dir(other.path().join("remote"))?;
        fs::write(other.path().join("local/file"), b"source")?;
        let mut store = Store::initialize(
            &other.path().join("state.db"),
            &other.path().join("local"),
            &other.path().join("remote"),
        )?;
        store.record_scan()?;
        let plan = store.save_plan()?.id;
        assert!(
            store
                .execute_new_file_with_hook(plan, |point| {
                    ensure!(point != ExecutePoint::Staged, "Stop before publication");
                    Ok(())
                })
                .is_err()
        );
        assert!(store.cleanup_execution(plan).is_err());
        assert!(store.cleanup_state(plan).is_err());
        assert!(other.path().join("remote/.twintree-stage-1-0").is_file());
        Ok(())
    }

    #[test]
    fn version_four_migration_keeps_completed_execution() -> Result<()> {
        let (dir, store, plan) = fixture()?;
        store
            .connection
            .execute_batch("DROP TABLE execution_directories; DROP TABLE cleanups; ALTER TABLE executions DROP COLUMN destination; PRAGMA user_version=4;")?;
        drop(store);
        let mut store = Store::open(&dir.path().join("state.db"))?;
        assert_eq!(store.execution_state(plan)?, "done");
        store.cleanup_execution(plan)?;
        completed(&dir, &mut store, plan)
    }

    #[test]
    fn scans_reject_changed_cleanup_artifacts_after_completion() -> Result<()> {
        for mutation in 0..3 {
            let (dir, mut store, plan) = fixture()?;
            store.cleanup_execution(plan)?;
            let remote = dir.path().join("remote");
            let private = remote.join(".twintree-cleanup-1");
            let foreign = match mutation {
                0 => remote.join(".twintree-stage-1-0"),
                1 => private.join("unexpected"),
                _ => {
                    fs::rename(&private, remote.join("retained-directory"))?;
                    fs::create_dir(&private)?;
                    fs::set_permissions(&private, fs::Permissions::from_mode(0o700))?;
                    private.join("foreign")
                }
            };
            fs::write(&foreign, b"preserve")?;
            assert!(store.record_scan().is_err());
            assert_eq!(fs::read(foreign)?, b"preserve");
        }
        Ok(())
    }
}
