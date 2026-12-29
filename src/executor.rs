//! Narrow, fail-closed executor for one file creation in either direction.
//! Journal commits precede mutations. Publication uses a no-replace hard link.
use crate::{
    Entry, Store, decode, encode,
    planner::{Operation, Side},
    scanner,
};
use anyhow::{Context, Result, ensure};
use cap_fs_ext::DirExt;
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    io::{Read, Seek, SeekFrom, Write},
    path::{Component, Path},
};

pub(crate) fn migrate(connection: &mut Connection) -> Result<()> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version >= 4 {
        return crate::cleanup::migrate(connection);
    }
    ensure!(version == 3, "Unsupported executor database version");
    let tx = connection.transaction()?;
    tx.execute_batch(
        "CREATE TABLE executions (
        plan INTEGER PRIMARY KEY, node INTEGER NOT NULL, path BLOB NOT NULL,
        stage BLOB NOT NULL, identity BLOB, state TEXT NOT NULL
        CHECK(state IN ('intent','staged','published','done')));
        CREATE UNIQUE INDEX execution_stage ON executions(stage);
        PRAGMA user_version=4;",
    )?;
    tx.commit()?;
    crate::cleanup::migrate(connection)
}

/// Deterministic boundaries include partial writes and an uncommitted baseline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutePoint {
    Intent,
    DirectoryIntent,
    UnclaimedDirectory,
    DirectoryReady,
    UnclaimedStage,
    StageCreated,
    CopyChunk,
    StageFlushed,
    Staged,
    Linked,
    Published,
    Recorded,
    BeforeCommit,
    Committed,
}

impl Store {
    fn prepare_parents(
        &self,
        plan: i64,
        root: &cap_std::fs::Dir,
        path: &Path,
        nodes: &[&crate::planner::Node],
        side: Side,
        hook: &mut impl FnMut(ExecutePoint) -> Result<()>,
    ) -> Result<Parents> {
        let mut parents: Parents = Vec::new();
        let mut prefix = std::path::PathBuf::new();
        for component in path.parent().context("Missing parent")?.components() {
            prefix.push(component);
            check_parents(root, &parents)?;
            let owner = parents.last().map_or(root, |(_, d, _)| d);
            let name = Path::new(component.as_os_str());
            let recorded: Option<Option<Vec<u8>>> = self
                .connection
                .query_row(
                    "SELECT identity FROM execution_directories WHERE plan=?1 AND path=?2",
                    params![plan, encode(&prefix)],
                    |r| r.get(0),
                )
                .optional()?;
            let create = nodes
                .iter()
                .any(|n| n.path == prefix && n.operation == Operation::CreateDirectory(side));
            let directory = match recorded {
                Some(Some(identity)) => {
                    let directory = owner.open_dir_nofollow(name)?;
                    ensure!(
                        dir_identity(&directory)? == identity,
                        "Execution parent was replaced"
                    );
                    directory
                }
                record => {
                    let directory = if create {
                        if record.is_none() {
                            self.connection.execute(
                                "INSERT INTO execution_directories VALUES (?1,?2,NULL)",
                                params![plan, encode(&prefix)],
                            )?;
                            hook(ExecutePoint::DirectoryIntent)?;
                        }
                        // Never claim a directory left between mkdir and identity commit.
                        owner.create_dir(name).context(
                            "Parent exists without a claimed identity; preserve for inspection",
                        )?;
                        let directory = owner.open_dir_nofollow(name)?;
                        sync_directory(owner)?;
                        hook(ExecutePoint::UnclaimedDirectory)?;
                        directory
                    } else {
                        ensure!(record.is_none(), "Unclaimed existing parent");
                        owner.open_dir_nofollow(name)?
                    };
                    sync_directory(&directory)?;
                    self.connection.execute(
                        "INSERT OR REPLACE INTO execution_directories VALUES (?1,?2,?3)",
                        params![plan, encode(&prefix), dir_identity(&directory)?],
                    )?;
                    hook(ExecutePoint::DirectoryReady)?;
                    directory
                }
            };
            let identity = dir_identity(&directory)?;
            parents.push((prefix.clone(), directory, identity));
            check_parents(root, &parents)?;
        }
        Ok(parents)
    }

    pub fn execution_state(&self, plan: i64) -> Result<String> {
        self.connection
            .query_row("SELECT state FROM executions WHERE plan=?1", [plan], |r| {
                r.get(0)
            })
            .context("Execution does not exist")
    }
    /// Executes or resumes one file creation and its ancestor directories.
    /// Windows is disabled until directory durability has a tested implementation.
    pub fn execute_new_file(&mut self, plan: i64) -> Result<()> {
        self.execute_new_file_with_hook(plan, |_| Ok(()))
    }

