//! The server: announces every paired switch on MQTT and runs it.

use std::collections::BTreeMap;
use std::time::Duration;

use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::timeout;
use tracing::{info, warn};
use zwave_host::{Event, NodeId, NodeRecord};

use crate::announced::Announced;
use crate::backup::Network;
use crate::discovery::Discovery;
use crate::error::{Error, Result};
use crate::mqtt::Broker;
use crate::session::Session;
use crate::switch::reported_on;

/// How long the switches get to publish `offline` at the end. After that the broker
/// publishes their last wills.
const SHUTDOWN: Duration = Duration::from_secs(5);

/// Runs until SIGINT, SIGTERM or the loss of the stick, which is an error.
pub async fn serve(mut session: Session, network: &Network, broker: &Broker) -> Result<()> {
    let mut interrupt = signal(SignalKind::interrupt()).map_err(Error::Signal)?;
    let mut terminate = signal(SignalKind::terminate()).map_err(Error::Signal)?;
    let mut switches = Switches {
        network,
        broker,
        tasks: JoinSet::new(),
        reports: BTreeMap::new(),
    };

    let result = tokio::select! {
        result = run(&mut session, &mut switches) => result,
        _ = interrupt.recv() => Ok(()),
        _ = terminate.recv() => Ok(()),
    };

    info!("stopping");
    let Switches { tasks, reports, .. } = switches;
    drop(reports);
    if timeout(SHUTDOWN, tasks.join_all()).await.is_err() {
        warn!("not every switch stopped in time");
    }
    result.and(session.close())
}

/// Returns only with an error.
async fn run(session: &mut Session, switches: &mut Switches<'_>) -> Result<()> {
    for (node, reason) in session.interview_all().await? {
        warn!(
            "node {}: interview failed: {reason}",
            switches.network.label(node)
        );
    }
    for record in session.nodes() {
        switches.start(session, &record);
    }
    loop {
        match session.next_event().await? {
            Event::Value(update) => {
                if let Some(on) = reported_on(&update) {
                    switches.report(update.id.node, on);
                }
            }
            // The library repeats a failed interview by itself.
            Event::InterviewCompleted { node } => {
                if let Some(record) = session.nodes().iter().find(|r| r.id == node) {
                    switches.start(session, record);
                }
            }
            _ => {}
        }
    }
}

struct Switches<'a> {
    network: &'a Network,
    broker: &'a Broker,
    tasks: JoinSet<()>,
    /// Where to send a node's reports. A switch stops when its sender is dropped.
    reports: BTreeMap<NodeId, mpsc::UnboundedSender<bool>>,
}

impl Switches<'_> {
    /// Announces a node, unless it is running already or cannot be switched.
    fn start(&mut self, session: &Session, record: &NodeRecord) {
        let node = record.id;
        let label = self.network.label(node);
        if self.reports.contains_key(&node) {
            return;
        }
        let saved = self.network.nodes.get(&node);
        if saved.is_some_and(|n| n.secure) {
            warn!("node {label}: skipped, it is paired with security");
            return;
        }
        let switch = match session.switch(record) {
            Ok(switch) => switch,
            Err(e) => {
                warn!("node {label}: skipped: {e}");
                return;
            }
        };
        let name = saved.and_then(|n| n.name.as_deref());
        let discovery = Discovery::new(session.info().home_id, record, name);
        info!("node {label}: announced as {}", discovery.id);
        let (tx, rx) = mpsc::unbounded_channel();
        self.tasks
            .spawn(Announced::new(switch, discovery, self.broker).run(rx));
        self.reports.insert(node, tx);
    }

    fn report(&self, node: NodeId, on: bool) {
        if let Some(reports) = self.reports.get(&node) {
            if reports.send(on).is_err() {
                warn!(
                    "node {}: has stopped, report dropped",
                    self.network.label(node)
                );
            }
        }
    }
}
