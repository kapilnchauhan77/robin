//! The connection made at the wake word (PLAN.md section 5, row 34): through the public wake of a `Pool` to the first
//! request of a conversation, against local servers that count connections, handshakes and bytes.

use super::*;
use crate::brain::{Ais, Brain, Pool, Step};
use crate::http::fake::trusted;
use crate::settings::parse;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;
use tokio::task::LocalSet;

const KEY: &str = "sk-warm-test-5d21";

/// What a connection of the server does, by order of arrival (the last one repeats).
#[derive(Clone, Copy)]
enum Plan {
    Serve,
    /// Ends the connection once the handshake is done.
    CloseAtOnce,
    /// Sends a byte before any request.
    SpeakFirst,
    /// Waits this long before the handshake.
    Stall(Duration),
}

/// A provider on this Mac that counts what reaches it.
struct Probe {
    port: u16,
    accepts: Arc<AtomicUsize>,
    shaken: Arc<AtomicUsize>,
    /// Bytes read after the handshake.
    bytes: Arc<AtomicUsize>,
    /// Connections that ended before a whole request.
    ended: Arc<AtomicUsize>,
    heads: Arc<Mutex<Vec<(usize, String)>>>,
}

fn answer() -> Vec<u8> {
    let events = [
        ("message_start", r#"{"type":"message_start","message":{"usage":{"input_tokens":1,"output_tokens":1}}}"#),
        ("content_block_delta", r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}}"#),
        ("message_delta", r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":1}}"#),
        ("message_stop", r#"{"type":"message_stop"}"#),
    ];
    let body: String = events.iter().map(|(e, d)| format!("event: {e}\ndata: {d}\n\n")).collect();
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).into_bytes()
}

impl Probe {
    fn start(tls: bool, plans: Vec<Plan>) -> Probe {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let p = Probe {
            port: listener.local_addr().unwrap().port(),
            accepts: Arc::default(),
            shaken: Arc::default(),
            bytes: Arc::default(),
            ended: Arc::default(),
            heads: Arc::default(),
        };
        let (accepts, shaken, bytes, ended, heads) = (p.accepts.clone(), p.shaken.clone(), p.bytes.clone(), p.ended.clone(), p.heads.clone());
        let config = tls.then(|| {
            let (cert, key) = trusted();
            let key = rustls::pki_types::PrivateKeyDer::try_from(key.clone()).unwrap();
            Arc::new(
                rustls::ServerConfig::builder_with_provider(crate::reach::transport::provider())
                    .with_safe_default_protocol_versions()
                    .unwrap()
                    .with_no_client_auth()
                    .with_single_cert(vec![cert.clone()], key)
                    .unwrap(),
            )
        });
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut tcp) = conn else { continue };
                let n = accepts.fetch_add(1, SeqCst);
                let plan = plans[n.min(plans.len() - 1)];
                let (shaken, bytes, ended, heads, config) = (shaken.clone(), bytes.clone(), ended.clone(), heads.clone(), config.clone());
                std::thread::spawn(move || {
                    let _ = tcp.set_nodelay(true);
                    let mut sc = config.map(|c| rustls::ServerConnection::new(c).unwrap());
                    if let Plan::Stall(d) = plan {
                        std::thread::sleep(d);
                    }
                    if let Some(sc) = sc.as_mut() {
                        while sc.is_handshaking() {
                            if sc.complete_io(&mut tcp).is_err() {
                                ended.fetch_add(1, SeqCst);
                                return;
                            }
                        }
                    }
                    shaken.fetch_add(1, SeqCst);
                    let mut conn: Box<dyn ReadWrite> = match sc {
                        Some(sc) => Box::new(rustls::StreamOwned::new(sc, tcp)),
                        None => Box::new(tcp),
                    };
                    match plan {
                        Plan::CloseAtOnce => {
                            ended.fetch_add(1, SeqCst);
                            return;
                        }
                        Plan::SpeakFirst => {
                            let _ = conn.write_all(b"X").and_then(|_| conn.flush());
                        }
                        _ => {}
                    }
                    let (mut buf, mut chunk) = (Vec::new(), [0u8; 4096]);
                    loop {
                        match conn.read(&mut chunk) {
                            Ok(0) | Err(_) => {
                                ended.fetch_add(1, SeqCst);
                                return;
                            }
                            Ok(k) => {
                                bytes.fetch_add(k, SeqCst);
                                buf.extend_from_slice(&chunk[..k]);
                            }
                        }
                        let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4) else { continue };
                        let head = String::from_utf8_lossy(&buf[..end]).into_owned();
                        let want = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                        if buf.len() >= end + want {
                            heads.lock().unwrap().push((n, head));
                            let _ = conn.write_all(&answer()).and_then(|_| conn.flush());
                            return;
                        }
                    }
                });
            }
        });
        p
    }

    fn count(c: &Arc<AtomicUsize>) -> usize {
        c.load(SeqCst)
    }

    fn accepts(&self) -> usize {
        Probe::count(&self.accepts)
    }

    fn requests(&self) -> usize {
        self.heads.lock().unwrap().len()
    }

    fn account(&self, id: &str, tls: bool) -> String {
        format!("{id} {}", self.canonical(tls))
    }

    fn canonical(&self, tls: bool) -> String {
        if tls { format!("https://localhost:{}", self.port) } else { format!("http://127.0.0.1:{}", self.port) }
    }
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