    pub fn execute_new_file_with_hook(
        &mut self,
        plan: i64,
        mut hook: impl FnMut(ExecutePoint) -> Result<()>,
    ) -> Result<()> {
        ensure!(
            cfg!(unix),
            "File execution currently requires Unix directory durability"
        );
        let saved = self.load_plan(plan)?;
        let nodes = saved.graph.ordered()?;
        let files: Vec<_> = nodes
            .iter()
            .copied()
            .filter(|n| matches!(n.operation, Operation::StageFile(_)))
            .collect();
        ensure!(files.len() == 1, "Executor requires exactly one new file");
        let file_node = files[0];
        let destination_side = match file_node.operation {
            Operation::StageFile(side) => side,
            _ => anyhow::bail!("Executor requires a file staging operation"),
        };
        let side = match destination_side {
            Side::Local => "local",
            Side::Remote => "remote",
        };
        let path = &file_node.path;
        ensure!(
            path.components().all(|c| matches!(c, Component::Normal(_))),
            "Executor requires a relative normal path"
        );
        let expected = expectations(file_node, destination_side)
            .0
            .as_ref()
            .context("Missing source expectation")?;
        ensure!(
            !expected.directory && expected.hash.len() == 32,
            "Invalid file expectation"
        );
        ensure!(
            nodes.iter().all(|n| {
                let (source, destination) = expectations(n, destination_side);
                if n.path == *path {
                    source.as_ref() == Some(expected)
                        && destination.is_none()
                        && (n.operation == Operation::CommitBaseline
                            || n.operation == Operation::StageFile(destination_side)
                            || n.operation == Operation::PublishFile(destination_side))
                } else {
                    path.starts_with(&n.path)
                        && source.as_ref().is_some_and(|e| e.directory)
                        && (destination.is_none() || destination == source)
                        && (n.operation == Operation::CommitBaseline
                            || (destination.is_none()
                                && n.operation == Operation::CreateDirectory(destination_side)))
                }
            }) && nodes
                .iter()
                .filter(|n| n.operation == Operation::PublishFile(destination_side))
                .count()
                == 1
                && nodes
                    .iter()
                    .filter(|n| n.path == *path && n.operation == Operation::CommitBaseline)
                    .count()
                    == 1,
            "Inconsistent file plan"
        );
        let existing: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM executions WHERE plan=?1",
            [plan],
            |r| r.get(0),
        )?;
        if existing == 0 {
            let active: i64 = self.connection.query_row(
                "SELECT COUNT(*) FROM executions WHERE state!='done'",
                [],
                |r| r.get(0),
            )?;
            ensure!(active == 0, "Resume the unfinished execution first");
            self.validate_plan(plan)?;
            let stage =
                std::path::PathBuf::from(format!(".twintree-stage-{plan}-{}", file_node.id));
            ensure!(stage != *path, "Destination collides with staging name");
            self.connection.execute(
                "INSERT INTO executions (plan,node,path,stage,identity,state,destination) VALUES (?1,?2,?3,?4,NULL,'intent',?5)",
                params![
                    plan,
                    i64::try_from(file_node.id)?,
                    encode(path),
                    encode(&stage), side
                ],
            )?;
            hook(ExecutePoint::Intent)?;
        }
        let (stored_path, stage, identity, mut state): (Vec<u8>, Vec<u8>, Option<Vec<u8>>, String) =
            self.connection.query_row(
                "SELECT path,stage,identity,state FROM executions WHERE plan=?1",
                [plan],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
        ensure!(decode(stored_path)? == *path, "Journal path mismatch");
        ensure!(
            self.execution_destination(plan)? == side,
            "Journal direction mismatch"
        );
        let stage = decode(stage)?;
        ensure!(
            stage == Path::new(&format!(".twintree-stage-{plan}-{}", file_node.id)),
            "Invalid staging path"
        );
        if state == "done" {
            return Ok(());
        }
        let baseline_exists: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM baseline WHERE path=?1",
            [encode(path)],
            |r| r.get(0),
        )?;
        ensure!(
            baseline_exists == 0,
            "Baseline already contains destination"
        );
        let (local, remote) = self.roots()?;
        let (_, _, local_dir) = scanner::open_root(&local)?;
        let (_, _, remote_dir) = scanner::open_root(&remote)?;
        let (source_dir, destination_dir) = match destination_side {
            Side::Remote => (&local_dir, &remote_dir),
            Side::Local => (&remote_dir, &local_dir),
        };
        self.check_execution_roots(&local, &remote, &local_dir, &remote_dir)?;
        let source_parents = open_parents(source_dir, path)?;
        let destination_parents = self.prepare_parents(
            plan,
            destination_dir,
            path,
            &nodes,
            destination_side,
            &mut hook,
        )?;
        let source_parent = source_parents.last().map_or(source_dir, |(_, d, _)| d);
        let destination_parent = destination_parents
            .last()
            .map_or(destination_dir, |(_, d, _)| d);
        let name = Path::new(path.file_name().context("Missing file name")?);
        let mut source = scanner::open_file(source_parent, name)?;
        let source_stamp = scanner::stamp(&source)?;
        verify(&mut source, expected)?;
        let mut stage_file = match identity {
            Some(ref identity) => {
                let file = scanner::open_file(destination_dir, &stage)?;
                ensure!(
                    file_identity(&file)? == *identity,
                    "Staging identity changed; preserve artifact for inspection"
                );
                file
            }
            None => {
                let mut options = cap_std::fs::OpenOptions::new();
                options.read(true).write(true).create_new(true);
                #[cfg(unix)]
                {
                    use cap_std::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let file = destination_dir.open_with(&stage, &options)
                    .context("Staging name already exists or cannot be created; preserve existing artifact")?.into_std();
                sync_directory(destination_dir)?;
                hook(ExecutePoint::UnclaimedStage)?;
                self.connection.execute(
                    "UPDATE executions SET identity=?1 WHERE plan=?2",
                    params![file_identity(&file)?, plan],
                )?;
                hook(ExecutePoint::StageCreated)?;
                file
            }
        };
        if state == "intent" {
            // Reopen writable without following links, then compare the object identity.
            use cap_fs_ext::OpenOptionsFollowExt;
            let mut options = cap_std::fs::OpenOptions::new();
            options
                .read(true)
                .write(true)
                .follow(cap_fs_ext::FollowSymlinks::No);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NONBLOCK);
            }
            let mut writable = destination_dir.open_with(&stage, &options)?.into_std();
            ensure!(
                file_identity(&writable)? == file_identity(&stage_file)?,
                "Staging file replaced"
            );
            writable.set_len(0)?;
            source.seek(SeekFrom::Start(0))?;
            let mut buffer = [0; 64 * 1024];
            let mut copied = 0u64;
            loop {
                let count = source.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                copied += count as u64;
                ensure!(copied <= expected.size, "Source grew during staging");
                writable.write_all(&buffer[..count])?;
                hook(ExecutePoint::CopyChunk)?;
            }
            verify(&mut writable, expected)?;
            writable.sync_all()?;
            sync_directory(destination_dir)?;
            hook(ExecutePoint::StageFlushed)?;
            self.connection
                .execute("UPDATE executions SET state='staged' WHERE plan=?1", [plan])?;
            state = "staged".into();
            hook(ExecutePoint::Staged)?;
        }
        verify(&mut stage_file, expected)?;
        ensure!(
            source_stamp == scanner::stamp(&source)?,
            "Source changed during execution"
        );
        check_parents(source_dir, &source_parents)?;
        check_parents(destination_dir, &destination_parents)?;
        let mut named_source = scanner::open_file(source_parent, name)?;
        ensure!(
            source_stamp == scanner::stamp(&named_source)?,
            "Source was replaced"
        );
        verify(&mut named_source, expected)?;
        self.check_execution_roots(&local, &remote, &local_dir, &remote_dir)?;
        // A prior publication is ours only when it still names the staged inode.
        match scanner::open_file(destination_parent, name) {
            Ok(mut destination) => {
                ensure!(
                    file_identity(&destination)? == file_identity(&stage_file)?,
                    "Destination exists and is not our publication"
                );
                verify(&mut destination, expected)?;
            }
            Err(_) if state == "staged" => {
                let named_stage = scanner::open_file(destination_dir, &stage)?;
                ensure!(
                    file_identity(&named_stage)? == file_identity(&stage_file)?,
                    "Staging name replaced"
                );
                destination_dir
                    .hard_link(&stage, destination_parent, name)
                    .context("No-replace publication failed")?;
                hook(ExecutePoint::Linked)?;
            }
            Err(error) => return Err(error.context("Published destination disappeared")),
        }
        stage_file.sync_all()?;
        sync_directory(destination_parent)?;
        sync_directory(destination_dir)?;
        hook(ExecutePoint::Published)?;
        self.connection.execute(
            "UPDATE executions SET state='published' WHERE plan=?1",
            [plan],
        )?;
        hook(ExecutePoint::Recorded)?;
        check_parents(source_dir, &source_parents)?;
        check_parents(destination_dir, &destination_parents)?;
        let mut destination = scanner::open_file(destination_parent, name)?;
        ensure!(
            file_identity(&destination)? == file_identity(&stage_file)?,
            "Published identity changed"
        );
        verify(&mut destination, expected)?;
        let mut final_source = scanner::open_file(source_parent, name)?;
        ensure!(
            source_stamp == scanner::stamp(&final_source)?,
            "Source replaced before baseline commit"
        );
        verify(&mut final_source, expected)?;
        self.check_execution_roots(&local, &remote, &local_dir, &remote_dir)?;
        // Baseline and completion are one SQLite transaction. Retain staging until commit.
        let tx = self.connection.transaction()?;
        for (parent, _, _) in &destination_parents {
            tx.execute(
                "INSERT OR REPLACE INTO baseline VALUES (?1,1,0,?2)",
                params![encode(parent), Vec::<u8>::new()],
            )?;
        }
        tx.execute(
            "INSERT INTO baseline VALUES (?1,0,?2,?3)",
            params![encode(path), i64::try_from(expected.size)?, expected.hash],
        )?;
        tx.execute("UPDATE executions SET state='done' WHERE plan=?1", [plan])?;
        hook(ExecutePoint::BeforeCommit)?;
        check_parents(source_dir, &source_parents)?;
        check_parents(destination_dir, &destination_parents)?;
        tx.commit()?;
        hook(ExecutePoint::Committed)?;
        // Keep the staging link as a recovery artifact. Cleanup is a separate explicit
        // maintenance task: unlinking a pathname can race an external replacement.
        Ok(())
    }

    pub(crate) fn execution_destination(&self, plan: i64) -> Result<String> {
        Ok(self.connection.query_row(
            "SELECT destination FROM executions WHERE plan=?1",
            [plan],
            |r| r.get(0),
        )?)
    }

    fn check_execution_roots(
        &self,
        local: &Path,
        remote: &Path,
        source: &cap_std::fs::Dir,
        destination: &cap_std::fs::Dir,
    ) -> Result<()> {
        for (side, root, dir) in [("local", local, source), ("remote", remote, destination)] {
            let expected: Vec<u8> = self.connection.query_row(
                "SELECT identity FROM roots WHERE side=?1",
                [side],
                |r| r.get(0),
            )?;
            ensure!(
                scanner::root_identity(root)? == expected
                    && file_identity(&dir.try_clone()?.into_std_file())? == expected,
                "Execution root was replaced"
            );
        }
        Ok(())
    }
}

