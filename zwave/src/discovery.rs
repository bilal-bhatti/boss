//! What a switch looks like on MQTT. `docs/zwave.md` specifies the contract with boss.

use serde_json::json;
use zwave_host::NodeRecord;

pub const ON: &str = "ON";
pub const OFF: &str = "OFF";
pub const ONLINE: &str = "online";
pub const OFFLINE: &str = "offline";

/// boss's default discovery prefix.
const PREFIX: &str = "homeassistant";

/// The longest name Matter accepts (`NodeLabel`), in bytes.
const MAX_NAME: usize = 32;

/// The topics of one switch and its discovery payload.
pub struct Discovery {
    /// Identifies the switch: discovery `uniq_id`, topic prefix and MQTT client id.
    pub id: String,
    pub config_topic: String,
    pub state_topic: String,
    pub command_topic: String,
    pub availability_topic: String,
    pub config: String,
}

impl Discovery {
    /// Without a name the switch is called `Z-Wave <node id>`.
    pub fn new(home: u32, record: &NodeRecord, name: Option<&str>) -> Self {
        let id = format!("zwave_{home:08x}_{}", record.id);
        let name = match name {
            Some(name) => shorten(name).to_owned(),
            None => format!("Z-Wave {}", record.id),
        };
        let state_topic = format!("{id}/switch/state");
        let command_topic = format!("{id}/switch/command");
        let availability_topic = format!("{id}/status");
        let (manufacturer, model) = record.manufacturer.map_or_else(Default::default, |m| {
            (
                format!("{:04x}", m.manufacturer_id),
                format!("{:04x}:{:04x}", m.product_type, m.product_id),
            )
        });
        let config = json!({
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
        })
        .to_string();
        Discovery {
            config_topic: format!("{PREFIX}/switch/{id}/switch/config"),
            id,
            state_topic,
            command_topic,
            availability_topic,
            config,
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
        record.firmware = Some("5.29".to_owned());
        record.manufacturer = Some(Manufacturer {
            manufacturer_id: 0x63,
            product_type: 0x4944,
            product_id: 0x3038,
        });
        let d = Discovery::new(0xc0ffee1, &record, Some("Hall"));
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
    fn a_long_name_is_cut_between_characters() {
        assert_eq!(shorten(&"é".repeat(20)), "é".repeat(16));
        assert_eq!(shorten(&format!("a{}", "é".repeat(20))).len(), 31);
    }
}
