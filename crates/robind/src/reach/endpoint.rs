//! Connection logic shared by the Mac daemon and the phone stand-in: join a room on the relay, set up a session link
//! (`Hello`/`Ack`), then carry [`Msg`] values both ways. One call to [`run_connection`] is one TCP connection. It returns
//! when the connection ends, and the caller reconnects ([`run_forever`]).
//!
//! The outbound queue is best effort: it is emptied each time a link comes up. What the peer missed is recovered by `Resume`
//! from the task records (`MacTasks`), not from the queue.
use super::*;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inbound {
    /// A session link is up. The phone sends [`PhoneTasks::on_link`] now.
    Linked,
    /// The link went down (the peer left or reconnected).
    Unlinked,
    Msg(Msg),
}

pub const BACKOFF_MIN: Duration = Duration::from_millis(200);
pub const BACKOFF_MAX: Duration = Duration::from_secs(5);

pub async fn connect(addr: &str, role: Role, room: &[u8; 16]) -> Result<(OwnedReadHalf, OwnedWriteHalf), ReachError> {
    let s = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await.map_err(|_| ReachError::Timeout)??;
    let _ = s.set_nodelay(true);
    let (rd, mut wr) = s.into_split();
    write_frame(&mut wr, &join_frame(role, room)).await?;
    Ok((rd, wr))
}

/// One connection. `Ok(())` when the relay closed it, `Err` on a failure.
pub async fn run_connection(
    addr: &str,
    peer: &Peer,
    inbound: &UnboundedSender<Inbound>,
    outbound: &mut UnboundedReceiver<Msg>,
) -> Result<(), ReachError> {
    let (mut rd, mut wr) = connect(addr, peer.role, &peer.room).await?;
    let mut link: Option<Link> = None;
    let mut hello: Option<HelloState> = None;
    loop {
        tokio::select! {
            f = read_frame(&mut rd) => {
                let Some(wire) = f.ok().and_then(parse_wire) else { return Ok(()) };
                match wire {
                    Wire::PeerJoined => {
                        if link.take().is_some() {
                            let _ = inbound.send(Inbound::Unlinked);
                        }
                        if peer.role == Role::Phone {
                            let (st, f) = peer.hello();
                            hello = Some(st);
                            write_frame(&mut wr, &f).await?;
                        }
                    }
                    Wire::PeerLeft => {
                        hello = None;
                        if link.take().is_some() {
                            let _ = inbound.send(Inbound::Unlinked);
                        }
                    }
                    Wire::Data(d) => match (peer.role, d.first().copied()) {
                        (Role::Mac, Some(T_HELLO)) => {
                            if let Ok((l, ack)) = peer.answer_hello(&d) {
                                write_frame(&mut wr, &ack).await?;
                                link = Some(l);
                                while outbound.try_recv().is_ok() {}
                                let _ = inbound.send(Inbound::Linked);
                            }
                        }
                        (Role::Phone, Some(T_ACK)) => {
                            if let Some(l) = hello.as_ref().and_then(|st| peer.finish_hello(st, &d).ok()) {
                                hello = None;
                                link = Some(l);
                                while outbound.try_recv().is_ok() {}
                                let _ = inbound.send(Inbound::Linked);
                            }
                        }
                        (_, Some(T_DATA)) => {
                            if let Some(m) = link.as_mut().and_then(|l| l.open_msg(&d).ok()) {
                                let _ = inbound.send(Inbound::Msg(m));
                            }
                        }
                        _ => {}
                    },
                }
            }
            Some(m) = outbound.recv(), if link.is_some() => {
                let f = link.as_mut().expect("guarded").seal_msg(&m);
                write_frame(&mut wr, &f).await?;
            }
        }
    }
}

/// Reconnects with backoff until `inbound` is closed.
pub async fn run_forever(addr: String, peer: Peer, inbound: UnboundedSender<Inbound>, mut outbound: UnboundedReceiver<Msg>) {
    let mut wait = BACKOFF_MIN;
    while !inbound.is_closed() {
        let started = std::time::Instant::now();
        let _ = run_connection(&addr, &peer, &inbound, &mut outbound).await;
        if started.elapsed() > Duration::from_secs(2) {
            wait = BACKOFF_MIN;
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(BACKOFF_MAX);
    }
}

/// Mac: waits in the offer's room for a phone to scan the QR and send its `Pair` frame. Returns the paired [`Peer`].
pub async fn mac_pair(pairing: &mut MacPairing, limit: Duration) -> Result<Peer, ReachError> {
    let offer = pairing.offer().clone();
    let work = async {
        let (mut rd, mut wr) = connect(&offer.relay, Role::Mac, &offer.room).await?;
        loop {
            let f = read_frame(&mut rd).await?;
            if let Some(Wire::Data(d)) = parse_wire(f) {
                if let Ok((peer, _link, ack)) = pairing.accept(&d) {
                    write_frame(&mut wr, &ack).await?;
                    return Ok(peer);
                }
            }
        }
    };
    tokio::time::timeout(limit, work).await.map_err(|_| ReachError::Timeout)?
}

/// Phone: connects to the offer's room, sends `Pair` once the Mac is there and returns the paired [`Peer`].
pub async fn phone_pair(offer: &PairingOffer, limit: Duration) -> Result<Peer, ReachError> {
    let work = async {
        let (mut rd, mut wr) = connect(&offer.relay, Role::Phone, &offer.room).await?;
        let (state, frame) = PhonePairing::start(offer)?;
        let mut state = Some(state);
        loop {
            match parse_wire(read_frame(&mut rd).await?) {
                Some(Wire::PeerJoined) => write_frame(&mut wr, &frame).await?,
                Some(Wire::Data(d)) if d.first() == Some(&T_ACK) => {
                    let st = state.take().ok_or(ReachError::Frame)?;
                    return st.finish(&d).map(|(p, _)| p);
                }
                _ => {}
            }
        }
    };
    tokio::time::timeout(limit, work).await.map_err(|_| ReachError::Timeout)?
}