fn expectations(
    node: &crate::planner::Node,
    destination: Side,
) -> (&Option<Entry>, &Option<Entry>) {
    match destination {
        Side::Remote => (&node.expected_local, &node.expected_remote),
        Side::Local => (&node.expected_remote, &node.expected_local),
    }
}

type Parents = Vec<(std::path::PathBuf, cap_std::fs::Dir, Vec<u8>)>;

fn dir_identity(dir: &cap_std::fs::Dir) -> Result<Vec<u8>> {
    file_identity(&dir.try_clone()?.into_std_file())
}

fn open_parents(root: &cap_std::fs::Dir, path: &Path) -> Result<Parents> {
    let mut parents: Parents = Vec::new();
    let mut prefix = std::path::PathBuf::new();
    for component in path.parent().context("Missing parent")?.components() {
        prefix.push(component);
        let owner = parents.last().map_or(root, |(_, d, _)| d);
        let directory = owner.open_dir_nofollow(component.as_os_str())?;
        let identity = dir_identity(&directory)?;
        parents.push((prefix.clone(), directory, identity));
    }
    check_parents(root, &parents)?;
    Ok(parents)
}

fn check_parents(root: &cap_std::fs::Dir, parents: &Parents) -> Result<()> {
    let mut owner = root.try_clone()?;
    for (path, held, identity) in parents {
        let named = owner.open_dir_nofollow(path.file_name().context("Missing parent name")?)?;
        ensure!(
            dir_identity(&named)? == *identity && dir_identity(held)? == *identity,
            "Execution parent was replaced"
        );
        owner = named;
    }
    Ok(())
}

