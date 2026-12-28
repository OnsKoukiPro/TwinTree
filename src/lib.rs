use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File},
    path::{Path, PathBuf},
    time::SystemTime,
};

pub mod cleanup;
pub mod executor;
pub mod planner;
pub mod reconcile;
pub mod saved_plan;
pub mod scanner;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    pub directory: bool,
    pub size: u64,
    pub hash: Vec<u8>,
}

pub type Snapshot = BTreeMap<PathBuf, Entry>;

/// Collects a streaming scan in memory. Store::record_scan uses SQLite instead.
pub fn scan(root: &Path) -> Result<Snapshot> {
    let mut snapshot = Snapshot::new();
    scanner::scan_into(
        root,
        |path, entry| {
            snapshot.insert(path.to_path_buf(), entry.clone());
            Ok(())
        },
        |_, _| Ok(()),
    )?;
    Ok(snapshot)
}
fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

pub struct Store {
    connection: Connection,
    _lock: DatabaseLock,
}

struct DatabaseLock(File);

impl Drop for DatabaseLock {
    fn drop(&mut self) {
        // Release explicitly after the connection drops. A concurrent Unix spawn
        // can temporarily inherit this open description before exec closes it.
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

#[derive(Debug)]
pub struct Change {
    pub side: String,
    pub kind: String,
    pub path: PathBuf,
}

impl Store {
    pub fn initialize(database: &Path, local: &Path, remote: &Path) -> Result<Self> {
        ensure!(
            !is_link(&fs::symlink_metadata(local)?) && !is_link(&fs::symlink_metadata(remote)?),
            "Linked roots are unsupported"
        );
        let local = fs::canonicalize(local)?;
        let remote = fs::canonicalize(remote)?;
        ensure!(
            local.is_dir() && remote.is_dir(),
            "Both roots must be directories"
        );
        ensure!(
            !local.starts_with(&remote) && !remote.starts_with(&local),
            "Roots must not overlap"
        );
        let database = resolve_database_path(database)?;
        ensure!(
            !database.starts_with(&local) && !database.starts_with(&remote),
            "Database must be outside both roots"
        );
        fs::create_dir_all(
            database
                .parent()
                .context("Database needs a parent directory")?,
        )?;
        let reservation = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&database)?;
        drop(reservation);
        let lock = lock_database(&database)?;
        let mut connection = Connection::open(&database)?;
        connection.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA cache_size=-8192; PRAGMA temp_store=FILE;")?;
        let tx = connection.transaction()?;
        tx.execute_batch("PRAGMA application_id=1415006034; PRAGMA user_version=2;
            CREATE TABLE format (platform TEXT NOT NULL);
            CREATE TABLE roots (side TEXT PRIMARY KEY, path BLOB NOT NULL, identity BLOB NOT NULL);
            CREATE TABLE baseline (path BLOB PRIMARY KEY, directory INTEGER NOT NULL, size INTEGER NOT NULL, hash BLOB NOT NULL);
            CREATE TABLE generations (id INTEGER PRIMARY KEY, created TEXT NOT NULL);
            CREATE TABLE entries (generation INTEGER NOT NULL, side TEXT NOT NULL, path BLOB NOT NULL,
                directory INTEGER NOT NULL, size INTEGER NOT NULL, hash BLOB NOT NULL,
                PRIMARY KEY(generation, side, path));")?;
        tx.execute("INSERT INTO format VALUES (?1)", [std::env::consts::OS])?;
        for (side, path) in [("local", local), ("remote", remote)] {
            tx.execute(
                "INSERT INTO roots VALUES (?1, ?2, ?3)",
                params![side, encode(&path), scanner::root_identity(&path)?],
            )?;
        }
        tx.commit()?;
        saved_plan::migrate(&mut connection)?;
        executor::migrate(&mut connection)?;
        Ok(Self {
            connection,
            _lock: lock,
        })
    }

    pub fn open(database: &Path) -> Result<Self> {
        ensure!(
            database.is_file(),
            "Database does not exist; run init first"
        );
        let lock = lock_database(database)?;
        let mut connection =
            Connection::open_with_flags(database, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        let application: i64 = connection.query_row("PRAGMA application_id", [], |r| r.get(0))?;
        let version: i64 = connection.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(
            application == 1415006034 && matches!(version, 2..=6),
            "Unsupported database format; supported versions are 2 through 6. Initialize a new database."
        );
        let platform: String =
            connection.query_row("SELECT platform FROM format", [], |r| r.get(0))?;
        ensure!(
            platform == std::env::consts::OS,
            "Database path encoding belongs to another operating system"
        );
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        connection.execute_batch(
            "PRAGMA synchronous=FULL; PRAGMA cache_size=-8192; PRAGMA temp_store=FILE;",
        )?;
        saved_plan::migrate(&mut connection)?;
        executor::migrate(&mut connection)?;
        Ok(Self {
            connection,
            _lock: lock,
        })
    }

    pub fn roots(&self) -> Result<(PathBuf, PathBuf)> {
        let root = |side: &str| -> Result<PathBuf> {
            let value: Vec<u8> =
                self.connection
                    .query_row("SELECT path FROM roots WHERE side=?1", [side], |r| r.get(0))?;
            decode(value)
        };
        Ok((root("local")?, root("remote")?))
    }

    pub fn record_scan(&mut self) -> Result<(usize, usize)> {
        self.record_scan_with_hook(|_, _, _| Ok(()))
    }

    /// Hooks inject deterministic mutations or I/O failures. Any failure rolls back both trees.
    pub fn record_scan_with_hook(
        &mut self,
        mut hook: impl FnMut(&str, scanner::ScanPoint, &Path) -> Result<()>,
    ) -> Result<(usize, usize)> {
        let (local, remote) = self.roots()?;
        let tx = self.connection.transaction()?;
        // A fixed SQLite page cache bounds scanner-side storage memory. Rows and
        // transaction rollback state spill to the database/WAL, not a Rust tree.
        tx.execute_batch("PRAGMA cache_size=-8192;")?;
        tx.execute(
            "INSERT INTO generations(created) VALUES (?1)",
            [format!("{:?}", SystemTime::now())],
        )?;
        let generation = tx.last_insert_rowid();
        let mut counts = [0; 2];
        {
            let mut insert = tx.prepare("INSERT INTO entries VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
            for (index, (side, root)) in [("local", local), ("remote", remote)]
                .into_iter()
                .enumerate()
            {
                let identity: Vec<u8> =
                    tx.query_row("SELECT identity FROM roots WHERE side=?1", [side], |r| {
                        r.get(0)
                    })?;
                let mut observed = 0;
                scanner::scan_with_identity(
                    &root,
                    Some(&identity),
                    |path, entry| {
                        if executor::is_artifact(&tx, &root, side, path)? {
                            return Ok(());
                        }
                        insert.execute(params![
                            generation,
                            side,
                            encode(path),
                            entry.directory,
                            i64::try_from(entry.size)?,
                            entry.hash
                        ])?;
                        observed += 1;
                        Ok(())
                    },
                    |point, path| hook(side, point, path),
                )?;
                counts[index] = observed;
            }
        }
        tx.execute(
            "DELETE FROM entries WHERE generation < ?1",
            [generation - 1],
        )?;
        tx.execute("DELETE FROM generations WHERE id < ?1", [generation - 1])?;
        tx.commit()?;
        Ok((counts[0], counts[1]))
    }

    /// Both complete observations are committed in one transaction.
    #[cfg(test)]
    fn publish(&mut self, local: &Snapshot, remote: &Snapshot) -> Result<()> {
        let tx = self.connection.transaction()?;
        tx.execute(
            "INSERT INTO generations(created) VALUES (?1)",
            [format!("{:?}", SystemTime::now())],
        )?;
        let generation = tx.last_insert_rowid();
        {
            let mut insert = tx.prepare("INSERT INTO entries VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
            for (side, entries) in [("local", local), ("remote", remote)] {
                for (path, entry) in entries {
                    insert.execute(params![
                        generation,
                        side,
                        encode(path),
                        entry.directory,
                        i64::try_from(entry.size)?,
                        entry.hash
                    ])?;
                }
            }
        }
        tx.execute(
            "DELETE FROM entries WHERE generation < ?1",
            [generation - 1],
        )?;
        tx.execute("DELETE FROM generations WHERE id < ?1", [generation - 1])?;
        tx.commit()?;
        Ok(())
    }

    fn snapshot(&self, generation: i64, side: &str) -> Result<Snapshot> {
        let mut statement = self.connection.prepare(
            "SELECT path, directory, size, hash FROM entries WHERE generation=?1 AND side=?2",
        )?;
        let rows = statement.query_map(params![generation, side], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                Entry {
                    directory: r.get(1)?,
                    size: r.get::<_, i64>(2)? as u64,
                    hash: r.get(3)?,
                },
            ))
        })?;
        let mut result = Snapshot::new();
        for row in rows {
            let (path, entry) = row?;
            result.insert(decode(path)?, entry);
        }
        Ok(result)
    }

    pub fn changes(&self) -> Result<Vec<Change>> {
        let mut changes = vec![];
        self.for_each_change(|change| {
            changes.push(change);
            Ok(())
        })?;
        Ok(changes)
    }

    /// Streams indexed database differences without loading either complete tree.
    pub fn for_each_change(&self, mut emit: impl FnMut(Change) -> Result<()>) -> Result<usize> {
        let generation: i64 =
            self.connection
                .query_row("SELECT COALESCE(MAX(id),0) FROM generations", [], |r| {
                    r.get(0)
                })?;
        let mut count = 0;
        for side in ["local", "remote"] {
            let mut current = self.connection.prepare(
                "SELECT c.path, CASE WHEN p.path IS NULL THEN 'added' ELSE 'modified' END
                 FROM entries c LEFT JOIN entries p
                 ON p.generation=?1 AND p.side=c.side AND p.path=c.path
                 WHERE c.generation=?2 AND c.side=?3 AND
                 (p.path IS NULL OR c.directory!=p.directory OR c.size!=p.size OR c.hash!=p.hash)
                 ORDER BY c.path",
            )?;
            let mut rows = current.query(params![generation - 1, generation, side])?;
            while let Some(row) = rows.next()? {
                emit(Change {
                    side: side.into(),
                    kind: row.get(1)?,
                    path: decode(row.get(0)?)?,
                })?;
                count += 1;
            }
            let mut removed = self.connection.prepare(
                "SELECT p.path FROM entries p LEFT JOIN entries c
                 ON c.generation=?2 AND c.side=p.side AND c.path=p.path
                 WHERE p.generation=?1 AND p.side=?3 AND c.path IS NULL ORDER BY p.path",
            )?;
            let mut rows = removed.query(params![generation - 1, generation, side])?;
            while let Some(row) = rows.next()? {
                emit(Change {
                    side: side.into(),
                    kind: "deleted".into(),
                    path: decode(row.get(0)?)?,
                })?;
                count += 1;
            }
        }
        Ok(count)
    }
    pub fn plan(&self) -> Result<Vec<reconcile::Decision>> {
        let generation: i64 =
            self.connection
                .query_row("SELECT COALESCE(MAX(id),0) FROM generations", [], |r| {
                    r.get(0)
                })?;
        ensure!(generation > 0, "Run scan before planning");
        let mut baseline = Snapshot::new();
        let mut statement = self
            .connection
            .prepare("SELECT path, directory, size, hash FROM baseline")?;
        let rows = statement.query_map([], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                Entry {
                    directory: r.get(1)?,
                    size: r.get::<_, i64>(2)? as u64,
                    hash: r.get(3)?,
                },
            ))
        })?;
        for row in rows {
            let (path, entry) = row?;
            baseline.insert(decode(path)?, entry);
        }
        Ok(reconcile::reconcile(
            &baseline,
            &self.snapshot(generation, "local")?,
            &self.snapshot(generation, "remote")?,
        ))
    }

    pub fn operation_graph(&self) -> Result<planner::Graph> {
        let generation: i64 =
            self.connection
                .query_row("SELECT COALESCE(MAX(id),0) FROM generations", [], |r| {
                    r.get(0)
                })?;
        planner::build(
            &self.plan()?,
            &self.snapshot(generation, "local")?,
            &self.snapshot(generation, "remote")?,
        )
    }
}

