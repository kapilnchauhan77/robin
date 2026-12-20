//! Connection logic shared by the Mac daemon and the phone stand-in: join a room on the relay, set up a session link
//! (`Hello`/`Ack`), then carry [`Msg`] values both ways. One call to [`run_connection`] is one TCP or TLS connection
//! ([`transport`]). It returns
//! when the connection ends, and the caller reconnects ([`run_forever`]).
//!
//! The outbound queue is best effort: it is emptied each time a link comes up. What the peer missed is recovered by `Resume`
//! from the task records (`MacTasks`), not from the queue.
use super::transport::{dial, Reader, Writer};
use super::*;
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

pub async fn connect(addr: &str, role: Role, room: &[u8; 16]) -> Result<(Reader, Writer), ReachError> {
    let (rd, mut wr) = dial(addr).await?;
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
    run_connection_inner(addr, peer, inbound, outbound, &mut false).await
}

/// `linked` is set once a session link came up on this connection.
async fn run_connection_inner(
    addr: &str,
    peer: &Peer,
    inbound: &UnboundedSender<Inbound>,
    outbound: &mut UnboundedReceiver<Msg>,
    linked: &mut bool,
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
                                *linked = true;
                                let _ = inbound.send(Inbound::Linked);
                            }
                        }
                        (Role::Phone, Some(T_ACK)) => {
                            if let Some(l) = hello.as_ref().and_then(|st| peer.finish_hello(st, &d).ok()) {
                                hello = None;
                                link = Some(l);
                                while outbound.try_recv().is_ok() {}
                                *linked = true;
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

/// Backoff before the next dial. It resets only after a session link was really established. A connection that stays open
/// but never links (a stranger in the room, or garbage frames) keeps backing off. Task state lives outside this loop, so
/// reconnecting never drops it.
pub fn next_backoff(wait: Duration, linked: bool) -> Duration {
    if linked {
        BACKOFF_MIN
    } else {
        (wait * 2).min(BACKOFF_MAX)
    }
}

/// Reconnects with backoff until `inbound` is closed. A refusal that will not fix itself by retrying (a bad address,
/// plain TCP beyond loopback, an untrusted certificate or a pin mismatch) is printed once to stderr as its code, and the
/// loop keeps retrying the same address: it never falls back to anything weaker.
pub async fn run_forever(addr: String, peer: Peer, inbound: UnboundedSender<Inbound>, mut outbound: UnboundedReceiver<Msg>) {
    let mut wait = BACKOFF_MIN / 2;
    let mut said: Option<ReachError> = None;
    while !inbound.is_closed() {
        let mut linked = false;
        let r = run_connection_inner(&addr, &peer, &inbound, &mut outbound, &mut linked).await;
        if let Err(e @ (ReachError::Address | ReachError::Plain | ReachError::Tls | ReachError::TlsPin)) = r {
            if said != Some(e) {
                eprintln!("robin reach: relay refused ({e})");
            }
            said = Some(e);
        } else if linked {
            said = None;
        }
        wait = next_backoff(wait, linked);
        tokio::time::sleep(wait).await;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_until_a_link_is_made() {
        let mut w = BACKOFF_MIN / 2;
        let mut seen = vec![];
        for _ in 0..8 {
            w = next_backoff(w, false);
            seen.push(w);
        }
        assert_eq!(seen[0], BACKOFF_MIN);
        assert_eq!(*seen.last().unwrap(), BACKOFF_MAX);
        assert!(seen.windows(2).all(|p| p[1] >= p[0]));
        assert_eq!(next_backoff(BACKOFF_MAX, true), BACKOFF_MIN);
    }
}
