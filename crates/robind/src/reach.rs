//! P6 Reach: pairing a phone with the Mac, sealing messages, and handing a task over across reconnects.
//!
//! Security model
//! - The Mac makes an X25519 key pair and a 16-byte one-time token and shows them (with the relay address and a random room id)
//!   as a QR payload ([`PairingOffer`]). The phone makes its own key pair. Both compute the X25519 shared secret.
//!   The token is the HKDF salt, so only a phone that scanned the QR can derive the root key. The relay never sees the token.
//!   An offer works once.
//! - Every connection derives fresh directional session keys from the root key and two random nonces exchanged in a
//!   `Hello`/`Ack`, so counters can restart at 1 on each connection with no nonce reuse. Messages are ChaCha20-Poly1305 with the
//!   64-bit counter as the nonce. A counter that is not above the last accepted one is rejected (replay).
//! - The relay ([`relay`]) forwards opaque frames between the two peers of a room. It sees room ids, frame sizes and timing, never plaintext.
//!
//! Task handoff: a task is `{id, last completed step}`. [`MacTasks`] keeps every completed step so a phone that reconnects can
//! ask `Resume{task, last_step}` and get what it missed. Steps are numbered by the tracker, so a step cannot run twice.
//! [`PhoneTasks`] drops duplicates and asks for a resume when it sees a gap.
//!
//! Nothing here logs. Task text exists only in memory and in the sealed frames.
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::HashMap;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use x25519_dalek::{PublicKey, StaticSecret};

pub mod endpoint;
pub mod relay;
pub mod transport;

pub const MAX_FRAME: usize = 64 * 1024;
const T_PAIR: u8 = 0x10;
const T_HELLO: u8 = 0x11;
const T_ACK: u8 = 0x12;
const T_DATA: u8 = 0x20;
const CONFIRM: &[u8] = b"robin-ok";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReachError {
    /// The QR payload is malformed.
    Offer,
    /// A frame did not parse.
    Frame,
    /// Authentication failed: wrong key, tampered frame or wrong token.
    Crypto,
    /// A counter that was already used or is older than the last accepted.
    Replay,
    /// The pairing offer was already used.
    Used,
    /// The relay or the network failed.
    Io,
    Timeout,
    /// A task id that is already known was started again with a different goal.
    GoalMismatch,
    /// The relay address does not parse.
    Address,
    /// Plain TCP to a host that is not this machine. Use `tls://`.
    Plain,
    /// The TLS handshake failed or the relay's certificate is not trusted.
    Tls,
    /// The relay's certificate does not have the pinned SHA-256 fingerprint.
    TlsPin,
}

impl std::fmt::Display for ReachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl From<std::io::Error> for ReachError {
    fn from(_: std::io::Error) -> Self {
        ReachError::Io
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Mac,
    Phone,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Mac => "mac",
            Role::Phone => "phone",
        }
    }
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("system random");
    b
}

pub fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn from_hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != N * 2 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn hkdf32(salt: &[u8], ikm: &[u8], info: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    Hkdf::<Sha256>::new(Some(salt), ikm).expand(info, &mut out).expect("32 bytes");
    out
}

fn cipher(k: &[u8; 32]) -> ChaCha20Poly1305 {
    ChaCha20Poly1305::new(&Key::from(*k))
}

fn nonce(ctr: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&ctr.to_be_bytes());
    Nonce::from(n)
}

// ---------------------------------------------------------------- pairing

/// What the QR code carries. Treat it as a secret until it has been used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingOffer {
    /// `host:port` of the relay.
    pub relay: String,
    pub room: [u8; 16],
    pub mac_pk: [u8; 32],
    pub token: [u8; 16],
}

impl PairingOffer {
    /// The relay is percent-encoded: its `#sha256=` would otherwise end the URL for any standard parser, which drops
    /// what follows '#' (the pin, room, key and token).
    pub fn to_qr(&self) -> String {
        format!("robin://pair?v=1&relay={}&room={}&pk={}&t={}", percent_encode(&self.relay), to_hex(&self.room), to_hex(&self.mac_pk), to_hex(&self.token))
    }

    pub fn parse(s: &str) -> Result<PairingOffer, ReachError> {
        let q = s.trim().strip_prefix("robin://pair?").ok_or(ReachError::Offer)?;
        let get = |k: &str| q.split('&').find_map(|kv| kv.strip_prefix(k).and_then(|r| r.strip_prefix('='))).ok_or(ReachError::Offer);
        if get("v")? != "1" {
            return Err(ReachError::Offer);
        }
        Ok(PairingOffer {
            relay: percent_decode(get("relay")?).ok_or(ReachError::Offer)?,
            room: from_hex(get("room")?).ok_or(ReachError::Offer)?,
            mac_pk: from_hex(get("pk")?).ok_or(ReachError::Offer)?,
            token: from_hex(get("t")?).ok_or(ReachError::Offer)?,
        })
    }
}

