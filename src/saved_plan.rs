//! Durable, non-executable plans. Validation is a point-in-time observation,
//! not permission for an executor to skip its own checks before each mutation.
use crate::{Entry, Snapshot, Store, decode, encode, planner, scanner};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use std::collections::BTreeSet;

pub(crate) fn migrate(connection: &mut Connection) -> Result<()> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version >= 3 {
        return Ok(());
    }
    ensure!(version == 2, "Unsupported database version");
    let tx = connection.transaction()?;
    tx.execute_batch(
        "CREATE TABLE plans (id INTEGER PRIMARY KEY AUTOINCREMENT, format INTEGER NOT NULL,
            generation INTEGER NOT NULL);
         CREATE TABLE plan_nodes (plan INTEGER NOT NULL, id INTEGER NOT NULL, path BLOB NOT NULL,
            operation TEXT NOT NULL, expected_local TEXT NOT NULL, expected_remote TEXT NOT NULL,
            PRIMARY KEY(plan,id));
         CREATE TABLE plan_dependencies (plan INTEGER NOT NULL, node INTEGER NOT NULL,
            dependency INTEGER NOT NULL, PRIMARY KEY(plan,node,dependency));
         CREATE TABLE plan_inputs (plan INTEGER NOT NULL, side TEXT NOT NULL, path BLOB NOT NULL,
            directory INTEGER NOT NULL, size INTEGER NOT NULL, hash BLOB NOT NULL,
            PRIMARY KEY(plan,side,path));
         PRAGMA user_version=3;",
    )?;
    tx.commit()?;
    Ok(())
}

/// Operation identities are the pair (plan id, node id). Neither changes on reload.
#[derive(Debug)]
pub struct SavedPlan {
    pub id: i64,
    pub generation: i64,
    pub graph: planner::Graph,
}

impl Store {
    /// Saves a plan from the last complete scan, without modifying either tree.
    pub fn save_plan(&mut self) -> Result<SavedPlan> {
        self.save_plan_with_hook(|| Ok(()))
    }

    fn save_plan_with_hook(
        &mut self,
        mut boundary: impl FnMut() -> Result<()>,
    ) -> Result<SavedPlan> {
        let graph = self.operation_graph()?;
        graph.ordered()?;
        let tx = self.connection.transaction()?;
        let generation: i64 = tx.query_row("SELECT MAX(id) FROM generations", [], |r| r.get(0))?;
        tx.execute(
            "INSERT INTO plans(format,generation) VALUES (1,?1)",
            [generation],
        )?;
        let id = tx.last_insert_rowid();
        boundary()?;
        for node in &graph.nodes {
            tx.execute(
                "INSERT INTO plan_nodes VALUES (?1,?2,?3,?4,?5,?6)",
                params![
                    id,
                    i64::try_from(node.id)?,
                    encode(&node.path),
                    serde_json::to_string(&node.operation)?,
                    serde_json::to_string(&node.expected_local)?,
                    serde_json::to_string(&node.expected_remote)?
                ],
            )?;
            for dependency in &node.dependencies {
                tx.execute(
                    "INSERT INTO plan_dependencies VALUES (?1,?2,?3)",
                    params![id, i64::try_from(node.id)?, i64::try_from(*dependency)?],
                )?;
            }
            boundary()?;
        }
        tx.execute(
            "INSERT INTO plan_inputs SELECT ?1,side,path,directory,size,hash FROM entries WHERE generation=?2",
            params![id, generation],
        )?;
        tx.execute(
            "INSERT INTO plan_inputs SELECT ?1,'baseline',path,directory,size,hash FROM baseline",
            [id],
        )?;
        boundary()?;
        tx.commit()?;
        Ok(SavedPlan {
            id,
            generation,
            graph,
        })
    }

