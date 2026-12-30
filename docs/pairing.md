# Pairing without Z-Wave JS UI, and Zigbee

Status: plan, nothing built. Not yet tried with an 800 series stick.

Goal: pair, name and remove Z-Wave devices with `boss-zwave` alone, on a current USB stick. Zigbee
devices reach boss the same way, over MQTT.

[`zwave.md`](zwave.md) describes how `boss-zwave` works today and its MQTT contract with boss.

**[source]** means read in published code or documentation, not tested here.

## The stick

This plan is for the Aeotec Z-Stick 10 Pro, ZWA060 (US model: ZWA060-A). It has two radios in one
plug [source]:

| Radio | Chip | Serial port | Program |
|---|---|---|---|
| Zigbee 3.0 | EFR32MG21 | `if00` | new, see "Zigbee" |
| Z-Wave 800 | EFR32ZG23 | `if01` | `boss-zwave` |

- Use the `/dev/serial/by-id/...-if01-port0` path for `BOSS_ZWAVE_PORT`. The `ttyUSB` numbers can
  change.
- `zwave-host` does not list this stick. It lists other 800 series sticks as "expected" to work, and
  only a 500 series one as tested. [source]
- USB 3 ports disturb the Zigbee radio. Use a USB 2 port or an extension cable. [source]

## Z-Wave pairing

### What the library does [source: `zwave-host` 0.2.2]

- `include` puts the stick in pairing mode, exchanges the S2 or S0 keys, and starts the interview.
  Which keys to grant and the 5-digit PIN come through events or are given up front.
- `exclude` removes a device by its button. It also resets a device that belongs to another network.
- `remove_failed_node` removes a device that no longer answers.
- `provision` stores a device's QR code (SmartStart). The device then joins by itself when it gets
  power, as long as a program that runs the library has the stick open.
- `zwave_security::qr::parse` reads the text of the QR code.
- Sending uses the security the device was paired with.

### What `boss-zwave` needs

1. **Permanent keys.** `Session::start` generates new keys in every run and drops them.
   - Read them from a file next to the store, `keys.json`, mode 0600. Create it when it is missing.
   - A damaged file is an error. So is a missing file when the store has a device with security. New
     keys would lock those devices out.
   - Never print keys.
2. **Commands.** All need the stick, so the service must be stopped.

   | Command | Does |
   |---|---|
   | `include [--insecure] "<name>"` | Pairs a device, asks for the PIN, waits for the interview, saves the name |
   | `provision "<name>" <QR text>` | Lets a device join by itself later |
   | `exclude` | Removes the device whose button is pressed |
   | `remove-failed <node>` | Removes a dead device |
   | `rename <node> "<name>"` | Changes the name in the store |

   - `include` grants the keys the device asks for.
   - When the key exchange fails, the library keeps the device without security. `include` reports that
     as an error and says to exclude the device and try again.
   - `--insecure` is for switches that offer only S0, which needs several messages per command.
   - `include` and `provision` require `--store`. The default store is in the temp directory, and
     losing the keys means pairing again.
3. **Names for SmartStart.** The library keeps the name in the provisioning entry and does not copy it
   to the device. `serve` has to do that when the device joins.
4. **Removal.** `exclude` and `remove-failed` publish empty retained messages to the device's config,
   state and availability topics. boss drops the device at its next restart and keeps its endpoint
   number reserved.
5. **Docs.** The probe has "no include, exclude, reset or NVM command" today (`zwave.md`).

No new crates are expected, except `zwave-security` as a direct dependency for the QR code. It is
already in the lockfile.

### Backup

- `keys.json` and `nodes.json` together are the backup. `keys.json` is secret and does not go in git.
- Without `keys.json`, every device paired with security has to be paired again.
- The pairings themselves are in the stick. `backup_nvm` in the library reads them, and `restore_nvm`
  writes them to a 700 or 800 series stick. A command for that is optional, and useful once there are
  more than a few devices.

### Tests

With `zwave-sim`, which has devices with and without security, SmartStart and Long Range:

- Pair with S2, restart, switch the device. Covers the saved keys.
- A wrong PIN fails the command.
- A provisioned device joins while `serve` runs, and is announced with its name.
- Exclude a device, and its retained topics are empty.

On the real stick, in this order: `identify`, pair one new device, switch it, tap its paddle, restart
the service, switch it again.

## Moving paired devices from a 500 series stick

The library cannot restore the memory of a 500 series stick to an 800 series one [source], so the
devices are paired again.

1. Finish the real stick test above with a new device first.
2. Exclude each device, then include it with the new stick.
3. Clear their old retained topics and restart boss.

- The MQTT ids contain the home id of the stick, so the ids change. Apple Home shows new accessories,
  without the room and automations of the old ones.
- Their old endpoint numbers stay reserved until the lines are deleted from `endpoints.json`
  (`DEPLOYMENT.md`, "Endpoint numbers").
- Keep Z-Wave JS UI and the old stick until this works. To go back, a device must be excluded and
  paired with the old stick again.

## Zigbee

Zigbee shares nothing with Z-Wave but the USB plug. It needs its own program on port `if00`, with its
own network key and pairings.

| Option | For | Against |
|---|---|---|
| A. Zigbee2MQTT, and boss learns its discovery format | Mature, supports many devices | Another Node.js service with a web UI, which this plan removes for Z-Wave |
| B. `boss-zigbee` on [`zigbee-host`](https://github.com/pulzar-net/zigbee-bridge) 0.5.0 | Same design as `boss-zwave`, boss needs no change for switches and lights | First published 2026-11-20, "not yet hardware-tested", this chip only "expected" [source] |

Proposed: B, with A as the fallback. For A, boss needs what step 4 in `zwave.md` lists.

Steps for B:

1. Check the Zigbee firmware version of the stick. The library refuses anything older than
   EmberZNet 7.4. Aeotec offers 7.4.3 [source]. The version it ships with is unknown.
2. Test tool, no MQTT: form a network, allow joining, list devices, switch one. Test with one cheap
   on/off plug or bulb.
3. `serve`, with the same MQTT contract as `boss-zwave`.
4. Service file, backup of the network key and device list.

If step 2 fails on the real stick, use A.

## What boss can show

- Today: on/off switches and dimmable lights. Color, sensors, locks and fans each need a new
  `BridgedDevice` impl (`src/bridge/device.rs`), and `boss-zwave` has to announce them.
- 16 endpoint numbers in total, reserved ones included. `MAX_DEVICES` in `src/bridge/node.rs` is the
  limit.

## Buying

- Wall switches and dimmers: Z-Wave with S2, for the same region as the stick.
- Zigbee: one cheap device until step 2 works.
- Devices with Matter pair with Apple Home directly and need neither boss nor the stick. Matter over
  Thread needs a home hub with Thread.

## Order

1. Keys, `include`, `exclude`, `rename`, `remove-failed`, against the simulator. Needs no stick.
2. `provision`.
3. Real stick test, then move the paired devices.
4. Zigbee test tool.
5. boss device types, as devices are bought.

## Open

- Whether pairing should also work without stopping the service, for example from the boss status
  page. SmartStart covers part of this: only `provision` needs the stop.
- Z-Wave Long Range. The library supports it through SmartStart with a Long Range region setting.
  Such devices do not repeat for others. Not planned.

## Links

- https://aeotec.freshdesk.com/support/solutions/articles/6000274575-z-stick-10-pro-user-guide
- https://aeotec.freshdesk.com/support/solutions/articles/6000274576-z-stick-10-pro-technical-specifications
- https://oss.pulzr.net/zwave-bridge/hardware.html
- https://github.com/pulzar-net/zigbee-bridge