/// Everything but RFC 3986 unreserved characters as `%XX`.
fn percent_encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// `%XX` back to bytes. Text without '%' (an older QR with the relay unescaped) is unchanged.
fn percent_decode(s: &str) -> Option<String> {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::with_capacity(s.len()), 0);
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(s.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The Mac's half of a pairing in progress.
pub struct MacPairing {
    offer: PairingOffer,
    sk: StaticSecret,
    used: bool,
}

fn pair_keys(dh: &[u8; 32], token: &[u8; 16]) -> ([u8; 32], [u8; 32]) {
    (hkdf32(token, dh, b"robin root v1"), hkdf32(token, dh, b"robin pair confirm v1"))
}

impl MacPairing {
    pub fn new(relay: &str) -> MacPairing {
        let sk = StaticSecret::from(random::<32>());
        let offer = PairingOffer { relay: relay.to_string(), room: random(), mac_pk: PublicKey::from(&sk).to_bytes(), token: random() };
        MacPairing { offer, sk, used: false }
    }

    pub fn offer(&self) -> &PairingOffer {
        &self.offer
    }

    pub fn is_used(&self) -> bool {
        self.used
    }

    /// Takes the phone's `Pair` frame. On success returns the paired [`Peer`] (store it), the first session [`Link`] and the `Ack` frame
    /// to send back. A bad proof leaves the offer unused. A second successful pairing is refused.
    pub fn accept(&mut self, frame: &[u8]) -> Result<(Peer, Link, Vec<u8>), ReachError> {
        if self.used {
            return Err(ReachError::Used);
        }
        if frame.len() < 1 + 32 + 16 || frame[0] != T_PAIR {
            return Err(ReachError::Frame);
        }
        let pk: [u8; 32] = frame[1..33].try_into().unwrap();
        let n1: [u8; 16] = frame[33..49].try_into().unwrap();
        let shared = self.sk.diffie_hellman(&PublicKey::from(pk));
        if !shared.was_contributory() {
            return Err(ReachError::Crypto);
        }
        let (root, confirm) = pair_keys(shared.as_bytes(), &self.offer.token);
        cipher(&confirm).decrypt(&nonce(0), chacha20poly1305::aead::Payload { msg: &frame[49..], aad: &frame[1..49] }).map_err(|_| ReachError::Crypto)?;
        self.used = true;
        let peer = Peer { role: Role::Mac, room: self.offer.room, root };
        let mut hello = vec![T_HELLO];
        hello.extend_from_slice(&n1);
        let (link, ack) = peer.answer_hello(&hello)?;
        Ok((peer, link, ack))
    }
}

/// The phone's half of a pairing in progress.
pub struct PhonePairing {
    offer: PairingOffer,
    root: [u8; 32],
    n1: [u8; 16],
}

impl PhonePairing {
    /// Returns the state and the `Pair` frame to send once the Mac is in the room.
    pub fn start(offer: &PairingOffer) -> Result<(PhonePairing, Vec<u8>), ReachError> {
        let sk = StaticSecret::from(random::<32>());
        let shared = sk.diffie_hellman(&PublicKey::from(offer.mac_pk));
        if !shared.was_contributory() {
            return Err(ReachError::Crypto);
        }
        let (root, confirm) = pair_keys(shared.as_bytes(), &offer.token);
        let n1: [u8; 16] = random();
        let mut frame = vec![T_PAIR];
        frame.extend_from_slice(&PublicKey::from(&sk).to_bytes());
        frame.extend_from_slice(&n1);
        let proof = cipher(&confirm)
            .encrypt(&nonce(0), chacha20poly1305::aead::Payload { msg: b"robin-pair", aad: &frame[1..49] })
            .map_err(|_| ReachError::Crypto)?;
        frame.extend_from_slice(&proof);
        Ok((PhonePairing { offer: offer.clone(), root, n1 }, frame))
    }

    /// Takes the Mac's `Ack`. Gives the paired [`Peer`] and the first session [`Link`].
    pub fn finish(self, ack: &[u8]) -> Result<(Peer, Link), ReachError> {
        let peer = Peer { role: Role::Phone, room: self.offer.room, root: self.root };
        let link = peer.finish_hello(&HelloState { n1: self.n1 }, ack)?;
        Ok((peer, link))
    }
}

// ---------------------------------------------------------------- paired peer and links

/// A paired device as the other side knows it. Holds the root key: store it in the Keychain (Mac) or the phone's secure store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub role: Role,
    pub room: [u8; 16],
    root: [u8; 32],
}

#[derive(Serialize, Deserialize)]
struct PeerJson {
    role: String,
    room: String,
    root: String,
}

pub struct HelloState {
    n1: [u8; 16],
}

impl Peer {
    pub fn to_json(&self) -> String {
        serde_json::to_string(&PeerJson { role: self.role.as_str().into(), room: to_hex(&self.room), root: to_hex(&self.root) }).unwrap()
    }

    pub fn from_json(s: &str) -> Result<Peer, ReachError> {
        let j: PeerJson = serde_json::from_str(s).map_err(|_| ReachError::Offer)?;
        let role = match j.role.as_str() {
            "mac" => Role::Mac,
            "phone" => Role::Phone,
            _ => return Err(ReachError::Offer),
        };
        Ok(Peer { role, room: from_hex(&j.room).ok_or(ReachError::Offer)?, root: from_hex(&j.root).ok_or(ReachError::Offer)? })
    }

