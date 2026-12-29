//! A connection to the MQTT broker that reconnects by itself.

use std::time::Duration;

use rumqttc::{AsyncClient, Event, EventLoop, LastWill, MqttOptions, Outgoing, Packet, QoS};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{info, warn};

const KEEP_ALIVE: Duration = Duration::from_secs(30);
const RECONNECT_DELAY: Duration = Duration::from_secs(2);

const PUMP_RUNS: &str = "the mqtt pump runs until close";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Broker {
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    pub password: Option<String>,
}

pub enum Incoming {
    /// Also sent after every reconnect. The broker has then forgotten the subscriptions.
    Connected,
    Disconnected,
    Message {
        payload: Vec<u8>,
        /// The broker had stored the message before this client subscribed.
        retained: bool,
    },
}

/// Requests are queued for the pump task and cannot fail: it runs until [`Self::close`].
/// While the broker is away they wait for the reconnect.
pub struct Connection {
    client: AsyncClient,
    incoming: mpsc::UnboundedReceiver<Incoming>,
    pump: JoinHandle<()>,
}

impl Connection {
    /// Starts connecting. The broker publishes `will` (topic, payload) if this process
    /// disappears.
    pub fn open(broker: &Broker, client_id: &str, will: (&str, &str)) -> Self {
        let mut options = MqttOptions::new(client_id, &broker.host, broker.port);
        options.set_keep_alive(KEEP_ALIVE);
        options.set_last_will(LastWill::new(will.0, will.1, QoS::AtLeastOnce, true));
        if let Some(user) = &broker.user {
            options.set_credentials(user, broker.password.as_deref().unwrap_or_default());
        }
        let (client, events) = AsyncClient::new(options, 16);
        // Unbounded, so that the pump never waits for a consumer that is itself waiting
        // for the pump to send something.
        let (tx, incoming) = mpsc::unbounded_channel();
        let pump = tokio::spawn(pump(events, tx, client_id.to_owned()));
        Connection {
            client,
            incoming,
            pump,
        }
    }

    pub async fn next(&mut self) -> Incoming {
        self.incoming.recv().await.expect(PUMP_RUNS)
    }

    pub async fn subscribe(&self, topic: &str) {
        self.client
            .subscribe(topic, QoS::AtLeastOnce)
            .await
            .expect(PUMP_RUNS);
    }

    pub async fn publish_retained(&self, topic: &str, payload: &str) {
        self.client
            .publish(topic, QoS::AtLeastOnce, true, payload)
            .await
            .expect(PUMP_RUNS);
    }

    /// Sends what was published and disconnects.
    pub async fn close(self) {
        self.client.disconnect().await.expect(PUMP_RUNS);
        self.pump.await.expect(PUMP_RUNS);
    }
}

/// Drives the connection until it is closed. This runs in its own task because
/// `EventLoop::poll` must not be cancelled in the middle of a write.
async fn pump(mut events: EventLoop, tx: mpsc::UnboundedSender<Incoming>, client_id: String) {
    let mut last_error = None;
    loop {
        let incoming = match events.poll().await {
            Ok(Event::Incoming(Packet::ConnAck(_))) => {
                info!("{client_id}: connected to the broker");
                last_error = None;
                Incoming::Connected
            }
            Ok(Event::Incoming(Packet::Publish(p))) => Incoming::Message {
                payload: p.payload.to_vec(),
                retained: p.retain,
            },
            Ok(Event::Outgoing(Outgoing::Disconnect)) => return,
            Ok(_) => continue,
            Err(e) => {
                let error = e.to_string();
                if last_error.as_ref() != Some(&error) {
                    warn!("{client_id}: broker connection failed, retrying: {error}");
                    last_error = Some(error);
                }
                tokio::time::sleep(RECONNECT_DELAY).await;
                Incoming::Disconnected
            }
        };
        if tx.send(incoming).is_err() {
            return;
        }
    }
}