fn verify(file: &mut std::fs::File, expected: &Entry) -> Result<()> {
    let before = scanner::stamp(file)?;
    file.seek(SeekFrom::Start(0))?;
    let mut hasher = blake3::Hasher::new();
    let mut bytes = 0u64;
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        ensure!(bytes <= expected.size, "File grew beyond expected size");
        hasher.update(&buffer[..count]);
    }
    ensure!(
        before == scanner::stamp(file)?
            && bytes == expected.size
            && hasher.finalize().as_bytes().as_slice() == expected.hash,
        "File content changed"
    );
    Ok(())
}

pub(crate) fn sync_directory(dir: &cap_std::fs::Dir) -> Result<()> {
    // Capability directory handles can use O_PATH on Linux, which cannot fsync.
    // Open a readable descriptor relative to the retained directory instead.
    dir.open(".")?
        .sync_all()
        .context("Directory durability unavailable")
}

#[cfg(unix)]
pub(crate) fn file_identity(file: &std::fs::File) -> Result<Vec<u8>> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    let mut identity = metadata.dev().to_le_bytes().to_vec();
    identity.extend(metadata.ino().to_le_bytes());
    Ok(identity)
}
#[cfg(not(unix))]
pub(crate) fn file_identity(_: &std::fs::File) -> Result<Vec<u8>> {
    anyhow::bail!("Execution identity is unsupported on this platform")
}

