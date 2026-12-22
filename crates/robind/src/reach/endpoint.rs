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
use tokio::time::Instant;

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

/// Send a ping (an empty frame, which the relay answers with `W_PONG` and never forwards) after this long without writing.
pub const PING_EVERY: Duration = Duration::from_secs(10);
/// No frame from the relay for this long, or a write blocked this long after the last one: the connection is dead.
/// Keepalive alone misses a connection whose peer stopped reading while we write.
pub const DEAD_AFTER: Duration = Duration::from_secs(30);

/// `linked` is set once a session link came up on this connection.
async fn run_connection_inner(
    addr: &str,
    peer: &Peer,
    inbound: &UnboundedSender<Inbound>,
    outbound: &mut UnboundedReceiver<Msg>,
    linked: &mut bool,
) -> Result<(), ReachError> {
    let (rd, wr) = connect(addr, peer.role, &peer.room).await?;
    run_link(rd, wr, peer, inbound, outbound, linked).await
}

/// Writes one frame, failing with [`ReachError::Timeout`] if it has not gone out by `dead`.
async fn put(wr: &mut Writer, f: &[u8], dead: Instant) -> Result<(), ReachError> {
    tokio::time::timeout_at(dead, write_frame(wr, f)).await.map_err(|_| ReachError::Timeout)?.map_err(ReachError::from)
}

