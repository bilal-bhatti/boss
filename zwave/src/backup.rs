//! Reads a Z-Wave JS UI store backup (`store-backup_<date>.zip`).
//!
//! Two kinds of file in it matter here:
//! - `nodes.json`: `{"0x<home id>": {"<node id>": {"name", "loc", ..}}}`. Nodes nobody
//!   named can be missing.
//! - `<home id>.jsonl`: the Z-Wave JS cache, one `{"k": key, "v": value}` per line. Later
//!   lines replace earlier ones and a line without `v` deletes the key. Every node has
//!   `node.<id>.*` keys.
//!
//! The backup also holds network keys (`settings.json`, `controller.*` cache keys). They
//! are not needed, so they are skipped and must never be printed.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

use serde::Deserialize;
use zip::ZipArchive;
use zwave_host::NodeId;

use crate::error::{Error, Result};

/// The networks in a backup, by home id.
#[derive(Debug, Default)]
pub struct Backup {
    pub networks: BTreeMap<u32, Network>,
}

/// The nodes of one network. Includes the stick's own node.
#[derive(Debug, Clone, Default)]
pub struct Network {
    pub nodes: BTreeMap<NodeId, SavedNode>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedNode {
    pub name: Option<String>,
    pub location: Option<String>,
    /// Included with S0 or S2.
    pub secure: bool,
}

/// A node in `nodes.json`.
#[derive(Deserialize)]
struct NamedNode {
    name: Option<String>,
    loc: Option<String>,
}

/// A line of the cache.
#[derive(Deserialize)]
struct CacheEntry {
    k: String,
    v: Option<serde_json::Value>,
}

impl Backup {
    pub fn read(path: &Path) -> Result<Self> {
        File::open(path)
            .map_err(|e| e.to_string())
            .and_then(|f| Self::from_zip(BufReader::new(f)))
            .map_err(|reason| Error::Backup {
                path: path.to_owned(),
                reason,
            })
    }

    fn from_zip(zip: impl Read + Seek) -> std::result::Result<Self, String> {
        let mut zip = ZipArchive::new(zip).map_err(|e| e.to_string())?;
        let mut backup = Backup::default();
        for index in 0..zip.len() {
            let mut file = zip.by_index(index).map_err(|e| e.to_string())?;
            let name = file.name().map_err(|e| e.to_string())?.into_owned();
            let cache_of = name
                .strip_suffix(".jsonl")
                .and_then(|home| u32::from_str_radix(home, 16).ok());
            if name != "nodes.json" && cache_of.is_none() {
                continue;
            }
            let mut text = String::new();
            file.read_to_string(&mut text)
                .map_err(|e| format!("{name}: {e}"))?;
            match cache_of {
                Some(home) => backup.add_cache(home, &name, &text),
                None => backup
                    .add_names(&text)
                    .map_err(|e| format!("{name}: {e}"))?,
            }
        }
        if backup.networks.is_empty() {
            return Err("no Z-Wave nodes in it; is it a Z-Wave JS UI store backup?".to_owned());
        }
        Ok(backup)
    }

    fn add_names(&mut self, text: &str) -> std::result::Result<(), String> {
        let networks: BTreeMap<String, BTreeMap<String, NamedNode>> =
            serde_json::from_str(text).map_err(|e| e.to_string())?;
        for (home, nodes) in networks {
            let id = home
                .strip_prefix("0x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .ok_or_else(|| format!("`{home}` is not a home id"))?;
            let network = self.networks.entry(id).or_default();
            for (node, named) in nodes {
                let node = node
                    .parse()
                    .map_err(|_| format!("`{node}` is not a node id"))?;
                let saved = network.nodes.entry(node).or_default();
                saved.name = named.name.filter(|s| !s.is_empty());
                saved.location = named.loc.filter(|s| !s.is_empty());
            }
        }
        Ok(())
    }

    fn add_cache(&mut self, home: u32, file: &str, text: &str) {
        let mut live = BTreeMap::new();
        for (index, line) in text.lines().enumerate().filter(|(_, l)| !l.is_empty()) {
            // A backup taken while Z-Wave JS UI is writing can end in half a line.
            let Ok(entry) = serde_json::from_str::<CacheEntry>(line) else {
                eprintln!("{file}: skipped unreadable line {}", index + 1);
                continue;
            };
            if !entry.k.starts_with("node.") {
                continue;
            }
            match entry.v {
                Some(value) => live.insert(entry.k, value),
                None => live.remove(&entry.k),
            };
        }

        let network = self.networks.entry(home).or_default();
        for (key, value) in live {
            let mut parts = key.splitn(3, '.').skip(1);
            let (Some(Ok(node)), Some(property)) = (parts.next().map(str::parse), parts.next())
            else {
                eprintln!("{file}: skipped unknown key `{key}`");
                continue;
            };
            let saved = network.nodes.entry(node).or_default();
            if property.starts_with("securityClasses.") && value == true {
                saved.secure = true;
            }
        }
    }

    /// The network with this home id.
    pub fn network(&self, home: u32) -> Result<&Network> {
        self.networks.get(&home).ok_or_else(|| Error::OtherNetwork {
            stick: home,
            backup: self
                .networks
                .keys()
                .map(|h| format!("{h:08x}"))
                .collect::<Vec<_>>()
                .join(", "),
        })
    }
}

impl Network {
    /// `5`, or `5 (Kitchen)` for a named node.
    pub fn label(&self, node: NodeId) -> String {
        match self.nodes.get(&node).and_then(|n| n.name.as_deref()) {
            Some(name) => format!("{node} ({name})"),
            None => node.to_string(),
        }
    }