fn resolve_database_path(database: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(database)?;
    let filename = absolute
        .file_name()
        .context("Database needs a filename")?
        .to_os_string();
    let mut parent = absolute
        .parent()
        .context("Database needs a parent directory")?;
    let mut missing = vec![];
    while !parent.exists() {
        missing.push(
            parent
                .file_name()
                .context("Invalid database parent")?
                .to_os_string(),
        );
        parent = parent.parent().context("Invalid database parent")?;
    }
    let mut resolved = fs::canonicalize(parent)?;
    for component in missing.into_iter().rev() {
        resolved.push(component);
    }
    resolved.push(filename);
    Ok(resolved)
}

fn lock_database(database: &Path) -> Result<DatabaseLock> {
    let mut name = database.as_os_str().to_os_string();
    name.push(".lock");
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(PathBuf::from(name))?;
    fs2::FileExt::try_lock_exclusive(&file)
        .context("Another TwinTree process is using this database")?;
    Ok(DatabaseLock(file))
}

#[cfg(unix)]
fn encode(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}
#[cfg(unix)]
fn decode(bytes: Vec<u8>) -> Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Ok(OsString::from_vec(bytes).into())
}
#[cfg(windows)]
fn encode(path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect()
}
#[cfg(windows)]
fn decode(bytes: Vec<u8>) -> Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let (units, remainder) = bytes.as_chunks::<2>();
    ensure!(remainder.is_empty(), "Invalid Windows path encoding");
    Ok(OsString::from_wide(
        &units
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect::<Vec<_>>(),
    )
    .into())
}

