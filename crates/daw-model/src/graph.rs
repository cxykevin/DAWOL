// SPDX-License-Identifier: AGPL-3.0-or-later

//! Subproject graph checks: cycles, depth and node limits.

use std::collections::{BTreeMap, BTreeSet};

use crate::project::{ProjectError, MAX_SUBPROJECT_DEPTH, MAX_SUBPROJECT_NODES};

/// Returns a cycle path when the directed graph contains a cycle.
///
/// Edges are `(parent_doc_id, child_doc_id)`.  The returned path starts and
/// ends with the same document, e.g. `["A", "B", "A"]`.
#[must_use]
pub fn detect_subproject_cycle(edges: &[(String, String)]) -> Option<Vec<String>> {
    let mut adjacency: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (parent, child) in edges {
        adjacency
            .entry(parent.as_str())
            .or_default()
            .push(child.as_str());
        adjacency.entry(child.as_str()).or_default();
    }
    let mut state: BTreeMap<&str, u8> = BTreeMap::new();
    let mut stack: Vec<&str> = Vec::new();

    fn dfs<'a>(
        node: &'a str,
        adjacency: &BTreeMap<&'a str, Vec<&'a str>>,
        state: &mut BTreeMap<&'a str, u8>,
        stack: &mut Vec<&'a str>,
    ) -> Option<Vec<String>> {
        state.insert(node, 1);
        stack.push(node);
        if let Some(children) = adjacency.get(node) {
            for &child in children {
                match state.get(child).copied().unwrap_or(0) {
                    0 => {
                        if let Some(path) = dfs(child, adjacency, state, stack) {
                            return Some(path);
                        }
                    }
                    1 => {
                        let start = stack.iter().position(|&item| item == child).unwrap_or(0);
                        let mut path: Vec<String> = stack[start..]
                            .iter()
                            .map(|item| (*item).to_string())
                            .collect();
                        path.push(child.to_string());
                        return Some(path);
                    }
                    _ => {}
                }
            }
        }
        stack.pop();
        state.insert(node, 2);
        None
    }

    let nodes: Vec<&str> = adjacency.keys().copied().collect();
    for node in nodes {
        if state.get(node).copied().unwrap_or(0) == 0 {
            if let Some(path) = dfs(node, &adjacency, &mut state, &mut stack) {
                return Some(path);
            }
        }
    }
    None
}

/// Validates graph size and depth before a nested document is opened.
pub fn validate_graph(
    edges: &[(String, String)],
    max_depth: usize,
    max_nodes: usize,
) -> Result<(), ProjectError> {
    if let Some(cycle) = detect_subproject_cycle(edges) {
        return Err(ProjectError::SubprojectCycle(cycle));
    }
    let mut nodes = BTreeSet::new();
    let mut adjacency: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (parent, child) in edges {
        nodes.insert(parent.as_str());
        nodes.insert(child.as_str());
        adjacency
            .entry(parent.as_str())
            .or_default()
            .push(child.as_str());
    }
    if nodes.len() > max_nodes {
        return Err(ProjectError::SubprojectNodes(max_nodes));
    }
    let mut depth: BTreeMap<&str, usize> = BTreeMap::new();
    fn walk<'a>(
        node: &'a str,
        adjacency: &BTreeMap<&'a str, Vec<&'a str>>,
        depth: &mut BTreeMap<&'a str, usize>,
        current: usize,
        max_depth: usize,
    ) -> Result<(), ProjectError> {
        if current > max_depth {
            return Err(ProjectError::SubprojectDepth(max_depth));
        }
        let best = depth.entry(node).or_insert(0);
        if current <= *best {
            return Ok(());
        }
        *best = current;
        if let Some(children) = adjacency.get(node) {
            for &child in children {
                walk(child, adjacency, depth, current + 1, max_depth)?;
            }
        }
        Ok(())
    }
    for node in nodes {
        walk(node, &adjacency, &mut depth, 1, max_depth)?;
    }
    Ok(())
}

/// Convenience wrapper with the design defaults.
pub fn validate_default_graph(edges: &[(String, String)]) -> Result<(), ProjectError> {
    validate_graph(edges, MAX_SUBPROJECT_DEPTH, MAX_SUBPROJECT_NODES)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(parent: &str, child: &str) -> (String, String) {
        (parent.to_string(), child.to_string())
    }

    #[test]
    fn detects_self_and_multi_node_cycles() {
        assert_eq!(
            detect_subproject_cycle(&[edge("A", "A")]),
            Some(vec!["A".to_string(), "A".to_string()])
        );
        let cycle = detect_subproject_cycle(&[edge("A", "B"), edge("B", "C"), edge("C", "A")])
            .expect("cycle");
        assert_eq!(cycle.first(), cycle.last());
        assert!(cycle.contains(&"B".to_string()));
    }

    #[test]
    fn accepts_a_dag() {
        let edges = [edge("root", "a"), edge("root", "b"), edge("a", "c")];
        assert!(detect_subproject_cycle(&edges).is_none());
        validate_default_graph(&edges).unwrap();
    }

    #[test]
    fn enforces_depth_and_nodes() {
        let edges = [edge("a", "b"), edge("b", "c")];
        assert!(matches!(
            validate_graph(&edges, 1, 8),
            Err(ProjectError::SubprojectDepth(1))
        ));
        assert!(matches!(
            validate_graph(&edges, 8, 2),
            Err(ProjectError::SubprojectNodes(2))
        ));
    }
}
