//! Runs one switch: commands from MQTT to the node, its state and availability back.
//!
//! Every switch has its own MQTT connection, because a connection has one last will and
//! boss needs one availability topic per switch.

use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::{sleep_until, Instant};
use tracing::{info, warn};

use crate::cli::Target;
use crate::discovery::{Discovery, OFFLINE, ONLINE};
use crate::mqtt::{Broker, Connection, Incoming};
use crate::switch::{State, Switch};

/// How often to ask a node for its state when it reports nothing by itself. This also
/// notices a node that lost power.
const POLL: Duration = Duration::from_secs(300);

/// How long to wait after a missed answer before asking again.
const RETRY: Duration = Duration::from_secs(60);

/// How many answers in a row a node can miss before it is offline.
const MAX_MISSES: u32 = 3;

/// How long a node needs to carry out a command. A dimmer ramps, and reports levels in
/// between.
const SETTLE_SWITCH: Duration = Duration::from_secs(1);
const SETTLE_DIMMER: Duration = Duration::from_secs(5);

pub struct Announced {
    switch: Switch,
    discovery: Discovery,
    mqtt: Connection,
    connected: bool,
    /// The last known state.
    state: Option<State>,
    misses: u32,
    next_poll: Instant,
    /// Until then the node is carrying out a command, and its reports are ignored.
    settled: Instant,
}

impl Announced {
    pub fn new(switch: Switch, discovery: Discovery, broker: &Broker) -> Self {
        let will = (discovery.availability_topic.as_str(), OFFLINE);
        let mqtt = Connection::open(broker, &discovery.id, will);
        let now = Instant::now();
        Announced {
            switch,
            discovery,
            mqtt,
            connected: false,
            state: None,
            // Offline until the node answers.
            misses: MAX_MISSES,
            next_poll: now,
            settled: now,
        }
    }

    /// Runs until `reports` closes, then publishes `offline`. `reports` carries what the
    /// node says about itself.
    pub async fn run(mut self, mut reports: mpsc::UnboundedReceiver<State>) {
        self.serve(&mut reports).await;
        // Without a connection there is nobody to tell, and the broker has already
        // published the last will.
        if self.connected {
            self.mqtt
                .publish_retained(&self.discovery.availability_topic, OFFLINE)
                .await;
            self.mqtt.close().await;
        }
    }

    async fn serve(&mut self, reports: &mut mpsc::UnboundedReceiver<State>) {
        loop {
            tokio::select! {
                report = reports.recv() => match report {
                    Some(state) => self.reported(state).await,
                    None => return,
                },
                incoming = self.mqtt.next() => match incoming {
                    Incoming::Connected => {
                        self.connected = true;
                        self.announce().await;
                    }
                    Incoming::Disconnected => self.connected = false,
                    Incoming::Message { payload, retained } => {
                        self.message(&payload, retained).await;
                    }
                },
                () = sleep_until(self.next_poll) => self.poll().await,
            }
        }
    }

    async fn announce(&self) {
        let d = &self.discovery;
        self.mqtt.subscribe(&d.command_topic).await;
        self.mqtt.publish_retained(&d.config_topic, &d.config).await;
        self.publish().await;
    }

    /// Publishes state and availability. While disconnected this does nothing, because
    /// [`Self::announce`] publishes both after the reconnect.
    async fn publish(&self) {
        if !self.connected {
            return;
        }
        let d = &self.discovery;
        if let Some(state) = self.state {
            self.mqtt
                .publish_retained(&d.state_topic, &d.state(state))
                .await;
        }
        self.mqtt
            .publish_retained(&d.availability_topic, self.availability())
            .await;
    }

    fn availability(&self) -> &'static str {
        if self.misses < MAX_MISSES {
            ONLINE
        } else {
            OFFLINE
        }
    }

    async fn reported(&mut self, reported: State) {
        if Instant::now() < self.settled {
            return;
        }
        let before = self.state;
        self.heard(reported, POLL).await;
        if self.state != before && self.switch.is_dimmer() {
            // The level can be from the middle of a ramp.
            self.next_poll = Instant::now() + SETTLE_DIMMER;
        }
    }

    async fn message(&mut self, payload: &[u8], retained: bool) {
        let id = &self.discovery.id;
        let text = String::from_utf8_lossy(payload);
        if retained {
            // Replayed on every reconnect, so it says nothing about what is wanted now.
            warn!("{id}: ignored a retained command");
            return;
        }
        let Some(target) = self.discovery.command(payload) else {
            warn!("{id}: ignored unknown command `{text}`");
            return;
        };
        info!("{id}: command {text}");
        let wanted = State {
            on: target != Target::Off,
            level: match target {
                Target::Level(level) => Some(level),
                Target::On | Target::Off => None,
            },
        };
        match self.switch.set(target).await {
            Ok(()) => {
                let settle = if self.switch.is_dimmer() {
                    SETTLE_DIMMER
                } else {
                    SETTLE_SWITCH
                };
                self.settled = Instant::now() + settle;
                self.heard(wanted, settle).await;
            }
            Err(e) => self.missed(&e).await,
        }
    }

    async fn poll(&mut self) {
        match self.switch.refresh().await {
            // The answer also arrives through `reports`.
            Ok(()) => self.next_poll = Instant::now() + POLL,
            Err(e) => self.missed(&e).await,
        }
    }

    /// Publishes a new state. Without a level the last known one still applies.
    async fn heard(&mut self, new: State, next_poll: Duration) {
        let state = State {
            on: new.on,
            level: new.level.or(self.state.and_then(|s| s.level)),
        };
        if self.state != Some(state) {
            info!("{}: is {}", self.discovery.id, self.discovery.state(state));
        }
        self.state = Some(state);
        self.misses = 0;
        self.next_poll = Instant::now() + next_poll;
        self.publish().await;
    }

    /// Publishes the last known state too, so that a failed command does not look carried
    /// out.
    async fn missed(&mut self, error: &crate::error::Error) {
        self.misses = self.misses.saturating_add(1);
        self.next_poll = Instant::now() + RETRY;
        warn!("{}: {error}, {}", self.discovery.id, self.availability());
        self.publish().await;
    }
}