    /// Phone: the first frame of a new connection.
    pub fn hello(&self) -> (HelloState, Vec<u8>) {
        let n1: [u8; 16] = random();
        let mut f = vec![T_HELLO];
        f.extend_from_slice(&n1);
        (HelloState { n1 }, f)
    }

    fn link(&self, role: Role, n1: &[u8; 16], n2: &[u8; 16]) -> Link {
        let mut salt = [0u8; 32];
        salt[..16].copy_from_slice(n1);
        salt[16..].copy_from_slice(n2);
        let mut okm = [0u8; 64];
        Hkdf::<Sha256>::new(Some(&salt), &self.root).expand(b"robin session v1", &mut okm).expect("64 bytes");
        let p2m: [u8; 32] = okm[..32].try_into().unwrap();
        let m2p: [u8; 32] = okm[32..].try_into().unwrap();
        let (send, recv) = if role == Role::Mac { (m2p, p2m) } else { (p2m, m2p) };
        Link { send: cipher(&send), recv: cipher(&recv), send_ctr: 1, recv_next: 1 }
    }

    /// Mac: answers a phone `Hello` with an `Ack`. The new link replaces any older one.
    pub fn answer_hello(&self, hello: &[u8]) -> Result<(Link, Vec<u8>), ReachError> {
        if hello.len() != 17 || hello[0] != T_HELLO {
            return Err(ReachError::Frame);
        }
        let n1: [u8; 16] = hello[1..].try_into().unwrap();
        let n2: [u8; 16] = random();
        let mac = self.link(Role::Mac, &n1, &n2);
        let mut f = vec![T_ACK];
        f.extend_from_slice(&n1);
        f.extend_from_slice(&n2);
        let sealed = mac.send.encrypt(&nonce(0), chacha20poly1305::aead::Payload { msg: CONFIRM, aad: &f[1..] }).map_err(|_| ReachError::Crypto)?;
        f.extend_from_slice(&sealed);
        Ok((mac, f))
    }

    /// Phone: checks the `Ack` answers our `Hello` and proves the Mac holds the same keys.
    pub fn finish_hello(&self, st: &HelloState, ack: &[u8]) -> Result<Link, ReachError> {
        if ack.len() < 33 || ack[0] != T_ACK {
            return Err(ReachError::Frame);
        }
        if ack[1..17] != st.n1 {
            return Err(ReachError::Replay);
        }
        let n2: [u8; 16] = ack[17..33].try_into().unwrap();
        let link = self.link(Role::Phone, &st.n1, &n2);
        let plain = link.recv.decrypt(&nonce(0), chacha20poly1305::aead::Payload { msg: &ack[33..], aad: &ack[1..33] }).map_err(|_| ReachError::Crypto)?;
        if plain != CONFIRM {
            return Err(ReachError::Crypto);
        }
        Ok(link)
    }
}

/// One connection's session keys and counters.
pub struct Link {
    send: ChaCha20Poly1305,
    recv: ChaCha20Poly1305,
    send_ctr: u64,
    recv_next: u64,
}

impl Link {
    pub fn seal(&mut self, plaintext: &[u8]) -> Vec<u8> {
        let ctr = self.send_ctr;
        self.send_ctr += 1;
        let mut f = vec![T_DATA];
        f.extend_from_slice(&ctr.to_be_bytes());
        let ct = self.send.encrypt(&nonce(ctr), chacha20poly1305::aead::Payload { msg: plaintext, aad: &f[..9] }).expect("encrypt");
        f.extend_from_slice(&ct);
        f
    }

    pub fn open(&mut self, frame: &[u8]) -> Result<Vec<u8>, ReachError> {
        if frame.len() < 9 + 16 || frame[0] != T_DATA {
            return Err(ReachError::Frame);
        }
        let ctr = u64::from_be_bytes(frame[1..9].try_into().unwrap());
        if ctr < self.recv_next {
            return Err(ReachError::Replay);
        }
        let plain = self.recv.decrypt(&nonce(ctr), chacha20poly1305::aead::Payload { msg: &frame[9..], aad: &frame[..9] }).map_err(|_| ReachError::Crypto)?;
        self.recv_next = ctr + 1;
        Ok(plain)
    }

    pub fn seal_msg(&mut self, m: &Msg) -> Vec<u8> {
        self.seal(&serde_json::to_vec(m).expect("msg json"))
    }

    pub fn open_msg(&mut self, frame: &[u8]) -> Result<Msg, ReachError> {
        serde_json::from_slice(&self.open(frame)?).map_err(|_| ReachError::Frame)
    }
}

// ---------------------------------------------------------------- tasks

