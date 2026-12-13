use crate::Snapshot;
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Accept,
    Upload,
    Download,
    DeleteLocal,
    DeleteRemote,
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub path: PathBuf,
    pub action: Action,
}

/// A baseline contains only previously agreed states, never previous observations.
/// Conflicting ancestors suppress descendant actions until explicitly resolved.
pub fn reconcile(baseline: &Snapshot, local: &Snapshot, remote: &Snapshot) -> Vec<Decision> {
    let paths: BTreeSet<_> = baseline
        .keys()
        .chain(local.keys())
        .chain(remote.keys())
        .cloned()
        .collect();
    let mut conflicts: Vec<PathBuf> = vec![];
    let mut decisions = vec![];
    for path in paths {
        if conflicts.iter().any(|ancestor| path.starts_with(ancestor)) {
            continue;
        }
        let b = baseline.get(&path);
        let l = local.get(&path);
        let r = remote.get(&path);
        let baseline_directory = b.is_some_and(|entry| entry.directory);
        let replaced_directory = baseline_directory && (l != b || r != b);
        let action = if l == r || (l.is_some_and(|e| e.directory) && r.is_some_and(|e| e.directory))
        {
            Action::Accept
        } else if replaced_directory
            && subtree_changed(&path, baseline, local)
            && subtree_changed(&path, baseline, remote)
        {
            Action::Conflict
        } else if l == b {
            if r.is_some() {
                Action::Download
            } else {
                Action::DeleteLocal
            }
        } else if r == b {
            if l.is_some() {
                Action::Upload
            } else {
                Action::DeleteRemote
            }
        } else {
            Action::Conflict
        };
        if action == Action::Conflict {
            conflicts.push(path.clone());
        }
        decisions.push(Decision { path, action });
    }
    decisions
}

fn subtree_changed(path: &std::path::Path, baseline: &Snapshot, current: &Snapshot) -> bool {
    baseline
        .iter()
        .filter(|(p, _)| p.starts_with(path))
        .any(|(p, e)| current.get(p) != Some(e))
        || current
            .iter()
            .filter(|(p, _)| p.starts_with(path))
            .any(|(p, e)| baseline.get(p) != Some(e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Entry;

    fn tree(value: Option<u8>) -> Snapshot {
        value
            .map(|v| {
                (
                    PathBuf::from("file"),
                    Entry {
                        directory: false,
                        size: 1,
                        hash: vec![v],
                    },
                )
            })
            .into_iter()
            .collect()
    }

    #[test]
    fn three_way_decision_matrix() {
        use Action::*;
        let cases = [
            (None, Some(1), None, Upload),
            (None, None, Some(1), Download),
            (Some(1), Some(2), Some(1), Upload),
            (Some(1), Some(1), Some(2), Download),
            (Some(1), None, Some(1), DeleteRemote),
            (Some(1), Some(1), None, DeleteLocal),
            (Some(1), None, Some(2), Conflict),
            (Some(1), Some(2), None, Conflict),
            (Some(1), Some(2), Some(3), Conflict),
            (None, Some(1), Some(2), Conflict),
            (Some(1), Some(2), Some(2), Accept),
            (Some(1), None, None, Accept),
        ];
        for (b, l, r, expected) in cases {
            assert_eq!(
                reconcile(&tree(b), &tree(l), &tree(r))[0].action,
                expected,
                "baseline={b:?}, local={l:?}, remote={r:?}"
            );
        }
    }

    #[test]
    fn deleted_directory_conflicts_with_edited_descendant() {
        let mut baseline = Snapshot::new();
        baseline.insert(
            "folder".into(),
            Entry {
                directory: true,
                size: 0,
                hash: vec![],
            },
        );
        baseline.insert(
            "folder/file".into(),
            Entry {
                directory: false,
                size: 1,
                hash: vec![1],
            },
        );
        let mut remote = baseline.clone();
        remote
            .get_mut(std::path::Path::new("folder/file"))
            .unwrap()
            .hash = vec![2];
        let result = reconcile(&baseline, &Snapshot::new(), &remote);
        assert_eq!(
            result,
            vec![Decision {
                path: "folder".into(),
                action: Action::Conflict
            }]
        );
    }

    #[test]
    fn swapping_replicas_swaps_direction_for_every_single_file_state() {
        use Action::*;
        for b in [None, Some(1), Some(2), Some(3)] {
            for l in [None, Some(1), Some(2), Some(3)] {
                for r in [None, Some(1), Some(2), Some(3)] {
                    let forward = reconcile(&tree(b), &tree(l), &tree(r));
                    let backward = reconcile(&tree(b), &tree(r), &tree(l));
                    assert_eq!(forward.len(), backward.len());
                    if let Some(decision) = forward.first() {
                        let expected = match decision.action {
                            Upload => Download,
                            Download => Upload,
                            DeleteLocal => DeleteRemote,
                            DeleteRemote => DeleteLocal,
                            other => other,
                        };
                        assert_eq!(backward[0].action, expected);
                    }
                }
            }
        }
    }
}
