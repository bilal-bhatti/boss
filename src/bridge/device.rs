//! The device types. A new one is an implementation of [`BridgedDevice`] and an entry in
//! [`REGISTRY`]. If it needs a cluster that no other type has, `Slot` must serve that too.

use rs_matter::dm::{Endpoint, EndptId};

use crate::bridge::light::Light;
use crate::bridge::switch::Switch;
use crate::discovery::EntityConfig;
use crate::error::{Error, Result};

/// A discovered device: what it looks like in Matter, and its MQTT payloads.
pub trait BridgedDevice {
    fn config(&self) -> &EntityConfig;

    fn endpoint(&self, id: EndptId) -> Endpoint<'static>;

    /// The command payload that asks for a state. Without `level` the device keeps its
    /// own level.
    fn command(&self, on: bool, level: Option<u8>) -> String;

    /// Decode a state payload. `level` is the level known so far.
    fn report(&self, payload: &[u8], level: u8) -> Result<State>;
}

/// Whether a device is on, and its level on Matter's scale. A device that is off has the
/// level that it turns on at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub on: bool,
    pub level: u8,
}

/// Decodes a discovery message (topic, payload).
pub type Factory = fn(&str, &[u8]) -> Result<Box<dyn BridgedDevice>>;

/// The factory for each discovery component.
pub const REGISTRY: [(&str, Factory); 2] = [
    ("switch", Switch::from_discovery),
    ("light", Light::from_discovery),
];

pub fn factory(component: &str) -> Result<Factory> {
    REGISTRY
        .iter()
        .find(|(name, _)| *name == component)
        .map(|(_, factory)| *factory)
        .ok_or_else(|| Error::UnknownComponent(component.to_owned()))
}