#[cfg(test)]
mod store_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn dropping_store_unlocks_even_with_a_duplicated_lock_descriptor() -> Result<()> {
        let directory = tempfile::TempDir::new()?;
        let local = directory.path().join("local");
        let remote = directory.path().join("remote");
        fs::create_dir(&local)?;
        fs::create_dir(&remote)?;
        let database = directory.path().join("state.db");
        let store = Store::initialize(&database, &local, &remote)?;
        let _inherited = store._lock.0.try_clone()?;
        assert!(Store::open(&database).is_err());
        drop(store);
        Store::open(&database)?;
        Ok(())
    }

    #[test]
    fn failed_publication_rolls_back_the_entire_generation() {
        let directory = tempfile::TempDir::new().unwrap();
        let local = directory.path().join("local");
        let remote = directory.path().join("remote");
        fs::create_dir(&local).unwrap();
        fs::create_dir(&remote).unwrap();
        fs::write(local.join("original"), b"retained").unwrap();
        let mut store =
            Store::initialize(&directory.path().join("state.db"), &local, &remote).unwrap();
        store.record_scan().unwrap();
        let invalid = [(
            PathBuf::from("invalid"),
            Entry {
                directory: false,
                size: u64::MAX,
                hash: vec![],
            },
        )]
        .into_iter()
        .collect();
        assert!(store.publish(&Snapshot::new(), &invalid).is_err());
        let changes = store.changes().unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, Path::new("original"));
        assert_eq!(changes[0].kind, "added");
    }
}