#[derive(Default)]
struct Keys(Mutex<HashMap<String, String>>);

impl KeyStore for Keys {
    fn read(&self, account: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().get(account).cloned())
    }
}

struct World {
    hub: ProviderHub,
    keys: Arc<Keys>,
}

/// A hub that asks `id` at `probe`. Retries are off: a request that lands on a bad connection fails where it can be seen.
fn world(id: &str, probe: &Probe, tls: bool) -> World {
    world_at(id, &probe.canonical(tls))
}

fn world_at(id: &str, url: &str) -> World {
    let keys = Arc::new(Keys::default());
    let hub = ProviderHub::new(keys.clone());
    hub.set(&parse(&json!({"providers": {id: {"base_url": url}}}).to_string(), &|_| None).unwrap());
    hub.tune(
        Limits { head: Duration::from_millis(900), idle: Duration::from_millis(900), connect: Duration::from_secs(2), body: 1 << 20 },
        Retry { waits: [Duration::from_millis(1); 2], budget: Duration::ZERO, after_max: Duration::ZERO },
    );
    World { hub, keys }
}

impl World {
    fn approve(&self, id: &str, probe: &Probe, tls: bool) {
        self.keys.0.lock().unwrap().insert(probe.account(id, tls), if tls { KEY.into() } else { NO_KEY.into() });
    }

    fn brain(&self, id: &'static str) -> Brain {
        let ais = Ais::default();
        ais.add(Rc::new(HttpBackend::new(self.hub.clone(), providers::table(id).unwrap())));
        ais.brain(vec![Step::new(id, "m", "")])
    }

    fn warm_slots(&self) -> usize {
        self.hub.0.warm.borrow().len()
    }
}

/// One question to the first model of `brain`, as the conversation of a turn asks it.
async fn ask(brain: &Brain) -> Result<String, String> {
    brain.open("m", "system", "low", None).await?.turn(json!([{"type": "text", "text": "hi"}]), |_| {}).await
}

async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..600 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("never: {what}");
}

/// A pause long enough for a wrongly made connection to show up.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(150)).await;
}

/// The clock moves on without the test waiting for it.
async fn later(d: Duration) {
    tokio::time::pause();
    tokio::time::advance(d).await;
    tokio::time::resume();
}

fn local<F: std::future::Future>(f: F) -> impl std::future::Future<Output = F::Output> {
    async move { LocalSet::new().run_until(f).await }
}

#[tokio::test]
async fn the_first_request_after_the_wake_word_uses_the_connection_made_at_the_wake_word() {
    local(async {
        let probe = Probe::start(true, vec![Plan::Serve]);
        let w = world("custom", &probe, true);
        w.approve("custom", &probe, true);
        let brain = w.brain("custom");
        let pool = Pool::with_brain(brain.clone(), "m", "system", 0, 0.0);

        pool.wake(1.0);
        until("the handshake", || Probe::count(&probe.shaken) == 1).await;
        settle().await;
        // Nothing was written: no request, no byte, so no key, no prompt.
        assert_eq!((probe.requests(), Probe::count(&probe.bytes), probe.accepts()), (0, 0, 1));

        assert_eq!(ask(&brain).await.as_deref(), Ok("ok"));
        // The request went over the same connection, with no second handshake.
        assert_eq!((probe.accepts(), Probe::count(&probe.shaken), probe.requests()), (1, 1, 1));
        let (n, head) = probe.heads.lock().unwrap()[0].clone();
        assert!(n == 0 && head.contains(&format!("x-api-key: {KEY}\r\n")), "the key is in the request only");
        assert_eq!(w.warm_slots(), 0, "the connection was taken");
    })
    .await;
}

