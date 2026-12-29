# Z-Wave to MQTT server: findings and plan

Status: `zwave/` builds one binary, `boss-zwave`, with test commands (the probe) and `serve` (the
MQTT server). `serve` runs as a systemd service on the host with the real stick, and both paired
devices work in Apple Home, the dimmer with brightness. [reported]

Goal: `switches ~ USB stick - new binary - MQTT - boss - Apple Home`. The new binary lives in
this repo, separate from `boss`. It replaces Z-Wave JS UI at runtime. Z-Wave JS UI stays
installed for pairing and as the fallback.

Labels: **[reported]** by the owner or handed over by another session, **[measured]** printed by
the probe on the real stick, **[source]** read in published code, **[unverified]** not checked.

## Using the probe

Stop Z-Wave JS UI first. Go in this order, because the first two commands change nothing:

```
boss-zwave --backup <store-backup.zip> backup      # list the backup; stick not used
boss-zwave --backup <store-backup.zip> identify    # read-only; checks the network matches
boss-zwave --backup <store-backup.zip> nodes       # import names, interview, list the nodes
boss-zwave ping "<name or id>"                     # 10 pings, to judge the link
boss-zwave set "<name or id>" on
boss-zwave listen                                  # tap the paddles, Ctrl-C to stop
```

`--port` defaults to `/dev/ttyACM0`. `RUST_LOG=debug` shows the library's log. The probe has no
include, exclude, reset or NVM command.

## The store

`--store` is a JSON file with the node names and interview results. It holds no network keys.

- The names come from a Z-Wave JS UI store backup. Any command that starts the host stack copies
  them to the store when `--backup` is given, so the backup is needed once. Delete it afterwards: it
  holds network keys.
- The default path is in the temp directory, so a reboot deletes it. The service uses
  `/var/lib/boss-zwave/nodes.json`.
- To back it up, copy the file. Without it, the interviews run again and the names are lost.
- The pairings are not in it. They are in the stick's NVM.

## Running the server

```
boss-zwave --mqtt-host <broker ip> --store <file> serve
```

- Use the broker's IP address. The static Linux binary resolves names through DNS and
  `/etc/hosts` only, so a `.local` name fails.
- A node without a name in the store is called `Z-Wave <node id>`.
- The loss of the stick ends the process with an error, so a service manager must restart it. The
  loss of the broker does not.
- The discovery messages are retained. To remove a switch, stop the server and publish an empty
  retained message to its config topic, then restart boss.

Behavior:

- After a command is acknowledged, the new state is published at once. The node is asked again
  after 1 second, or 5 for a dimmer, and its reports in between are ignored: a ramping dimmer
  reports levels that would look like the old state.
- When a dimmer reports a change by itself, it is asked again after 5 seconds, because the level
  can be from the middle of a ramp.
- A command without acknowledgement is sent once more. If that fails too, the last known state is
  published again.
- Every switch is asked for its state 5 minutes after it was last heard, and 1 minute after a missed
  answer. After 3 missed answers in a row it is `offline`.
- Retained commands are ignored.
- Nodes paired with security cannot be switched. The import lists them. The store does not know
  them, so `serve` announces one that lists a switch class without security, and it goes `offline`
  if it does not answer. [unverified]

## Running as a service

`deploy/boss-zwave.service` runs `serve` under systemd on the host with the stick, as an
unprivileged user in the group `uucp` (Arch). On Debian change that to `dialout`. Only one program
can use the stick, so stop Z-Wave JS UI and any `boss-zwave` started by hand first.

Copy the binary, both `deploy/boss-zwave.*` files and the store backup to the host. Then, as root
in that directory:

```
B=<store-backup.zip>
install -m 755 boss-zwave /usr/local/bin/
install -m 644 boss-zwave.service /etc/systemd/system/
install -D -m 644 boss-zwave.env /etc/default/boss-zwave
boss-zwave --backup $B --store /var/lib/boss-zwave/nodes.json nodes
```

The last command imports the names and interviews the nodes. When it lists the nodes with their
names, delete the backup from the host. systemd gives `/var/lib/boss-zwave` to the service's user at
the first start.

Set the broker's IP address in `/etc/default/boss-zwave`. Then:

```
systemctl daemon-reload
systemctl enable --now boss-zwave
journalctl -u boss-zwave -f
```

