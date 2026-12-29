//! The error type.

use std::path::PathBuf;

use zwave_host::NodeId;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Usage(String),

    #[error("cannot open `{port}`: {source}")]
    Open {
        port: String,
        #[source]
        source: std::io::Error,
    },

    #[error("no Z-Wave controller answered on `{0}`")]
    NoController(String),

    #[error("the serial link to the stick closed")]
    LinkClosed,

    #[error("cannot read backup `{}`: {reason}", path.display())]
    Backup { path: PathBuf, reason: String },

    #[error("the stick's network is {stick:08x}, but the backup is for {backup}")]
    OtherNetwork { stick: u32, backup: String },

    #[error("no node is named `{0}`; use a node id, or import the names with --backup")]
    UnknownName(String),

    #[error("nodes {nodes:?} are all named `{name}`; use the node id")]
    AmbiguousName { name: String, nodes: Vec<NodeId> },

    #[error("node {node}: interview failed: {reason}")]
    Interview { node: NodeId, reason: String },

    #[error("node {0} is neither a switch nor a dimmer")]
    NotASwitch(NodeId),

    #[error("node {0} is not a dimmer; use `on` or `off`")]
    NotADimmer(NodeId),

    #[error("cannot generate keys: {0}")]
    Keys(String),

    #[error(transparent)]
    Host(#[from] zwave_host::Error),

    #[error(transparent)]
    Serial(#[from] zwave_serial::SerialError),

    #[error("cannot listen for signals: {0}")]
    Signal(#[source] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
