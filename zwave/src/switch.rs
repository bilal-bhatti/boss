//! One switch or dimmer on the Z-Wave network.

use std::time::Duration;

use tracing::warn;
use zwave_host::{values, Controller, NodeId, NodeRecord, ValueId, ValueKind, ValueUpdate};

use crate::cli::Target;
use crate::error::{Error, Result};

const BASIC: u16 = 0x20;
pub const BINARY_SWITCH: u16 = 0x25;
pub const MULTILEVEL_SWITCH: u16 = 0x26;

/// The pause before a failed command is sent once more.
const RESEND_DELAY: Duration = Duration::from_millis(500);

pub struct Switch {
    controller: Controller,
    id: ValueId,
}

impl Switch {
    pub fn new(controller: Controller, record: &NodeRecord) -> Result<Self> {
        let id = value_id(record)?;
        Ok(Switch { controller, id })
    }

    pub fn node(&self) -> NodeId {
        self.id.node
    }

    pub fn is_dimmer(&self) -> bool {
        self.id.cc == MULTILEVEL_SWITCH
    }

    /// Switches the node, with a second try if the first is not acknowledged. `Ok` means
    /// that the node acknowledged the command.
    ///
    /// This does not use `Controller::set_value`, which wraps the command in Supervision
    /// when the node supports it. The library numbers Supervision sessions from 0 in every
    /// process, and a node can drop a session number it has just seen as a duplicate.
    pub async fn set(&self, target: Target) -> Result<()> {
        let node = self.node();
        let value = match target {
            Target::On => ValueKind::Bool(true),
            Target::Off => ValueKind::Bool(false),
            Target::Level(level) if self.is_dimmer() => ValueKind::Level(level),
            Target::Level(_) => return Err(Error::NotADimmer(node)),
        };
        let command = values::set_command(&self.id, &value).ok_or(Error::NotASwitch(node))?;
        let send = || self.controller.send(node, self.id.endpoint, &command);
        if let Err(e) = send().await {
            warn!("{e}, sending the command once more");
            tokio::time::sleep(RESEND_DELAY).await;
            send().await?;
        }
        Ok(())
    }

    /// Asks the node for its state and waits for the answer. The state itself arrives as
    /// an [`zwave_host::Event::Value`].
    pub async fn refresh(&self) -> Result<()> {
        let node = self.node();
        let get = values::get_command(&self.id).ok_or(Error::NotASwitch(node))?;
        let cc = get.cc();
        self.controller
            .request(node, self.id.endpoint, get, move |c| {
                c.cc() == cc && c.name().ends_with(".report")
            })
            .await?;
        Ok(())
    }
}

/// The value that switches a node. A node that supports both command classes is treated
/// as a dimmer.
fn value_id(record: &NodeRecord) -> Result<ValueId> {
    let cc = [MULTILEVEL_SWITCH, BINARY_SWITCH]
        .into_iter()
        .find(|&cc| record.root().supports(cc))
        .ok_or(Error::NotASwitch(record.id))?;
    Ok(ValueId {
        node: record.id,
        endpoint: 0,
        cc,
        property: "current".to_owned(),
    })
}

/// Whether a report says that the node is on. `None` if it is about something else.
pub fn reported_on(update: &ValueUpdate) -> Option<bool> {
    let id = &update.id;
    let is_state = id.endpoint == 0
        && id.property == "current"
        && [BASIC, BINARY_SWITCH, MULTILEVEL_SWITCH].contains(&id.cc);
    match update.value {
        ValueKind::Bool(on) if is_state => Some(on),
        ValueKind::Level(level) if is_state => Some(level > 0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_with_both_command_classes_is_a_dimmer() {
        let mut record = NodeRecord::new(7);
        for cc in [BINARY_SWITCH, MULTILEVEL_SWITCH] {
            record.root_mut().ccs.entry(cc).or_default();
        }
        assert_eq!(value_id(&record).unwrap().cc, MULTILEVEL_SWITCH);
    }
}
