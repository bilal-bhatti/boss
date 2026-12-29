//! A running Z-Wave host stack on one port.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Duration;

use tokio::time::{timeout, timeout_at, Instant};
use zwave_host::node::InterviewStage;
use zwave_host::{
    Controller, ControllerInfo, Event, Events, HostConfig, NetworkKeys, NodeId, NodeRecord,
    NodeStatus,
};
use zwave_serial::port::Port;

use crate::backup::Network;
use crate::error::{Error, Result};
use crate::switch::Switch;

const MANUFACTURER_SPECIFIC: u16 = 0x72;
const VERSION: u16 = 0x86;

/// How often to check that the serial link is still open while no events arrive.
const LINK_CHECK: Duration = Duration::from_secs(1);

pub struct Session {
    controller: Controller,
    events: Events,
}

impl Session {
    pub async fn start(port: impl Port, store: Option<PathBuf>) -> Result<Self> {
        // The host stack requires keys. They are only used for nodes included with
        // security, and this tool includes none, so they are not saved.
        let keys = NetworkKeys::generate().map_err(|e| Error::Keys(e.to_string()))?;
        let (controller, events) = Controller::start(port, HostConfig::new(keys, store)).await?;
        Ok(Session { controller, events })
    }

    pub fn info(&self) -> ControllerInfo {
        self.controller.info()
    }

    pub fn nodes(&self) -> Vec<NodeRecord> {
        self.controller.nodes()
    }

    /// Writes the names in a backup of this network to the store. A node without a name in
    /// the backup loses the one it had.
    pub fn import(&self, network: &Network) -> Result<()> {
        for record in self.nodes() {
            if let Some(saved) = network.nodes.get(&record.id) {
                let (name, location) = (saved.name.clone(), saved.location.clone());
                self.controller.set_name(record.id, name, location)?;
            }
        }
        Ok(self.controller.flush()?)
    }

    /// Whether a node acknowledges an empty frame.
    pub async fn ping(&self, node: NodeId) -> bool {
        self.controller.ping(node).await
    }

    /// Pings a node and returns its status. Sleeping nodes cannot be pinged.
    pub async fn status(&self, record: &NodeRecord) -> NodeStatus {
        if !record.protocol.sleeping() {
            self.ping(record.id).await;
        }
        self.controller.status(record.id)
    }

    /// The next event. The event stream stays open when the serial link closes, so
    /// the link is checked separately.
    pub async fn next_event(&mut self) -> Result<Event> {
        loop {
            match timeout(LINK_CHECK, self.events.recv()).await {
                Ok(Some(event)) => return Ok(event),
                Ok(None) => return Err(Error::LinkClosed),
                Err(_) if self.controller.serial().is_open() => {}
                Err(_) => return Err(Error::LinkClosed),
            }
        }
    }

    /// Passes every event of the next `period` to `f`.
    pub async fn events_for(&mut self, period: Duration, mut f: impl FnMut(Event)) -> Result<()> {
        let deadline = Instant::now() + period;
        while let Ok(event) = timeout_at(deadline, self.next_event()).await {
            f(event?);
        }
        Ok(())
    }

    /// Waits until each of `nodes` has finished its interview or failed it once.
    /// Returns the failures.
    pub async fn wait_interviewed(
        &mut self,
        nodes: impl IntoIterator<Item = NodeId>,
    ) -> Result<BTreeMap<NodeId, String>> {
        let mut pending: BTreeSet<NodeId> = nodes
            .into_iter()
            .filter(|&n| {
                self.controller
                    .node(n)
                    .is_some_and(|r| r.stage != InterviewStage::Complete)
            })
            .collect();
        let mut failed = BTreeMap::new();
        while !pending.is_empty() {
            match self.next_event().await? {
                Event::InterviewStage { node, stage } => {
                    eprintln!("node {node}: interview reached {stage:?}");
                }
                Event::InterviewCompleted { node } | Event::NodeRemoved { node } => {
                    pending.remove(&node);
                }
                Event::InterviewFailed { node, reason } => {
                    if pending.remove(&node) {
                        failed.insert(node, reason);
                    }
                }
                _ => {}
            }
        }
        Ok(failed)
    }

    /// Waits for the interview of every node, then repeats the ones with gaps, one node
    /// at a time. Returns the failures.
    ///
    /// The library interviews all nodes at once. While the stick is busy with one node it
    /// can refuse to send to another, and the library then skips that question and still
    /// marks the interview complete.
    pub async fn interview_all(&mut self) -> Result<BTreeMap<NodeId, String>> {
        let ids: Vec<NodeId> = self.nodes().iter().map(|r| r.id).collect();
        let mut failed = self.wait_interviewed(ids).await?;
        for record in self.nodes().into_iter().filter(has_gaps) {
            let node = record.id;
            eprintln!("node {node}: interview has gaps, repeating it");
            self.controller.reinterview(node)?;
            failed.extend(self.wait_interviewed([node]).await?);
            if self.controller.node(node).is_some_and(|r| has_gaps(&r)) {
                failed.insert(node, "it did not report its product or firmware".to_owned());
            }
        }
        Ok(failed)
    }

    /// The switch of an interviewed node.
    pub fn switch(&self, record: &NodeRecord) -> Result<Switch> {
        Switch::new(self.controller.clone(), record)
    }

    /// Writes the store and closes the port.
    pub fn close(self) -> Result<()> {
        Ok(self.controller.close()?)
    }
}

