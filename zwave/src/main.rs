//! Connects the switches paired with a Z-Wave USB stick to MQTT, where boss picks them up.
//! Also has commands to test the stick and the nodes by hand. A Z-Wave JS UI backup
//! supplies the node names.
//!
//! It never includes, excludes or resets anything. See `docs/zwave.md`.

mod announced;
mod backup;
mod cli;
mod discovery;
mod error;
mod mqtt;
mod serve;
mod session;
mod switch;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use zwave_host::{ControllerInfo, Event, NodeId, NodeRecord};

use backup::{Backup, Network};
use cli::{Args, Command, Target, USAGE};
use error::{Error, Result};
use session::Session;
use switch::{BINARY_SWITCH, MULTILEVEL_SWITCH};

/// How long `set` prints the reports a node sends by itself, before it asks for the
/// state. A dimmer that is still ramping answers with an intermediate level.
const RAMP: Duration = Duration::from_secs(5);

/// How long `set` prints events after the node has answered.
const ANSWER: Duration = Duration::from_millis(500);

/// How many times `ping` pings.
const PINGS: u32 = 10;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let log = env_logger::Env::default().default_filter_or("warn,boss_zwave=info");
    env_logger::init_from_env(log);

    let result = match Args::parse(std::env::args().skip(1)) {
        Ok(args) => run(args).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> Result<()> {
    let backup = args.backup.as_deref().map(Backup::read).transpose()?;
    match args.command {
        Command::Help => {
            println!("{USAGE}");
            Ok(())
        }
        Command::Backup => {
            let backup = backup.ok_or_else(|| cli::usage("missing --backup".to_owned()))?;
            print_backup(&backup);
            Ok(())
        }
        Command::Identify => identify(&args.port, backup).await,
        Command::Nodes => {
            let (session, network) = open(args.port, args.store, backup).await?;
            nodes(session, &network).await
        }
        Command::Set { node, target } => {
            let (session, network) = open(args.port, args.store, backup).await?;
            set(session, &network, &node, target).await
        }
        Command::Ping(node) => {
            let (session, network) = open(args.port, args.store, backup).await?;
            ping(session, &network, &node).await
        }
        Command::Listen => {
            let (session, network) = open(args.port, args.store, backup).await?;
            listen(session, &network).await
        }
        Command::Serve => {
            let (session, network) = open(args.port, args.store, backup).await?;
            serve::serve(session, &network, &args.broker).await
        }
    }
}

/// Starts the host stack. The returned network is empty without a backup.
async fn open(port: String, store: PathBuf, backup: Option<Backup>) -> Result<(Session, Network)> {
    let stream = zwave_serial::port::open(&port)
        .await
        .map_err(|source| Error::Open { port, source })?;
    let session = Session::start(stream, Some(store)).await?;
    let info = session.info();
    println!(
        "home {:08x}, stick is node {}, {}, {} paired node(s)",
        info.home_id,
        info.node_id,
        info.library_version,
        info.nodes.len()
    );
    let network = match backup {
        Some(backup) => {
            let network = backup.network(info.home_id)?.clone();
            compare(&network, &info);
            network
        }
        None => Network::default(),
    };
    Ok((session, network))
}

/// Prints where the backup and the stick disagree.
fn compare(network: &Network, info: &ControllerInfo) {
    println!("backup is for this network");
    for &node in network.nodes.keys() {
        if node != info.node_id && !info.nodes.contains(&node) {
            println!(
                "node {}: in the backup, not on the stick",
                network.label(node)
            );
        }
    }
    for node in &info.nodes {
        match network.nodes.get(node) {
            None => println!("node {node}: on the stick, not in the backup"),
            Some(saved) if saved.secure => println!(
                "node {}: paired with security, so this tool cannot switch it",
                network.label(*node)
            ),
            Some(_) => {}
        }
    }
}

fn print_backup(backup: &Backup) {
    for (home, network) in &backup.networks {
        println!("network {home:08x}");
        println!("{:>4}  {:<8} {:<24} LOCATION", "NODE", "SECURITY", "NAME");
        for (node, saved) in &network.nodes {
            println!(
                "{node:>4}  {:<8} {:<24} {}",
                if saved.secure { "yes" } else { "none" },
                saved.name.as_deref().unwrap_or("-"),
                saved.location.as_deref().unwrap_or("-"),
            );
        }
    }
}

async fn identify(port: &str, backup: Option<Backup>) -> Result<()> {
    let id = zwave_serial::probe::probe(port)
        .await?
        .ok_or_else(|| Error::NoController(port.to_owned()))?;
    println!(
        "stick:       {}",
        id.known_name().unwrap_or("unknown model")
    );
    println!(
        "product:     {:04x}:{:04x}:{:04x}",
        id.manufacturer_id, id.product_type, id.product_id
    );
    println!("firmware:    {}", id.firmware);
    println!("library:     {}", or_unknown(id.library_version));
    println!(
        "series:      {}",
        or_unknown(id.series.map(|s| format!("{s:?}")))
    );
    println!(
        "region:      {}",
        or_unknown(id.region.map(|r| format!("{r:?}")))
    );
    println!(
        "home id:     {}",
        or_unknown(id.home_id.map(|h| format!("{h:08x}")))
    );
    println!(
        "primary:     {}",
        or_unknown(id.primary.map(|p| p.to_string()))
    );
    println!("SIS:         {}", or_unknown(id.sis.map(|s| s.to_string())));
    println!(
        "nodes:       {}",
        or_unknown(id.node_count.map(|n| n.to_string()))
    );
    if let (Some(backup), Some(home)) = (backup, id.home_id) {
        backup.network(home)?;
        println!("backup:      is for this network");
    }
    Ok(())
}

fn or_unknown(value: Option<String>) -> String {
    value.unwrap_or_else(|| "unknown".to_owned())
}

async fn nodes(mut session: Session, network: &Network) -> Result<()> {
    let failed = session.interview_all().await?;

    println!(
        "{:>4}  {:<24} {:<8} {:<15} {:<9} STATUS",
        "NODE", "NAME", "KIND", "PRODUCT", "FIRMWARE"
    );
    for record in session.nodes() {
        println!(
            "{:>4}  {:<24} {:<8} {:<15} {:<9} {:?}",
            record.id,
            network
                .nodes
                .get(&record.id)
                .and_then(|n| n.name.as_deref())
                .unwrap_or("-"),
            kind(&record),
            product(&record),
            record.firmware.as_deref().unwrap_or("-"),
            session.status(&record).await,
        );
    }
    print_failed(network, &failed);
    session.close()
}

fn print_failed(network: &Network, failed: &BTreeMap<NodeId, String>) {
    for (&node, reason) in failed {
        println!("node {}: interview failed: {reason}", network.label(node));
    }
}

fn kind(record: &NodeRecord) -> &'static str {
    if record.root().supports(MULTILEVEL_SWITCH) {
        "dimmer"
    } else if record.root().supports(BINARY_SWITCH) {
        "switch"
    } else {
        "other"
    }
}

