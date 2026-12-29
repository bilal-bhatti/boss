//! Node names, as the store holds them.

use zwave_host::{NodeId, NodeRecord};

use crate::error::{Error, Result};

/// `5`, or `5 (Kitchen)` for a named node.
pub fn label(nodes: &[NodeRecord], node: NodeId) -> String {
    let record = nodes.iter().find(|r| r.id == node);
    match record.and_then(|r| r.name.as_deref()) {
        Some(name) => format!("{node} ({name})"),
        None => node.to_string(),
    }
}

/// Resolves a node id or a name. Names ignore case.
pub fn find(nodes: &[NodeRecord], node: &str) -> Result<NodeId> {
    if let Ok(id) = node.parse() {
        return Ok(id);
    }
    let matches: Vec<NodeId> = nodes
        .iter()
        .filter(|r| {
            r.name
                .as_ref()
                .is_some_and(|name| name.to_lowercase() == node.to_lowercase())
        })
        .map(|r| r.id)
        .collect();
    match matches.as_slice() {
        [id] => Ok(*id),
        [] => Err(Error::UnknownName(node.to_owned())),
        _ => Err(Error::AmbiguousName {
            name: node.to_owned(),
            nodes: matches,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(id: NodeId, name: &str) -> NodeRecord {
        let mut record = NodeRecord::new(id);
        record.name = Some(name.to_owned());
        record
    }

    #[test]
    fn a_name_used_twice_is_refused() {
        let nodes = [named(5, "Lamp"), named(6, "lamp"), named(7, "Kitchen")];
        assert_eq!(find(&nodes, "kitchen").unwrap(), 7);
        assert_eq!(find(&nodes, "6").unwrap(), 6);
        assert!(matches!(
            find(&nodes, "Lamp"),
            Err(Error::AmbiguousName { .. })
        ));
        assert!(matches!(find(&nodes, "Hall"), Err(Error::UnknownName(_))));
    }
}
