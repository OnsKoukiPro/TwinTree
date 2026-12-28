use crate::{
    Snapshot,
    reconcile::{Action, Decision},
};
use anyhow::{Result, bail, ensure};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
};

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Local,
    Remote,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "side", rename_all = "snake_case")]
pub enum Operation {
    CreateDirectory(Side),
    StageFile(Side),
    PublishFile(Side),
    MoveToTrash(Side),
    CommitBaseline,
    ReportConflict,
}

#[derive(Clone, Debug)]
pub struct Node {
    pub id: usize,
    pub path: PathBuf,
    pub operation: Operation,
    pub dependencies: BTreeSet<usize>,
    pub expected_local: Option<crate::Entry>,
    pub expected_remote: Option<crate::Entry>,
}

#[derive(Debug, Default)]
pub struct Graph {
    pub nodes: Vec<Node>,
}

impl Graph {
    pub fn to_json(&self) -> Result<serde_json::Value> {
        let nodes = self
            .ordered()?
            .into_iter()
            .map(|node| {
                serde_json::json!({
                    "id": node.id,
                    "path_display": node.path.display().to_string(),
                    "path_native_bytes": crate::encode(&node.path),
                    "operation": node.operation,
                    "dependencies": node.dependencies,
                    "expected_local": node.expected_local,
                    "expected_remote": node.expected_remote,
                })
            })
            .collect::<Vec<_>>();
        Ok(
            serde_json::json!({"format_version": 1, "platform": std::env::consts::OS, "executable": false, "nodes": nodes}),
        )
    }

    fn push(
        &mut self,
        path: &std::path::Path,
        operation: Operation,
        dependencies: &[usize],
    ) -> usize {
        let id = self.nodes.len();
        self.nodes.push(Node {
            id,
            path: path.into(),
            operation,
            dependencies: dependencies.iter().copied().collect(),
            expected_local: None,
            expected_remote: None,
        });
        id
    }

    pub fn ordered(&self) -> Result<Vec<&Node>> {
        let mut remaining = Vec::with_capacity(self.nodes.len());
        let mut dependents = vec![Vec::new(); self.nodes.len()];
        let mut ready = VecDeque::new();
        let mut result = Vec::with_capacity(self.nodes.len());
        for (id, node) in self.nodes.iter().enumerate() {
            ensure!(
                id == node.id,
                "Operation identifiers must match graph positions"
            );
            ensure!(
                node.dependencies.iter().all(|d| *d < self.nodes.len()),
                "Missing dependency"
            );
            remaining.push(node.dependencies.len());
            if node.dependencies.is_empty() {
                ready.push_back(id);
            }
            for dependency in &node.dependencies {
                dependents[*dependency].push(id);
            }
        }
        // Kahn's algorithm visits each node and dependency once. Queue insertion
        // follows node order, so independent operations have a reproducible order.
        while let Some(id) = ready.pop_front() {
            result.push(&self.nodes[id]);
            for dependent in &dependents[id] {
                remaining[*dependent] -= 1;
                if remaining[*dependent] == 0 {
                    ready.push_back(*dependent);
                }
            }
        }
        if result.len() != self.nodes.len() {
            bail!("Operation graph contains a cycle");
        }
        Ok(result)
    }
}

