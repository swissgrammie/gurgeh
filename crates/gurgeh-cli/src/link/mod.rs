//! Infinitary link: publishes a trial project's task bulletin and logbook to
//! the team feed and serves teammates' entries back as a loopback MCP reader.

#![cfg_attr(
    test,
    allow(
        clippy::indexing_slicing,
        reason = "tests assert on fixed JSON fixtures where a missing field is the failure"
    )
)]

pub mod acl;
pub mod clean;
pub mod model;
pub mod publisher;
pub mod reader;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::room;
use crate::team::TeamCtx;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const WATCH_SECONDS: u32 = 25;
const NOTIFY_DEBOUNCE: Duration = Duration::from_millis(750);

fn default_ctx() -> Result<TeamCtx> {
    Ok(TeamCtx {
        layout: gurgeh_storage::StorageLayout::default_location()
            .ok_or("home directory is unavailable")?,
        keystore: crate::keystore::open_keystore(),
    })
}

/// Follow Infinitary and publish until stopped, or once with `once`.
pub fn run_publisher(
    team: &str,
    project: &str,
    licence_list: &Path,
    axi: PathBuf,
    once: bool,
) -> Result<()> {
    let ctx = default_ctx()?;
    let cleaner = clean::Cleaner::load(licence_list)?;
    let mut publisher = publisher::Publisher::new(
        &ctx,
        team,
        project,
        cleaner,
        publisher::CommandAxi { program: axi },
    )?;
    let caught_up = publisher.catch_up()?;
    println!("caught up: {caught_up} entries published");
    loop {
        if once {
            break;
        }
        match publisher.follow_once(WATCH_SECONDS) {
            Ok(0) => {}
            Ok(n) => println!("published {n} entries; {:?}", publisher.counts()),
            Err(e) => {
                eprintln!("publisher: {e}");
                #[allow(
                    clippy::disallowed_methods,
                    reason = "the publisher is a synchronous loop with no executor to block"
                )]
                std::thread::sleep(Duration::from_secs(5));
            }
        }
    }
    println!("{:?}", publisher.counts());
    Ok(())
}

/// Where the live link listens and whom it sends to; `None` keeps the room on the folder alone.
#[derive(Debug, Default, Clone)]
pub struct LiveOptions {
    pub bind: Option<String>,
    pub peers: Vec<String>,
}

const HEARTBEAT: Duration = Duration::from_secs(3);

/// Serve the reader at 127.0.0.1 until stopped; prints the address to add to Infinitary.
/// The room's tools are always on; the live link starts when `live.bind` is given.
pub fn run_reader(team: &str, port: u16, interval_secs: u64, live: &LiveOptions) -> Result<()> {
    let ctx = default_ctx()?;
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let live_link = match &live.bind {
            Some(bind) => {
                let keys = ctx.keystore.load(team)?.ok_or("device keys not found")?;
                let (link, addr) = room::live::Live::start(keys, team, bind, live.peers.clone())?;
                println!("live link on {addr}");
                Some(link)
            }
            None => None,
        };
        let room = Arc::new(room::Room::new(
            team,
            Arc::new(|| default_ctx().map_err(|e| e.to_string())),
            live_link.clone(),
            room::syncthing::Syncthing::from_env(),
        ));
        let model = room.reload()?;
        let reader = reader::Reader::with_room(model, "team-link://feed", Some(room));
        let listener = reader::bind_loopback(port).await?;
        println!("reader at http://{}/mcp", listener.local_addr()?);
        if let Some(link) = live_link {
            tokio::spawn(room::live::heartbeat_loop(link, HEARTBEAT));
        }
        let (changes, pings) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(reader::debounce_updates(
            Arc::clone(&reader),
            pings,
            NOTIFY_DEBOUNCE,
        ));
        tokio::spawn(reader::refresh_loop(
            Arc::clone(&reader),
            Arc::new(|| default_ctx().map_err(|e| e.to_string())),
            team.to_owned(),
            Duration::from_secs(interval_secs),
            changes,
        ));
        axum::serve(listener, reader::router(reader)).await?;
        Ok(())
    })
}
