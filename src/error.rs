//! The single error type for the bridge.
//!
//! Everything fallible returns `Result<_, Error>`. We never panic on bad
//! external input (malformed MQTT payloads, broker hiccups); we surface it.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

/// All the ways an operation in `boss` can fail.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A discovery payload could not be decoded into a known device.
    #[error("invalid discovery payload on topic `{topic}`: {source}")]
    Discovery {
        topic: String,
        #[source]
        source: serde_json::Error,
    },

    /// A discovery topic did not match the expected
    /// `homeassistant/<component>/.../config` shape.
    #[error("malformed discovery topic `{0}`")]
    DiscoveryTopic(String),

    /// No registered device type handles this discovery component.
    #[error("no device type registered for component `{0}`")]
    UnknownComponent(String),

    /// A device sent a state that its type does not know.
    #[error("invalid state `{payload}`: {reason}")]
    State { payload: String, reason: String },

    /// The list of endpoint numbers cannot be read, saved or extended.
    #[error("endpoint list `{}`: {reason}", path.display())]
    Endpoints { path: PathBuf, reason: String },

    /// The MQTT client failed (connect, subscribe, publish, …).
    #[error("mqtt error: {0}")]
    Mqtt(Cow<'static, str>),

    /// Bad command-line / environment configuration.
    #[error("configuration error: {0}")]
    Config(Cow<'static, str>),
}

impl Error {
    pub fn config(msg: impl Into<Cow<'static, str>>) -> Self {
        Error::Config(msg.into())
    }

    pub fn state(payload: &[u8], reason: impl ToString) -> Self {
        Error::State {
            payload: String::from_utf8_lossy(payload).into_owned(),
            reason: reason.to_string(),
        }
    }

    pub fn endpoints(path: &Path, reason: impl ToString) -> Self {
        Error::Endpoints {
            path: path.to_owned(),
            reason: reason.to_string(),
        }
    }

    pub fn mqtt(msg: impl Into<Cow<'static, str>>) -> Self {
        Error::Mqtt(msg.into())
    }
}

pub type Result<T> = std::result::Result<T, Error>;