fn product(record: &NodeRecord) -> String {
    record.manufacturer.map_or("-".to_owned(), |m| {
        format!(
            "{:04x}:{:04x}:{:04x}",
            m.manufacturer_id, m.product_type, m.product_id
        )
    })
}

async fn set(mut session: Session, network: &Network, node: &str, target: Target) -> Result<()> {
    let started = Instant::now();
    let node = network.find(node)?;
    if let Some(reason) = session.wait_interviewed([node]).await?.remove(&node) {
        return Err(Error::Interview { node, reason });
    }
    let nodes = session.nodes();
    let record = nodes
        .iter()
        .find(|r| r.id == node)
        .ok_or(zwave_host::Error::UnknownNode(node))?;
    let switch = session.switch(record)?;
    switch.set(target).await?;
    println!("node {} acknowledged {target:?}", network.label(node));
    session
        .events_for(RAMP, |e| print_event(started, network, &e))
        .await?;
    println!("asking node {} for its state", network.label(node));
    switch.refresh().await?;
    session
        .events_for(ANSWER, |e| print_event(started, network, &e))
        .await?;
    session.close()
}

async fn ping(mut session: Session, network: &Network, node: &str) -> Result<()> {
    let node = network.find(node)?;
    if !session.nodes().iter().any(|r| r.id == node) {
        return Err(zwave_host::Error::UnknownNode(node).into());
    }
    // An interview keeps the stick busy, which would show up as missed pings.
    print_failed(network, &session.interview_all().await?);
    let mut answered = 0;
    for n in 1..=PINGS {
        let started = Instant::now();
        let ok = session.ping(node).await;
        answered += u32::from(ok);
        println!(
            "ping {n:>2}: {} after {} ms",
            if ok { "answered" } else { "no answer" },
            started.elapsed().as_millis()
        );
    }
    println!(
        "node {} answered {answered} of {PINGS} pings",
        network.label(node)
    );
    session.close()
}

async fn listen(mut session: Session, network: &Network) -> Result<()> {
    let started = Instant::now();
    println!("listening, Ctrl-C to stop");
    loop {
        tokio::select! {
            event = session.next_event() => print_event(started, network, &event?),
            signal = tokio::signal::ctrl_c() => {
                signal.map_err(Error::Signal)?;
                return session.close();
            }
        }
    }
}

fn print_event(started: Instant, network: &Network, event: &Event) {
    let at = started.elapsed().as_secs_f32();
    match event {
        Event::Value(v) => println!(
            "{at:8.2}s  node {} {} = {:?}",
            network.label(v.id.node),
            v.id.key(),
            v.value
        ),
        other => println!("{at:8.2}s  {other:?}"),
    }
}