/// Only journal-owned inode identities are excluded from observations. A name
/// collision or replacement fails closed rather than hiding an unrelated file.
pub(crate) fn is_artifact(
    connection: &Connection,
    root: &Path,
    side: &str,
    path: &Path,
) -> Result<bool> {
    if crate::cleanup::is_artifact(connection, root, side, path)? {
        return Ok(true);
    }
    let mut statement = connection.prepare(
        "SELECT e.identity,c.state FROM executions e LEFT JOIN cleanups c ON c.plan=e.plan WHERE e.stage=?1 AND e.destination=?2",
    )?;
    let mut rows = statement.query(params![encode(path), side])?;
    let Some(row) = rows.next()? else {
        return Ok(false);
    };
    let identity: Option<Vec<u8>> = row.get(0)?;
    let cleanup: Option<String> = row.get(1)?;
    ensure!(
        cleanup.as_deref() != Some("done"),
        "Staging name reappeared after cleanup; preserved"
    );
    let identity = identity.context("Unclaimed staging artifact requires inspection")?;
    let (_, _, dir) = scanner::open_root(root)?;
    let file = scanner::open_file(&dir, path)?;
    ensure!(
        file_identity(&file)? == identity,
        "Staging artifact was replaced"
    );
    Ok(true)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, process::Command};
    use tempfile::TempDir;

    const POINTS: &[ExecutePoint] = &[
        ExecutePoint::Intent,
        ExecutePoint::StageCreated,
        ExecutePoint::CopyChunk,
        ExecutePoint::StageFlushed,
        ExecutePoint::Staged,
        ExecutePoint::Linked,
        ExecutePoint::Published,
        ExecutePoint::Recorded,
        ExecutePoint::BeforeCommit,
        ExecutePoint::Committed,
    ];

    fn nested_fixture(download: bool, existing: bool) -> Result<(TempDir, Store, i64)> {
        let dir = TempDir::new()?;
        let source = dir.path().join(if download { "remote" } else { "local" });
        let destination = dir.path().join(if download { "local" } else { "remote" });
        fs::create_dir_all(source.join("docs/notes"))?;
        fs::create_dir(&destination)?;
        if existing {
            fs::create_dir_all(destination.join("docs/notes"))?;
        }
        fs::write(source.join("docs/notes/todo.txt"), vec![42; 150_000])?;
        let mut store = Store::initialize(
            &dir.path().join("state.db"),
            &dir.path().join("local"),
            &dir.path().join("remote"),
        )?;
        store.record_scan()?;
        let plan = store.save_plan()?.id;
        Ok((dir, store, plan))
    }

    #[test]
    fn nested_boundaries_resume_with_existing_and_missing_parents() -> Result<()> {
        for download in [false, true] {
            for existing in [false, true] {
                for point in POINTS
                    .iter()
                    .copied()
                    .chain([ExecutePoint::DirectoryIntent, ExecutePoint::DirectoryReady])
                {
                    if existing && point == ExecutePoint::DirectoryIntent {
                        continue;
                    }
                    let (dir, mut store, plan) = nested_fixture(download, existing)?;
                    let mut injected = false;
                    assert!(
                        store
                            .execute_new_file_with_hook(plan, |current| {
                                if current == point {
                                    injected = true;
                                    anyhow::bail!("Injected failure");
                                }
                                Ok(())
                            })
                            .is_err()
                    );
                    assert!(injected, "{point:?}");
                    drop(store);
                    let mut store = Store::open(&dir.path().join("state.db"))?;
                    store.execute_new_file(plan)?;
                    assert_eq!(
                        fs::read(dir.path().join("local/docs/notes/todo.txt"))?,
                        fs::read(dir.path().join("remote/docs/notes/todo.txt"))?
                    );
                    assert_eq!(store.record_scan()?, (3, 3));
                    assert!(
                        store
                            .operation_graph()?
                            .nodes
                            .iter()
                            .all(|n| n.operation == Operation::CommitBaseline)
                    );
                    store.cleanup_execution(plan)?;
                    store.execute_new_file(plan)?;
                }
            }
        }
        Ok(())
    }

    #[test]
    fn nested_replacements_and_unclaimed_directories_preserve_baseline() -> Result<()> {
        for download in [false, true] {
            for mutation in 0..6 {
                let (dir, mut store, plan) = nested_fixture(download, false)?;
                let source = dir.path().join(if download { "remote" } else { "local" });
                let destination = dir.path().join(if download { "local" } else { "remote" });
                let boundary = if mutation == 0 || mutation == 5 {
                    ExecutePoint::UnclaimedDirectory
                } else {
                    ExecutePoint::Staged
                };
                let mut injected = false;
                assert!(
                    store
                        .execute_new_file_with_hook(plan, |point| {
                            if point != boundary {
                                return Ok(());
                            }
                            injected = true;
                            if mutation == 0 {
                                anyhow::bail!("Unclaimed mkdir");
                            }
                            let root = if mutation == 1 { &source } else { &destination };
                            fs::rename(root.join("docs"), root.join("preserved"))?;
                            if mutation == 3 {
                                std::os::unix::fs::symlink(
                                    root.join("preserved"),
                                    root.join("docs"),
                                )?;
                            } else {
                                fs::create_dir_all(root.join("docs/notes"))?;
                            }
                            if mutation == 4 {
                                anyhow::bail!("Restart before detection");
                            }
                            Ok(())
                        })
                        .is_err()
                );
                assert!(injected);
                drop(store);
                let mut store = Store::open(&dir.path().join("state.db"))?;
                assert!(store.execute_new_file(plan).is_err());
                assert_eq!(
                    store
                        .connection
                        .query_row("SELECT COUNT(*) FROM baseline", [], |r| r.get::<_, i64>(0))?,
                    0
                );
                assert!(!destination.join("docs/notes/todo.txt").exists());
            }
        }
        Ok(())
    }

    #[test]
    fn nested_process_exit_recovers_or_preserves_unclaimed_parent() -> Result<()> {
        for download in [false, true] {
            for index in (0..POINTS.len()).chain(POINTS.len() + 1..POINTS.len() + 4) {
                let (dir, store, plan) = nested_fixture(download, false)?;
                drop(store);
                let status = Command::new(std::env::current_exe()?)
                    .args(["--exact", "executor::tests::interrupted_execution_child"])
                    .env("TWINTREE_EXECUTION_DB", dir.path().join("state.db"))
                    .env("TWINTREE_EXECUTION_POINT", index.to_string())
                    .status()?;
                assert_eq!(status.code(), Some(74));
                let mut store = Store::open(&dir.path().join("state.db"))?;
                if index == POINTS.len() + 2 {
                    assert!(store.execute_new_file(plan).is_err());
                    assert_eq!(
                        store
                            .connection
                            .query_row("SELECT COUNT(*) FROM baseline", [], |r| r
                                .get::<_, i64>(0))?,
                        0
                    );
                } else {
                    store.execute_new_file(plan)?;
                    assert_eq!(store.execution_state(plan)?, "done");
                    assert_eq!(store.record_scan()?, (3, 3));
                }
            }
        }
        Ok(())
    }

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
            vec![42; 150_000],
        )?;
        let mut store = Store::initialize(
            &dir.path().join("state.db"),
            &dir.path().join("local"),
            &dir.path().join("remote"),
        )?;
        store.record_scan()?;
        let plan = store.save_plan()?.id;
        Ok((dir, store, plan))
    }

    fn assert_completed(dir: &TempDir, store: &mut Store, plan: i64) -> Result<()> {
        let expected = fs::read(dir.path().join("local/file"))?;
        assert_eq!(fs::read(dir.path().join("remote/file"))?, expected);
        assert_eq!(store.execution_state(plan)?, "done");
        let count: i64 = store
            .connection
            .query_row("SELECT COUNT(*) FROM baseline", [], |r| r.get(0))?;
        assert_eq!(count, 1);
        store.execute_new_file(plan)?;
        assert_eq!(store.record_scan()?, (1, 1));
        let graph = store.operation_graph()?;
        assert!(
            graph
                .nodes
                .iter()
                .all(|node| node.operation == Operation::CommitBaseline)
        );
        assert!(
            graph
                .nodes
                .iter()
                .all(|node| node.path == Path::new("file"))
        );
        let new_plan = store.save_plan()?;
        store.validate_plan(new_plan.id)?;
        Ok(())
    }

    #[test]
    fn every_error_boundary_resumes_after_reopen() -> Result<()> {
        for (download, point) in [false, true]
            .into_iter()
            .flat_map(|d| POINTS.iter().map(move |p| (d, p)))
        {
            let (dir, mut store, plan) = fixture_direction(download)?;
            let mut injected = false;
            assert!(
                store
                    .execute_new_file_with_hook(plan, |current| {
                        if current == *point {
                            injected = true;
                            anyhow::bail!("Injected failure");
                        }
                        Ok(())
                    })
                    .is_err()
            );
            assert!(injected, "{point:?}");
            if *point != ExecutePoint::Committed {
                let count: i64 =
                    store
                        .connection
                        .query_row("SELECT COUNT(*) FROM baseline", [], |r| r.get(0))?;
                assert_eq!(count, 0, "{point:?}");
            }
            drop(store);
            let mut store = Store::open(&dir.path().join("state.db"))?;
            store.execute_new_file(plan)?;
            assert_completed(&dir, &mut store, plan)?;
        }
        Ok(())
    }

    #[test]
    fn interrupted_execution_child() -> Result<()> {
        let Some(database) = std::env::var_os("TWINTREE_EXECUTION_DB") else {
            return Ok(());
        };
        let point: usize = std::env::var("TWINTREE_EXECUTION_POINT")?.parse()?;
        let target = if point < POINTS.len() {
            POINTS[point]
        } else {
            [
                ExecutePoint::UnclaimedStage,
                ExecutePoint::DirectoryIntent,
                ExecutePoint::UnclaimedDirectory,
                ExecutePoint::DirectoryReady,
            ][point - POINTS.len()]
        };
        let mut store = Store::open(Path::new(&database))?;
        store.execute_new_file_with_hook(1, |current| {
            if current == target {
                std::process::exit(74);
            }
            Ok(())
        })?;
        panic!("Child did not stop at fault boundary")
    }

    #[test]
    fn process_exit_at_each_boundary_recovers() -> Result<()> {
        for (download, (index, point)) in [false, true]
            .into_iter()
            .flat_map(|d| POINTS.iter().enumerate().map(move |p| (d, p)))
        {
            let (dir, store, plan) = fixture_direction(download)?;
            drop(store);
            let status = Command::new(std::env::current_exe()?)
                .args(["--exact", "executor::tests::interrupted_execution_child"])
                .env("TWINTREE_EXECUTION_DB", dir.path().join("state.db"))
                .env("TWINTREE_EXECUTION_POINT", index.to_string())
                .status()?;
            assert_eq!(status.code(), Some(74), "{point:?}");
            let mut store = Store::open(&dir.path().join("state.db"))?;
            store.execute_new_file(plan)?;
            assert_completed(&dir, &mut store, plan)?;
        }
        Ok(())
    }

    #[test]
    fn process_exit_before_identity_preserves_unclaimed_artifact() -> Result<()> {
        for download in [false, true] {
            let (dir, store, plan) = fixture_direction(download)?;
            let destination = dir.path().join(if download { "local" } else { "remote" });
            let source = dir.path().join(if download { "remote" } else { "local" });
            drop(store);
            let status = Command::new(std::env::current_exe()?)
                .args(["--exact", "executor::tests::interrupted_execution_child"])
                .env("TWINTREE_EXECUTION_DB", dir.path().join("state.db"))
                .env("TWINTREE_EXECUTION_POINT", POINTS.len().to_string())
                .status()?;
            assert_eq!(status.code(), Some(74));
            let mut store = Store::open(&dir.path().join("state.db"))?;
            assert!(store.execute_new_file(plan).is_err());
            assert_eq!(store.execution_state(plan)?, "intent");
            assert!(destination.join(".twintree-stage-1-0").is_file());
            assert!(!destination.join("file").exists());
            assert_eq!(fs::read(source.join("file"))?, vec![42; 150_000]);
            assert_eq!(
                store
                    .connection
                    .query_row("SELECT COUNT(*) FROM baseline", [], |r| r.get::<_, i64>(0))?,
                0
            );
        }
        Ok(())
    }

    #[test]
    fn concurrent_mutations_never_advance_baseline() -> Result<()> {
        for (download, mutation) in [false, true]
            .into_iter()
            .flat_map(|d| (0..10).map(move |m| (d, m)))
        {
            let (dir, mut store, plan) = fixture_direction(download)?;
            let local = dir.path().join(if download { "remote" } else { "local" });
            let remote = dir.path().join(if download { "local" } else { "remote" });
            let boundary = if mutation >= 4 {
                ExecutePoint::Recorded
            } else {
                ExecutePoint::Staged
            };
            let mut injected = false;
            let result = store.execute_new_file_with_hook(plan, |current| {
                if current != boundary {
                    return Ok(());
                }
                injected = true;
                match mutation {
                    0 => fs::write(local.join("file"), b"changed source")?,
                    1 => fs::write(remote.join("file"), b"concurrent destination")?,
                    2 => {
                        fs::rename(&remote, dir.path().join("old-remote"))?;
                        fs::create_dir(&remote)?;
                    }
                    3 => {
                        fs::rename(
                            remote.join(".twintree-stage-1-0"),
                            remote.join("preserved-stage"),
                        )?;
                        fs::write(remote.join(".twintree-stage-1-0"), b"other artifact")?;
                    }
                    4 => {
                        fs::rename(local.join("file"), local.join("original"))?;
                        fs::write(local.join("file"), b"new source")?;
                    }
                    5 => {
                        fs::rename(remote.join("file"), remote.join("original"))?;
                        fs::write(remote.join("file"), b"new destination")?;
                    }
                    6 => fs::write(remote.join("file"), b"modified publication")?,
                    7 => {
                        fs::rename(local.join("file"), local.join("original"))?;
                        fs::write(local.join("file"), vec![42; 150_000])?;
                    }
                    8 => {
                        fs::rename(&local, dir.path().join("old-local"))?;
                        fs::create_dir(&local)?;
                        fs::write(local.join("file"), vec![42; 150_000])?;
                    }
                    _ => {
                        fs::rename(remote.join("file"), remote.join("original"))?;
                        fs::write(remote.join("file"), vec![42; 150_000])?;
                    }
                }
                Ok(())
            });
            assert!(injected && result.is_err(), "mutation {mutation}");
            assert_eq!(
                store
                    .connection
                    .query_row("SELECT COUNT(*) FROM baseline", [], |r| r.get::<_, i64>(0))?,
                0
            );
            if mutation == 1 {
                assert_eq!(fs::read(remote.join("file"))?, b"concurrent destination");
            }
            if mutation == 3 {
                assert_eq!(
                    fs::read(remote.join(".twintree-stage-1-0"))?,
                    b"other artifact"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn unsupported_plans_and_stale_inputs_leave_roots_untouched() -> Result<()> {
        for mode in 0..3 {
            let (dir, mut store, _) = fixture()?;
            let local = dir.path().join("local");
            let remote = dir.path().join("remote");
            match mode {
                0 => {
                    fs::create_dir(local.join("folder"))?;
                }
                1 => fs::write(remote.join("file"), b"different")?,
                _ => fs::write(local.join("second"), b"second")?,
            }
            store.record_scan()?;
            let plan = store.save_plan()?.id;
            let before = crate::scan(&remote)?;
            assert!(store.execute_new_file(plan).is_err());
            assert_eq!(crate::scan(&remote)?, before);
            assert_eq!(
                store
                    .connection
                    .query_row("SELECT COUNT(*) FROM executions", [], |r| r
                        .get::<_, i64>(0))?,
                0
            );
        }
        let (dir, mut store, plan) = fixture()?;
        fs::write(dir.path().join("local/file"), b"stale")?;
        assert!(store.execute_new_file(plan).is_err());
        assert_eq!(fs::read_dir(dir.path().join("remote"))?.count(), 0);
        Ok(())
    }

    #[test]
    fn unclaimed_or_replaced_artifacts_are_preserved() -> Result<()> {
        for replace in [false, true] {
            let (dir, mut store, plan) = fixture()?;
            store
                .execute_new_file_with_hook(plan, |point| {
                    ensure!(
                        point
                            != if replace {
                                ExecutePoint::Staged
                            } else {
                                ExecutePoint::Intent
                            },
                        "Stop"
                    );
                    Ok(())
                })
                .unwrap_err();
            let stage = dir.path().join("remote/.twintree-stage-1-0");
            if replace {
                fs::rename(&stage, dir.path().join("remote/retained"))?;
            }
            fs::write(&stage, b"unowned content")?;
            assert!(store.execute_new_file(plan).is_err());
            assert_eq!(fs::read(&stage)?, b"unowned content");
            assert!(store.record_scan().is_err());
        }
        Ok(())
    }

    #[test]
    fn empty_file_and_native_filename_work() -> Result<()> {
        use std::os::unix::ffi::OsStringExt;
        let (dir, mut store, _) = fixture()?;
        let name = std::ffi::OsString::from_vec(vec![b'f', 0xff]);
        fs::remove_file(dir.path().join("local/file"))?;
        fs::write(dir.path().join("local").join(&name), b"")?;
        store.record_scan()?;
        let plan = store.save_plan()?.id;
        store.execute_new_file(plan)?;
        assert_eq!(fs::read(dir.path().join("remote").join(&name))?, b"");
        Ok(())
    }

    #[test]
    fn version_six_migration_resumes_upload_and_download() -> Result<()> {
        for download in [false, true] {
            let (dir, mut store, plan) = fixture_direction(download)?;
            assert!(
                store
                    .execute_new_file_with_hook(plan, |point| {
                        if point == ExecutePoint::Staged {
                            anyhow::bail!("Stop before publication");
                        }
                        Ok(())
                    })
                    .is_err()
            );
            store
                .connection
                .execute_batch("DROP TABLE execution_directories; PRAGMA user_version=6;")?;
            drop(store);
            let mut store = Store::open(&dir.path().join("state.db"))?;
            assert_eq!(
                store
                    .connection
                    .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
                7
            );
            store.execute_new_file(plan)?;
            assert_completed(&dir, &mut store, plan)?;
            store.cleanup_execution(plan)?;
        }
        Ok(())
    }

    #[test]
    fn version_three_migration_keeps_saved_plan() -> Result<()> {
        let (dir, store, plan) = fixture()?;
        let before = store.load_plan(plan)?.graph.to_json()?;
        store
            .connection
            .execute_batch("DROP TABLE execution_directories; DROP TABLE cleanups; DROP TABLE executions; PRAGMA user_version=3;")?;
        drop(store);
        let mut store = Store::open(&dir.path().join("state.db"))?;
        assert_eq!(store.load_plan(plan)?.graph.to_json()?, before);
        store.execute_new_file(plan)?;
        assert_completed(&dir, &mut store, plan)?;
        Ok(())
    }

    #[test]
    fn version_five_migration_preserves_upload_and_cleanup() -> Result<()> {
        let (dir, mut store, plan) = fixture()?;
        store.execute_new_file(plan)?;
        store
            .cleanup_execution_with_hook(plan, |point| {
                if point == crate::cleanup::CleanupPoint::Moved {
                    anyhow::bail!("Stop after quarantine");
                }
                Ok(())
            })
            .unwrap_err();
        store.connection.execute_batch(
            "DROP TABLE execution_directories; ALTER TABLE executions DROP COLUMN destination; PRAGMA user_version=5;",
        )?;
        drop(store);
        let mut store = Store::open(&dir.path().join("state.db"))?;
        assert_eq!(store.execution_destination(plan)?, "remote");
        store.execute_new_file(plan)?;
        store.cleanup_execution(plan)?;
        assert_completed(&dir, &mut store, plan)?;
        Ok(())
    }

    #[test]
    fn version_five_migration_resumes_unfinished_upload() -> Result<()> {
        let (dir, mut store, plan) = fixture()?;
        store
            .execute_new_file_with_hook(plan, |point| {
                if point == ExecutePoint::Staged {
                    anyhow::bail!("Stop before publication");
                }
                Ok(())
            })
            .unwrap_err();
        store.connection.execute_batch(
            "DROP TABLE execution_directories; ALTER TABLE executions DROP COLUMN destination; PRAGMA user_version=5;",
        )?;
        drop(store);
        let mut store = Store::open(&dir.path().join("state.db"))?;
        assert_eq!(store.execution_destination(plan)?, "remote");
        assert_eq!(store.execution_state(plan)?, "staged");
        store.execute_new_file(plan)?;
        assert_completed(&dir, &mut store, plan)?;
        Ok(())
    }

    #[test]
    fn download_artifacts_are_excluded_only_on_destination() -> Result<()> {
        let (dir, mut store, plan) = fixture_direction(true)?;
        store.execute_new_file(plan)?;
        let source = dir.path().join("remote");
        fs::write(source.join(".twintree-stage-1-0"), b"user content")?;
        fs::create_dir(source.join(".twintree-cleanup-1"))?;
        fs::write(source.join(".twintree-cleanup-1/user"), b"keep")?;
        assert_eq!(store.record_scan()?, (1, 4));
        store.cleanup_execution(plan)?;
        assert_eq!(store.record_scan()?, (1, 4));
        assert_eq!(
            fs::read(source.join(".twintree-stage-1-0"))?,
            b"user content"
        );
        assert_eq!(fs::read(source.join(".twintree-cleanup-1/user"))?, b"keep");
        assert!(!dir.path().join("local/.twintree-stage-1-0").exists());
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    #[test]
    fn execution_is_rejected_before_writes() -> anyhow::Result<()> {
        let dir = tempfile::TempDir::new()?;
        let local = dir.path().join("local");
        let remote = dir.path().join("remote");
        std::fs::create_dir(&local)?;
        std::fs::create_dir(&remote)?;
        std::fs::write(local.join("file"), b"original")?;
        let mut store = crate::Store::initialize(&dir.path().join("state.db"), &local, &remote)?;
        store.record_scan()?;
        let plan = store.save_plan()?.id;
        let error = store.execute_new_file(plan).unwrap_err();
        assert!(error.to_string().contains("Unix directory durability"));
        let error = store.cleanup_execution(plan).unwrap_err();
        assert!(error.to_string().contains("Unix directory durability"));
        assert!(store.cleanup_state(plan).is_err());
        assert_eq!(std::fs::read_dir(remote)?.count(), 0);
        Ok(())
    }
}