/// Whether a finished interview lacks the product or firmware of a node that can report it.
/// Sleeping nodes are left out, because they answer only after they wake up.
fn has_gaps(record: &NodeRecord) -> bool {
    let root = record.root();
    record.stage == InterviewStage::Complete
        && !record.protocol.sleeping()
        && (root.supports(MANUFACTURER_SPECIFIC) && record.manufacturer.is_none()
            || root.supports(VERSION) && record.firmware.is_none())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::SavedNode;
    use crate::cli::Target;
    use crate::switch;
    use zwave_sim::node::NodeSpec;
    use zwave_sim::{SimConfig, SimHandle, Simulator};

    const LAMP: NodeId = 2;

    async fn simulated() -> (Session, SimHandle) {
        let (host, stick) = tokio::io::duplex(4096);
        let sim = Simulator::new(SimConfig::default())
            .with_joined_node(NodeSpec::switch("lamp"))
            .spawn(stick);
        (Session::start(host, None).await.unwrap(), sim)
    }

    #[tokio::test]
    async fn set_switches_the_node_and_its_report_arrives() {
        let (mut session, _sim) = simulated().await;
        session.wait_interviewed([LAMP]).await.unwrap();
        let switch = session.switch(&session.nodes()[0]).unwrap();
        for (target, on) in [(Target::On, true), (Target::Off, false)] {
            switch.set(target).await.unwrap();
            switch.refresh().await.unwrap();
            let mut reported = None;
            session
                .events_for(Duration::from_millis(200), |e| {
                    if let Event::Value(v) = e {
                        reported = switch::reported(&v).or(reported);
                    }
                })
                .await
                .unwrap();
            assert_eq!(reported.map(|state| state.on), Some(on));
        }
        assert!(matches!(
            switch.set(Target::Level(50)).await,
            Err(Error::NotADimmer(LAMP))
        ));
    }

    #[tokio::test]
    async fn status_notices_a_node_without_power() {
        let (mut session, sim) = simulated().await;
        session.wait_interviewed([LAMP]).await.unwrap();
        let record = session.nodes().remove(0);
        assert_eq!(session.status(&record).await, NodeStatus::Alive);
        assert!(sim.power_off("lamp").await);
        assert_eq!(session.status(&record).await, NodeStatus::Dead);
    }

    #[tokio::test]
    async fn a_saved_interview_with_gaps_is_repeated() {
        let store = std::env::temp_dir().join(format!("boss-zwave-{}.json", std::process::id()));
        let (host, stick) = tokio::io::duplex(4096);
        let sim = Simulator::new(SimConfig::default())
            .with_joined_node(NodeSpec::switch("lamp"))
            .spawn(stick);
        let mut session = Session::start(host, Some(store.clone())).await.unwrap();
        session.wait_interviewed([LAMP]).await.unwrap();
        let known = session.nodes().remove(0).manufacturer;
        assert!(known.is_some());
        session.close().unwrap();

        let mut saved = zwave_host::store::load(&store).unwrap();
        saved.nodes.get_mut(&LAMP).unwrap().manufacturer = None;
        zwave_host::store::save(&store, &saved).unwrap();

        let (host, stick) = tokio::io::duplex(4096);
        sim.attach(stick).await;
        let mut session = Session::start(host, Some(store.clone())).await.unwrap();
        assert_eq!(session.nodes().remove(0).manufacturer, None);
        assert_eq!(session.interview_all().await.unwrap(), BTreeMap::new());
        assert_eq!(session.nodes().remove(0).manufacturer, known);
        session.close().unwrap();
        std::fs::remove_file(store).unwrap();
    }

    #[tokio::test]
    async fn imported_names_outlive_the_backup() {
        let store =
            std::env::temp_dir().join(format!("boss-zwave-names-{}.json", std::process::id()));
        let (host, stick) = tokio::io::duplex(4096);
        let sim = Simulator::new(SimConfig::default())
            .with_joined_node(NodeSpec::switch("lamp"))
            .spawn(stick);
        let session = Session::start(host, Some(store.clone())).await.unwrap();
        let saved = SavedNode {
            name: Some("Hall".to_owned()),
            ..Default::default()
        };
        let network = Network {
            nodes: BTreeMap::from([(LAMP, saved)]),
        };
        session.import(&network).unwrap();
        // Dropped without `close`: the import itself must have written the store.
        drop(session);

        let (host, stick) = tokio::io::duplex(4096);
        sim.attach(stick).await;
        let mut session = Session::start(host, Some(store.clone())).await.unwrap();
        session.wait_interviewed([LAMP]).await.unwrap();
        session.controller.reinterview(LAMP).unwrap();
        session.wait_interviewed([LAMP]).await.unwrap();
        assert_eq!(session.nodes().remove(0).name.as_deref(), Some("Hall"));
        session.close().unwrap();
        std::fs::remove_file(store).unwrap();
    }

    #[tokio::test]
    async fn serial_loss_is_an_error() {
        let (mut session, sim) = simulated().await;
        session.wait_interviewed([LAMP]).await.unwrap();
        // Serving a new port drops the old one, which the host sees as an unplugged stick.
        let (_other, stick) = tokio::io::duplex(64);
        sim.attach(stick).await;
        let result = session.events_for(Duration::from_secs(10), |_| {}).await;
        assert!(matches!(result, Err(Error::LinkClosed)));
    }
}
