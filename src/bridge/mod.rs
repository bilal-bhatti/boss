//! The Matter bridge: a fixed-capacity pool of device slots exposed as one
//! Matter data-model handler.
//!
//! See AGENTS.md ("Bridge core architecture") for why this is a fixed pool with
//! interior mutability rather than a growing `Vec` of handlers.

pub mod bridged;
pub mod device;
pub mod endpoints;
pub mod hooks;
pub mod light;
pub mod node;
pub mod state;
pub mod switch;

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use async_channel::{Receiver, Sender};
use embassy_time::{Duration, Timer};
use futures::future::try_join_all;
use rand::RngCore;

use rs_matter::dm::clusters::app::level_control::{
    self, AttributeDefaults, ClusterAsyncHandler as _, LevelControlHandler, LevelControlHooks,
};
use rs_matter::dm::clusters::app::on_off::{
    self, ClusterAsyncHandler as _, OnOffHandler, OnOffHooks,
};
use rs_matter::dm::clusters::decl::bridged_device_basic_information::ClusterHandler as _;
use rs_matter::dm::clusters::decl::{
    bridged_device_basic_information, descriptor, groups as groups_decl,
};
use rs_matter::dm::clusters::desc::{self, ClusterHandler as _, DescHandler};
use rs_matter::dm::clusters::groups::{ClusterHandler as _, GroupsHandler};
use rs_matter::dm::endpoints::ROOT_ENDPOINT_ID;
use rs_matter::dm::{
    Async, AsyncHandler, AttrId, ClusterId, Dataver, Endpoint, EndptId, HandlerContext,
    InvokeContext, InvokeReply, MatchContext, Matcher, Metadata, Node, ReadContext, ReadReply,
    WriteContext,
};
use rs_matter::error::{Error, ErrorCode};

use crate::bridge::bridged::BridgedHandler;
use crate::bridge::device::BridgedDevice;
use crate::bridge::endpoints::Endpoints;
use crate::bridge::hooks::{MqttLevel, MqttOnOff};
use crate::bridge::node::{device_endpoint, AGGREGATOR_ENDPOINT, MAX_DEVICES};
use crate::bridge::state::{DeviceState, MAX_LEVEL};
use crate::mqtt::MqttClient;

// Ids of the clusters a slot serves.
const DESC_ID: ClusterId = desc::DescHandler::CLUSTER.id;
const GROUPS_ID: ClusterId = GroupsHandler::CLUSTER.id;
const BRIDGED_ID: ClusterId = BridgedHandler::CLUSTER.id;
const ONOFF_ID: ClusterId = <MqttOnOff as OnOffHooks>::CLUSTER.id;
const LEVEL_ID: ClusterId = <MqttLevel as LevelControlHooks>::CLUSTER.id;

// Lists the device endpoints on both the root and the aggregator descriptor.
const PARTS_LIST_ATTR: AttrId = descriptor::AttributeId::PartsList as AttrId;

/// The pause between two commands to one device. A transition changes the level much
/// faster than a device can follow.
const COMMAND_INTERVAL: Duration = Duration::from_millis(500);

/// A read-only snapshot of one bridged device, rendered by the status page.
pub struct DeviceView {
    pub endpoint: EndptId,
    pub name: String,
    pub unique_id: String,
    pub reachable: bool,
    pub on: bool,
    /// In percent, for a dimmable device.
    pub brightness: Option<u8>,
}

type OnOff = OnOffHandler<'static, MqttOnOff, MqttLevel>;
type Level = LevelControlHandler<'static, MqttLevel, MqttOnOff>;

/// One device slot. The struct shape is fixed for the bridge's lifetime; every
/// runtime change goes through interior mutability (the handlers' own cells, the
/// shared [`DeviceState`], and `device`).
struct Slot {
    id: EndptId,
    desc: DescHandler<'static>,
    groups: GroupsHandler,
    bridged: BridgedHandler,
    // These two refer to each other, so they are allocated once and never freed.
    on_off: &'static OnOff,
    level: &'static Level,
    state: Arc<DeviceState>,
    /// The device, once it is discovered. Until then the slot is inactive.
    device: OnceLock<Box<dyn BridgedDevice>>,
}

impl Slot {
    fn new(index: usize, rand: &mut impl RngCore) -> Self {
        let id = device_endpoint(index);
        let state = Arc::new(DeviceState::default());
        let on_off = OnOffHandler::new(
            Dataver::new_rand(&mut *rand),
            id,
            MqttOnOff::new(state.clone()),
        );
        let level = LevelControlHandler::new(
            Dataver::new_rand(&mut *rand),
            id,
            MqttLevel::new(state.clone()),
            AttributeDefaults::new(),
        );

        Slot {
            id,
            desc: DescHandler::new(Dataver::new_rand(&mut *rand)),
            groups: GroupsHandler::new(Dataver::new_rand(&mut *rand)),
            bridged: BridgedHandler::new(Dataver::new_rand(&mut *rand)),
            on_off: Box::leak(Box::new(on_off)),
            level: Box::leak(Box::new(level)),
            state,
            device: OnceLock::new(),
        }
    }