#[tokio::test]
async fn nothing_connects_without_a_wake_word() {
    local(async {
        let probe = Probe::start(false, vec![Plan::Serve]);
        let w = world("custom", &probe, false);
        w.approve("custom", &probe, false);
        let brain = w.brain("custom");
        // What the app and a conversation do before a question: read the items, send settings, list, open.
        w.hub.refresh(None).await;
        w.hub.set(&parse(&json!({"providers": {"custom": {"base_url": probe.canonical(false)}}}).to_string(), &|_| None).unwrap());
        let _ = w.hub.states();
        let conv = brain.open("m", "system", "low", Some("warm")).await.unwrap();
        let pool = Pool::with_brain(brain.clone(), "m", "system", 2, 0.0);
        pool.fill();
        settle().await;
        assert_eq!(probe.accepts(), 0, "opening is lazy, and filling spares sends nothing");
        drop(conv);
    })
    .await;
}

#[tokio::test]
async fn a_wake_word_makes_no_connection_the_next_request_would_not_be_allowed() {
    local(async {
        let probe = Probe::start(false, vec![Plan::Serve]);
        let w = world("custom", &probe, false);
        let brain = w.brain("custom");
        let pool = Pool::with_brain(brain, "m", "system", 0, 0.0);
        // No Keychain item: no consent for this address.
        pool.wake(1.0);
        settle().await;
        assert_eq!((probe.accepts(), w.warm_slots()), (0, 0));
        // Consent for another address is none for this one.
        let other = Probe::start(false, vec![Plan::Serve]);
        w.approve("custom", &other, false);
        pool.wake(2.0);
        settle().await;
        assert_eq!((probe.accepts(), other.accepts(), w.warm_slots()), (0, 0, 0));
        // A machine of the user's network needs its own consent, and a name that resolves elsewhere is refused before dialing.
        let lan = world("custom", &probe, false);
        lan.hub.set(&parse(&json!({"providers": {"custom": {"base_url": "http://192.168.1.50:9"}}}).to_string(), &|_| None).unwrap());
        lan.keys.0.lock().unwrap().insert("custom http://192.168.1.50:9".into(), NO_KEY.into());
        lan.hub.warm(providers::table("custom").unwrap());
        settle().await;
        assert_eq!(lan.warm_slots(), 0, "no consent for the network: nothing dialed, nothing kept");
    })
    .await;
}

#[tokio::test]
async fn one_connection_for_any_number_of_wake_words_and_pools() {
    local(async {
        let probe = Probe::start(false, vec![Plan::Serve]);
        let w = world("custom", &probe, false);
        w.approve("custom", &probe, false);
        let brain = w.brain("custom");
        let pools: Vec<Pool> = (0..3).map(|_| Pool::with_brain(brain.clone(), "m", "system", 0, 0.0)).collect();
        for t in 1..=3 {
            pools.iter().for_each(|p| p.wake(t as f64));
        }
        until("a connection", || probe.accepts() >= 1).await;
        settle().await;
        assert_eq!(probe.accepts(), 1, "concurrent wakes share one dial");
        // A wake word after the request used it asks for no other one for 20 seconds.
        assert_eq!(ask(&brain).await.as_deref(), Ok("ok"));
        assert_eq!(probe.accepts(), 1);
        pools[0].wake(9.0);
        settle().await;
        assert_eq!(probe.accepts(), 1, "at most once in 20 seconds");
        later(Duration::from_secs(21)).await;
        pools[0].wake(40.0);
        until("the next dial", || probe.accepts() == 2).await;
        settle().await;
        assert_eq!((probe.accepts(), probe.requests()), (2, 1));
    })
    .await;
}

