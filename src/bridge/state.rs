//! The state of one bridged device, shared by its on/off and level clusters.
//!
//! - Matter → device: the clusters record what a controller wants, and
//!   [`DeviceState::next_command`] returns it for publishing.
//! - device → Matter: [`DeviceState::reported`] records the device's state and wakes the
//!   clusters, which tell the controllers.

use std::sync::{Mutex, MutexGuard};

use async_channel::{Receiver, Sender};
use embassy_time::{Duration, Timer};

use crate::bridge::device::State;

/// The highest level in Matter.
pub const MAX_LEVEL: u8 = 254;

/// The lowest level of a light that is on. rs-matter turns a light off at level 1.
pub const LOWEST_LEVEL: u8 = 2;

/// How long to collect changes. rs-matter carries out one command in several steps: "on"
/// sets the minimum level and then the old one, "off" the minimum level and then off.
const COLLECT: Duration = Duration::from_millis(50);

pub struct DeviceState {
    inner: Mutex<Inner>,
    commanded: Wake,
    on_off_reported: Wake,
    level_reported: Wake,
}

struct Inner {
    on: bool,
    level: u8,
    /// The level last sent to the device or reported by it. It turns on at this level.
    device_level: u8,
    /// A controller changed the state and the command is not published yet.
    pending: bool,
}

impl Default for DeviceState {
    fn default() -> Self {
        DeviceState {
            inner: Mutex::new(Inner {
                on: false,
                level: MAX_LEVEL,
                device_level: MAX_LEVEL,
                pending: false,
            }),
            commanded: Wake::new(),
            on_off_reported: Wake::new(),
            level_reported: Wake::new(),
        }
    }
}

impl DeviceState {
    pub fn get(&self) -> State {
        let inner = self.lock();
        State {
            on: inner.on,
            level: inner.level,
        }
    }

    /// A controller wants the device on or off.
    pub fn command_on_off(&self, on: bool) {
        self.lock().on = on;
        self.command();
    }

    /// A controller changed the level, which [`Self::set_level`] has recorded or is about
    /// to record.
    pub fn command(&self) {
        self.lock().pending = true;
        self.commanded.wake();
    }

    pub fn set_level(&self, level: u8) {
        self.lock().level = level.max(LOWEST_LEVEL);
    }

    /// Waits for a controller to change the state. Returns whether the device should be on,
    /// and the level if it differs from the one it turns on at.
    pub async fn next_command(&self) -> (bool, Option<u8>) {
        loop {
            self.commanded.wait().await;
            Timer::after(COLLECT).await;
            let mut inner = self.lock();
            if !inner.pending {
                // An earlier round has already returned this change.
                continue;
            }
            inner.pending = false;
            if inner.on {
                let level = (inner.level != inner.device_level).then_some(inner.level);
                inner.device_level = inner.level;
                return (true, level);
            }
            if inner.level == LOWEST_LEVEL && inner.device_level != LOWEST_LEVEL {
                // Dimmed until it was off. The device keeps the level it had.
                inner.level = inner.device_level;
                self.level_reported.wake();
            }
            return (false, None);
        }
    }

    /// The device reported its state.
    pub fn reported(&self, state: State) {
        let mut inner = self.lock();
        if inner.pending {
            // The report is older than the command. Another one follows the command.
            return;
        }
        inner.on = state.on;
        self.on_off_reported.wake();
        inner.device_level = state.level;
        // Telling the level cluster stops a transition, so only do that for a new level.
        if inner.level != state.level {
            inner.level = state.level;
            self.level_reported.wake();
        }
    }

    pub async fn on_off_reported(&self) {
        self.on_off_reported.wait().await;
    }

    pub async fn level_reported(&self) -> u8 {
        self.level_reported.wait().await;
        self.lock().level
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().expect("device state lock poisoned")
    }
}

/// Wakes one waiting task. Several calls before it runs count as one.
struct Wake(Sender<()>, Receiver<()>);

impl Wake {
    fn new() -> Self {
        let (tx, rx) = async_channel::bounded(1);
        Wake(tx, rx)
    }

    fn wake(&self) {
        // Full means that a wake-up is already waiting.
        let _ = self.0.try_send(());
    }

    async fn wait(&self) {
        self.1.recv().await.expect("both ends live as long as self");
    }
}
