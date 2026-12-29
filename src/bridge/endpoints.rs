//! The endpoint number of every device, kept across restarts.
//!
//! Controllers know a bridged device by its endpoint number and may cache its device
//! type. A device therefore keeps its number, whatever the order in which devices
//! announce themselves, and keeps it reserved while it is gone.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use rs_matter::dm::EndptId;

use crate::bridge::node::{device_endpoint, MAX_DEVICES};
use crate::error::{Error, Result};

const FILE_NAME: &str = "endpoints.json";

/// The saved numbers: a JSON object of `<component>/<unique id>` to endpoint number.
pub struct Endpoints {
    path: PathBuf,
    numbers: BTreeMap<String, EndptId>,
}

impl Endpoints {
    /// Read the file in `state_dir`. An unusable file is an error, because starting
    /// without it would renumber the devices.
    pub fn load(state_dir: &Path) -> Result<Self> {
        let path = state_dir.join(FILE_NAME);
        let numbers = match fs::read(&path) {
            Ok(json) => parse(&json).map_err(|reason| Error::endpoints(&path, reason))?,
            Err(e) if e.kind() == ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(Error::endpoints(&path, e)),
        };
        log::info!("{}: {} known device(s)", path.display(), numbers.len());
        Ok(Endpoints { path, numbers })
    }

    /// The number of a device. A new device gets the lowest unused number, which is
    /// saved before this returns.
    pub fn assign(&mut self, device: &str) -> Result<EndptId> {
        if let Some(number) = self.numbers.get(device) {
            return Ok(*number);
        }
        let used: BTreeSet<EndptId> = self.numbers.values().copied().collect();
        let number = (0..MAX_DEVICES)
            .map(device_endpoint)
            .find(|n| !used.contains(n))
            .ok_or_else(|| {
                let reason = format!(
                    "all {MAX_DEVICES} numbers are taken, none left for `{device}`. Delete \
                     the line of a device that is gone and restart"
                );
                Error::endpoints(&self.path, reason)
            })?;
        let mut numbers = self.numbers.clone();
        numbers.insert(device.to_owned(), number);
        save(&self.path, &numbers).map_err(|e| Error::endpoints(&self.path, e))?;
        self.numbers = numbers;
        Ok(number)
    }
}

fn parse(json: &[u8]) -> std::result::Result<BTreeMap<String, EndptId>, String> {
    let numbers: BTreeMap<String, EndptId> =
        serde_json::from_slice(json).map_err(|e| e.to_string())?;
    let valid = device_endpoint(0)..device_endpoint(MAX_DEVICES);
    let mut used = BTreeSet::new();
    for (device, number) in &numbers {
        if !valid.contains(number) {
            return Err(format!(
                "`{device}` has number {number}, which is not in {} to {}",
                valid.start,
                valid.end - 1
            ));
        }
        if !used.insert(number) {
            return Err(format!("number {number} is used twice"));
        }
    }
    Ok(numbers)
}

/// Replaces the file in one step, so that a crash leaves the old or the new one.
fn save(path: &Path, numbers: &BTreeMap<String, EndptId>) -> std::io::Result<()> {
    let dir = path.parent().expect("the path ends in the file name");
    fs::create_dir_all(dir)?;
    let new = path.with_extension("json.new");
    let mut file = File::create(&new)?;
    serde_json::to_writer_pretty(&mut file, numbers)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    fs::rename(&new, path)?;
    File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A state dir that is removed at the end of the test.
    struct StateDir(PathBuf);

    impl StateDir {
        fn new(test: &str) -> Self {
            let name = format!("boss-endpoints-{}-{test}", std::process::id());
            StateDir(std::env::temp_dir().join(name))
        }

        fn load(&self) -> Result<Endpoints> {
            Endpoints::load(&self.0)
        }
    }

    impl Drop for StateDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn numbers_survive_a_restart_in_another_order() {
        let dir = StateDir::new("order");
        let mut first = dir.load().unwrap();
        assert_eq!(first.assign("switch/a").unwrap(), 2);
        assert_eq!(first.assign("switch/b").unwrap(), 3);
        assert_eq!(first.assign("switch/c").unwrap(), 4);

        // `b` is gone, its number stays reserved.
        let mut second = dir.load().unwrap();
        assert_eq!(second.assign("switch/c").unwrap(), 4);
        assert_eq!(second.assign("light/c").unwrap(), 5);
        assert_eq!(second.assign("switch/a").unwrap(), 2);
    }

    #[test]
    fn a_full_list_is_an_error() {
        let dir = StateDir::new("full");
        let mut endpoints = dir.load().unwrap();
        for i in 0..MAX_DEVICES {
            endpoints.assign(&format!("switch/{i}")).unwrap();
        }
        assert!(endpoints.assign("switch/one-more").is_err());
        assert_eq!(endpoints.assign("switch/0").unwrap(), 2);
    }

    #[test]
    fn rejects_a_damaged_or_ambiguous_file() {
        assert!(parse(br#"{"switch/a": 2, "switch/b": 4}"#).is_ok());
        assert!(parse(b"").is_err());
        assert!(parse(br#"{"switch/a": 2, "switch/b": 2}"#).is_err());
        assert!(parse(br#"{"switch/a": 1}"#).is_err());
        assert!(parse(br#"{"switch/a": 18}"#).is_err());
    }
}