    fn is_active(&self) -> bool {
        self.device.get().is_some()
    }

    /// Bind the slot to a device, which makes it part of the node.
    fn activate(&self, device: Box<dyn BridgedDevice>) {
        if has_level(&device.endpoint(self.id)) {
            self.on_off.init(Some(self.level));
            self.level.init(Some(self.on_off));
        } else {
            self.on_off.init(None);
        }
        let config = device.config();
        self.bridged
            .activate(config.unique_id.clone(), config.name.clone());
        if self.device.set(device).is_err() {
            unreachable!("a slot is activated once");
        }
    }

    fn endpoint(&self) -> Option<Endpoint<'static>> {
        self.device.get().map(|device| device.endpoint(self.id))
    }

    fn view(&self) -> Option<DeviceView> {
        let endpoint = self.endpoint()?;
        let (unique_id, name, reachable) = self.bridged.snapshot();
        let state = self.state.get();
        let max = u16::from(MAX_LEVEL);
        let percent = ((u16::from(state.level) * 100 + max / 2) / max) as u8;
        Some(DeviceView {
            endpoint: self.id,
            name,
            unique_id,
            reachable,
            on: state.on,
            brightness: has_level(&endpoint).then_some(percent),
        })
    }

    /// Publish what controllers ask for.
    async fn publish_commands(&self, client: &MqttClient) -> Result<(), Error> {
        loop {
            let (on, level) = self.state.next_command().await;
            let device = self.device.get().expect("inactive slots get no commands");
            let topic = &device.config().command_topic;
            if let Err(e) = client.publish(topic, &device.command(on, level)) {
                log::error!("failed to command `{topic}`: {e}");
            }
            Timer::after(COMMAND_INTERVAL).await;
        }
    }
}

fn has_level(endpoint: &Endpoint<'_>) -> bool {
    endpoint.cluster(LEVEL_ID).is_some()
}

/// Routing tables from MQTT topics to slot indices.
#[derive(Default)]
struct Routes {
    by_state_topic: HashMap<String, usize>,
    by_avty_topic: HashMap<String, usize>,
}

/// The bridge: a fixed pool of device slots plus MQTT routing.
pub struct Bridge {
    slots: Vec<Slot>,
    client: MqttClient,
    routes: Mutex<Routes>,
    /// Decides which slot a device gets.
    endpoints: Mutex<Endpoints>,
    /// Endpoints of added devices, which `run` reports to controllers. Each slot
    /// is activated at most once, so `MAX_DEVICES` entries cannot overflow.
    added_tx: Sender<EndptId>,
    added_rx: Receiver<EndptId>,
}

impl Bridge {
    pub fn new(client: MqttClient, endpoints: Endpoints, rand: &mut impl RngCore) -> Self {
        let slots = (0..MAX_DEVICES).map(|i| Slot::new(i, rand)).collect();
        let (added_tx, added_rx) = async_channel::bounded(MAX_DEVICES);
        Bridge {
            slots,
            client,
            routes: Mutex::new(Routes::default()),
            endpoints: Mutex::new(endpoints),
            added_tx,
            added_rx,
        }
    }

    /// Map an endpoint id to a device slot index, if it is one.
    fn slot_for(&self, endpoint: Option<EndptId>) -> Option<usize> {
        let ep = endpoint?;
        let index = ep.checked_sub(node::FIRST_DEVICE_ENDPOINT)? as usize;
        (index < self.slots.len()).then_some(index)
    }