    /// Resolves a node id or a name. Names ignore case.
    pub fn find(&self, node: &str) -> Result<NodeId> {
        if let Ok(id) = node.parse() {
            return Ok(id);
        }
        let matches: Vec<NodeId> = self
            .nodes
            .iter()
            .filter(|(_, n)| {
                n.name
                    .as_ref()
                    .is_some_and(|name| name.to_lowercase() == node.to_lowercase())
            })
            .map(|(&id, _)| id)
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn zip(files: &[(&str, &str)]) -> Cursor<Vec<u8>> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap()
    }

    // The layout Z-Wave JS UI 11.29.0 writes, with made-up values.
    #[test]
    fn merges_names_and_cache() {
        let backup = Backup::from_zip(zip(&[
            ("c0ffee1.jsonl", concat!(
                r#"{"k":"controller.securityKeys.S0_Legacy","v":"00"}"#, "\n",
                r#"{"k":"node.1.isListening","v":true}"#, "\n",
                r#"{"k":"node.5.interviewStage","v":"ProtocolInfo"}"#, "\n",
                r#"{"k":"node.5.interviewStage","v":"Complete","ts":1}"#, "\n",
                r#"{"k":"node.5.securityClasses.S0_Legacy","v":false}"#, "\n",
                r#"{"k":"node.6.securityClasses.S2_Unauthenticated","v":true}"#, "\n",
                r#"{"k":"node.9.interviewStage","v":"Complete"}"#, "\n",
                r#"{"k":"node.9.interviewStage"}"#, "\n",
                r#"{"k":"node.5.lastSe"#,
            )),
            ("c0ffee1.values.jsonl", r#"{"k":"{\"nodeId\":44}","v":1}"#),
            ("settings.json", r#"{"zwave":{"securityKeys":{"S0_Legacy":"00"}}}"#),
            ("nodes.json", r#"{"0xc0ffee1":{"5":{"name":"Kitchen","loc":"","hassDevices":{}},"6":{"loc":"Hall"}}}"#),
        ]))
        .unwrap();

        let network = backup.network(0x0c0f_fee1).unwrap();
        assert_eq!(network.nodes.keys().copied().collect::<Vec<_>>(), [1, 5, 6]);
        assert_eq!(
            network.nodes[&5],
            SavedNode {
                name: Some("Kitchen".to_owned()),
                location: None,
                secure: false,
            }
        );
        assert!(network.nodes[&6].secure);
        assert_eq!(network.find("kitchen").unwrap(), 5);
        assert_eq!(network.find("6").unwrap(), 6);
        assert!(network.find("Hall").is_err());
        assert!(backup.network(1).is_err());
    }

    #[test]
    fn a_name_used_twice_is_refused() {
        let backup = Backup::from_zip(zip(&[(
            "nodes.json",
            r#"{"0x1":{"5":{"name":"Lamp"},"6":{"name":"lamp"}}}"#,
        )]))
        .unwrap();
        assert!(matches!(
            backup.network(1).unwrap().find("Lamp"),
            Err(Error::AmbiguousName { .. })
        ));
    }

    #[test]
    fn an_unrelated_zip_is_refused() {
        assert!(Backup::from_zip(zip(&[("a.txt", "x")])).is_err());
    }
}