    pub fn load_plan(&self, id: i64) -> Result<SavedPlan> {
        let (format, generation): (i64, i64) = self
            .connection
            .query_row(
                "SELECT format,generation FROM plans WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .context("Saved plan does not exist")?;
        ensure!(format == 1, "Unsupported saved plan format");
        let mut graph = planner::Graph::default();
        let mut statement = self.connection.prepare(
            "SELECT id,path,operation,expected_local,expected_remote FROM plan_nodes WHERE plan=?1 ORDER BY id",
        )?;
        let mut rows = statement.query([id])?;
        while let Some(row) = rows.next()? {
            graph.nodes.push(planner::Node {
                id: usize::try_from(row.get::<_, i64>(0)?)?,
                path: decode(row.get(1)?)?,
                operation: serde_json::from_str(&row.get::<_, String>(2)?)?,
                expected_local: serde_json::from_str(&row.get::<_, String>(3)?)?,
                expected_remote: serde_json::from_str(&row.get::<_, String>(4)?)?,
                dependencies: BTreeSet::new(),
            });
        }
        let mut statement = self.connection.prepare(
            "SELECT node,dependency FROM plan_dependencies WHERE plan=?1 ORDER BY node,dependency",
        )?;
        let mut rows = statement.query([id])?;
        while let Some(row) = rows.next()? {
            let node = usize::try_from(row.get::<_, i64>(0)?)?;
            let dependency = usize::try_from(row.get::<_, i64>(1)?)?;
            graph
                .nodes
                .get_mut(node)
                .context("Missing dependency owner")?
                .dependencies
                .insert(dependency);
        }
        graph.ordered()?;
        Ok(SavedPlan {
            id,
            generation,
            graph,
        })
    }

    fn plan_input(&self, id: i64, side: &str) -> Result<Snapshot> {
        let mut statement = self.connection.prepare(
            "SELECT path,directory,size,hash FROM plan_inputs WHERE plan=?1 AND side=?2",
        )?;
        let mut rows = statement.query(params![id, side])?;
        let mut snapshot = Snapshot::new();
        while let Some(row) = rows.next()? {
            snapshot.insert(
                decode(row.get(0)?)?,
                Entry {
                    directory: row.get(1)?,
                    size: u64::try_from(row.get::<_, i64>(2)?)?,
                    hash: row.get(3)?,
                },
            );
        }
        Ok(snapshot)
    }

    /// Rescans both roots against saved inputs, including paths without operations.
    /// This does not publish scans, mark a plan executable, or mutate its assumptions.
    pub fn validate_plan(&self, id: i64) -> Result<()> {
        self.load_plan(id)?;
        let expected = self.plan_input(id, "baseline")?;
        let mut baseline = Snapshot::new();
        let mut statement = self
            .connection
            .prepare("SELECT path,directory,size,hash FROM baseline")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            baseline.insert(
                decode(row.get(0)?)?,
                Entry {
                    directory: row.get(1)?,
                    size: u64::try_from(row.get::<_, i64>(2)?)?,
                    hash: row.get(3)?,
                },
            );
        }
        ensure!(baseline == expected, "Stale plan: baseline changed");
        let (local, remote) = self.roots()?;
        for (side, root) in [("local", local), ("remote", remote)] {
            let identity: Vec<u8> = self.connection.query_row(
                "SELECT identity FROM roots WHERE side=?1",
                [side],
                |r| r.get(0),
            )?;
            let mut expected = self.plan_input(id, side)?;
            scanner::scan_with_identity(
                &root,
                Some(&identity),
                |path, entry| {
                    if crate::executor::is_artifact(&self.connection, &root, side, path)? {
                        return Ok(());
                    }
                    ensure!(
                        expected.remove(path).as_ref() == Some(entry),
                        "Stale plan: {side} path changed: {}",
                        path.display()
                    );
                    Ok(())
                },
                |_, _| Ok(()),
            )?;
            ensure!(expected.is_empty(), "Stale plan: {side} paths disappeared");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf, process::Command};
    use tempfile::TempDir;

    fn fixture() -> (TempDir, Store, PathBuf) {
        let dir = TempDir::new().unwrap();
        let local = dir.path().join("local");
        let remote = dir.path().join("remote");
        fs::create_dir(&local).unwrap();
        fs::create_dir(&remote).unwrap();
        fs::create_dir(local.join("folder")).unwrap();
        fs::write(local.join("folder/file"), b"original").unwrap();
        let mut store = Store::initialize(&dir.path().join("state.db"), &local, &remote).unwrap();
        store.record_scan().unwrap();
        (dir, store, local)
    }

    #[test]
    fn restart_preserves_ids_graph_inputs_and_pruned_generations() -> Result<()> {
        let (dir, mut store, _) = fixture();
        let saved = store.save_plan()?;
        let json = saved.graph.to_json()?;
        store.record_scan()?;
        store.record_scan()?;
        drop(store);
        let mut store = Store::open(&dir.path().join("state.db"))?;
        let loaded = store.load_plan(saved.id)?;
        assert_eq!(loaded.generation, saved.generation);
        assert_eq!(loaded.graph.to_json()?, json);
        store.validate_plan(saved.id)?;
        assert!(store.save_plan()?.id > saved.id);
        assert!(store.load_plan(i64::MAX).is_err());
        Ok(())
    }

    #[test]
    fn version_two_migration_preserves_observations() -> Result<()> {
        let (dir, store, _) = fixture();
        let before = store.operation_graph()?.to_json()?;
        store.connection.execute_batch(
            "DROP TABLE execution_directories; DROP TABLE cleanups; DROP TABLE executions; DROP TABLE plan_dependencies; DROP TABLE plan_nodes; DROP TABLE plan_inputs;
             DROP TABLE plans; PRAGMA user_version=2;",
        )?;
        drop(store);
        let mut store = Store::open(&dir.path().join("state.db"))?;
        let saved = store.save_plan()?;
        assert_eq!(saved.graph.to_json()?, before);
        store.validate_plan(saved.id)?;
        Ok(())
    }

    #[test]
    fn root_replacement_and_remote_edits_are_rejected() -> Result<()> {
        for replace_root in [false, true] {
            let (dir, mut store, _) = fixture();
            let saved = store.save_plan()?;
            let remote = dir.path().join("remote");
            if replace_root {
                fs::rename(&remote, dir.path().join("original-remote"))?;
                fs::create_dir(&remote)?;
            } else {
                fs::write(remote.join("new-file"), b"unexpected destination")?;
            }
            assert!(store.validate_plan(saved.id).is_err());
        }
        Ok(())
    }

    #[test]
    fn native_paths_survive_save_and_reload() -> Result<()> {
        let (_dir, mut store, local) = fixture();
        #[cfg(unix)]
        let name = {
            use std::os::unix::ffi::OsStringExt;
            std::ffi::OsString::from_vec(vec![b'f', 0xff])
        };
        #[cfg(windows)]
        let name = {
            use std::os::windows::ffi::OsStringExt;
            std::ffi::OsString::from_wide(&[0x66, 0xd800])
        };
        fs::write(local.join(&name), b"native path")?;
        store.record_scan()?;
        let saved = store.save_plan()?;
        let loaded = store.load_plan(saved.id)?;
        assert!(
            loaded
                .graph
                .nodes
                .iter()
                .any(|node| node.path.as_os_str() == name.as_os_str())
        );
        assert_eq!(loaded.graph.to_json()?, saved.graph.to_json()?);
        store.validate_plan(saved.id)?;
        Ok(())
    }

    #[test]
    fn malformed_saved_dependencies_fail_closed() -> Result<()> {
        let (_dir, mut store, _) = fixture();
        let saved = store.save_plan()?;
        store.connection.execute(
            "INSERT INTO plan_dependencies VALUES (?1,0,9999)",
            [saved.id],
        )?;
        assert!(store.load_plan(saved.id).is_err());
        assert!(store.validate_plan(saved.id).is_err());
        Ok(())
    }

    #[test]
    fn empty_plan_requires_a_scan_and_detects_new_paths() -> Result<()> {
        let dir = TempDir::new()?;
        let local = dir.path().join("local");
        let remote = dir.path().join("remote");
        fs::create_dir(&local)?;
        fs::create_dir(&remote)?;
        let mut store = Store::initialize(&dir.path().join("state.db"), &local, &remote)?;
        assert!(store.save_plan().is_err());
        store.record_scan()?;
        let saved = store.save_plan()?;
        assert!(store.load_plan(saved.id)?.graph.nodes.is_empty());
        store.validate_plan(saved.id)?;
        fs::write(remote.join("new"), b"new")?;
        assert!(store.validate_plan(saved.id).is_err());
        Ok(())
    }

    #[test]
    fn edits_additions_deletions_and_baseline_changes_reject_stale_plans() -> Result<()> {
        for mutation in 0..4 {
            let (_dir, mut store, local) = fixture();
            let saved = store.save_plan()?;
            match mutation {
                0 => fs::write(local.join("folder/file"), b"modified")?,
                1 => fs::write(local.join("new"), b"new")?,
                2 => fs::remove_file(local.join("folder/file"))?,
                _ => {
                    store.connection.execute(
                        "INSERT INTO baseline VALUES (?1,0,0,X'')",
                        [encode(std::path::Path::new("new"))],
                    )?;
                }
            }
            assert!(
                store
                    .validate_plan(saved.id)
                    .unwrap_err()
                    .to_string()
                    .contains("Stale plan")
            );
        }
        Ok(())
    }

    #[test]
    fn every_failed_save_boundary_rolls_back() -> Result<()> {
        let (_dir, mut store, _) = fixture();
        let original = store.save_plan()?;
        for fail_at in 0..original.graph.nodes.len() + 2 {
            let mut boundary = 0;
            assert!(
                store
                    .save_plan_with_hook(|| {
                        let fail = boundary == fail_at;
                        boundary += 1;
                        ensure!(!fail, "Injected failure");
                        Ok(())
                    })
                    .is_err()
            );
            let count: i64 = store
                .connection
                .query_row("SELECT COUNT(*) FROM plans", [], |r| r.get(0))?;
            assert_eq!(count, 1);
            for table in ["plan_nodes", "plan_dependencies", "plan_inputs"] {
                let orphaned: i64 = store.connection.query_row(
                    &format!("SELECT COUNT(*) FROM {table} WHERE plan!=?1"),
                    [original.id],
                    |r| r.get(0),
                )?;
                assert_eq!(orphaned, 0);
            }
        }
        store.validate_plan(original.id)?;
        Ok(())
    }

    #[test]
    fn interrupted_save_child() -> Result<()> {
        let Some(database) = std::env::var_os("TWINTREE_INTERRUPTED_PLAN_DB") else {
            return Ok(());
        };
        let mut store = Store::open(std::path::Path::new(&database))?;
        let count = store.operation_graph()?.nodes.len() + 2;
        let mut boundary = 0;
        store.save_plan_with_hook(|| {
            boundary += 1;
            if boundary == count {
                std::process::exit(73);
            }
            Ok(())
        })?;
        panic!("Child did not exit during transaction")
    }

    #[test]
    fn process_exit_before_commit_preserves_only_complete_plans() -> Result<()> {
        let (dir, mut store, _) = fixture();
        let original = store.save_plan()?;
        drop(store);
        let database = dir.path().join("state.db");
        let status = Command::new(std::env::current_exe()?)
            .args(["--exact", "saved_plan::tests::interrupted_save_child"])
            .env("TWINTREE_INTERRUPTED_PLAN_DB", &database)
            .status()?;
        assert_eq!(status.code(), Some(73));
        let store = Store::open(&database)?;
        let count: i64 = store
            .connection
            .query_row("SELECT COUNT(*) FROM plans", [], |r| r.get(0))?;
        assert_eq!(count, 1);
        store.validate_plan(original.id)?;
        Ok(())
    }
}
