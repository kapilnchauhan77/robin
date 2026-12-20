//! The relay: forwards opaque frames between the two peers (`mac`, `phone`) of a room. It never sees plaintext and keeps no frames.
//!
//! A peer connects, sends a join frame (`RJ1`, role, room id) and then exchanges length-prefixed frames. The relay prefixes each frame it
//! forwards with `W_DATA` and tells a peer with `W_JOINED` when the other peer arrives (or was already there) and with `W_LEFT` when it goes.
//! A newer connection for the same role in a room replaces the older one, which is how a Mac that changed network takes its place back.
//! The relay logs nothing about traffic.
//!
//! The relay cannot authenticate a join: the pairing key never reaches it, so anyone who sees a room id can join that room
//! (TLS, [`Relay::serve_tls`], hides room ids from the network, not from the relay). What it does instead is limit the damage: joins per room are rate limited (a flood of joins cannot make the two
//! peers flap faster than the limit), and one IP address may hold only a few rooms. The peers authenticate each other end to end
//! (a session whose first sealed frame fails to open is ignored), so an intruder cannot read or inject, only disturb.
use super::*;
use std::collections::VecDeque;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::net::TcpListener;
#[cfg(test)]
use tokio::net::TcpStream;
use tokio::sync::mpsc;

pub const MAX_ROOMS: usize = 4096;
const QUEUE: usize = 256;
/// Joins one room accepts per window. A legitimate peer reconnecting with backoff (200 ms to 5 s) stays far below this.
pub const JOINS_PER_WINDOW: usize = 30;
pub const JOIN_WINDOW: Duration = Duration::from_secs(60);
/// Rooms one IP address may hold at once.
pub const MAX_ROOMS_PER_IP: usize = 16;
/// Open TLS connections, in all and per IP address. Beyond either a new connection is closed before its handshake.
pub const MAX_CONNS: usize = 256;
pub const MAX_CONNS_PER_IP: usize = 16;
/// Wait after a failed accept (out of file descriptors), so the loop does not spin.
pub const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

#[derive(Clone, Copy)]
pub struct Limits {
    pub joins_per_window: usize,
    pub window: Duration,
    pub rooms_per_ip: usize,
    pub conns: usize,
    pub conns_per_ip: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { joins_per_window: JOINS_PER_WINDOW, window: JOIN_WINDOW, rooms_per_ip: MAX_ROOMS_PER_IP, conns: MAX_CONNS, conns_per_ip: MAX_CONNS_PER_IP }
    }
}