#[tokio::test]
async fn a_connection_nobody_used_is_closed_when_it_is_old() {
    local(async {
        let probe = Probe::start(true, vec![Plan::Serve]);
        let w = world("custom", &probe, true);
        w.approve("custom", &probe, true);
        let brain = w.brain("custom");
        Pool::with_brain(brain.clone(), "m", "system", 0, 0.0).wake(1.0);
        until("the handshake", || Probe::count(&probe.shaken) == 1).await;
        later(http::PRECONNECT_LIFE + Duration::from_secs(1)).await;
        until("it was closed", || Probe::count(&probe.ended) == 1 && w.warm_slots() == 0).await;
        // The request dials as it always did.
        assert_eq!(ask(&brain).await.as_deref(), Ok("ok"));
        assert_eq!((probe.accepts(), Probe::count(&probe.shaken), probe.requests()), (2, 2, 1));
    })
    .await;
}

#[tokio::test]
async fn a_changed_address_or_lost_consent_closes_the_connection_and_the_request_goes_nowhere_else() {
    local(async {
        let (old, new) = (Probe::start(false, vec![Plan::Serve]), Probe::start(false, vec![Plan::Serve]));
        let w = world("custom", &old, false);
        w.approve("custom", &old, false);
        let brain = w.brain("custom");
        let id = providers::table("custom").unwrap();

        // The address changes.
        w.hub.warm(id);
        until("old connection", || Probe::count(&old.shaken) == 1).await;
        w.hub.set(&parse(&json!({"providers": {"custom": {"base_url": new.canonical(false)}}}).to_string(), &|_| None).unwrap());
        until("old closed", || Probe::count(&old.ended) == 1).await;
        assert_eq!(ask(&brain).await, Err("custom_not_approved".into()), "no consent for the new address");
        w.approve("custom", &new, false);
        assert_eq!(ask(&brain).await.as_deref(), Ok("ok"));
        assert_eq!((old.requests(), new.requests(), new.accepts()), (0, 1, 1));

        // The consent is taken away, and the app says so.
        later(Duration::from_secs(21)).await;
        w.hub.warm(id);
        until("new connection", || new.accepts() == 2).await;
        w.keys.0.lock().unwrap().clear();
        w.hub.forget("custom");
        until("new closed", || Probe::count(&new.ended) == 1).await;
        assert_eq!(ask(&brain).await, Err("custom_not_approved".into()));
        assert_eq!((new.requests(), w.warm_slots()), (1, 0));
    })
    .await;
}

#[tokio::test]
async fn a_dead_connection_or_one_that_spoke_first_is_not_used() {
    for first in [Plan::CloseAtOnce, Plan::SpeakFirst] {
        local(async {
            let probe = Probe::start(true, vec![first, Plan::Serve]);
            let w = world("custom", &probe, true);
            w.approve("custom", &probe, true);
            let brain = w.brain("custom");
            Pool::with_brain(brain.clone(), "m", "system", 0, 0.0).wake(1.0);
            until("the handshake", || Probe::count(&probe.shaken) == 1).await;
            // The bytes or the end of the connection have reached the client.
            settle().await;
            assert_eq!(ask(&brain).await.as_deref(), Ok("ok"), "with no retry, so the request cannot have gone over the bad one");
            assert_eq!((probe.accepts(), probe.requests()), (2, 1));
            assert_eq!(probe.heads.lock().unwrap()[0].0, 1);
        })
        .await;
    }
}

#[tokio::test]
async fn a_request_does_not_wait_for_a_connection_still_being_made() {
    local(async {
        let probe = Probe::start(true, vec![Plan::Stall(Duration::from_secs(5)), Plan::Serve]);
        let w = world("custom", &probe, true);
        w.approve("custom", &probe, true);
        let brain = w.brain("custom");
        Pool::with_brain(brain.clone(), "m", "system", 0, 0.0).wake(1.0);
        until("the dial", || probe.accepts() == 1).await;
        let t0 = std::time::Instant::now();
        assert_eq!(ask(&brain).await.as_deref(), Ok("ok"));
        assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
        assert_eq!((probe.accepts(), w.warm_slots()), (2, 0), "the one being made was stopped");
    })
    .await;
}

