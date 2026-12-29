//! Matter node/endpoint construction for the bridge.
//!
//! Endpoint layout:
//! - `0` — root node (commissioning, diagnostics, …)
//! - `1` — aggregator (enumerates the bridged devices)
//! - `2 .. 2 + MAX_DEVICES` — one bridged device per slot
//!
//! The device types describe their endpoints with shared `'static` arrays, so
//! building the node for any active set is just pushing a handful of cheap
//! `Endpoint` values.

use rs_matter::dm::clusters::desc::{self, ClusterHandler as _};
use rs_matter::dm::devices::DEV_TYPE_AGGREGATOR;
use rs_matter::dm::{Cluster, DeviceType, Endpoint, EndptId, Node};
use rs_matter::root_endpoint;

/// Maximum number of bridged devices. Endpoints are statically dimensioned to
/// this, so it bounds memory but not the *discovery* rate.
pub const MAX_DEVICES: usize = 16;

/// Endpoint id of the aggregator that enumerates bridged devices.
pub const AGGREGATOR_ENDPOINT: EndptId = 1;

/// First endpoint id used for a bridged device.
pub const FIRST_DEVICE_ENDPOINT: EndptId = 2;

/// The endpoint id for the device in slot `index` (`0 .. MAX_DEVICES`).
pub const fn device_endpoint(index: usize) -> EndptId {
    FIRST_DEVICE_ENDPOINT + index as EndptId
}

const AGGREGATOR_DEV_TYPES: [DeviceType; 1] = [DEV_TYPE_AGGREGATOR];
const AGGREGATOR_CLUSTERS: [Cluster<'static>; 1] = [desc::DescHandler::CLUSTER];

/// The root (endpoint 0) metadata. Defined as a const so the `clusters!`
/// arrays the macro expands to are const-promoted to `'static`.
const ROOT_ENDPOINT: Endpoint<'static> = root_endpoint!(eth);

fn aggregator_endpoint() -> Endpoint<'static> {
    Endpoint::new(
        AGGREGATOR_ENDPOINT,
        &AGGREGATOR_DEV_TYPES,
        &AGGREGATOR_CLUSTERS,
    )
}

/// Call `f` with the node made of the root, the aggregator and `devices`.
pub fn with_node<R>(
    devices: impl IntoIterator<Item = Endpoint<'static>>,
    f: impl FnOnce(&Node<'_>) -> R,
) -> R {
    let mut endpoints = vec![ROOT_ENDPOINT, aggregator_endpoint()];
    endpoints.extend(devices);
    f(&Node {
        endpoints: &endpoints,
    })
}