    fn routes(&self) -> MutexGuard<'_, Routes> {
        self.routes.lock().expect("routes lock poisoned")
    }

    /// Bridge the device that a discovery message announces: bind it to the slot of
    /// its endpoint number and subscribe to its topics. Idempotent per component
    /// and unique id: re-announcements are ignored.
    pub fn add_device(
        &self,
        component: &str,
        topic: &str,
        payload: &[u8],
    ) -> crate::error::Result<()> {
        let device = device::factory(component)?(topic, payload)?;
        let config = device.config().clone();

        let endpoint = self
            .endpoints
            .lock()
            .expect("endpoints lock poisoned")
            .assign(&format!("{component}/{}", config.unique_id))?;
        let index = self
            .slot_for(Some(endpoint))
            .expect("the list has only device endpoints");
        let slot = &self.slots[index];
        if slot.is_active() {
            log::debug!("`{}` already bridged; ignoring", config.name);
            return Ok(());
        }
        slot.activate(device);
        self.added_tx
            .try_send(endpoint)
            .expect("one entry per slot");
        log::info!(
            "bridged {component} `{}` -> endpoint {endpoint}",
            config.name
        );

        let mut routes = self.routes();
        routes
            .by_state_topic
            .insert(config.state_topic.clone(), index);
        if let Some(avty) = &config.availability_topic {
            routes.by_avty_topic.insert(avty.clone(), index);
            self.client.subscribe(avty)?;
        }
        self.client.subscribe(&config.state_topic)?;
        Ok(())
    }

    /// Re-establish every subscription after a broker (re)connection: the
    /// discovery wildcards plus each active device's state and availability
    /// topics. Subscriptions are clean-session state, so this must run on every
    /// `ConnAck` — otherwise boss stays "connected" but deaf after a broker
    /// restart. Idempotent: re-subscribing an existing filter is harmless, and
    /// the broker replays retained discovery/state/availability so the bridge
    /// re-syncs at once.
    pub fn resubscribe(&self, discovery_filters: &[String]) {
        for filter in discovery_filters {
            if let Err(e) = self.client.subscribe(filter) {
                log::warn!("resubscribe discovery `{filter}`: {e}");
            }
        }
        let routes = self.routes();
        let mut n = 0;
        for topic in routes
            .by_state_topic
            .keys()
            .chain(routes.by_avty_topic.keys())
        {
            if let Err(e) = self.client.subscribe(topic) {
                log::warn!("resubscribe `{topic}`: {e}");
            } else {
                n += 1;
            }
        }
        log::info!("(re)subscribed: discovery + {n} device topic(s)");
    }

    /// A read-only view of every currently bridged device, for the status page.
    pub fn device_views(&self) -> Vec<DeviceView> {
        self.slots.iter().filter_map(Slot::view).collect()
    }

    /// Route a non-discovery MQTT message to the right slot: a state update or
    /// an availability change.
    pub fn deliver(&self, topic: &str, payload: &[u8]) {
        let (state_slot, avty_slot) = {
            let routes = self.routes();
            (
                routes.by_state_topic.get(topic).copied(),
                routes.by_avty_topic.get(topic).copied(),
            )
        };

        if let Some(i) = state_slot {
            let Slot { device, state, .. } = &self.slots[i];
            let device = device.get().expect("only active slots have routes");
            match device.report(payload, state.get().level) {
                Ok(reported) => state.reported(reported),
                Err(e) => log::warn!("`{topic}`: {e}"),
            }
        } else if let Some(i) = avty_slot {
            let online = payload == b"online";
            self.slots[i].bridged.set_reachable(online);
        }
    }
}

impl Metadata for Bridge {
    fn access<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&Node<'_>) -> R,
    {
        node::with_node(self.slots.iter().filter_map(Slot::endpoint), f)
    }
}

impl AsyncHandler for Bridge {
    async fn read(&self, ctx: impl ReadContext, reply: impl ReadReply) -> Result<(), Error> {
        let (Some(index), cluster) = (self.slot_for(ctx.endpt()), ctx.cluster()) else {
            return Err(ErrorCode::EndpointNotFound.into());
        };
        let slot = &self.slots[index];
        if !slot.is_active() {
            return Err(ErrorCode::EndpointNotFound.into());
        }

        match cluster {
            Some(DESC_ID) => {
                Async(descriptor::HandlerAdaptor(&slot.desc))
                    .read(ctx, reply)
                    .await
            }
            Some(GROUPS_ID) => {
                Async(groups_decl::HandlerAdaptor(&slot.groups))
                    .read(ctx, reply)
                    .await
            }
            Some(BRIDGED_ID) => {
                Async(bridged_device_basic_information::HandlerAdaptor(
                    &slot.bridged,
                ))
                .read(ctx, reply)
                .await
            }
            Some(ONOFF_ID) => {
                on_off::HandlerAsyncAdaptor(slot.on_off)
                    .read(ctx, reply)
                    .await
            }
            Some(LEVEL_ID) => {
                level_control::HandlerAsyncAdaptor(slot.level)
                    .read(ctx, reply)
                    .await
            }
            _ => Err(ErrorCode::AttributeNotFound.into()),
        }
    }

