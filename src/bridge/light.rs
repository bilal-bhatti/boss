//! The `light` device type: a Dimmable Light with Home Assistant's JSON payloads, such as
//! `{"state":"ON","brightness":128}`.

use serde::{Deserialize, Serialize};

use rs_matter::dm::clusters::app::level_control::LevelControlHooks;
use rs_matter::dm::clusters::app::on_off::OnOffHooks;
use rs_matter::dm::clusters::decl::bridged_device_basic_information::ClusterHandler as _;
use rs_matter::dm::clusters::desc::{ClusterHandler as _, DescHandler};
use rs_matter::dm::clusters::groups::{ClusterHandler as _, GroupsHandler};
use rs_matter::dm::devices::{DEV_TYPE_BRIDGED_NODE, DEV_TYPE_DIMMABLE_LIGHT};
use rs_matter::dm::{Cluster, DeviceType, Endpoint, EndptId};

use crate::bridge::bridged::BridgedHandler;
use crate::bridge::device::{BridgedDevice, State};
use crate::bridge::hooks::{MqttLevel, MqttOnOff};
use crate::bridge::state::{LOWEST_LEVEL, MAX_LEVEL};
use crate::discovery::{EntityConfig, LightConfig};
use crate::error::{Error, Result};

const DEVICE_TYPES: [DeviceType; 2] = [DEV_TYPE_DIMMABLE_LIGHT, DEV_TYPE_BRIDGED_NODE];
const CLUSTERS: [Cluster<'static>; 5] = [
    DescHandler::CLUSTER,
    GroupsHandler::CLUSTER,
    BridgedHandler::CLUSTER,
    <MqttOnOff as OnOffHooks>::CLUSTER,
    <MqttLevel as LevelControlHooks>::CLUSTER,
];

pub struct Light(LightConfig);

/// The payload of both the command and the state topic.
#[derive(Serialize, Deserialize)]
struct Payload {
    state: OnOff,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    brightness: Option<u16>,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "UPPERCASE")]
enum OnOff {
    On,
    Off,
}

impl Light {
    pub fn from_discovery(topic: &str, payload: &[u8]) -> Result<Box<dyn BridgedDevice>> {
        Ok(Box::new(Light(LightConfig::parse(topic, payload)?)))
    }

    fn brightness(&self, level: u8) -> u16 {
        let scale = self.0.brightness_scale.get();
        rescale(level.into(), MAX_LEVEL.into(), scale).max(1)
    }

    fn level(&self, brightness: u16) -> u8 {
        let scale = self.0.brightness_scale.get();
        let level = rescale(brightness.min(scale), scale, MAX_LEVEL.into());
        level.max(LOWEST_LEVEL.into()) as u8
    }
}

impl BridgedDevice for Light {
    fn config(&self) -> &EntityConfig {
        &self.0.entity
    }

    fn endpoint(&self, id: EndptId) -> Endpoint<'static> {
        Endpoint::new(id, &DEVICE_TYPES, &CLUSTERS)
    }

    fn command(&self, on: bool, level: Option<u8>) -> String {
        let payload = Payload {
            state: if on { OnOff::On } else { OnOff::Off },
            brightness: level.map(|level| self.brightness(level)),
        };
        serde_json::to_string(&payload).expect("the payload has no maps")
    }

    fn report(&self, payload: &[u8], level: u8) -> Result<State> {
        let report: Payload =
            serde_json::from_slice(payload).map_err(|e| Error::state(payload, e))?;
        let level = match report.brightness {
            // The scales differ, so converting back would move a level that a controller
            // has set. Zero says nothing about the level the light turns on at.
            Some(b) if b != 0 && b != self.brightness(level) => self.level(b),
            _ => level,
        };
        Ok(State {
            on: report.state == OnOff::On,
            level,
        })
    }
}

/// `value` of `from`, as the nearest value of `to`.
fn rescale(value: u16, from: u16, to: u16) -> u16 {
    let (value, from, to) = (u32::from(value), u32::from(from), u32::from(to));
    ((value * to + from / 2) / from) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(scale: &str) -> Light {
        let config = format!(
            r#"{{"schema":"json","brightness":true{scale},"name":"n","stat_t":"s","cmd_t":"c","uniq_id":"u","dev":{{}}}}"#
        );
        Light(LightConfig::parse("t", config.as_bytes()).unwrap())
    }

    #[test]
    fn a_level_survives_the_way_to_the_device_and_back() {
        for light in [light(""), light(r#","bri_scl":99"#)] {
            for level in LOWEST_LEVEL..=MAX_LEVEL {
                let command = light.command(true, Some(level));
                let echo = light.report(command.as_bytes(), level).unwrap();
                assert_eq!(echo, State { on: true, level });
            }
        }
    }

    #[test]
    fn both_ends_of_the_scales_match() {
        let light = light(r#","bri_scl":99"#);
        assert_eq!(light.brightness(MAX_LEVEL), 99);
        assert_eq!(light.level(99), MAX_LEVEL);
        assert_eq!(light.brightness(LOWEST_LEVEL), 1);
        assert_eq!(light.level(1), 3);
        assert_eq!(light.level(200), MAX_LEVEL);
    }

    #[test]
    fn reads_what_esphome_sends() {
        let report = light("").report(
            br#"{"color_mode":"brightness","state":"OFF","brightness":51,"color":{}}"#,
            200,
        );
        let expected = State {
            on: false,
            level: 51,
        };
        assert_eq!(report.unwrap(), expected);
    }

    #[test]
    fn without_brightness_the_level_stays() {
        let light = light("");
        assert_eq!(light.command(true, None), r#"{"state":"ON"}"#);
        for payload in [r#"{"state":"OFF"}"#, r#"{"state":"OFF","brightness":0}"#] {
            assert_eq!(light.report(payload.as_bytes(), 77).unwrap().level, 77);
        }
    }
}