/// One joined connection: links, carries messages and pings until the relay closes it or it goes quiet.
async fn run_link(
    mut rd: Reader,
    mut wr: Writer,
    peer: &Peer,
    inbound: &UnboundedSender<Inbound>,
    outbound: &mut UnboundedReceiver<Msg>,
    linked: &mut bool,
) -> Result<(), ReachError> {
    // Frames are read in their own task: a timer firing mid-frame must not drop half a frame.
    let (frames_tx, mut frames) = tokio::sync::mpsc::channel(8);
    let reader = tokio::spawn(async move {
        loop {
            let f = read_frame(&mut rd).await;
            let end = f.is_err();
            if frames_tx.send(f).await.is_err() || end {
                break;
            }
        }
    });
    let r = async {
        let mut link: Option<Link> = None;
        let mut hello: Option<HelloState> = None;
        let (mut heard, mut wrote) = (Instant::now(), Instant::now());
        loop {
            let dead = heard + DEAD_AFTER;
            tokio::select! {
                f = frames.recv() => {
                    let Some(wire) = f.and_then(|f| f.ok()).and_then(parse_wire) else { return Ok(()) };
                    heard = Instant::now();
                    let dead = heard + DEAD_AFTER;
                    match wire {
                        Wire::Pong => {}
                        Wire::PeerJoined => {
                            if link.take().is_some() {
                                let _ = inbound.send(Inbound::Unlinked);
                            }
                            if peer.role == Role::Phone {
                                let (st, f) = peer.hello();
                                hello = Some(st);
                                put(&mut wr, &f, dead).await?;
                                wrote = Instant::now();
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
                                    put(&mut wr, &ack, dead).await?;
                                    wrote = Instant::now();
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
                    // Too large to send (the relay adds a byte on the way): dropped, the link stays up.
                    if f.len() < MAX_FRAME {
                        put(&mut wr, &f, dead).await?;
                        wrote = Instant::now();
                    }
                }
                _ = tokio::time::sleep_until(wrote + PING_EVERY) => {
                    put(&mut wr, &[], dead).await?;
                    wrote = Instant::now();
                }
                _ = tokio::time::sleep_until(dead) => return Err(ReachError::Timeout),
            }
        }
    }
    .await;
    reader.abort();
    r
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

/// Dials in a row that must fail before the relay is reported unreachable.
const UNREACHABLE_AFTER: u32 = 3;

/// Counts connections that never got through, to say so once.
#[derive(Default)]
struct Reachability {
    fails: u32,
}

impl Reachability {
    /// The error to report, once per outage. A connection that linked, or that lasted longer than a silent relay
    /// can hold one, did reach the relay.
    fn after(&mut self, r: Result<(), ReachError>, linked: bool, lasted: Duration) -> Option<ReachError> {
        match r {
            Err(e @ (ReachError::Io | ReachError::Timeout)) if !linked && lasted <= DEAD_AFTER + PING_EVERY => {
                self.fails = self.fails.saturating_add(1);
                (self.fails == UNREACHABLE_AFTER).then_some(e)
            }
            _ => {
                self.fails = 0;
                None
            }
        }
    }
}

/// Reconnects with backoff until `inbound` is closed. A refusal that will not fix itself by retrying (a bad address,
/// plain TCP beyond loopback, an untrusted certificate or a pin mismatch) is printed once to stderr as its code, and the
/// loop keeps retrying the same address: it never falls back to anything weaker. A relay that cannot be reached
/// [`UNREACHABLE_AFTER`] times in a row is reported once, until a connection gets through again.
pub async fn run_forever(addr: String, peer: Peer, inbound: UnboundedSender<Inbound>, mut outbound: UnboundedReceiver<Msg>) {
    let mut wait = BACKOFF_MIN / 2;
    let mut said: Option<ReachError> = None;
    let mut reach = Reachability::default();
    while !inbound.is_closed() {
        let mut linked = false;
        let started = Instant::now();
        let r = run_connection_inner(&addr, &peer, &inbound, &mut outbound, &mut linked).await;
        if let Some(e) = reach.after(r, linked, started.elapsed()) {
            eprintln!("robin reach: relay unreachable ({e})");
        }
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
    use tokio::io::{AsyncReadExt, DuplexStream};
    use tokio::sync::mpsc::unbounded_channel;

    fn peers() -> (Peer, Peer) {
        let mut mac = MacPairing::new("tls://relay.example:1");
        let (st, pair) = PhonePairing::start(mac.offer()).unwrap();
        let (mac_peer, _, ack) = mac.accept(&pair).unwrap();
        (mac_peer, st.finish(&ack).unwrap().0)
    }

    /// The Mac's link over an in-memory stream with a small buffer. The other end plays the relay and the phone:
    /// it links, then hands back its end.
    async fn linked_mac() -> (tokio::task::JoinHandle<Result<(), ReachError>>, DuplexStream, UnboundedSender<Msg>) {
        let (mac, phone) = peers();
        let (ours, mut theirs) = tokio::io::duplex(512);
        let (in_tx, mut in_rx) = unbounded_channel();
        let (out_tx, out_rx) = unbounded_channel();
        let task = tokio::spawn(async move {
            let (rd, wr) = tokio::io::split(ours);
            let mut out_rx = out_rx;
            run_link(Box::new(rd), Box::new(wr), &mac, &in_tx, &mut out_rx, &mut false).await
        });
        let (_, hello) = phone.hello();
        let mut f = vec![W_DATA];
        f.extend_from_slice(&hello);
        write_frame(&mut theirs, &f).await.unwrap();
        let ack = read_frame(&mut theirs).await.unwrap();
        assert_eq!(ack.first(), Some(&T_ACK));
        assert_eq!(in_rx.recv().await, Some(Inbound::Linked));
        tokio::spawn(async move { while in_rx.recv().await.is_some() {} });
        (task, theirs, out_tx)
    }

    #[tokio::test(start_paused = true)]
    async fn a_peer_that_stops_reading_while_we_write_is_dead_within_35_s() {
        let (task, theirs, out) = linked_mac().await;
        let t0 = Instant::now();
        // the far end never reads again: the writes fill the buffer and block
        for i in 0..200 {
            out.send(Msg::Step { task: "t".into(), step: i, say: "x".repeat(500) }).unwrap();
        }
        let r = tokio::time::timeout(Duration::from_secs(35), task).await.expect("still running after 35 s").unwrap();
        assert_eq!(r, Err(ReachError::Timeout));
        assert!(t0.elapsed() <= Duration::from_secs(35));
        drop(theirs);
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_link_pings_and_stays_up_while_the_relay_answers() {
        let (task, mut theirs, _out) = linked_mac().await;
        let t0 = Instant::now();
        let mut pings = 0;
        while t0.elapsed() < Duration::from_secs(120) {
            let f = tokio::time::timeout(Duration::from_secs(11), read_frame(&mut theirs)).await.expect("a ping every 10 s").unwrap();
            assert!(f.is_empty(), "a ping is an empty frame");
            pings += 1;
            write_frame(&mut theirs, &[W_PONG]).await.unwrap();
        }
        assert!(pings >= 11 && !task.is_finished(), "{pings}");
        // the relay stops answering: dead 30 s after the last frame it sent
        let t1 = Instant::now();
        let mut sink = [0u8; 64];
        let r = tokio::time::timeout(Duration::from_secs(35), async {
            tokio::select! { r = task => r.unwrap(), _ = async { loop { let _ = theirs.read(&mut sink).await; } } => unreachable!() }
        }).await.expect("dead within 35 s");
        assert_eq!(r, Err(ReachError::Timeout));
        assert!(t1.elapsed() <= Duration::from_secs(31));
    }

    #[tokio::test(start_paused = true)]
    async fn an_oversized_message_is_dropped_and_the_link_stays_up() {
        let (task, mut theirs, out) = linked_mac().await;
        out.send(Msg::Step { task: "t".into(), step: 1, say: "x".repeat(MAX_FRAME) }).unwrap();
        out.send(Msg::Done { task: "t".into(), steps: 1 }).unwrap();
        let f = read_frame(&mut theirs).await.unwrap();
        assert!(!f.is_empty() && f.len() < 200, "the next message arrives: {}", f.len());
        assert!(!task.is_finished());
    }

    #[test]
    fn an_unreachable_relay_is_reported_once_per_outage() {
        let mut r = Reachability::default();
        let short = Duration::from_secs(1);
        let fail = |r: &mut Reachability| r.after(Err(ReachError::Io), false, short);
        assert_eq!([fail(&mut r), fail(&mut r), fail(&mut r), fail(&mut r)], [None, None, Some(ReachError::Io), None]);
        assert_eq!(r.after(Err(ReachError::Io), true, short), None);
        assert_eq!([fail(&mut r), fail(&mut r), fail(&mut r)], [None, None, Some(ReachError::Io)], "a new outage");
        // connections that stayed up, waiting for the other side, are not failures
        let mut r = Reachability::default();
        for _ in 0..5 {
            assert_eq!(r.after(Err(ReachError::Io), false, Duration::from_secs(600)), None);
        }
    }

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