    async fn write(&self, ctx: impl WriteContext) -> Result<(), Error> {
        let (Some(index), cluster) = (self.slot_for(ctx.endpt()), ctx.cluster()) else {
            return Err(ErrorCode::EndpointNotFound.into());
        };
        let slot = &self.slots[index];
        if !slot.is_active() {
            return Err(ErrorCode::EndpointNotFound.into());
        }

        match cluster {
            Some(BRIDGED_ID) => {
                Async(bridged_device_basic_information::HandlerAdaptor(
                    &slot.bridged,
                ))
                .write(ctx)
                .await
            }
            Some(ONOFF_ID) => on_off::HandlerAsyncAdaptor(slot.on_off).write(ctx).await,
            Some(LEVEL_ID) => {
                level_control::HandlerAsyncAdaptor(slot.level)
                    .write(ctx)
                    .await
            }
            _ => Err(ErrorCode::AttributeNotFound.into()),
        }
    }

    async fn invoke(&self, ctx: impl InvokeContext, reply: impl InvokeReply) -> Result<(), Error> {
        let (Some(index), cluster) = (self.slot_for(ctx.endpt()), ctx.cluster()) else {
            return Err(ErrorCode::EndpointNotFound.into());
        };
        let slot = &self.slots[index];
        if !slot.is_active() {
            return Err(ErrorCode::EndpointNotFound.into());
        }

        match cluster {
            Some(GROUPS_ID) => {
                Async(groups_decl::HandlerAdaptor(&slot.groups))
                    .invoke(ctx, reply)
                    .await
            }
            Some(ONOFF_ID) => {
                on_off::HandlerAsyncAdaptor(slot.on_off)
                    .invoke(ctx, reply)
                    .await
            }
            Some(LEVEL_ID) => {
                level_control::HandlerAsyncAdaptor(slot.level)
                    .invoke(ctx, reply)
                    .await
            }
            _ => Err(ErrorCode::CommandNotFound.into()),
        }
    }

    fn bump_dataver(&self, ctx: impl MatchContext) {
        let Some(index) = self.slot_for(ctx.endpt()) else {
            return;
        };
        let slot = &self.slots[index];
        match ctx.cluster() {
            Some(DESC_ID) => Async(descriptor::HandlerAdaptor(&slot.desc)).bump_dataver(ctx),
            Some(GROUPS_ID) => Async(groups_decl::HandlerAdaptor(&slot.groups)).bump_dataver(ctx),
            Some(BRIDGED_ID) => Async(bridged_device_basic_information::HandlerAdaptor(
                &slot.bridged,
            ))
            .bump_dataver(ctx),
            Some(ONOFF_ID) => on_off::HandlerAsyncAdaptor(slot.on_off).bump_dataver(ctx),
            Some(LEVEL_ID) => level_control::HandlerAsyncAdaptor(slot.level).bump_dataver(ctx),
            _ => {}
        }
    }

    async fn run(&self, ctx: impl HandlerContext) -> Result<(), Error> {
        // Drive every slot's cluster state machines and command publisher
        // concurrently. Those of inactive slots simply park.
        let run_slots = async {
            let futures = self.slots.iter().flat_map(|slot| -> [BoxedRun<'_>; 3] {
                // Call the cluster handlers' background tasks directly: wrapping them
                // in a temporary `HandlerAsyncAdaptor` would have the returned future
                // borrow that temporary.
                [
                    Box::pin(slot.on_off.run(&ctx)),
                    Box::pin(slot.level.run(&ctx)),
                    Box::pin(slot.publish_commands(&self.client)),
                ]
            });
            try_join_all(futures).await.map(|_| ())
        };

        futures::future::try_join(run_slots, self.notify_added(&ctx))
            .await
            .map(|_| ())
    }
}

impl Bridge {
    /// Report every added device to the subscribed controllers: all attributes of
    /// its endpoint, and the two `PartsList`s that now include it.
    async fn notify_added(&self, ctx: &impl HandlerContext) -> Result<(), Error> {
        while let Ok(endpoint) = self.added_rx.recv().await {
            ctx.notify_endpoint_changed(endpoint);
            ctx.notify_attr_changed(ROOT_ENDPOINT_ID, DESC_ID, PARTS_LIST_ATTR);
            ctx.notify_attr_changed(AGGREGATOR_ENDPOINT, DESC_ID, PARTS_LIST_ATTR);
            log::info!("reporting new endpoint {endpoint} to subscribed controllers");
        }
        // Returning would end the data model's run loop.
        core::future::pending().await
    }
}

type BoxedRun<'a> = Pin<Box<dyn core::future::Future<Output = Result<(), Error>> + 'a>>;

/// Matches the root/aggregator endpoints (0 and 1) and global operations, so
/// the top-level chain routes those to the system handler and everything else
/// to the bridge's slot pool.
#[derive(Clone, Copy)]
pub struct RootEndpoints;

impl Matcher for RootEndpoints {
    fn matches(&self, ctx: impl MatchContext) -> bool {
        match ctx.endpt() {
            None => true,
            Some(ep) => ep <= AGGREGATOR_ENDPOINT,
        }
    }
}