#[tokio::test]
async fn removing_a_fallback_closes_its_wake_connection_without_a_request() {
    local(async {
        let probe = Probe::start(false, vec![Plan::Serve]);
        let w = world("custom", &probe, false);
        let url = probe.canonical(false);
        let settings = json!({"providers": {"custom-openai": {"base_url": url}, "custom": {"base_url": url}}});
        w.hub.set(&parse(&settings.to_string(), &|_| None).unwrap());
        // Only the fallback has consent. Opening a conversation picks it without sending a question.
        w.approve("custom", &probe, false);
        let ais = Ais::default();
        for id in ["custom-openai", "custom"] {
            ais.add(Rc::new(HttpBackend::new(w.hub.clone(), providers::table(id).unwrap())));
        }
        let first = Step::new("custom-openai", "m", "");
        let brain = ais.brain(vec![first.clone(), Step::new("custom", "m", "")]);
        let pool = Pool::with_brain(brain.clone(), "m", "system", 0, 0.0);
        let session = brain.open("m", "system", "low", None).await.unwrap();
        assert_eq!(session.backend(), "custom");
        pool.wake(1.0);
        until("the fallback connection", || probe.accepts() == 1).await;
        pool.set_chain(vec![first], 2.0);
        assert_eq!(w.warm_slots(), 0, "a removed fallback must lose its connection");
        until("the fallback closed", || Probe::count(&probe.ended) == 1).await;
        assert_eq!((probe.accepts(), probe.requests(), Probe::count(&probe.bytes)), (1, 0, 0));
    })
    .await;
}

#[tokio::test]
async fn a_connection_made_for_one_provider_is_not_given_to_another() {
    local(async {
        let probe = Probe::start(false, vec![Plan::Serve]);
        let w = world("custom", &probe, false);
        w.hub.set(&parse(&json!({"providers": {"custom": {"base_url": probe.canonical(false)}, "custom-openai": {"base_url": probe.canonical(false)}}}).to_string(), &|_| None).unwrap());
        w.approve("custom", &probe, false);
        w.approve("custom-openai", &probe, false);
        let (a, b) = (providers::table("custom").unwrap(), providers::table("custom-openai").unwrap());
        w.hub.warm(a);
        w.hub.warm(b);
        until("two connections", || probe.accepts() == 2).await;
        let brain = w.brain("custom-openai");
        let _ = ask(&brain).await;
        assert_eq!(w.hub.0.warm.borrow().keys().copied().collect::<Vec<_>>(), ["custom"], "the other provider's connection stays its own");
        assert_eq!(probe.heads.lock().unwrap().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_failed_attempt_leaves_nothing_and_costs_the_request_nothing() {
    local(async {
        // A port nothing listens on.
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{free}");
        let w = world_at("custom", &url);
        w.keys.0.lock().unwrap().insert(format!("custom {url}"), NO_KEY.into());
        w.hub.warm(providers::table("custom").unwrap());
        settle().await;
        assert_eq!(w.warm_slots(), 0);
        assert!(w.hub.0.faults.borrow().is_empty(), "a speculative attempt is not a failed request");
        assert_eq!(ask(&w.brain("custom")).await, Err("custom_not_running".into()), "the request's own error, from its own attempt");
    })
    .await;
}

#[tokio::test]
async fn direct_calls_and_an_aged_or_foreign_connection_dial_for_themselves() {
    local(async {
        let probe = Probe::start(false, vec![Plan::Serve]);
        let origin = Origin::parse(&probe.canonical(false)).unwrap();
        let limits = Limits::default();
        let req = Request { path: "/v1/messages", accept: "text/event-stream", body: Some(b"{}"), headers: &[], auth: vec![] };
        // `send` as before: one connection, one request.
        http::send(&origin, &req, &limits).await.unwrap();
        assert_eq!((probe.accepts(), probe.requests()), (1, 1));
        // A connection made for another origin is closed and the request dials its own.
        let other = Probe::start(false, vec![Plan::Serve]);
        let foreign = http::preconnect(&Origin::parse(&other.canonical(false)).unwrap(), false, false, &limits).await.unwrap();
        http::send_on(&origin, &req, &limits, Some(foreign)).await.unwrap();
        until("it was closed", || Probe::count(&other.ended) == 1).await;
        assert_eq!((probe.accepts(), probe.requests(), other.requests()), (2, 2, 0));
        // One that waited past its life is not used.
        let aged = http::preconnect(&origin, false, false, &limits).await.unwrap();
        later(http::PRECONNECT_LIFE + Duration::from_secs(1)).await;
        http::send_on(&origin, &req, &limits, Some(aged)).await.unwrap();
        assert_eq!((probe.accepts(), probe.requests()), (4, 3));
        assert_eq!(probe.heads.lock().unwrap().last().unwrap().0, 3, "on a connection of its own, not the aged one");
    })
    .await;
}