- To update, stop the service, install the new binary and start the service.
- After pairing or renaming a device in Z-Wave JS UI, stop the service, repeat the import with a new
  backup and start the service.
- For the probe commands, stop the service first and pass its store with `--store`.

## Building

Build in `zwave/`. It is a separate package with its own lockfile, so `boss` and `rs-matter` are
not built. The static Linux build needs no Rust on the target host:

```
cargo build --release --target x86_64-unknown-linux-musl
```

## Results on the real stick [measured, 2026-12-29]

- The backup's home id matches the stick, and both list the same two nodes. No re-pairing was
  needed.
- Dimmer: `on` and `off` work. Right after a Set it reports a level near the old one (3 after
  `on`, 97 after `off`), and 99 or 0 when asked 5 seconds later. One of those later queries got
  no acknowledgement.
- Dimmer paddle taps arrive as reports without polling.
- On/off switch: paddle taps arrive as reports without polling. With `set_value`, `off` worked and
  then `on` failed twice with "did not answer in time". With a plain Set, `off` and `on` in
  consecutive runs both worked, and the switch reported the new state by itself within 0.1
  seconds. This fits the Supervision session number described under the library.
- On/off switch: the first interview has gaps (no product, no firmware) because the stick refused
  to send while it was busy with the other node. `nodes` and `ping` now repeat such an
  interview; not yet retried on the real switch. The switch was also marked `Dead` once, which
  means it missed an acknowledgement.

## Hardware

- Stick: Aeotec Z-Stick Gen5, ZW090-A, US 908.42 MHz, 500 series, USB `0658:0200`, `cdc_acm`,
  `/dev/ttyACM0` on an Arch Linux host. [reported]
- Pairings are stored in the stick's NVM, so a new host program should see the same nodes
  without re-pairing. [measured]
- `identify` prints product `0086:0101:005a`, Z-Wave library 4.54, firmware 1.1, and says the
  stick is primary and SIS. It calls the model unknown because the library lists only another
  product type of the same stick. [measured]
- One program can hold the serial port at a time. Stop Z-Wave JS UI first.
- The process needs serial access: group `uucp` on Arch, or root. Root works. [measured]
- Backups exist of the Z-Wave JS UI store and the stick NVM. The store can contain network
  keys. Neither belongs in git.

## Devices

| Device | State | Notes |
|---|---|---|
| Inovelli NZW30 on/off | paired, no security | Model as reported by the owner. Include/exclude: 6 quick taps on top. Its LED did not blink during pairing. |
| GE ZW3005 dimmer | paired, no security | `0063:4944:3038`, firmware 5.29 [measured]: the 14294, 500 series. |
| Third GE switch | unknown | Blue LED blinks constantly. Do not use for testing. |
| Remaining GE switches | not paired | Models unknown. Include/exclude: one quick tap on top. |

- Older GE switches may not report paddle taps, which would require polling. [unverified, most
  likely on the 300 series 12724]
- The 14294 sends Basic Set for "Double Tap" (association group 3). Basic Set is not a state
  report.

## Z-Wave JS UI store backup [source: v11.29.0]

`zwave/src/backup.rs` documents the format. The zip also holds network keys, in `settings.json`
and in `controller.*` cache keys. The probe skips them. The NVM backup (`.bin`) is a separate
file and is not read: the stick already holds that data.

## Library candidate: `zwave-host` 0.2.2 [source]

MIT, Rust 1.89+, crates `zwave-serial`, `zwave-cc`, `zwave-security`, `zwave-host`, `zwave-sim`.
First published 2026-11-20. Its README says it is not yet hardware-tested. Its hardware page
lists a 500 series ZM5304 as tested and the Z-Stick Gen5 as expected to work.

Its own `zwave-bridge` binary does not fit boss: full HA key names, JSON state, `identifiers`
as a list, one shared availability topic.

Behavior that affects the design:

- `zwave_serial::probe::probe(path)` only reads: firmware, home id, node count, region. It is
  the safest first contact with the stick.
- `Controller::start` is not read-only. It makes the stick the SIS if the network has none, and
  interviews every incomplete node. The interview adds the stick to association group 1 on each
  node. Failed interviews are retried up to 5 times.
- With a `store_path`, interview results persist and later starts skip finished nodes.
- `HostConfig` requires network keys. Nodes paired without security do not use them.
- `Events::recv` does not return `None` on serial loss while the caller holds a `Controller`.
  Check `controller.serial().is_open()`, then exit or reopen the port. (Covered by a test.)