/// Application messages. They travel sealed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Msg {
    /// Phone to Mac: run this.
    Start { task: String, goal: String },
    /// Mac to phone: step `step` (1-based) is complete. `say` is the short status for the phone to show.
    Step { task: String, step: u32, say: String },
    Done { task: String, steps: u32 },
    Failed { task: String, steps: u32, reason: String },
    /// Phone to Mac: I have seen steps up to `last_step`. Send the rest.
    Resume { task: String, last_step: u32 },
    /// Mac to phone: no such task (the Mac lost its state). The phone should stop waiting.
    Unknown { task: String },
    /// Mac to phone: the task needs someone at the Mac. `why` is `approval`, `question` or `paused`.
    Waiting { task: String, why: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskState {
    Running,
    Done,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct MacRec {
    /// SHA-256 of the goal (hex). The goal text itself is never kept, so the saved state holds no words of it.
    goal_hash: String,
    /// `say` of each completed step. `steps[0]` is step 1.
    steps: Vec<String>,
    state: TaskState,
    /// When it ended (epoch ms), 0 while running or in a file from before this was kept.
    #[serde(default)]
    ended_at: u64,
}

impl MacRec {
    fn end(&mut self, state: TaskState) {
        self.state = state;
        self.ended_at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    }
}

/// Ended tasks kept, so a late resend is still answered. Older ones are dropped.
const KEPT_ENDED: usize = 200;

/// Mac side: the record of each task and its completed steps. Persist it (`to_json`) so a daemon restart resumes at `last_step + 1`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacTasks {
    tasks: HashMap<String, MacRec>,
}

impl MacTasks {
    /// True when the task is new and the caller should run it. False for a task already known: do not run it again,
    /// answer with [`MacTasks::on_resume`] from step 0.
    /// A known id with a different goal is refused (`GoalMismatch`): replaying the old task's result for a new goal would be wrong.
    pub fn start(&mut self, task: &str, goal: &str) -> Result<bool, ReachError> {
        let h = goal_hash(goal);
        if let Some(r) = self.tasks.get(task) {
            return if r.goal_hash == h { Ok(false) } else { Err(ReachError::GoalMismatch) };
        }
        self.prune();
        self.tasks.insert(task.to_string(), MacRec { goal_hash: h, steps: Vec::new(), state: TaskState::Running, ended_at: 0 });
        Ok(true)
    }

    /// Drops the oldest ended tasks beyond [`KEPT_ENDED`]. A running one is never dropped.
    fn prune(&mut self) {
        let mut ended: Vec<(u64, String)> = self.tasks.iter().filter(|(_, r)| r.state != TaskState::Running).map(|(k, r)| (r.ended_at, k.clone())).collect();
        ended.sort();
        for (_, id) in ended.iter().take(ended.len().saturating_sub(KEPT_ENDED)) {
            self.tasks.remove(id);
        }
    }

    /// Tasks still running when the state was saved cannot go on after a restart (the Hands task is gone): they end
    /// as failed with `reason`, so a phone that asks again stops waiting instead of the task running twice.
    pub fn interrupt_running(&mut self, reason: &str) {
        for r in self.tasks.values_mut() {
            if r.state == TaskState::Running {
                r.end(TaskState::Failed(reason.to_string()));
            }
        }
    }

    /// The last completed step. The executor continues at this plus one.
    pub fn last_step(&self, task: &str) -> Option<u32> {
        self.tasks.get(task).map(|r| r.steps.len() as u32)
    }

    pub fn state(&self, task: &str) -> Option<&TaskState> {
        self.tasks.get(task).map(|r| &r.state)
    }

    /// Records the next completed step and returns the message for the phone. The number is assigned here, so no step is recorded twice.
    pub fn step_done(&mut self, task: &str, say: &str) -> Option<Msg> {
        let r = self.tasks.get_mut(task)?;
        if r.state != TaskState::Running {
            return None;
        }
        r.steps.push(say.to_string());
        Some(Msg::Step { task: task.to_string(), step: r.steps.len() as u32, say: say.to_string() })
    }

    pub fn finish(&mut self, task: &str) -> Option<Msg> {
        let r = self.tasks.get_mut(task)?;
        if r.state != TaskState::Running {
            return None;
        }
        r.end(TaskState::Done);
        Some(Msg::Done { task: task.to_string(), steps: r.steps.len() as u32 })
    }

    pub fn fail(&mut self, task: &str, reason: &str) -> Option<Msg> {
        let r = self.tasks.get_mut(task)?;
        if r.state != TaskState::Running {
            return None;
        }
        r.end(TaskState::Failed(reason.to_string()));
        Some(Msg::Failed { task: task.to_string(), steps: r.steps.len() as u32, reason: reason.to_string() })
    }

    /// What the phone missed: steps after `last_seen`, then the outcome if the task has ended. Unknown task: `Unknown`.
    pub fn on_resume(&self, task: &str, last_seen: u32) -> Vec<Msg> {
        let Some(r) = self.tasks.get(task) else { return vec![Msg::Unknown { task: task.to_string() }] };
        let mut out: Vec<Msg> = r
            .steps
            .iter()
            .enumerate()
            .skip(last_seen as usize)
            .map(|(i, say)| Msg::Step { task: task.to_string(), step: i as u32 + 1, say: say.clone() })
            .collect();
        match &r.state {
            TaskState::Running => {}
            TaskState::Done => out.push(Msg::Done { task: task.to_string(), steps: r.steps.len() as u32 }),
            TaskState::Failed(reason) => out.push(Msg::Failed { task: task.to_string(), steps: r.steps.len() as u32, reason: reason.clone() }),
        }
        out
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("tasks json")
    }

    pub fn from_json(s: &str) -> Result<MacTasks, ReachError> {
        serde_json::from_str(s).map_err(|_| ReachError::Frame)
    }
}

/// SHA-256 of a goal, hex: what [`MacTasks`] keeps instead of the goal.
pub fn goal_hash(goal: &str) -> String {
    use sha2::Digest;
    Sha256::digest(goal.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// How a task ended, as the phone knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done(u32),
    Failed(String),
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhoneEvent {
    Progress { task: String, step: u32, say: String },
    Finished { task: String, outcome: Outcome },
    /// The task needs someone at the Mac (`approval`, `question` or `paused`).
    Waiting { task: String, why: String },
}

#[derive(Debug, Clone)]
struct PhoneRec {
    goal: String,
    last_step: u32,
    /// The Mac has shown it knows the task (any answer).
    acked: bool,
    outcome: Option<Outcome>,
}

/// Phone side: tracks each task, drops duplicate steps, asks for what it missed.
#[derive(Debug, Clone, Default)]
pub struct PhoneTasks {
    tasks: HashMap<String, PhoneRec>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PhoneStep {
    pub events: Vec<PhoneEvent>,
    pub replies: Vec<Msg>,
}

impl PhoneTasks {
    pub fn begin(&mut self, task: &str, goal: &str) {
        self.tasks.entry(task.to_string()).or_insert(PhoneRec { goal: goal.to_string(), last_step: 0, acked: false, outcome: None });
    }

    pub fn last_step(&self, task: &str) -> Option<u32> {
        self.tasks.get(task).map(|r| r.last_step)
    }

    pub fn outcome(&self, task: &str) -> Option<&Outcome> {
        self.tasks.get(task).and_then(|r| r.outcome.as_ref())
    }

    /// Messages to send each time a link comes up: `Start` for a task the Mac has not acknowledged, `Resume` for one in progress.
    pub fn on_link(&self) -> Vec<Msg> {
        let mut ids: Vec<&String> = self.tasks.iter().filter(|(_, r)| r.outcome.is_none()).map(|(k, _)| k).collect();
        ids.sort();
        ids.into_iter()
            .map(|id| {
                let r = &self.tasks[id];
                if r.acked {
                    Msg::Resume { task: id.clone(), last_step: r.last_step }
                } else {
                    Msg::Start { task: id.clone(), goal: r.goal.clone() }
                }
            })
            .collect()
    }

    pub fn on_msg(&mut self, m: &Msg) -> PhoneStep {
        let mut out = PhoneStep::default();
        let task = match m {
            Msg::Step { task, .. } | Msg::Done { task, .. } | Msg::Failed { task, .. } | Msg::Unknown { task } | Msg::Waiting { task, .. } => task,
            _ => return out,
        };
        let Some(r) = self.tasks.get_mut(task) else { return out };
        if r.outcome.is_some() {
            return out;
        }
        r.acked = true;
        match m {
            Msg::Step { step, say, .. } => {
                if *step == r.last_step + 1 {
                    r.last_step = *step;
                    out.events.push(PhoneEvent::Progress { task: task.clone(), step: *step, say: say.clone() });
                } else if *step > r.last_step + 1 {
                    out.replies.push(Msg::Resume { task: task.clone(), last_step: r.last_step });
                }
            }
            Msg::Done { steps, .. } | Msg::Failed { steps, .. } => {
                if *steps > r.last_step {
                    // Steps are missing: finish only after they arrive.
                    out.replies.push(Msg::Resume { task: task.clone(), last_step: r.last_step });
                } else {
                    let outcome = match m {
                        Msg::Failed { reason, .. } => Outcome::Failed(reason.clone()),
                        _ => Outcome::Done(*steps),
                    };
                    r.outcome = Some(outcome.clone());
                    out.events.push(PhoneEvent::Finished { task: task.clone(), outcome });
                }
            }
            Msg::Waiting { why, .. } => out.events.push(PhoneEvent::Waiting { task: task.clone(), why: why.clone() }),
            Msg::Unknown { .. } => {
                r.outcome = Some(Outcome::Lost);
                out.events.push(PhoneEvent::Finished { task: task.clone(), outcome: Outcome::Lost });
            }
            _ => {}
        }
        out
    }
}

// ---------------------------------------------------------------- wire

/// Writes one length-prefixed frame (u32 big endian, then the bytes).
pub async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, body: &[u8]) -> std::io::Result<()> {
    if body.len() > MAX_FRAME {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "frame too large"));
    }
    let mut buf = Vec::with_capacity(4 + body.len());
    buf.extend_from_slice(&(body.len() as u32).to_be_bytes());
    buf.extend_from_slice(body);
    w.write_all(&buf).await?;
    w.flush().await
}

pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await?;
    let n = u32::from_be_bytes(len) as usize;
    if n > MAX_FRAME {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut body = vec![0u8; n];
    r.read_exact(&mut body).await?;
    Ok(body)
}

/// First frame a peer sends the relay: `RJ1`, a role byte and the 16-byte room id.
pub fn join_frame(role: Role, room: &[u8; 16]) -> Vec<u8> {
    let mut f = b"RJ1".to_vec();
    f.push(if role == Role::Mac { b'm' } else { b'p' });
    f.extend_from_slice(room);
    f
}

pub fn parse_join(f: &[u8]) -> Option<(Role, [u8; 16])> {
    if f.len() != 20 || &f[..3] != b"RJ1" {
        return None;
    }
    let role = match f[3] {
        b'm' => Role::Mac,
        b'p' => Role::Phone,
        _ => return None,
    };
    Some((role, f[4..].try_into().ok()?))
}

/// What a peer receives from the relay: a frame from the other peer, or a notice from the relay itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wire {
    Data(Vec<u8>),
    PeerJoined,
    PeerLeft,
    /// The relay's answer to a ping (an empty frame from this peer).
    Pong,
}

