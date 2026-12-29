//! What a switch or dimmer looks like on MQTT. `docs/zwave.md` specifies the contract with
//! boss.

use serde::{Deserialize, Serialize};
use serde_json::json;
use zwave_host::NodeRecord;

use crate::cli::Target;
use crate::switch::State;

const ON: &str = "ON";
const OFF: &str = "OFF";
pub const ONLINE: &str = "online";
pub const OFFLINE: &str = "offline";

/// boss's default discovery prefix.
const PREFIX: &str = "homeassistant";

/// The longest name Matter accepts (`NodeLabel`), in bytes.
const MAX_NAME: usize = 32;

/// The highest level of a dimmer.
const MAX_LEVEL: u8 = 99;

/// A dimmer's command or state.
#[derive(Serialize, Deserialize)]
struct Light<'a> {
    state: &'a str,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    brightness: Option<u8>,
}

/// The topics of one switch or dimmer, and its payloads.
pub struct Discovery {
    /// Identifies the switch: discovery `uniq_id`, topic prefix and MQTT client id.
    pub id: String,
    pub config_topic: String,
    pub state_topic: String,
    pub command_topic: String,
    pub availability_topic: String,
    pub config: String,
    dimmer: bool,
}

impl Discovery {
    /// Without a name the switch is called `Z-Wave <node id>`.
    pub fn new(home: u32, record: &NodeRecord, dimmer: bool) -> Self {
        let component = if dimmer { "light" } else { "switch" };
        let id = format!("zwave_{home:08x}_{}", record.id);
        let name = match &record.name {
            Some(name) => shorten(name).to_owned(),
            None => format!("Z-Wave {}", record.id),
        };
        let state_topic = format!("{id}/{component}/state");
        let command_topic = format!("{id}/{component}/command");
        let availability_topic = format!("{id}/status");
        let (manufacturer, model) = record.manufacturer.map_or_else(Default::default, |m| {
            (
                format!("{:04x}", m.manufacturer_id),
                format!("{:04x}:{:04x}", m.product_type, m.product_id),
            )
        });
        let mut config = json!({
            "name": name,
            "stat_t": state_topic,
            "cmd_t": command_topic,
            "avty_t": availability_topic,
            "uniq_id": id,
            "dev": {
                "ids": id,
                "name": name,
                "sw": record.firmware.as_deref().unwrap_or_default(),
                "mdl": model,
                "mf": manufacturer,
            },
        });
        if dimmer {
            config["schema"] = json!("json");
            config["brightness"] = json!(true);
            config["bri_scl"] = json!(MAX_LEVEL);
        }
        Discovery {
            config_topic: format!("{PREFIX}/{component}/{id}/{component}/config"),
            id,
            state_topic,
            command_topic,
            availability_topic,
            config: config.to_string(),
            dimmer,
        }
    }

    /// The payload that tells a state.
    pub fn state(&self, state: State) -> String {
        let on = if state.on { ON } else { OFF };
        if !self.dimmer {
            return on.to_owned();
        }
        let light = Light {
            state: on,
            brightness: state.level,
        };
        serde_json::to_string(&light).expect("the payload has no maps")
    }

    /// What a command asks for. `None` if it is invalid.
    pub fn command(&self, payload: &[u8]) -> Option<Target> {
        let light = if self.dimmer {
            serde_json::from_slice(payload).ok()?
        } else {
            Light {
                state: std::str::from_utf8(payload).ok()?,
                brightness: None,
            }
        };
        match (light.state, light.brightness) {
            (ON, None) => Some(Target::On),
            (ON, Some(level @ 1..=MAX_LEVEL)) => Some(Target::Level(level)),
            (OFF, _) => Some(Target::Off),
            _ => None,
        }
    }
}

fn shorten(name: &str) -> &str {
    let mut end = name.len().min(MAX_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    if end < name.len() {
        tracing::warn!("name `{name}` is longer than {MAX_NAME} bytes, shortened");
    }
    &name[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use zwave_host::node::Manufacturer;

    #[test]
    fn announces_a_switch_the_way_boss_reads_it() {
        let mut record = NodeRecord::new(5);
        record.name = Some("Hall".to_owned());
        record.firmware = Some("5.29".to_owned());
        record.manufacturer = Some(Manufacturer {
            manufacturer_id: 0x63,
            product_type: 0x4944,
            product_id: 0x3038,
        });
        let d = Discovery::new(0xc0ffee1, &record, false);
        assert_eq!(
            d.config_topic,
            "homeassistant/switch/zwave_0c0ffee1_5/switch/config"
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&d.config).unwrap(),
            json!({
                "name": "Hall",
                "stat_t": "zwave_0c0ffee1_5/switch/state",
                "cmd_t": "zwave_0c0ffee1_5/switch/command",
                "avty_t": "zwave_0c0ffee1_5/status",
                "uniq_id": "zwave_0c0ffee1_5",
                "dev": {
                    "ids": "zwave_0c0ffee1_5",
                    "name": "Hall",
                    "sw": "5.29",
                    "mdl": "4944:3038",
                    "mf": "0063",
                },
            })
        );
    }

    #[test]
    fn announces_a_dimmer_as_a_json_light() {
        let d = Discovery::new(0xc0ffee1, &NodeRecord::new(5), true);
        assert_eq!(
            d.config_topic,
            "homeassistant/light/zwave_0c0ffee1_5/light/config"
        );
        let config: serde_json::Value = serde_json::from_str(&d.config).unwrap();
        assert_eq!(config["schema"], "json");
        assert_eq!(config["brightness"], true);
        assert_eq!(config["bri_scl"], 99);
        assert_eq!(config["stat_t"], "zwave_0c0ffee1_5/light/state");
        assert_eq!(config["cmd_t"], "zwave_0c0ffee1_5/light/command");
    }

    #[test]
    fn a_dimmer_gets_and_tells_its_level() {
        let d = Discovery::new(0xc0ffee1, &NodeRecord::new(5), true);
        let command = |payload: &str| d.command(payload.as_bytes());
        assert_eq!(command(r#"{"state":"ON"}"#), Some(Target::On));
        assert_eq!(
            command(r#"{"state":"ON","brightness":40}"#),
            Some(Target::Level(40))
        );
        assert_eq!(command(r#"{"state":"OFF"}"#), Some(Target::Off));
        // 100 to 255 have other meanings in Z-Wave.
        assert_eq!(command(r#"{"state":"ON","brightness":100}"#), None);
        assert_eq!(command("ON"), None);

        let state = |on, level| d.state(State { on, level });
        assert_eq!(state(true, Some(40)), r#"{"state":"ON","brightness":40}"#);
        assert_eq!(state(false, None), r#"{"state":"OFF"}"#);
    }

    #[test]
    fn a_long_name_is_cut_between_characters() {
        assert_eq!(shorten(&"é".repeat(20)), "é".repeat(16));
        assert_eq!(shorten(&format!("a{}", "é".repeat(20))).len(), 31);
    }
}
