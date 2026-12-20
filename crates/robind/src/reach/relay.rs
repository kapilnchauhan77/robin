//! The relay: forwards opaque frames between the two peers (`mac`, `phone`) of a room. It never sees plaintext and keeps no frames.
//!
//! A peer connects, sends a join frame (`RJ1`, role, room id) and then exchanges length-prefixed frames. The relay prefixes each frame it
//! forwards with `W_DATA` and tells a peer with `W_JOINED` when the other peer arrives (or was already there) and with `W_LEFT` when it goes.
//! A newer connection for the same role in a room replaces the older one, which is how a Mac that changed network takes its place back.
//! The relay logs nothing about traffic.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

pub const MAX_ROOMS: usize = 4096;
const QUEUE: usize = 256;

struct Slot {
    id: u64,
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
}

impl Relay {
    pub fn new() -> Relay {
        Relay::default()
    }

    pub fn room_count(&self) -> usize {
        self.rooms.lock().unwrap().len()
    }

    /// Accepts connections until the task is dropped.
    pub async fn serve(&self, listener: TcpListener) {
        loop {
            let Ok((stream, _)) = listener.accept().await else { continue };
            let _ = stream.set_nodelay(true);
            let me = self.clone();
            tokio::spawn(async move { me.handle(stream).await });
        }
    }

    pub async fn handle(&self, stream: TcpStream) {
        let (mut rd, mut wr) = stream.into_split();
        let Ok(Ok(join)) = tokio::time::timeout(CONNECT_TIMEOUT, read_frame(&mut rd)).await else { return };
        let Some((role, room)) = parse_join(&join) else { return };
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(QUEUE);
        {
            let mut g = self.rooms.lock().unwrap();
            if !g.contains_key(&room) && g.len() >= MAX_ROOMS {
                return;
            }
            let r = g.entry(room).or_default();
            // Replacing drops the old sender, which ends the old connection's writer.
            *r.slot(role) = Some(Slot { id, tx: tx.clone() });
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
    async fn bad_join_is_dropped() {
        let (addr, relay) = start().await;
        let mut s = TcpStream::connect(addr).await.unwrap();
        write_frame(&mut s, b"GET / HTTP/1.1").await.unwrap();
        let r = tokio::time::timeout(Duration::from_secs(2), read_frame(&mut s)).await.unwrap();
        assert!(r.is_err());
        assert_eq!(relay.room_count(), 0);
    }
}
