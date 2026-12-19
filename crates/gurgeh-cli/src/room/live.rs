//! The live link: presence, pointers and pings sent straight between the
//! members' apps over TCP. Every message is a `LiveMessage` (its own signature
//! domain, never a feed entry) sealed to the team's age keys; nothing is
//! written to disk. A peer is an address such as `host:port`; across the
//! internet that is a Tailscale address or any other reachable one, and the
//! link itself does not change.

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use gurgeh_feed::keys::{DeviceKeys, PublicDevice};
use gurgeh_feed::live::LiveMessage;
use gurgeh_feed::seal::{open, seal};
use serde_json::{json, Value};

use super::model::{LivePing, LiveSnapshot};

const FRAME_MAX: usize = 64 * 1024;
/// A message older than this is a replay, not news.
const FRESH_MS: i64 = 30_000;
const KEEP_MS: i64 = 300_000;
const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);
const IO_TIMEOUT: Duration = Duration::from_millis(500);
/// One frame, from first byte to last, must arrive within this.
const FRAME_DEADLINE: Duration = Duration::from_millis(500);
const MAX_HANDLERS: usize = 16;
const REMEMBERED_IDS: usize = 256;

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub struct Live {
    keys: DeviceKeys,
    team_id: String,
    peers: RwLock<Vec<String>>,
    trusted: RwLock<BTreeMap<String, PublicDevice>>,
    state: Mutex<LiveSnapshot>,
    seen_ids: Mutex<VecDeque<String>>,
    handlers: AtomicUsize,
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Live")
            .field("peers", &self.peers())
            .finish_non_exhaustive()
    }
}

/// Read exactly `buf.len()` bytes before `deadline`.
fn read_by(stream: &mut TcpStream, buf: &mut [u8], deadline: Instant) -> bool {
    let mut filled = 0;
    while filled < buf.len() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || stream.set_read_timeout(Some(left)).is_err() {
            return false;
        }
        let Some(rest) = buf.get_mut(filled..) else {
            return false;
        };
        match stream.read(rest) {
            Ok(0) | Err(_) => return false,
            Ok(n) => filled = filled.saturating_add(n),
        }
    }
    true
}

impl Live {
    /// Listen on `bind` and remember the peers to send to. Returns the bound address.
    ///
    /// # Errors
    /// The address cannot be bound.
    pub fn start(
        keys: DeviceKeys,
        team_id: &str,
        bind: &str,
        peers: Vec<String>,
    ) -> std::io::Result<(Arc<Self>, SocketAddr)> {
        let listener = TcpListener::bind(bind)?;
        let addr = listener.local_addr()?;
        let live = Arc::new(Self {
            keys,
            team_id: team_id.to_owned(),
            peers: RwLock::new(peers),
            trusted: RwLock::new(BTreeMap::new()),
            state: Mutex::new(LiveSnapshot::default()),
            seen_ids: Mutex::new(VecDeque::new()),
            handlers: AtomicUsize::new(0),
        });
        let acceptor = Arc::clone(&live);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                Self::accept(&acceptor, stream);
            }
        });
        Ok((live, addr))
    }

    /// Serve one connection on its own thread, or drop it when too many are open.
    fn accept(live: &Arc<Self>, stream: TcpStream) {
        if live.handlers.fetch_add(1, Ordering::SeqCst) >= MAX_HANDLERS {
            live.handlers.fetch_sub(1, Ordering::SeqCst);
            return;
        }
        let handler = Arc::clone(live);
        std::thread::spawn(move || {
            handler.serve(stream);
            handler.handlers.fetch_sub(1, Ordering::SeqCst);
        });
    }

    /// Who may speak: every current member device.
    pub fn set_roster(&self, devices: BTreeMap<String, PublicDevice>) {
        *self
            .trusted
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = devices;
    }

    pub fn snapshot(&self) -> LiveSnapshot {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn peers(&self) -> Vec<String> {
        self.peers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Replace whom this device sends to, e.g. once a teammate's address is known.
    pub fn set_peers(&self, peers: Vec<String>) {
        *self
            .peers
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = peers;
    }

    pub fn has_peers(&self) -> bool {
        !self.peers().is_empty()
    }

    fn serve(&self, mut stream: TcpStream) {
        let deadline = Instant::now()
            .checked_add(FRAME_DEADLINE)
            .unwrap_or_else(Instant::now);
        let mut len = [0u8; 4];
        if !read_by(&mut stream, &mut len, deadline) {
            return;
        }
        let Ok(len) = usize::try_from(u32::from_be_bytes(len)) else {
            return;
        };
        if len == 0 || len > FRAME_MAX {
            return;
        }
        let mut frame = vec![0u8; len];
        if read_by(&mut stream, &mut frame, deadline) {
            self.receive(&frame, now_ms());
        }
    }

    /// Open, verify and apply one frame; anything unsealed for us, unsigned,
    /// from a non-member, stale or repeated is dropped without a trace.
    pub fn receive(&self, frame: &[u8], now: i64) -> bool {
        let Ok(plain) = open(frame, self.keys.age_identity()) else {
            return false;
        };
        let Ok(message) = serde_json::from_slice::<LiveMessage>(&plain) else {
            return false;
        };
        let device = message.payload.device_id.clone();
        let author = self
            .trusted
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&device)
            .cloned();
        let Some(author) = author else { return false };
        let Ok(id) = message.id() else { return false };
        if message.payload.team_id != self.team_id
            || message.verify(&author).is_err()
            || now.abs_diff(message.payload.at) > FRESH_MS.unsigned_abs()
            || !self.remember(id)
        {
            return false;
        }
        self.apply(&device, &message.payload.body, now);
        true
    }

    fn remember(&self, id: String) -> bool {
        let mut seen = self
            .seen_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if seen.contains(&id) {
            return false;
        }
        seen.push_back(id);
        if seen.len() > REMEMBERED_IDS {
            seen.pop_front();
        }
        true
    }

    fn apply(&self, device: &str, body: &Value, now: i64) {
        let text = |f: &str| body.get(f).and_then(Value::as_str).unwrap_or_default();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.seen.insert(device.to_owned(), now);
        match text("t") {
            "ping" => state.pings.push(LivePing {
                id: body.get("id").and_then(Value::as_str).map(str::to_owned),
                device: device.to_owned(),
                kind: text("kind").to_owned(),
                target: body
                    .get("target")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                text: text("text").to_owned(),
                at: now,
            }),
            "pointer" => {
                state
                    .pointers
                    .insert(device.to_owned(), (text("what").to_owned(), now));
            }
            _ => {}
        }
        state.pings.retain(|p| now.saturating_sub(p.at) <= KEEP_MS);
    }

    /// Show a message of this device in its own room; `send` does not, so a
    /// ping that also goes to the folder is not listed twice.
    pub fn record(&self, body: &Value) {
        self.apply(&self.keys.public().device_id, body, now_ms());
    }

    /// Send to every peer; returns (reached, asked).
    ///
    /// # Errors
    /// The message cannot be signed or sealed.
    pub fn send(&self, body: Value) -> Result<(usize, usize), Box<dyn std::error::Error>> {
        let message = LiveMessage::sign(&self.team_id, now_ms(), body, &self.keys)?;
        let recipients = self
            .trusted
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .map(PublicDevice::recipient)
            .collect::<Result<Vec<_>, _>>()?;
        let sealed = seal(&serde_json::to_vec(&message)?, &recipients)?;
        let peers = self.peers();
        let reached = peers.iter().filter(|peer| deliver(peer, &sealed)).count();
        Ok((reached, peers.len()))
    }
}