- A node is marked `Dead` only when a transmission gets no ACK, and `Alive` again when it is
  heard. Availability needs a periodic `ping`.
- Interviews run for all nodes at once. When the stick refuses to send, the library retries once
  without waiting, skips the question, and still saves the interview as complete.
- `set_value` wraps the Set in Supervision when the node supports it. Session numbers start at 0
  in every process, so a restarted process repeats numbers, and a node can drop a repeated number
  as a duplicate. `controller.send` with `values::set_command` avoids Supervision.
- `set_value` sends the Set, then one Get, and ignores a failed Get. A dimmer that is still
  ramping can answer with an intermediate level, so an OFF could be followed by a nonzero
  report. Read the level again after the ramp.
- Basic Report arrives as `Event::Value` with command class `0x20`. Basic Set arrives as
  `Event::Command`.
- `zwave-sim` simulates a controller and a Binary Switch node, for tests without hardware. It
  has no ready-made dimmer node.
- It needs a tokio runtime. boss runs on `async-io`.

Alternative: write the Serial API layer from INS12350 / INS13954. Much more work.

## MQTT contract with boss

`src/discovery.rs` and `src/bridge/light.rs` define what boss reads. For each switch:

- `<id>` is `zwave_<home id>_<node id>`. It is also the `uniq_id`, so a rename does not change it.
- Retained config on `homeassistant/switch/<id>/switch/config` with `name`, `stat_t`, `cmd_t`,
  `uniq_id`, `avty_t`, `dev`. `dev.ids` is a string.
- Topics: `<id>/switch/state`, `<id>/switch/command`, `<id>/status`.
- State: raw `ON` / `OFF`, retained.
- Availability: raw `online` / `offline`, retained, one topic per switch. In boss,
  `by_avty_topic` maps a topic to a single slot, so a shared topic updates only the last
  switch bound. Every switch has its own MQTT connection, whose last will is `offline`.
- `name` at most 32 bytes (Matter `NodeLabel` limit; boss does not check it). Longer names are cut.

A dimmer is a Home Assistant JSON light. It differs from a switch in this:

- Config on `homeassistant/light/<id>/light/config`, with `"schema":"json"`, `"brightness":true`
  and `"bri_scl":99` in addition.
- Topics: `<id>/light/state` and `<id>/light/command`.
- State: `{"state":"ON","brightness":40}`. The brightness is 1 to 99. With `OFF` it is the level the
  dimmer turns on at. It is missing until the dimmer has reported one.
- Command: the same JSON. `ON` without a brightness sends `0xFF`, which means the last level.

boss limits that matter here:

- 16 devices in total, ESPHome switches included.
- Switches and dimmable lights only.
- boss saves the endpoint number of each device (`DEPLOYMENT.md`, "Endpoint numbers"). A dimmer that
  boss knew as a switch gets a new number as a light, so Apple Home shows it as a new accessory
  without the old one's room and automations.

## Steps

1. Probe tool, no MQTT. Done.
2. MQTT server: discovery, state, commands, reconnects, availability. Done, runs as a service.
3. boss: report a device added at runtime to Matter controllers. boss marked only the aggregator's
   `PartsList` as changed. It now also marks the root's `PartsList` and the new endpoint. A
   simulated controller receives all of it. Both switches appeared in Apple Home some
   minutes after boss was restarted with this change. Adding a device without a restart is not yet
   confirmed in Apple Home.
4. Only if step 2 fails: keep Z-Wave JS UI and teach boss standard HA discovery (full key names,
   `identifiers` list, `payload_on` / `payload_off`, availability lists with shared topics,
   skipping `entity_category: config`, and `light`). Settings alone do not work, because
   Z-Wave JS UI publishes text JSON-quoted (`"ON"`). [reported]

## Unknown

- Models of the unpaired GE switches.

## Links

- https://github.com/pulzar-net/zwave-bridge
- https://docs.rs/zwave-host
- https://oss.pulzr.net/zwave-bridge/hardware.html
- https://www.silabs.com/documents/public/user-guides/INS12350-Serial-API-Host-Appl.-Prg.-Guide.pdf
- https://www.silabs.com/documents/public/user-guides/INS13954-Instruction-Z-Wave-500-Series-Appl-Programmers-Guide-v6_8x_0x.pdf
