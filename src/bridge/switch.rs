//! The `switch` device type: an On/Off Light with `ON` / `OFF` payloads.

use rs_matter::dm::clusters::app::on_off::OnOffHooks;
use rs_matter::dm::clusters::decl::bridged_device_basic_information::ClusterHandler as _;
use rs_matter::dm::clusters::desc::{ClusterHandler as _, DescHandler};
use rs_matter::dm::clusters::groups::{ClusterHandler as _, GroupsHandler};
use rs_matter::dm::devices::{DEV_TYPE_BRIDGED_NODE, DEV_TYPE_ON_OFF_LIGHT};
use rs_matter::dm::{Cluster, DeviceType, Endpoint, EndptId};

use crate::bridge::bridged::BridgedHandler;
use crate::bridge::device::{BridgedDevice, State};
use crate::bridge::hooks::MqttOnOff;
use crate::discovery::EntityConfig;
use crate::error::{Error, Result};

const DEVICE_TYPES: [DeviceType; 2] = [DEV_TYPE_ON_OFF_LIGHT, DEV_TYPE_BRIDGED_NODE];
const CLUSTERS: [Cluster<'static>; 4] = [
    DescHandler::CLUSTER,
    GroupsHandler::CLUSTER,
    BridgedHandler::CLUSTER,
    <MqttOnOff as OnOffHooks>::CLUSTER,
];

pub struct Switch(EntityConfig);

impl Switch {
    pub fn from_discovery(topic: &str, payload: &[u8]) -> Result<Box<dyn BridgedDevice>> {
        Ok(Box::new(Switch(EntityConfig::parse(topic, payload)?)))
    }
}

impl BridgedDevice for Switch {
    fn config(&self) -> &EntityConfig {
        &self.0
    }

    fn endpoint(&self, id: EndptId) -> Endpoint<'static> {
        Endpoint::new(id, &DEVICE_TYPES, &CLUSTERS)
    }

    fn command(&self, on: bool, _level: Option<u8>) -> String {
        if on { "ON" } else { "OFF" }.to_owned()
    }

    fn report(&self, payload: &[u8], level: u8) -> Result<State> {
        match payload {
            b"ON" => Ok(State { on: true, level }),
            b"OFF" => Ok(State { on: false, level }),
            _ => Err(Error::state(payload, "expected `ON` or `OFF`")),
        }
    }
}