/// Calls `accept` until it succeeds, waiting [`ACCEPT_BACKOFF`] after each error.
async fn accept_paced<T, F, Fut>(mut accept: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::io::Result<T>>,
{
    loop {
        match accept().await {
            Ok(x) => return x,
            Err(_) => tokio::time::sleep(ACCEPT_BACKOFF).await,
        }
    }
}

/// One open connection from `ip`, counted until dropped.
struct IpConn {
    ip: IpAddr,
    open: Arc<Mutex<HashMap<IpAddr, usize>>>,
}

impl Drop for IpConn {
    fn drop(&mut self) {
        let mut g = self.open.lock().unwrap();
        if let Some(n) = g.get_mut(&self.ip) {
            *n -= 1;
            if *n == 0 {
                g.remove(&self.ip);
            }
        }
    }
}

struct Slot {
    id: u64,
    ip: Option<IpAddr>,
    tx: mpsc::Sender<Vec<u8>>,
}

#[derive(Default)]
struct Room {
    mac: Option<Slot>,
    phone: Option<Slot>,
}

impl Room {
    fn slot(&mut self, r: Role) -> &mut Option<Slot> {
        match r {
            Role::Mac => &mut self.mac,
            Role::Phone => &mut self.phone,
        }
    }
    fn other(&self, r: Role) -> Option<&Slot> {
        match r {
            Role::Mac => self.phone.as_ref(),
            Role::Phone => self.mac.as_ref(),
        }
    }
}

#[derive(Clone, Default)]
pub struct Relay {
    rooms: Arc<Mutex<HashMap<[u8; 16], Room>>>,
    next: Arc<AtomicU64>,
    joins: Arc<Mutex<HashMap<[u8; 16], VecDeque<Instant>>>>,
    limits: Limits,
}

impl Relay {
    pub fn new() -> Relay {
        Relay::default()
    }

    pub fn with_limits(limits: Limits) -> Relay {
        Relay { limits, ..Relay::default() }
    }

    /// Records a join for `room`. False when the room has had too many joins in the window.
    fn join_allowed(&self, room: &[u8; 16]) -> bool {
        let now = Instant::now();
        let mut g = self.joins.lock().unwrap();
        if g.len() > MAX_ROOMS * 2 {
            g.retain(|_, q| q.back().is_some_and(|t| now.duration_since(*t) < self.limits.window));
        }
        let q = g.entry(*room).or_default();
        while q.front().is_some_and(|t| now.duration_since(*t) >= self.limits.window) {
            q.pop_front();
        }
        if q.len() >= self.limits.joins_per_window {
            return false;
        }
        q.push_back(now);
        true
    }

    pub fn room_count(&self) -> usize {
        self.rooms.lock().unwrap().len()
    }

    /// Accepts plain TCP connections until the task is dropped.
    pub async fn serve(&self, listener: TcpListener) {
        loop {
            let (stream, peer) = accept_paced(|| listener.accept()).await;
            let _ = stream.set_nodelay(true);
            transport::keepalive(&stream);
            let me = self.clone();
            tokio::spawn(async move { me.handle(stream, Some(peer.ip())).await });
        }
    }

    /// Accepts TLS connections until the task is dropped. A handshake that fails or takes longer than
    /// [`CONNECT_TIMEOUT`] is dropped before any join is read. Connections beyond [`Limits::conns`] in all or
    /// [`Limits::conns_per_ip`] from one address are closed at once.
    pub async fn serve_tls(&self, listener: TcpListener, config: Arc<rustls::ServerConfig>) {
        let acceptor = tokio_rustls::TlsAcceptor::from(config);
        let all = Arc::new(tokio::sync::Semaphore::new(self.limits.conns));
        let open: Arc<Mutex<HashMap<IpAddr, usize>>> = Arc::default();
        loop {
            let (stream, peer) = accept_paced(|| listener.accept()).await;
            let Ok(permit) = all.clone().try_acquire_owned() else { continue };
            let ip = peer.ip();
            {
                let mut g = open.lock().unwrap();
                let n = g.entry(ip).or_default();
                if *n >= self.limits.conns_per_ip {
                    continue;
                }
                *n += 1;
            }
            let held = IpConn { ip, open: open.clone() };
            let _ = stream.set_nodelay(true);
            transport::keepalive(&stream);
            let (me, acceptor) = (self.clone(), acceptor.clone());
            tokio::spawn(async move {
                let _slots = (permit, held);
                if let Ok(Ok(tls)) = tokio::time::timeout(CONNECT_TIMEOUT, acceptor.accept(stream)).await {
                    me.handle(tls, Some(ip)).await
                }
            });
        }
    }

    /// One peer's connection, plain or TLS. `ip` is the peer's address, for the rooms-per-IP limit.
    pub async fn handle<S: AsyncRead + AsyncWrite + Send + 'static>(&self, stream: S, ip: Option<IpAddr>) {
        let (mut rd, mut wr) = tokio::io::split(stream);
        let Ok(Ok(join)) = tokio::time::timeout(CONNECT_TIMEOUT, read_frame(&mut rd)).await else { return };
        let Some((role, room)) = parse_join(&join) else { return };
        if !self.join_allowed(&room) {
            return;
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(QUEUE);
        {
            let mut g = self.rooms.lock().unwrap();
            if !g.contains_key(&room) {
                if g.len() >= MAX_ROOMS {
                    return;
                }
                if let Some(ip) = ip {
                    let held = g.values().filter(|r| [&r.mac, &r.phone].iter().any(|s| s.as_ref().is_some_and(|s| s.ip == Some(ip)))).count();
                    if held >= self.limits.rooms_per_ip {
                        return;
                    }
                }
            }
            let r = g.entry(room).or_default();
            // Replacing drops the old sender, which ends the old connection's writer.
            *r.slot(role) = Some(Slot { id, ip, tx: tx.clone() });
            if let Some(o) = r.other(role) {
                let _ = o.tx.try_send(vec![W_JOINED]);
                let _ = tx.try_send(vec![W_JOINED]);
            }
        }
        drop(tx);
        let mut writer = tokio::spawn(async move {
            while let Some(f) = rx.recv().await {
                if write_frame(&mut wr, &f).await.is_err() {
                    break;
                }
            }
        });
        loop {
            tokio::select! {
                f = read_frame(&mut rd) => {
                    let Ok(f) = f else { break };
                    if f.is_empty() {
                        // A ping: answered here, never forwarded. The relay opens nothing.
                        let me = self.rooms.lock().unwrap().get_mut(&room).and_then(|r| r.slot(role).as_ref().filter(|s| s.id == id).map(|s| s.tx.clone()));
                        if let Some(me) = me {
                            let _ = me.try_send(vec![W_PONG]);
                        }
                        continue;
                    }
                    let to = self.rooms.lock().unwrap().get(&room).and_then(|r| r.other(role)).map(|s| s.tx.clone());
                    if let Some(to) = to {
                        let mut out = Vec::with_capacity(1 + f.len());
                        out.push(W_DATA);
                        out.extend_from_slice(&f);
                        let _ = to.try_send(out);
                    }
                }
                _ = &mut writer => break,
            }
        }
        writer.abort();
        let mut g = self.rooms.lock().unwrap();
        if let Some(r) = g.get_mut(&room) {
            if r.slot(role).as_ref().is_some_and(|s| s.id == id) {
                *r.slot(role) = None;
                if let Some(o) = r.other(role) {
                    let _ = o.tx.try_send(vec![W_LEFT]);
                }
            }
            if r.mac.is_none() && r.phone.is_none() {
                g.remove(&room);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn start() -> (std::net::SocketAddr, Relay) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let relay = Relay::new();
        let r2 = relay.clone();
        tokio::spawn(async move { r2.serve(l).await });
        (addr, relay)
    }

    async fn join(addr: std::net::SocketAddr, role: Role, room: &[u8; 16]) -> TcpStream {
        let mut s = TcpStream::connect(addr).await.unwrap();
        write_frame(&mut s, &join_frame(role, room)).await.unwrap();
        s
    }

    async fn next(s: &mut TcpStream) -> Wire {
        let f = tokio::time::timeout(Duration::from_secs(2), read_frame(s)).await.expect("timeout").unwrap();
        parse_wire(f).unwrap()
    }

    #[tokio::test]
    async fn forwards_opaque_frames_both_ways_and_announces_presence() {
        let (addr, relay) = start().await;
        let room = [1u8; 16];
        let mut mac = join(addr, Role::Mac, &room).await;
        let mut phone = join(addr, Role::Phone, &room).await;
        assert_eq!(next(&mut mac).await, Wire::PeerJoined);
        assert_eq!(next(&mut phone).await, Wire::PeerJoined);
        write_frame(&mut phone, b"ciphertext-1").await.unwrap();
        assert_eq!(next(&mut mac).await, Wire::Data(b"ciphertext-1".to_vec()));
        write_frame(&mut mac, b"ciphertext-2").await.unwrap();
        assert_eq!(next(&mut phone).await, Wire::Data(b"ciphertext-2".to_vec()));
        drop(phone);
        assert_eq!(next(&mut mac).await, Wire::PeerLeft);
        drop(mac);
        for _ in 0..50 {
            if relay.room_count() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(relay.room_count(), 0);
    }

    #[tokio::test]
    async fn rooms_are_isolated() {
        let (addr, _) = start().await;
        let mut a_mac = join(addr, Role::Mac, &[1u8; 16]).await;
        let mut a_phone = join(addr, Role::Phone, &[1u8; 16]).await;
        let mut b_phone = join(addr, Role::Phone, &[2u8; 16]).await;
        assert_eq!(next(&mut a_mac).await, Wire::PeerJoined);
        assert_eq!(next(&mut a_phone).await, Wire::PeerJoined);
        write_frame(&mut b_phone, b"for nobody").await.unwrap();
        write_frame(&mut a_phone, b"for a").await.unwrap();
        assert_eq!(next(&mut a_mac).await, Wire::Data(b"for a".to_vec()));
    }

    #[tokio::test]
    async fn a_newer_connection_replaces_the_older_one() {
        let (addr, _) = start().await;
        let room = [3u8; 16];
        let mut phone = join(addr, Role::Phone, &room).await;
        let mut mac1 = join(addr, Role::Mac, &room).await;
        assert_eq!(next(&mut phone).await, Wire::PeerJoined);
        assert_eq!(next(&mut mac1).await, Wire::PeerJoined);
        // Same role connects again without the first one closing (a half-open connection after a network change).
        let mut mac2 = join(addr, Role::Mac, &room).await;
        assert_eq!(next(&mut phone).await, Wire::PeerJoined);
        assert_eq!(next(&mut mac2).await, Wire::PeerJoined);
        write_frame(&mut phone, b"to the new one").await.unwrap();
        assert_eq!(next(&mut mac2).await, Wire::Data(b"to the new one".to_vec()));
        // The old connection is closed by the relay.
        let r = tokio::time::timeout(Duration::from_secs(2), read_frame(&mut mac1)).await.unwrap();
        assert!(r.is_err());
        // The phone was not told the Mac left, because a Mac is still there.
        write_frame(&mut mac2, b"back").await.unwrap();
        assert_eq!(next(&mut phone).await, Wire::Data(b"back".to_vec()));
    }

    #[tokio::test]
    async fn joins_to_one_room_are_rate_limited_and_other_rooms_are_not_affected() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let relay = Relay::with_limits(Limits { joins_per_window: 3, window: Duration::from_secs(60), rooms_per_ip: 16, ..Limits::default() });
        let r2 = relay.clone();
        tokio::spawn(async move { r2.serve(l).await });
        let room = [9u8; 16];
        let mut phone = join(addr, Role::Phone, &room).await;
        for _ in 0..2 {
            let _mac = join(addr, Role::Mac, &room).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // the fourth join in the window is refused: the relay closes it without joining the room
        let mut flood = join(addr, Role::Mac, &room).await;
        let r = tokio::time::timeout(Duration::from_secs(2), read_frame(&mut flood)).await.unwrap();
        assert!(r.is_err());
        // another room is unaffected
        let mut other = join(addr, Role::Phone, &[8u8; 16]).await;
        let mut other_mac = join(addr, Role::Mac, &[8u8; 16]).await;
        assert_eq!(next(&mut other).await, Wire::PeerJoined);
        assert_eq!(next(&mut other_mac).await, Wire::PeerJoined);
        let _ = &mut phone;
    }

    #[tokio::test]
    async fn one_ip_cannot_hold_more_than_its_share_of_rooms() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let relay = Relay::with_limits(Limits { joins_per_window: 100, window: Duration::from_secs(60), rooms_per_ip: 2, ..Limits::default() });
        let r2 = relay.clone();
        tokio::spawn(async move { r2.serve(l).await });
        let _a = join(addr, Role::Phone, &[1u8; 16]).await;
        let _b = join(addr, Role::Phone, &[2u8; 16]).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut c = join(addr, Role::Phone, &[3u8; 16]).await;
        let r = tokio::time::timeout(Duration::from_secs(2), read_frame(&mut c)).await.unwrap();
        assert!(r.is_err(), "third room from the same address is refused");
        assert_eq!(relay.room_count(), 2);
        // joining a room it already holds is still fine
        let mut a2 = join(addr, Role::Mac, &[1u8; 16]).await;
        assert_eq!(next(&mut a2).await, Wire::PeerJoined);
    }

    async fn tls_start(limits: Limits) -> (String, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        let fp = transport::generate_cert(d.path()).unwrap();
        let (cfg, _) = transport::server_config(&d.path().join("cert.pem"), &d.path().join("key.pem")).unwrap();
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("tls://{}#sha256={fp}", l.local_addr().unwrap());
        let relay = Relay::with_limits(limits);
        tokio::spawn(async move { relay.serve_tls(l, cfg).await });
        (url, d)
    }

    /// Dials until a connection gets through the caps (a released slot is freed by a task that may not have run yet).
    async fn dial_eventually(url: &str) -> (transport::Reader, transport::Writer) {
        for _ in 0..50 {
            if let Ok(c) = transport::dial(url).await {
                return c;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("never accepted");
    }

    #[tokio::test]
    async fn tls_connections_are_capped_overall_and_per_address() {
        for limits in [Limits { conns: 2, ..Limits::default() }, Limits { conns_per_ip: 2, ..Limits::default() }] {
            let (url, _d) = tls_start(limits).await;
            let a = transport::dial(&url).await.unwrap();
            let _b = transport::dial(&url).await.unwrap();
            assert!(transport::dial(&url).await.is_err(), "a third connection is refused");
            drop(a);
            let _c = dial_eventually(&url).await;
        }
    }

    #[tokio::test]
    async fn accept_errors_back_off_instead_of_spinning() {
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let accept = || async {
            calls.fetch_add(1, Ordering::Relaxed);
            Err::<(), _>(std::io::Error::other("EMFILE"))
        };
        let _ = tokio::time::timeout(Duration::from_millis(350), accept_paced(accept)).await;
        let n = calls.load(Ordering::Relaxed);
        assert!((2..=5).contains(&n), "{n} accepts in 350 ms");
    }

    #[tokio::test]
    async fn a_ping_is_answered_by_the_relay_and_never_forwarded() {
        let (addr, _) = start().await;
        let room = [4u8; 16];
        let mut mac = join(addr, Role::Mac, &room).await;
        // alone in the room, a ping is still answered
        write_frame(&mut mac, &[]).await.unwrap();
        assert_eq!(next(&mut mac).await, Wire::Pong);
        let mut phone = join(addr, Role::Phone, &room).await;
        assert_eq!(next(&mut mac).await, Wire::PeerJoined);
        assert_eq!(next(&mut phone).await, Wire::PeerJoined);
        write_frame(&mut mac, &[]).await.unwrap();
        write_frame(&mut mac, b"sealed").await.unwrap();
        assert_eq!(next(&mut mac).await, Wire::Pong);
        assert_eq!(next(&mut phone).await, Wire::Data(b"sealed".to_vec()), "the phone never sees the ping");
    }

    #[tokio::test]
    async fn bad_join_is_dropped() {
        let (addr, relay) = start().await;
        let mut s = TcpStream::connect(addr).await.unwrap();
        write_frame(&mut s, b"GET / HTTP/1.1").await.unwrap();
        let r = tokio::time::timeout(Duration::from_secs(2), read_frame(&mut s)).await.unwrap();
        assert!(r.is_err());
        assert_eq!(relay.room_count(), 0);
    }
}
