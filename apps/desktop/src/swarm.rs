use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use ycoding_schema::coordination::{Board, BoardNode, BoardRole};
use ycoding_schema::{DomainDecode, parse_json};

use crate::workspace::{INVALID_DATA, WorkspaceError};

pub(crate) fn decode(data: &Value, group: &str, master: &str) -> Result<Board, WorkspaceError> {
    let data = parse_json(&data.to_string()).map_err(|_| INVALID_DATA)?;
    let board = Board::decode(&data).map_err(|_| INVALID_DATA)?;
    if board.group_id.as_lossless().as_str() != Some(group)
        || !board.nodes.iter().any(|node| {
            node.role == BoardRole::Master && node.session_id.as_lossless().as_str() == Some(master)
        })
    {
        return Err(WorkspaceError::Read(
            "The backend returned a Board for a different Project or Master Session.",
        ));
    }
    Ok(board)
}

pub(crate) fn hierarchy(board: &Board) -> Vec<(usize, &BoardNode)> {
    let mut children: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for node in &board.nodes {
        children
            .entry(node.parent_session_id.as_ref())
            .or_default()
            .push(node);
    }
    let mut stack = Vec::new();
    let mut seen = BTreeSet::new();
    let mut rows = Vec::with_capacity(board.nodes.len());
    for root in children
        .get(&None)
        .into_iter()
        .flatten()
        .copied()
        .chain(&board.nodes)
    {
        stack.push((0, root));
        while let Some((depth, node)) = stack.pop() {
            if !seen.insert(&node.session_id) {
                continue;
            }
            rows.push((depth, node));
            if let Some(items) = children.get(&Some(&node.session_id)) {
                stack.extend(items.iter().rev().map(|child| (depth + 1, *child)));
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn board_requires_the_reported_project_and_master() {
        let board = json!({
            "groupID":"cgrp_example",
            "nodes":[{"sessionID":"ses_master","role":"master","title":"Master","state":"running"}],
            "tasks":[],"handoffs":[],"reviews":[]
        });
        assert!(decode(&board, "cgrp_example", "ses_master").is_ok());
        assert!(decode(&board, "cgrp_other", "ses_master").is_err());
        assert!(decode(&board, "cgrp_example", "ses_other").is_err());
    }

    #[test]
    fn board_hierarchy_places_descendants_under_their_reported_parent() {
        let board = decode(
            &json!({
                "groupID":"cgrp_example",
                "nodes":[
                    {"sessionID":"ses_child","parentSessionID":"ses_member","role":"subagent","title":"Child","state":"running"},
                    {"sessionID":"ses_master","role":"master","title":"Master","state":"running"},
                    {"sessionID":"ses_member","parentSessionID":"ses_master","role":"member","title":"Member","state":"waiting"}
                ],
                "tasks":[],"handoffs":[],"reviews":[]
            }),
            "cgrp_example",
            "ses_master",
        )
        .unwrap();
        let rows = hierarchy(&board)
            .into_iter()
            .map(|(depth, node)| (depth, node.title.as_str().unwrap()))
            .collect::<Vec<_>>();
        assert_eq!(rows, [(0, "Master"), (1, "Member"), (2, "Child")]);
    }
}