pub const W_DATA: u8 = 0;
pub const W_JOINED: u8 = 1;
pub const W_LEFT: u8 = 2;
pub const W_PONG: u8 = 3;

pub fn parse_wire(mut f: Vec<u8>) -> Option<Wire> {
    match *f.first()? {
        W_DATA => {
            f.remove(0);
            Some(Wire::Data(f))
        }
        W_JOINED => Some(Wire::PeerJoined),
        W_LEFT => Some(Wire::PeerLeft),
        W_PONG => Some(Wire::Pong),
        _ => None,
    }
}

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_phone_tasks_are_dropped_but_never_a_running_one() {
        let mut m = MacTasks::default();
        m.start("running", "g").unwrap();
        for i in 0..KEPT_ENDED + 5 {
            let id = format!("t{i:04}");
            m.start(&id, "g").unwrap();
            m.finish(&id);
        }
        m.start("next", "g").unwrap();
        assert!(m.state("running").is_some(), "a running task stays");
        assert!(m.state("t0000").is_none() && m.state("t0004").is_none());
        assert!(m.state("t0005").is_some() && m.state(&format!("t{:04}", KEPT_ENDED + 4)).is_some());
        // a file written before ends were timed still loads
        let old = r#"{"tasks":{"a":{"goal_hash":"x","steps":[],"state":"Done"}}}"#;
        assert_eq!(MacTasks::from_json(old).unwrap().state("a"), Some(&TaskState::Done));
    }

    fn paired() -> (Peer, Link, Peer, Link) {
        let mut mac = MacPairing::new("127.0.0.1:7878");
        let offer = PairingOffer::parse(&mac.offer().to_qr()).unwrap();
        let (ph, frame) = PhonePairing::start(&offer).unwrap();
        let (mac_peer, mac_link, ack) = mac.accept(&frame).unwrap();
        let (phone_peer, phone_link) = ph.finish(&ack).unwrap();
        (mac_peer, mac_link, phone_peer, phone_link)
    }

    #[test]
    fn a_qr_with_a_pinned_tls_relay_survives_a_standard_url_parser() {
        let relay = format!("tls://relay.example.com:7878#sha256={}", "ab".repeat(32));
        let o = MacPairing::new(&relay).offer().clone();
        let qr = o.to_qr();
        // A URL parser (and a browser) drops everything after '#'. Nothing of the offer may be there.
        let (before_fragment, fragment) = (qr.split('#').next().unwrap(), qr.split_once('#').map(|x| x.1));
        assert_eq!(fragment, None, "{qr}");
        assert_eq!(PairingOffer::parse(before_fragment).unwrap(), o);
        assert_eq!(PairingOffer::parse(before_fragment).unwrap().relay, relay);
        // an older QR with the relay unescaped still parses
        let old = format!("robin://pair?v=1&relay={relay}&room={}&pk={}&t={}", to_hex(&o.room), to_hex(&o.mac_pk), to_hex(&o.token));
        assert_eq!(PairingOffer::parse(&old).unwrap(), o);
    }

    #[test]
    fn qr_round_trip_and_rejects_garbage() {
        let m = MacPairing::new("relay.example:443");
        let o = m.offer().clone();
        assert_eq!(PairingOffer::parse(&o.to_qr()).unwrap(), o);
        for bad in ["", "http://x", "robin://pair?v=2&relay=a&room=00&pk=00&t=00", "robin://pair?v=1&relay=a", &o.to_qr().replace("pk=", "pk=zz")] {
            assert_eq!(PairingOffer::parse(bad), Err(ReachError::Offer), "{bad}");
        }
    }

    #[test]
    fn pairing_gives_both_sides_working_links() {
        let (_, mut mac, _, mut phone) = paired();
        let f = phone.seal(b"hello mac");
        assert_eq!(mac.open(&f).unwrap(), b"hello mac");
        let g = mac.seal(b"hello phone");
        assert_eq!(phone.open(&g).unwrap(), b"hello phone");
    }

    #[test]
    fn frames_hide_plaintext_and_reject_tampering_and_replay() {
        let (_, mut mac, _, mut phone) = paired();
        let f = phone.seal(b"top secret goal");
        assert!(!f.windows(6).any(|w| w == b"secret"));
        let mut bad = f.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert_eq!(mac.open(&bad), Err(ReachError::Crypto));
        let mut bad_ctr = f.clone();
        bad_ctr[8] ^= 4; // counter is authenticated as AAD and as nonce
        assert_eq!(mac.open(&bad_ctr), Err(ReachError::Crypto));
        assert!(mac.open(&f).is_ok());
        assert_eq!(mac.open(&f), Err(ReachError::Replay));
        let f2 = phone.seal(b"two");
        let f3 = phone.seal(b"three");
        assert!(mac.open(&f3).is_ok());
        assert_eq!(mac.open(&f2), Err(ReachError::Replay), "older counter after a newer one");
        // A frame sent by the Mac is not valid back at the Mac (directional keys).
        let own = mac.seal(b"x");
        assert!(mac.open(&own).is_err());
    }

    #[test]
    fn the_offer_works_once_and_a_wrong_token_fails() {
        let mut mac = MacPairing::new("r:1");
        let offer = mac.offer().clone();
        let (ph, frame) = PhonePairing::start(&offer).unwrap();
        // A phone that did not scan the QR does not know the token.
        let mut forged = offer.clone();
        forged.token = [9u8; 16];
        let (_, bad_frame) = PhonePairing::start(&forged).unwrap();
        assert_eq!(mac.accept(&bad_frame).err(), Some(ReachError::Crypto));
        assert!(!mac.is_used(), "a failed attempt does not burn the offer");
        let (_, _, ack) = mac.accept(&frame).unwrap();
        assert!(ph.finish(&ack).is_ok());
        assert!(mac.is_used());
        let (_, again) = PhonePairing::start(&offer).unwrap();
        assert_eq!(mac.accept(&again).err(), Some(ReachError::Used));
    }

    #[test]
    fn an_impostor_mac_cannot_complete_pairing() {
        let mac = MacPairing::new("r:1");
        let offer = mac.offer().clone();
        let (ph, _) = PhonePairing::start(&offer).unwrap();
        // Someone who relays frames but does not hold the Mac's key makes their own ack.
        let fake = Peer { role: Role::Mac, room: offer.room, root: [1u8; 32] };
        let (_, ack) = fake.answer_hello(&{
            let mut h = vec![T_HELLO];
            h.extend_from_slice(&ph.n1);
            h
        })
        .unwrap();
        assert_eq!(ph.finish(&ack).err(), Some(ReachError::Crypto));
    }

    #[test]
    fn reconnect_derives_fresh_keys_and_old_frames_die() {
        let (mac_peer, mut mac1, phone_peer, mut phone1) = paired();
        let old = phone1.seal(b"before");
        let (st, hello) = phone_peer.hello();
        let (mut mac2, ack) = mac_peer.answer_hello(&hello).unwrap();
        let mut phone2 = phone_peer.finish_hello(&st, &ack).unwrap();
        let f = phone2.seal(b"after");
        assert_eq!(mac2.open(&f).unwrap(), b"after");
        assert!(mac2.open(&old).is_err(), "frames of an earlier link do not open on the new one");
        assert!(mac1.open(&old).is_ok());
        // An Ack for a different Hello is refused.
        let (st2, _) = phone_peer.hello();
        assert_eq!(phone_peer.finish_hello(&st2, &ack).err(), Some(ReachError::Replay));
        // Counters restart at 1 on each link but the keys differ, so the same counter gives different ciphertext.
        assert_ne!(&phone1.seal(b"x")[9..], &phone2.seal(b"x")[9..]);
    }

    #[test]
    fn peer_state_survives_a_restart() {
        let (mac_peer, _, phone_peer, _) = paired();
        let m2 = Peer::from_json(&mac_peer.to_json()).unwrap();
        let p2 = Peer::from_json(&phone_peer.to_json()).unwrap();
        assert_eq!(m2, mac_peer);
        let (st, hello) = p2.hello();
        let (mut ml, ack) = m2.answer_hello(&hello).unwrap();
        let mut pl = p2.finish_hello(&st, &ack).unwrap();
        assert_eq!(ml.open(&pl.seal(b"ok")).unwrap(), b"ok");
        assert!(Peer::from_json("{}").is_err());
    }

    #[test]
    fn messages_round_trip_sealed() {
        let (_, mut mac, _, mut phone) = paired();
        let m = Msg::Start { task: "t1".into(), goal: "send the report".into() };
        let f = phone.seal_msg(&m);
        assert_eq!(mac.open_msg(&f).unwrap(), m);
        let junk = phone.seal(b"not json");
        assert_eq!(mac.open_msg(&junk), Err(ReachError::Frame));
    }

    #[test]
    fn mac_assigns_step_numbers_and_replays_what_the_phone_missed() {
        let mut t = MacTasks::default();
        assert_eq!(t.start("a", "goal"), Ok(true));
        assert_eq!(t.start("a", "goal"), Ok(false), "a duplicate Start must not run the task twice");
        assert_eq!(t.start("a", "another goal"), Err(ReachError::GoalMismatch), "same id, different goal: refused, not replayed");
        assert!(!t.to_json().contains("another"), "only a hash of the goal is kept");
        assert!(t.to_json().contains(&goal_hash("goal")));
        for i in 1..=4 {
            let Msg::Step { step, .. } = t.step_done("a", &format!("s{i}")).unwrap() else { panic!() };
            assert_eq!(step, i);
        }
        assert_eq!(t.last_step("a"), Some(4));
        let r = t.on_resume("a", 2);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0], Msg::Step { task: "a".into(), step: 3, say: "s3".into() });
        t.finish("a").unwrap();
        assert!(t.step_done("a", "late").is_none(), "no steps after the end");
        assert!(t.finish("a").is_none());
        let r = t.on_resume("a", 4);
        assert_eq!(r, vec![Msg::Done { task: "a".into(), steps: 4 }]);
        assert_eq!(t.on_resume("zzz", 0), vec![Msg::Unknown { task: "zzz".into() }]);
    }

    #[test]
    fn mac_state_survives_a_daemon_restart_and_resumes_after_the_last_step() {
        let mut t = MacTasks::default();
        t.start("a", "g").unwrap();
        t.step_done("a", "one");
        t.step_done("a", "two");
        let mut t2 = MacTasks::from_json(&t.to_json()).unwrap();
        assert_eq!(t2.last_step("a"), Some(2), "the executor continues at step 3");
        assert_eq!(t2.start("a", "g"), Ok(false));
        let Msg::Step { step, .. } = t2.step_done("a", "three").unwrap() else { panic!() };
        assert_eq!(step, 3);
    }

    #[test]
    fn phone_drops_duplicates_and_asks_for_gaps() {
        let mut p = PhoneTasks::default();
        p.begin("a", "goal");
        assert_eq!(p.on_link(), vec![Msg::Start { task: "a".into(), goal: "goal".into() }]);
        let step = |n| Msg::Step { task: "a".into(), step: n, say: format!("s{n}") };
        assert_eq!(p.on_msg(&step(1)).events.len(), 1);
        assert_eq!(p.on_link(), vec![Msg::Resume { task: "a".into(), last_step: 1 }], "after an answer it resumes instead of restarting");
        assert!(p.on_msg(&step(1)).events.is_empty(), "duplicate");
        let gap = p.on_msg(&step(3));
        assert!(gap.events.is_empty());
        assert_eq!(gap.replies, vec![Msg::Resume { task: "a".into(), last_step: 1 }]);
        assert_eq!(p.on_msg(&step(2)).events.len(), 1);
        // Done before step 3 arrived: not finished yet, asks again.
        let early = p.on_msg(&Msg::Done { task: "a".into(), steps: 3 });
        assert!(early.events.is_empty());
        assert_eq!(early.replies.len(), 1);
        assert_eq!(p.on_msg(&step(3)).events.len(), 1);
        let fin = p.on_msg(&Msg::Done { task: "a".into(), steps: 3 });
        assert_eq!(fin.events, vec![PhoneEvent::Finished { task: "a".into(), outcome: Outcome::Done(3) }]);
        assert!(p.on_msg(&Msg::Done { task: "a".into(), steps: 3 }).events.is_empty(), "one finish only");
        assert!(p.on_link().is_empty());
        assert_eq!(p.outcome("a"), Some(&Outcome::Done(3)));
        // A task nobody asked for is ignored.
        assert_eq!(p.on_msg(&Msg::Done { task: "zzz".into(), steps: 0 }), PhoneStep::default());
    }

    #[test]
    fn unknown_task_ends_as_lost() {
        let mut p = PhoneTasks::default();
        p.begin("a", "g");
        let r = p.on_msg(&Msg::Unknown { task: "a".into() });
        assert_eq!(r.events, vec![PhoneEvent::Finished { task: "a".into(), outcome: Outcome::Lost }]);
    }

    #[tokio::test]
    async fn frames_over_a_pipe() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        write_frame(&mut a, b"abc").await.unwrap();
        write_frame(&mut a, b"").await.unwrap();
        assert_eq!(read_frame(&mut b).await.unwrap(), b"abc");
        assert_eq!(read_frame(&mut b).await.unwrap(), b"");
        assert!(write_frame(&mut a, &vec![0u8; MAX_FRAME + 1]).await.is_err());
        a.write_all(&((MAX_FRAME as u32 + 1).to_be_bytes())).await.unwrap();
        assert!(read_frame(&mut b).await.is_err());
    }

    #[test]
    fn join_and_wire_parsing() {
        let room = [7u8; 16];
        assert_eq!(parse_join(&join_frame(Role::Phone, &room)), Some((Role::Phone, room)));
        assert_eq!(parse_join(b"RJ1x"), None);
        assert_eq!(parse_wire(vec![W_DATA, 1, 2]), Some(Wire::Data(vec![1, 2])));
        assert_eq!(parse_wire(vec![W_JOINED]), Some(Wire::PeerJoined));
        assert_eq!(parse_wire(vec![9]), None);
        assert_eq!(parse_wire(vec![]), None);
    }
}
