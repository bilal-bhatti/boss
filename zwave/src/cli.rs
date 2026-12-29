//! Command line arguments.

use std::path::PathBuf;

use crate::error::{Error, Result};
use crate::mqtt::Broker;

pub const USAGE: &str = "\
boss-zwave: connects the switches of a Z-Wave USB stick to MQTT, for boss

Usage: boss-zwave [options] <command>

Commands:
  backup                        List the nodes in --backup. Does not use the stick.
  identify                      Describe the stick. Read-only.
  nodes                         Interview the paired nodes and list them
  set <node> <on|off|0-99>      Switch a node, then print what it reports.
                                <node> is an id or a name.
  ping <node>                   Ping a node 10 times, to see how good its link is
  listen                        Print events until Ctrl-C
  serve                         Announce the switches and dimmers on MQTT and run them
                                until Ctrl-C or SIGTERM

All commands but `backup` and `identify` interview nodes they do not know yet. The
interview adds the stick to association group 1 on each node.

Options:
  --port <path>         Serial port, or tcp://host:port (default: /dev/ttyACM0)
  --backup <zip>        Z-Wave JS UI store backup (store-backup_<date>.zip). Checked against
                        the stick. Every command but `backup` and `identify` copies the
                        node names to --store, so it is needed only once.
  --store <file>        Node names and interview results
                        (default: <tmp>/boss-zwave/nodes.json)
  --mqtt-host <host>    MQTT broker for `serve` (default: localhost)
  --mqtt-port <port>    MQTT broker port (default: 1883)
  --mqtt-user <user>    MQTT username (optional)
  --mqtt-pass <pass>    MQTT password (optional)
  -h, --help            Show this help

Set RUST_LOG=debug for the library's log.";

#[derive(Debug, PartialEq, Eq)]
pub struct Args {
    pub port: String,
    pub store: PathBuf,
    pub backup: Option<PathBuf>,
    pub broker: Broker,
    pub command: Command,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Backup,
    Identify,
    Nodes,
    /// `node` is an id or a name.
    Set {
        node: String,
        target: Target,
    },
    /// The node's id or name.
    Ping(String),
    Listen,
    Serve,
}

/// What to set a switch or dimmer to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    On,
    Off,
    /// Dimmer level, 0 to 99.
    Level(u8),
}

impl Args {
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self> {
        let mut port = "/dev/ttyACM0".to_owned();
        let mut store = std::env::temp_dir().join("boss-zwave").join("nodes.json");
        let mut backup = None;
        let mut broker = Broker {
            host: "localhost".to_owned(),
            port: 1883,
            user: None,
            password: None,
        };
        let mut words = Vec::new();

        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let mut value = || {
                args.next()
                    .ok_or_else(|| usage(format!("missing value for `{arg}`")))
            };
            match arg.as_str() {
                "--port" => port = value()?,
                "--store" => store = PathBuf::from(value()?),
                "--backup" => backup = Some(PathBuf::from(value()?)),
                "--mqtt-host" => broker.host = value()?,
                "--mqtt-port" => {
                    let port = value()?;
                    broker.port = port
                        .parse()
                        .map_err(|_| usage(format!("invalid --mqtt-port `{port}`")))?;
                }
                "--mqtt-user" => broker.user = Some(value()?),
                "--mqtt-pass" => broker.password = Some(value()?),
                "-h" | "--help" => words = vec!["help".to_owned()],
                flag if flag.starts_with('-') => {
                    return Err(usage(format!("unknown flag `{flag}`")))
                }
                _ => words.push(arg),
            }
        }

        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let command = match words.as_slice() {
            ["help"] => Command::Help,
            ["backup"] => Command::Backup,
            ["identify"] => Command::Identify,
            ["nodes"] => Command::Nodes,
            ["set", node, target] => Command::Set {
                node: node.to_string(),
                target: parse_target(target)?,
            },
            ["ping", node] => Command::Ping(node.to_string()),
            ["listen"] => Command::Listen,
            ["serve"] => Command::Serve,
            [] => return Err(usage("missing command".to_owned())),
            other => return Err(usage(format!("invalid command `{}`", other.join(" ")))),
        };

        Ok(Args {
            port,
            store,
            backup,
            broker,
            command,
        })
    }
}

fn parse_target(s: &str) -> Result<Target> {
    match s {
        "on" => Ok(Target::On),
        "off" => Ok(Target::Off),
        _ => match s.parse() {
            Ok(level @ 0..=99) => Ok(Target::Level(level)),
            _ => Err(usage(format!("`{s}` is not `on`, `off` or 0-99"))),
        },
    }
}

pub fn usage(message: String) -> Error {
    Error::Usage(format!("{message}\n\n{USAGE}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(line: &str) -> Result<Command> {
        Args::parse(line.split_whitespace().map(str::to_owned)).map(|a| a.command)
    }

    #[test]
    fn set_accepts_only_valid_targets() {
        let set = |target| Command::Set {
            node: "5".to_owned(),
            target,
        };
        assert_eq!(command("set 5 on").unwrap(), set(Target::On));
        assert_eq!(command("set 5 99").unwrap(), set(Target::Level(99)));
        assert!(command("set 5 100").is_err());
        assert!(command("set 5 -1").is_err());
        assert!(command("set 5").is_err());
    }
}