fn deliver(peer: &str, sealed: &[u8]) -> bool {
    let Ok(addrs) = peer.to_socket_addrs() else {
        return false;
    };
    for addr in addrs {
        let Ok(mut stream) = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) else {
            continue;
        };
        stream.set_write_timeout(Some(IO_TIMEOUT)).ok();
        let Ok(len) = u32::try_from(sealed.len()) else {
            return false;
        };
        if stream.write_all(&len.to_be_bytes()).is_ok()
            && stream.write_all(sealed).is_ok()
            && stream.flush().is_ok()
        {
            return true;
        }
    }
    false
}

/// Tell the peers this device is here, every `interval`, until the runtime stops.
pub async fn heartbeat_loop(live: Arc<Live>, interval: Duration) {
    loop {
        let sender = Arc::clone(&live);
        tokio::task::spawn_blocking(move || sender.send(json!({"t": "presence"})).ok())
            .await
            .ok();
        tokio::time::sleep(interval).await;
    }
}

#[cfg(test)]
pub(crate) fn wait_for<T>(mut probe: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(1))
        .unwrap_or_else(Instant::now);
    loop {
        if let Some(found) = probe() {
            return Some(found);
        }
        if Instant::now() >= deadline {
            return None;
        }
        #[allow(
            clippy::disallowed_methods,
            reason = "tests poll a socket thread; the whole wait is bounded by the one-second deadline above"
        )]
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Pair {
        a: Arc<Live>,
        b: Arc<Live>,
        a_keys: PublicDevice,
    }

    fn pair() -> Pair {
        let (ka, kb) = (
            DeviceKeys::generate().unwrap(),
            DeviceKeys::generate().unwrap(),
        );
        let roster: BTreeMap<String, PublicDevice> = [ka.public(), kb.public()]
            .into_iter()
            .map(|d| (d.device_id.clone(), d))
            .collect();
        let a_keys = ka.public();
        let (b, b_addr) = Live::start(kb, "sha256:t", "127.0.0.1:0", Vec::new()).unwrap();
        let (a, _) = Live::start(ka, "sha256:t", "127.0.0.1:0", vec![b_addr.to_string()]).unwrap();
        a.set_roster(roster.clone());
        b.set_roster(roster);
        Pair { a, b, a_keys }
    }

    fn sealed_as(
        signer: &DeviceKeys,
        claimed: &str,
        team: &str,
        at: i64,
        to: &DeviceKeys,
    ) -> Vec<u8> {
        let mut message =
            LiveMessage::sign(team, at, json!({"t": "ping", "kind": "like"}), signer).unwrap();
        message.payload.device_id = claimed.to_owned();
        seal(
            &serde_json::to_vec(&message).unwrap(),
            &[to.public().recipient().unwrap()],
        )
        .unwrap()
    }

    #[test]
    fn a_ping_reaches_the_teammate_in_well_under_a_second() {
        let p = pair();
        let started = Instant::now();
        let (reached, asked) =
            p.a.send(json!({"t": "ping", "kind": "like", "text": "nice"}))
                .unwrap();
        let heard = wait_for(|| Some(p.b.snapshot()).filter(|s| !s.pings.is_empty())).unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!((reached, asked), (1, 1));
        assert_eq!(heard.pings[0].kind, "like");
        assert_eq!(heard.pings[0].device, p.a_keys.device_id);
    }

    #[test]
    fn an_unreachable_peer_is_counted_as_not_reached() {
        let p = pair();
        let dead = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = dead.local_addr().unwrap().to_string();
        drop(dead);
        let (live, _) = Live::start(
            DeviceKeys::generate().unwrap(),
            "sha256:t",
            "127.0.0.1:0",
            vec![addr],
        )
        .unwrap();
        live.set_roster(BTreeMap::from([(p.a_keys.device_id.clone(), p.a_keys)]));
        assert_eq!(live.send(json!({"t": "presence"})).unwrap(), (0, 1));
    }

    #[test]
    fn a_stranger_a_forgery_a_replay_and_a_wrong_team_are_dropped() {
        let p = pair();
        let stranger = DeviceKeys::generate().unwrap();
        let ka = DeviceKeys::import_secrets(&p.a.keys.export_secrets()).unwrap();
        let kb = DeviceKeys::import_secrets(&p.b.keys.export_secrets()).unwrap();
        let ka_id = ka.public().device_id;
        let now = now_ms();
        let stranger_id = stranger.public().device_id;
        assert!(!p.b.receive(
            &sealed_as(&stranger, &stranger_id, "sha256:t", now, &kb),
            now
        ));
        assert!(!p
            .b
            .receive(&sealed_as(&stranger, &ka_id, "sha256:t", now, &kb), now));
        assert!(!p
            .b
            .receive(&sealed_as(&ka, &ka_id, "sha256:other", now, &kb), now));
        assert!(!p
            .b
            .receive(&sealed_as(&ka, &ka_id, "sha256:t", now - 60_000, &kb), now));
        let good = sealed_as(&ka, &ka_id, "sha256:t", now, &kb);
        assert!(p.b.receive(&good, now));
        assert!(
            !p.b.receive(&good, now),
            "the same message twice is a replay"
        );
        assert_eq!(p.b.snapshot().pings.len(), 1);
    }

    #[test]
    fn what_is_sent_is_sealed_on_the_wire() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let (a, _) = Live::start(
            DeviceKeys::generate().unwrap(),
            "sha256:t",
            "127.0.0.1:0",
            vec![addr],
        )
        .unwrap();
        a.set_roster(BTreeMap::from([(
            a.keys.public().device_id,
            a.keys.public(),
        )]));
        a.send(json!({"t": "ping", "kind": "concern", "text": "SECRETWORDS"}))
            .unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        let mut wire = Vec::new();
        stream.read_to_end(&mut wire).unwrap();
        assert!(wire.len() > 100);
        assert!(!wire.windows(11).any(|w| w == b"SECRETWORDS"));
    }

    #[test]
    fn stalled_connections_are_capped_and_let_go_at_the_frame_deadline() {
        let (live, addr) = Live::start(
            DeviceKeys::generate().unwrap(),
            "sha256:t",
            "127.0.0.1:0",
            Vec::new(),
        )
        .unwrap();
        let mut held: Vec<TcpStream> = (0..MAX_HANDLERS.saturating_mul(2))
            .map(|_| TcpStream::connect(addr).unwrap())
            .collect();
        for stream in &held {
            stream.set_nonblocking(true).unwrap();
        }
        let turned_away = |held: &mut Vec<TcpStream>| {
            held.iter_mut()
                .filter(|s| matches!((&**s).read(&mut [0u8; 1]), Ok(0)))
                .count()
        };
        assert!(
            wait_for(|| (turned_away(&mut held) == MAX_HANDLERS).then_some(())).is_some(),
            "connections past the cap are closed at once"
        );
        assert!(live.handlers.load(Ordering::SeqCst) <= MAX_HANDLERS);
        assert!(
            wait_for(|| (live.handlers.load(Ordering::SeqCst) == 0).then_some(())).is_some(),
            "stalled frames are dropped at the deadline"
        );
    }
}