/// Produces a reviewable plan only. These operations are not yet executable.
pub fn build(decisions: &[Decision], local: &Snapshot, remote: &Snapshot) -> Result<Graph> {
    let mut graph = Graph::default();
    let mut creates = BTreeMap::new();
    let mut removals: Vec<(PathBuf, Side, usize)> = vec![];
    for decision in decisions {
        let path = &decision.path;
        match decision.action {
            Action::Conflict => {
                graph.push(path, Operation::ReportConflict, &[]);
            }
            Action::Accept => {
                graph.push(path, Operation::CommitBaseline, &[]);
            }
            action => {
                let (side, source, destination, deleting) = match action {
                    Action::Upload => (Side::Remote, local, remote, false),
                    Action::Download => (Side::Local, remote, local, false),
                    Action::DeleteLocal => (Side::Local, remote, local, true),
                    Action::DeleteRemote => (Side::Remote, local, remote, true),
                    _ => unreachable!(),
                };
                let mut dependencies = vec![];
                if let Some(parent) = path.parent().and_then(|p| creates.get(p)).copied() {
                    dependencies.push(parent);
                }
                let stage = if !deleting && source.get(path).is_some_and(|e| !e.directory) {
                    Some(graph.push(path, Operation::StageFile(side), &[]))
                } else {
                    None
                };
                let removing = deleting || destination.contains_key(path);
                if removing {
                    let stage_dependencies: Vec<_> = stage.into_iter().collect();
                    let id = graph.push(path, Operation::MoveToTrash(side), &stage_dependencies);
                    removals.push((path.clone(), side, id));
                    dependencies.push(id);
                }
                if !deleting {
                    let entry = source
                        .get(path)
                        .ok_or_else(|| anyhow::anyhow!("Missing planned source"))?;
                    if entry.directory {
                        let id = graph.push(path, Operation::CreateDirectory(side), &dependencies);
                        creates.insert(path.clone(), id);
                        dependencies = vec![id];
                    } else {
                        dependencies.push(stage.expect("File transfers have staging nodes"));
                        let publish = graph.push(path, Operation::PublishFile(side), &dependencies);
                        dependencies = vec![publish];
                    }
                }
                graph.push(path, Operation::CommitBaseline, &dependencies);
            }
        }
    }
    let removal_ids: BTreeMap<_, _> = removals
        .iter()
        .map(|(path, side, id)| ((*side, path.as_path()), *id))
        .collect();
    // Linking only the nearest removed ancestor preserves descendant-first
    // ordering transitively without comparing every pair or adding redundant edges.
    for (path, side, child) in &removals {
        for ancestor in path.ancestors().skip(1) {
            if let Some(parent) = removal_ids.get(&(*side, ancestor)) {
                graph.nodes[*parent].dependencies.insert(*child);
                break;
            }
        }
    }
    for node in &mut graph.nodes {
        node.expected_local = local.get(&node.path).cloned();
        node.expected_remote = remote.get(&node.path).cloned();
    }
    graph.ordered()?;
    Ok(graph)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Entry;

    #[test]
    fn directory_creation_precedes_child_publication() {
        let local = [
            (
                PathBuf::from("folder"),
                Entry {
                    directory: true,
                    size: 0,
                    hash: vec![],
                },
            ),
            (
                PathBuf::from("folder/file"),
                Entry {
                    directory: false,
                    size: 1,
                    hash: vec![1],
                },
            ),
        ]
        .into_iter()
        .collect();
        let decisions = crate::reconcile::reconcile(&Snapshot::new(), &local, &Snapshot::new());
        let graph = build(&decisions, &local, &Snapshot::new()).unwrap();
        let ordered = graph.ordered().unwrap();
        let parent = ordered
            .iter()
            .position(|n| matches!(n.operation, Operation::CreateDirectory(_)))
            .unwrap();
        let publish = ordered
            .iter()
            .position(|n| matches!(n.operation, Operation::PublishFile(_)))
            .unwrap();
        assert!(parent < publish);
    }

    #[test]
    fn cycles_are_rejected() {
        let mut graph = Graph::default();
        graph.push(std::path::Path::new("a"), Operation::CommitBaseline, &[1]);
        graph.push(std::path::Path::new("b"), Operation::CommitBaseline, &[0]);
        assert!(graph.ordered().is_err());
    }

    #[test]
    fn invalid_identifiers_and_dependencies_are_rejected() {
        let mut graph = Graph::default();
        graph.push(std::path::Path::new("a"), Operation::CommitBaseline, &[1]);
        assert!(
            graph
                .ordered()
                .unwrap_err()
                .to_string()
                .contains("Missing dependency")
        );
        graph.nodes[0].dependencies.clear();
        graph.nodes[0].id = 1;
        assert!(
            graph
                .ordered()
                .unwrap_err()
                .to_string()
                .contains("identifiers")
        );
    }

    #[test]
    fn empty_graph_and_self_dependency_are_handled() {
        let mut graph = Graph::default();
        assert!(graph.ordered().unwrap().is_empty());
        graph.push(std::path::Path::new("a"), Operation::CommitBaseline, &[0]);
        assert!(graph.ordered().unwrap_err().to_string().contains("cycle"));
    }

    #[test]
    fn independent_work_does_not_hide_a_cycle() {
        let mut graph = Graph::default();
        for dependencies in [&[][..], &[2][..], &[1][..]] {
            graph.push(
                std::path::Path::new("a"),
                Operation::CommitBaseline,
                dependencies,
            );
        }
        assert!(graph.ordered().is_err());
        assert!(graph.to_json().is_err());
    }

    #[test]
    fn reverse_chain_scales_without_repeated_graph_scans() {
        let count = 20_000;
        let mut graph = Graph::default();
        for id in 0..count {
            let dependencies = if id + 1 < count { vec![id + 1] } else { vec![] };
            graph.push(
                std::path::Path::new("a"),
                Operation::CommitBaseline,
                &dependencies,
            );
        }
        let ids: Vec<_> = graph
            .ordered()
            .unwrap()
            .iter()
            .map(|node| node.id)
            .collect();
        assert_eq!(ids, (0..count).rev().collect::<Vec<_>>());
    }

    #[test]
    fn branching_dependencies_are_ordered_reproducibly() {
        let mut graph = Graph::default();
        for dependencies in [&[][..], &[][..], &[0, 1][..], &[0][..], &[2, 3][..]] {
            graph.push(
                std::path::Path::new("a"),
                Operation::CommitBaseline,
                dependencies,
            );
        }
        let ids: Vec<_> = graph
            .ordered()
            .unwrap()
            .iter()
            .map(|node| node.id)
            .collect();
        assert_eq!(ids, vec![0, 1, 3, 2, 4]);
        let repeated: Vec<_> = graph
            .ordered()
            .unwrap()
            .iter()
            .map(|node| node.id)
            .collect();
        assert_eq!(ids, repeated);
    }

    #[test]
    fn replacement_stages_then_preserves_old_content_then_publishes() {
        let old = Entry {
            directory: false,
            size: 1,
            hash: vec![1],
        };
        let new = Entry {
            directory: false,
            size: 1,
            hash: vec![2],
        };
        let local = [(PathBuf::from("file"), new)].into_iter().collect();
        let remote = [(PathBuf::from("file"), old)].into_iter().collect();
        let graph = build(
            &[Decision {
                path: "file".into(),
                action: Action::Upload,
            }],
            &local,
            &remote,
        )
        .unwrap();
        let operations: Vec<_> = graph
            .ordered()
            .unwrap()
            .into_iter()
            .map(|n| n.operation.clone())
            .collect();
        assert_eq!(
            operations,
            vec![
                Operation::StageFile(Side::Remote),
                Operation::MoveToTrash(Side::Remote),
                Operation::PublishFile(Side::Remote),
                Operation::CommitBaseline
            ]
        );
    }

    #[test]
    fn children_move_to_trash_before_parent_removal() {
        let remote = [
            (
                PathBuf::from("folder"),
                Entry {
                    directory: true,
                    size: 0,
                    hash: vec![],
                },
            ),
            (
                PathBuf::from("folder/file"),
                Entry {
                    directory: false,
                    size: 1,
                    hash: vec![1],
                },
            ),
        ]
        .into_iter()
        .collect();
        let decisions = crate::reconcile::reconcile(&remote, &Snapshot::new(), &remote);
        let graph = build(&decisions, &Snapshot::new(), &remote).unwrap();
        let removals: Vec<_> = graph
            .ordered()
            .unwrap()
            .into_iter()
            .filter(|n| matches!(n.operation, Operation::MoveToTrash(_)))
            .map(|n| n.path.clone())
            .collect();
        assert_eq!(
            removals,
            vec![PathBuf::from("folder/file"), PathBuf::from("folder")]
        );
    }

    #[test]
    fn removal_dependencies_use_nearest_ancestor_even_with_reversed_input() {
        let decisions: Vec<_> = ["tree/branch/gap/leaf", "tree/branch", "tree"]
            .into_iter()
            .map(|path| Decision {
                path: path.into(),
                action: Action::DeleteLocal,
            })
            .collect();
        let graph = build(&decisions, &Snapshot::new(), &Snapshot::new()).unwrap();
        let removals: Vec<_> = graph
            .nodes
            .iter()
            .filter(|node| node.operation == Operation::MoveToTrash(Side::Local))
            .collect();
        assert!(removals[0].dependencies.is_empty());
        assert_eq!(removals[1].dependencies, BTreeSet::from([removals[0].id]));
        assert_eq!(removals[2].dependencies, BTreeSet::from([removals[1].id]));
        let ordered: Vec<_> = graph
            .ordered()
            .unwrap()
            .into_iter()
            .filter(|node| node.operation == Operation::MoveToTrash(Side::Local))
            .map(|node| node.path.clone())
            .collect();
        assert_eq!(
            ordered,
            decisions.iter().map(|d| d.path.clone()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn removal_dependencies_respect_side_and_path_components() {
        let decisions: Vec<_> = [
            ("tree", Action::DeleteLocal),
            ("tree/branch", Action::DeleteRemote),
            ("tree/branch/leaf", Action::DeleteLocal),
            ("treehouse/file", Action::DeleteLocal),
        ]
        .into_iter()
        .map(|(path, action)| Decision {
            path: path.into(),
            action,
        })
        .collect();
        let graph = build(&decisions, &Snapshot::new(), &Snapshot::new()).unwrap();
        let removals: Vec<_> = graph
            .nodes
            .iter()
            .filter(|node| matches!(node.operation, Operation::MoveToTrash(_)))
            .collect();
        assert_eq!(removals[0].dependencies, BTreeSet::from([removals[2].id]));
        assert!(
            removals[1..]
                .iter()
                .all(|node| node.dependencies.is_empty())
        );
    }

    #[test]
    fn wide_removal_tree_has_one_dependency_per_child() {
        let count = 20_000;
        let mut decisions = vec![Decision {
            path: "tree".into(),
            action: Action::DeleteRemote,
        }];
        decisions.extend((0..count).map(|id| Decision {
            path: PathBuf::from(format!("tree/file-{id}")),
            action: Action::DeleteRemote,
        }));
        let graph = build(&decisions, &Snapshot::new(), &Snapshot::new()).unwrap();
        assert_eq!(graph.nodes[0].dependencies.len(), count);
        assert_eq!(
            graph
                .nodes
                .iter()
                .map(|node| node.dependencies.len())
                .sum::<usize>(),
            2 * count + 1
        );
        let removals: Vec<_> = graph
            .ordered()
            .unwrap()
            .into_iter()
            .filter(|node| matches!(node.operation, Operation::MoveToTrash(_)))
            .collect();
        assert_eq!(removals.len(), count + 1);
        assert_eq!(removals.last().unwrap().path, PathBuf::from("tree"));
    }
}
