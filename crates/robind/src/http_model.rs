//! Models over HTTP (docs/BRAINS.md, "Providers"): the three wires of the table in `providers.rs`, one [`ProviderHub`] that holds
//! what robind knows of the user's keys and consent, and a [`Backend`] for each provider.
//!
//! A provider is asked only for an address the user allowed. The Keychain item of `<id> <address>` is that consent
//! (and holds the key, when there is one). A new address has no item, so the old key and the old consent do not go
//! with it. Nothing is sent when a provider is set up: a conversation that opens makes no request. A request holds the
//! screen, the key goes only in its header, and neither is ever logged: the log holds the provider id, a status and a
//! code.

use crate::brain::{Backend, Conversation, LocalFut, Tokens, TurnEv};
use crate::http::{self, Auth, Fail, Limits, Lines, Origin, Request, Secret, Sse};
use crate::providers::{self, KeyHeader, Row, Wire, CONTEXT_UNKNOWN, OLLAMA_CONTEXT, TABLE};
use crate::settings::{Images, Provider, ProviderCode, ProviderState, ProviderStatus, Settings, Where};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// The Keychain service of every provider item. The account is `<provider id> <scheme://host:port>`.
pub const SERVICE: &str = "Robin provider";

/// The tokens of one answer at most.
const MAX_OUT: u32 = 4096;

/// A Keychain item that holds consent and no key.
const NO_KEY: &str = "none";
/// A Keychain item that holds consent for plain `http` to a machine on the user's network (the second switch of the
/// sheet), and no key.
const NETWORK: &str = "network";

/// Where the items are. Reading blocks.
pub trait KeyStore: Send + Sync {
    /// The value of the item of `account`. None when there is no such item.
    fn read(&self, account: &str) -> Result<Option<String>, String>;
}

/// The login Keychain, through `/usr/bin/security` as the memory key does (a key is never in its arguments: it is read
/// from its output).
pub struct Keychain;

impl KeyStore for Keychain {
    fn read(&self, account: &str) -> Result<Option<String>, String> {
        let (code, out) = crate::memory::run_security(&["find-generic-password", "-s", SERVICE, "-a", account, "-w"], None)?;
        match code {
            0 => Ok(Some(out.trim().to_string())),
            crate::memory::SECURITY_NOT_FOUND => Ok(None),
            c => Err(format!("keychain_unavailable_{c}")),
        }
    }
}

/// The error code of a turn: `<provider>_<what>`.
fn code(id: &str, what: &str) -> String {
    format!("{id}_{what}")
}

/// What an item of the Keychain says.
#[derive(Clone)]
enum Item {
    /// Consent for this address, and no key.
    Consent,
    /// Consent for plain `http` to this machine of the user's network, and no key.
    Network,
    Key(Rc<Secret>),
}

fn parse_item(value: &str) -> Result<Item, &'static str> {
    match value {
        NO_KEY => Ok(Item::Consent),
        NETWORK => Ok(Item::Network),
        k => Secret::new(k).map(|s| Item::Key(Rc::new(s))).ok_or("bad_key"),
    }
}

/// What a request needs, once the address and the Keychain agree.
pub struct Route {
    pub row: &'static Row,
    pub origin: Origin,
    key: Option<Rc<Secret>>,
    /// The user allowed plain `http` to this machine of their network.
    network: bool,
}

impl Route {
    fn auth(&self) -> Vec<Auth<'_>> {
        let Some(k) = self.key.as_deref() else { return vec![] };
        match self.row.key {
            KeyHeader::XApiKey => vec![Auth::XApiKey(k)],
            KeyHeader::Bearer => vec![Auth::Bearer(k)],
            KeyHeader::Both => vec![Auth::XApiKey(k), Auth::Bearer(k)],
            KeyHeader::Never => vec![],
        }
    }

    fn headers(&self) -> &'static [(&'static str, &'static str)] {
        match self.row.wire {
            Wire::Anthropic => &[("anthropic-version", "2023-06-01")],
            _ => &[],
        }
    }
}

/// How long robind trusts an item it read: the user can remove it with nothing telling robind.
const ITEM_FRESH: Duration = Duration::from_secs(300);
struct Cached {
    at: Instant,
    item: Option<Item>,
}

impl Cached {
    fn fresh(&self) -> bool {
        // A missing item is asked again each time: the app may have written it just now.
        self.item.is_some() && self.at.elapsed() < ITEM_FRESH
    }
}

/// `providers` of settings.json, as the hub uses it.
#[derive(Default)]
struct Cfg {
    map: BTreeMap<String, Provider>,
    /// Entries of the file that were refused. Such a provider is not used at all: its address is not guessed.
    refused: BTreeSet<String>,
}

/// The rule of retries (docs/BRAINS.md): only before any text, only for a connection that failed or a busy or
/// rate-limited answer, at most twice and within a budget, and once when another model can take over.
#[derive(Debug, Clone, Copy)]
pub struct Retry {
    pub waits: [Duration; 2],
    pub budget: Duration,
    /// A `Retry-After` longer than this is not waited for.
    pub after_max: Duration,
}

impl Default for Retry {
    fn default() -> Self {
        Retry { waits: [Duration::from_millis(400), Duration::from_millis(1200)], budget: Duration::from_secs(6), after_max: Duration::from_secs(3) }
    }
}

impl Retry {
    /// How long to wait before the next try, or None to give up. `attempt`: how many were retried so far. `spread`: 0 to 1.
    pub fn wait(&self, attempt: u32, spent: Duration, after: Option<Duration>, alone: bool, what: &str, spread: f64) -> Option<Duration> {
        if !["busy", "limit", "offline"].contains(&what) || attempt >= if alone { 2 } else { 1 } {
            return None;
        }
        let wait = match after {
            Some(a) if a > self.after_max => return None,
            Some(a) => a,
            None => self.waits[attempt as usize].mul_f64(0.75 + 0.5 * spread),
        };
        (spent + wait <= self.budget).then_some(wait)
    }
}

/// What robind knows of the providers: the addresses of settings.json, the Keychain items it read, and why each
/// provider's last request failed.
#[derive(Clone)]
pub struct ProviderHub(Rc<Inner>);

struct Inner {
    store: Arc<dyn KeyStore>,
    cfg: RefCell<Cfg>,
    items: RefCell<HashMap<String, Cached>>,
    faults: RefCell<HashMap<&'static str, ProviderCode>>,
    /// The first read of the Keychain has finished.
    loaded: Cell<bool>,
    limits: Cell<Limits>,
    retry: Cell<Retry>,
    /// Where OpenCode's program is, looked at and never run (`opencode::find_opencode`).
    opencode_at: RefCell<Rc<dyn Fn() -> Option<PathBuf>>>,
    /// What refusals taught, by provider, address and model: the lowest effort a model took, and the context it held. Ids
    /// and numbers only, and only for this run of robind.
    learned: RefCell<HashMap<String, Learned>>,
    /// The connection made at the wake word, or the task making it, by provider.
    warm: RefCell<HashMap<&'static str, Warm>>,
    /// When each provider and address was last dialed ahead of a request.
    dialed: RefCell<HashMap<String, Instant>>,
}

/// A connection made ahead of the request of one provider, and the task that makes it, waits with it, and closes it.
struct Warm {
    task: tokio::task::AbortHandle,
    ahead: Option<http::Preconnect>,
}

/// At most one connection ahead of a request for each provider and address in this time.
const WARM_EVERY: Duration = http::PRECONNECT_LIFE;

/// What one model at one address told robind about itself by refusing a request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Learned {
    /// The lowest effort it takes: 0 `low`, 1 `medium`, 2 `high`, 3 none (the field is left out).
    floor: u8,
    /// Tokens it said it cannot hold more than. 0: it said nothing.
    context: u32,
}

const EFFORTS: [&str; 3] = ["low", "medium", "high"];

/// The providers whose OpenAI-style wire takes `reasoning_effort`, as their documents say, and an address of the user's own
/// that speaks that way. Another one is never sent the field and so never learns anything about it: a model that rejects
/// the field costs one request, and these are the ones where that is a price worth paying.
fn takes_effort(row: &Row) -> bool {
    row.wire == Wire::OpenAi && ["openai", "gemini", "groq", "custom-openai"].contains(&row.id)
}

/// What a 400 about `reasoning_effort` asks for: another level, or no field at all. None when the answer is about
/// something else.
fn effort_refusal(text: &str) -> Option<bool> {
    let t = text.to_lowercase();
    if !(t.contains("reasoning_effort") || t.contains("reasoning effort")) {
        return None;
    }
    let unknown = ["unknown parameter", "unsupported parameter", "unknown name", "unrecognized", "extra inputs", "additional properties", "not permitted"].iter().any(|k| t.contains(k));
    // true: the value was refused, so the next level may do. false: the field itself was.
    Some(t.contains("value") && !unknown)
}

fn account(row: &Row, origin: &Origin) -> String {
    format!("{} {}", row.id, origin.canonical())
}

impl ProviderHub {
    pub fn new(store: Arc<dyn KeyStore>) -> ProviderHub {
        ProviderHub(Rc::new(Inner {
            store,
            cfg: RefCell::default(),
            items: RefCell::default(),
            faults: RefCell::default(),
            loaded: Cell::new(false),
            limits: Cell::new(Limits::default()),
            retry: Cell::new(Retry::default()),
            opencode_at: RefCell::new(Rc::new(crate::opencode::find_opencode)),
            learned: RefCell::default(),
            warm: RefCell::default(),
            dialed: RefCell::default(),
        }))
    }

    /// Another way to find OpenCode's program (tests).
    #[cfg(test)]
    pub fn find_opencode_with(&self, f: Rc<dyn Fn() -> Option<PathBuf>>) {
        *self.0.opencode_at.borrow_mut() = f;
    }

    /// OpenCode's program, when there is one that no other user can change. It is only looked for, never run.
    pub fn opencode_program(&self) -> Option<PathBuf> {
        (self.0.opencode_at.borrow())()
    }

    /// The model company OpenCode may use: the part of `providers.opencode.model` before its slash, else `opencode`.
    pub fn opencode_provider(&self) -> String {
        let model = self.default_model(providers::OPENCODE.id);
        model.split_once('/').map_or(providers::OPENCODE.id, |(p, _)| p).to_string()
    }

    /// The Keychain item of the user's consent to run OpenCode for one model company: `opencode local:<company>`, value
    /// `none`. No other value counts, and no key is ever read for it.
    fn opencode_account(company: &str) -> String {
        format!("{} local:{company}", providers::OPENCODE.id)
    }

    /// Pictures go to OpenCode only when the user wrote `on`: how it takes them is not known from a run.
    pub fn opencode_images(&self) -> bool {
        self.images(&providers::OPENCODE) == Images::On
    }

    /// The user allowed OpenCode to run for `company` and to send it what a request holds.
    pub async fn opencode_consent(&self, company: &str) -> bool {
        matches!(self.item(&ProviderHub::opencode_account(company)).await, Ok(Some(Item::Consent)))
    }

    /// The Keychain of this Mac.
    pub fn real() -> ProviderHub {
        ProviderHub::new(Arc::new(Keychain))
    }

    #[cfg(test)]
    pub fn tune(&self, limits: Limits, retry: Retry) {
        self.0.limits.set(limits);
        self.0.retry.set(retry);
    }

    /// The providers of settings.json now. The ids whose address or picture setting changed: their conversations must
    /// not go on.
    pub fn set(&self, s: &Settings) -> Vec<&'static str> {
        let signature = |hub: &ProviderHub, row: &Row| (hub.address(row).map(|o| format!("{}{}", o.canonical(), o.base)), hub.images(row));
        let before: Vec<_> = TABLE.iter().map(|r| signature(self, r)).collect();
        *self.0.cfg.borrow_mut() = Cfg { map: s.providers.value.clone(), refused: s.refused_providers.clone() };
        let changed: Vec<&'static str> = TABLE.iter().zip(before).filter(|(r, b)| signature(self, r) != *b).map(|(r, _)| r.id).collect();
        changed.iter().for_each(|id| self.drop_warm(id));
        changed
    }

    /// The address a provider is asked at: its fixed one, or the user's. None: there is none, and none is guessed.
    fn address(&self, row: &Row) -> Option<Origin> {
        let cfg = self.0.cfg.borrow();
        if cfg.refused.contains(row.id) {
            return None;
        }
        let own = if row.own_address() { cfg.map.get(row.id).and_then(|p| p.base_url.as_deref()) } else { None };
        own.or(row.base).and_then(Origin::parse)
    }

    /// The key of what was learned: provider, address and model. A new address or a new model starts from nothing.
    fn learned_key(row: &Row, origin: &Origin, model: &str) -> String {
        format!("{} {} {model}", row.id, origin.canonical())
    }

    /// The effort to send: the one asked for, raised to what this model took, or none.
    fn effort_for(&self, key: &str, row: &Row, asked: &str) -> Option<&'static str> {
        if !takes_effort(row) {
            return None;
        }
        let want = EFFORTS.iter().position(|e| *e == asked)?;
        let floor = self.0.learned.borrow().get(key).map_or(0, |l| l.floor);
        EFFORTS.get(want.max(usize::from(floor))).copied()
    }

    /// A refusal of `sent`: the next level is the lowest to try, or the field is left out from now on.
    fn learn_effort(&self, key: &str, sent: &str, value_refused: bool) {
        let at = EFFORTS.iter().position(|e| *e == sent).unwrap_or(2);
        let mut all = self.0.learned.borrow_mut();
        let l = all.entry(key.to_string()).or_default();
        l.floor = if value_refused { (at as u8 + 1).min(3) } else { 3 };
    }

    /// What a model said it holds, or what the table says: never more than either.
    fn held(&self, key: &str, known: u32) -> u32 {
        let said = self.0.learned.borrow().get(key).map_or(0, |l| l.context);
        if said == 0 { known } else { known.min(said) }
    }

    fn learn_context(&self, key: &str, tokens: u32) {
        self.0.learned.borrow_mut().entry(key.to_string()).or_default().context = tokens;
    }

    fn images(&self, row: &Row) -> Images {
        self.0.cfg.borrow().map.get(row.id).map(|p| p.images).unwrap_or_default()
    }

    /// The model of a pick that names none: the user's setting, else the table's.
    pub fn default_model(&self, id: &str) -> String {
        let (cfg, row) = (self.0.cfg.borrow(), providers::row_of(id));
        cfg.map.get(id).and_then(|p| p.model.clone()).or_else(|| row.map(|r| r.model.to_string())).unwrap_or_default()
    }

    /// The Keychain item of `account`, from memory while it is fresh.
    async fn item(&self, account: &str) -> Result<Option<Item>, &'static str> {
        if let Some(c) = self.0.items.borrow().get(account).filter(|c| c.fresh()) {
            return Ok(c.item.clone());
        }
        let (store, name) = (self.0.store.clone(), account.to_string());
        let read = tokio::task::spawn_blocking(move || store.read(&name)).await.map_err(|_| "no_key")?;
        let item = match read {
            Ok(None) => None,
            Ok(Some(v)) => Some(parse_item(&v)?),
            Err(_) => {
                eprintln!("robind: provider keychain unavailable");
                return Err("no_key");
            }
        };
        self.0.items.borrow_mut().insert(account.to_string(), Cached { at: Instant::now(), item: item.clone() });
        Ok(item)
    }

    /// Forgets what was read for this provider, and why it failed last: the app wrote or removed an item.
    pub fn forget(&self, id: &str) {
        let prefix = format!("{id} ");
        self.0.items.borrow_mut().retain(|k, _| !k.starts_with(&prefix));
        self.0.faults.borrow_mut().retain(|k, _| *k != id);
        self.drop_warm(id);
    }

    /// Reads the items of one provider, or of every one, again. The first call marks the Keychain as read.
    pub async fn refresh(&self, only: Option<&str>) {
        for row in TABLE.iter().filter(|r| only.is_none_or(|o| o == r.id)) {
            if let Some(o) = self.address(row) {
                self.0.items.borrow_mut().remove(&account(row, &o));
                let _ = self.item(&account(row, &o)).await;
            }
        }
        if only.is_none_or(|o| o == providers::OPENCODE.id) {
            let account = ProviderHub::opencode_account(&self.opencode_provider());
            self.0.items.borrow_mut().remove(&account);
            let _ = self.item(&account).await;
        }
        self.0.loaded.set(true);
    }

    /// Whether a request to `id` may go out now, and with what. The Keychain item of the address in use is looked up
    /// each time (from memory while fresh), so a new address has no consent and the old key stays where it was.
    pub async fn route(&self, id: &str) -> Result<Route, &'static str> {
        let r = self.route_now(id).await;
        if r.is_err() {
            self.drop_warm(id);
        }
        r
    }

    async fn route_now(&self, id: &str) -> Result<Route, &'static str> {
        let row = providers::table(id).ok_or("no_provider")?;
        let origin = self.address(row).ok_or("not_approved")?;
        let Some(item) = self.item(&account(row, &origin)).await? else {
            // A provider with its own fixed address and no item has simply not been set up.
            return Err(if row.own_address() || row.key == KeyHeader::Never { "not_approved" } else { "no_key" });
        };
        // A key of a provider that never takes one is not sent, and not asked for.
        let key = match (&item, row.key) {
            (Item::Key(_), KeyHeader::Never) => None,
            (Item::Key(k), _) => Some(k.clone()),
            _ => None,
        };
        let network = matches!(item, Item::Network);
        match http::allowed(&origin, key.is_some(), network) {
            Ok(()) => {}
            Err(_) if key.is_none() && origin.place() == Where::Network => return Err("not_approved"),
            Err(_) => return Err("tls"),
        }
        let needs_key = match row.key {
            KeyHeader::Never => false,
            _ => !(row.own_address() && origin.place() != Where::Internet),
        };
        if needs_key && key.is_none() {
            return Err("no_key");
        }
        Ok(Route { row, origin, key, network })
    }

    /// The wake word was heard for the provider the next request goes to: one connection to its address is made now, so
    /// that request needs no handshake. Nothing is written to it. It is made only if a request would be allowed now, at
    /// most once in [`WARM_EVERY`] for an address, and it is closed when it is not used within [`http::PRECONNECT_LIFE`]
    /// or when the key, the address or the consent changes. A failure leaves nothing behind. Needs a `LocalSet`.
    pub fn warm(&self, row: &'static Row) {
        if self.0.warm.borrow().contains_key(row.id) {
            return;
        }
        let hub = self.clone();
        let task = tokio::task::spawn_local(async move { hub.dial_ahead(row).await });
        self.0.warm.borrow_mut().insert(row.id, Warm { task: task.abort_handle(), ahead: None });
    }

    async fn dial_ahead(&self, row: &'static Row) {
        if let Ok(route) = self.route(row.id).await {
            let at = format!("{} {}", row.id, route.origin.canonical());
            let due = {
                let mut dialed = self.0.dialed.borrow_mut();
                dialed.retain(|_, t| t.elapsed() < WARM_EVERY);
                let due = !dialed.contains_key(&at);
                if due {
                    dialed.insert(at, Instant::now());
                }
                due
            };
            if due {
                if let Ok(ahead) = http::preconnect(&route.origin, route.key.is_some(), route.network, &self.0.limits.get()).await {
                    if let Some(w) = self.0.warm.borrow_mut().get_mut(row.id) {
                        w.ahead = Some(ahead);
                    }
                    tokio::time::sleep(http::PRECONNECT_LIFE).await;
                }
            }
        }
        // Done or nothing to do. When the request or a change took the slot first, this task is already gone.
        self.0.warm.borrow_mut().remove(row.id);
    }

    /// Closes the connection ahead of a request, or stops the one being made.
    pub fn drop_warm(&self, id: &str) {
        let gone = self.0.warm.borrow_mut().remove(id);
        if let Some(w) = gone {
            w.task.abort();
        }
    }

    /// The connection ahead of a request to `route`, if one is ready. One still being made is stopped: the request does
    /// not wait for it.
    fn take_ahead(&self, route: &Route) -> Option<http::Preconnect> {
        let w = self.0.warm.borrow_mut().remove(route.row.id)?;
        w.task.abort();
        w.ahead.filter(|a| *a.origin() == route.origin)
    }

    pub(crate) fn fault(&self, row: &Row, what: &str) {
        if let Some(c) = providers::code_of(what) {
            self.0.faults.borrow_mut().insert(row.id, c);
        }
    }

    pub(crate) fn worked(&self, row: &Row) {
        self.0.faults.borrow_mut().remove(row.id);
    }

    /// The providers for `settings_state`. Empty until the Keychain was read once.
    pub fn states(&self) -> Vec<ProviderState> {
        if !self.0.loaded.get() {
            return vec![];
        }
        let mut all: Vec<ProviderState> = TABLE
            .iter()
            .map(|row| {
                let origin = self.address(row);
                let item = origin.as_ref().and_then(|o| self.0.items.borrow().get(&account(row, o)).and_then(|c| c.item.clone()));
                let has_key = matches!(item, Some(Item::Key(_))) && row.key != KeyHeader::Never;
                let place = origin.as_ref().map(Origin::place);
                let needs_key = row.key != KeyHeader::Never && !(row.own_address() && place != Some(Where::Internet));
                let state = if origin.is_none() {
                    ProviderStatus::Not(ProviderCode::NotApproved)
                } else if item.is_none() {
                    ProviderStatus::Not(if row.own_address() || row.key == KeyHeader::Never { ProviderCode::NotApproved } else { ProviderCode::NoKey })
                } else if needs_key && !has_key {
                    ProviderStatus::Not(ProviderCode::NoKey)
                } else if let Some(c) = self.0.faults.borrow().get(row.id) {
                    ProviderStatus::Not(*c)
                } else {
                    ProviderStatus::Ready
                };
                ProviderState {
                    id: row.id.into(),
                    state,
                    has_key,
                    origin: origin.as_ref().map(Origin::canonical),
                    approved: item.is_some(),
                    place,
                    tested: row.tested,
                }
            })
            .collect();
        all.push(self.opencode_state());
        all
    }

    /// OpenCode's entry: its program is there (looked at, never run), the user allowed it for the model company in use, and
    /// the last request did not fail. It has no address and no key. Whatever it sends leaves the Mac, because the model
    /// company is on the internet.
    fn opencode_state(&self) -> ProviderState {
        let row = &providers::OPENCODE;
        let item = self.0.items.borrow().get(&ProviderHub::opencode_account(&self.opencode_provider())).and_then(|c| c.item.clone());
        let approved = matches!(item, Some(Item::Consent));
        let state = if self.opencode_program().is_none() {
            ProviderStatus::Not(ProviderCode::NotRunning)
        } else if !approved {
            ProviderStatus::Not(ProviderCode::NotApproved)
        } else if let Some(c) = self.0.faults.borrow().get(row.id) {
            ProviderStatus::Not(*c)
        } else {
            ProviderStatus::Ready
        };
        ProviderState { id: row.id.into(), state, has_key: false, origin: None, approved, place: Some(Where::Internet), tested: row.tested }
    }

    /// The names of the models of a provider, as `provider_test` takes them.
    pub async fn models(&self, id: &str) -> Result<Vec<String>, String> {
        let row = providers::table(id).ok_or("no_provider")?;
        let route = self.route(id).await.map_err(|w| code(id, w))?;
        let path = match row.wire {
            Wire::Anthropic => "/v1/models",
            Wire::OpenAi => "/models",
            Wire::Ollama => "/api/tags",
        };
        let req = Request { path, accept: "application/json", body: None, headers: route.headers(), auth: route.auth() };
        let mut resp = http::send(&route.origin, &req, &self.0.limits.get()).await.map_err(|f| code(id, fail(f)))?;
        let body = resp.body.all(1 << 20).await.map_err(|f| code(id, fail(f)))?;
        if resp.status != 200 {
            let what = classify(resp.status, &String::from_utf8_lossy(&body[..body.len().min(8192)]));
            self.note_failure(&route, what);
            return Err(code(id, what));
        }
        let v: Value = serde_json::from_slice(&body).map_err(|_| code(id, "model"))?;
        let names = match row.wire {
            Wire::Ollama => v["models"].as_array().map(|a| a.iter().filter_map(|m| m["name"].as_str()).collect::<Vec<_>>()),
            _ => v["data"].as_array().map(|a| a.iter().filter_map(|m| m["id"].as_str()).collect::<Vec<_>>()),
        };
        let mut out: Vec<String> = vec![];
        for n in names.ok_or_else(|| code(id, "model"))? {
            let n = n.strip_prefix("models/").unwrap_or(n);
            if crate::settings::split_model(&format!("{id}/{n}")).is_some() && !out.iter().any(|o| o == n) && out.len() < 200 {
                out.push(n.to_string());
            }
        }
        self.worked(row);
        Ok(out)
    }

    /// Asks `model` one small question that holds nothing of the user's, and says how long its first word took.
    pub async fn test(&self, id: &str, model: &str) -> Result<u64, String> {
        let row = providers::table(id).ok_or("no_provider")?;
        let route = self.route(id).await.map_err(|w| code(id, w))?;
        let model = if model.is_empty() { self.default_model(id) } else { model.to_string() };
        if model.is_empty() {
            return Err(code(id, "no_model"));
        }
        let mut conv = Conv::new(self.clone(), row, &route, &model, "You are a connection test. Answer in one word.", String::new());
        conv.alone = true;
        let (t0, mut first) = (Instant::now(), None);
        let r = conv
            .turn(json!([{"type": "text", "text": "Reply with the word ok."}]), &mut |ev| {
                if matches!(ev, TurnEv::FirstToken) {
                    first.get_or_insert(t0.elapsed());
                }
            })
            .await;
        r.map(|_| first.unwrap_or(t0.elapsed()).as_millis() as u64)
    }

    fn note_failure(&self, route: &Route, what: &'static str) {
        if what == "bad_key" {
            // The key is read again from the Keychain at the next request.
            self.0.items.borrow_mut().remove(&account(route.row, &route.origin));
            self.drop_warm(route.row.id);
        }
        self.fault(route.row, what);
    }
}

/// The kind of a failed request, as a code.
pub(crate) fn fail(f: Fail) -> &'static str {
    match f {
        Fail::Refused => "not_approved",
        Fail::NotRunning => "not_running",
        // A connection that ended early is one that failed.
        Fail::Offline | Fail::Cut => "offline",
        Fail::Tls => "tls",
        Fail::Moved => "moved",
        Fail::TooBig | Fail::Protocol => "model",
    }
}

/// What a failed answer says, as a code: its status first, then what its text names. The text is read and dropped. It is
/// never logged, and it is never shown.
pub fn classify(status: u16, text: &str) -> &'static str {
    let t = text.to_lowercase();
    let has = |k: &[&str]| k.iter().any(|k| t.contains(k));
    let credit = has(&["insufficient_quota", "insufficient quota", "insufficient balance", "credit", "billing", "quota exceeded", "payment"]);
    match status {
        401 => "bad_key",
        402 => "no_credit",
        413 => "too_large",
        403 if credit => "no_credit",
        403 => "bad_key",
        404 => "no_model",
        408 | 500 | 502 | 503 | 504 | 529 => "busy",
        429 if credit => "no_credit",
        429 => "limit",
        _ if has(&["overloaded", "at capacity"]) => "busy",
        _ if has(&["rate limit", "rate_limit", "too many requests"]) => "limit",
        _ if credit => "no_credit",
        _ if has(&["api key", "api_key", "unauthorized", "authentication", "permission"]) => "bad_key",
        _ if has(&["context length", "context window", "context_length", "too long", "too large", "maximum context", "too many tokens"]) => "too_large",
        _ if has(&["image", "vision", "multimodal", "multi-modal"]) && has(&["not support", "unsupported", "cannot", "can't", "only text", "does not"]) => "no_images",
        _ if has(&["model"]) && has(&["not found", "does not exist", "unknown", "invalid model", "not a valid", "unsupported model", "model_not_found"]) => "no_model",
        _ => "model",
    }
}

/// A failed attempt: the code, and how long the provider said to wait.
struct Failed {
    what: &'static str,
    after: Option<Duration>,
}

impl Failed {
    fn of(what: &'static str) -> Failed {
        Failed { what, after: None }
    }
}

/// An HTTP provider as a backend. It holds nothing of a conversation.
pub struct HttpBackend {
    hub: ProviderHub,
    row: &'static Row,
}

impl HttpBackend {
    pub fn new(hub: ProviderHub, row: &'static Row) -> HttpBackend {
        HttpBackend { hub, row }
    }
}

impl Backend for HttpBackend {
    #[expect(clippy::misnamed_getters, reason = "Backend::name returns the stable provider ID")]
    fn name(&self) -> &'static str {
        self.row.id
    }

    fn model(&self, _asked: &str) -> String {
        self.hub.default_model(self.row.id)
    }

    fn wake(&self) {
        self.hub.warm(self.row);
    }

    fn cool(&self) {
        self.hub.drop_warm(self.row.id);
    }

    /// A conversation that opens makes no request, so a warm-up message is not sent: nothing of the user's leaves until
    /// a turn asks for it.
    fn open(&self, model: &str, system: &str, effort: &str, _warm: Option<&str>) -> LocalFut<'static, Result<Box<dyn Conversation>, String>> {
        let (hub, row, model, system, effort) = (self.hub.clone(), self.row, model.to_string(), system.to_string(), effort.to_string());
        Box::pin(async move {
            let route = hub.route(row.id).await.map_err(|w| {
                hub.fault(row, w);
                code(row.id, w)
            })?;
            if model.is_empty() {
                return Err(code(row.id, "no_model"));
            }
            Ok(Box::new(Conv::new(hub, row, &route, &model, &system, effort)) as Box<dyn Conversation>)
        })
    }
}

/// One conversation: its messages in memory, and never on disk.
struct Conv {
    hub: ProviderHub,
    row: &'static Row,
    /// The address it opened at. A turn goes there or nowhere.
    origin: String,
    model: String,
    system: String,
    /// Messages in Anthropic's block form, whatever the wire.
    history: Vec<Value>,
    /// The text a turn gave so far. When the turn is dropped, it is the model's unfinished answer.
    partial: String,
    open_turn: bool,
    tokens: Option<Tokens>,
    alone: bool,
    sees: bool,
    context: u32,
    /// The effort the caller asked for. Whether and how it is sent is the hub's to say (`effort_for`).
    effort: String,
    /// What this provider, address and model taught the hub (`learned_key`).
    key: String,
}

impl Conv {
    fn new(hub: ProviderHub, row: &'static Row, route: &Route, model: &str, system: &str, effort: String) -> Conv {
        let sees = providers::sees_images(row, hub.images(row), model);
        let key = ProviderHub::learned_key(row, &route.origin, model);
        // The table's number, else the conservative one, and never more than the model itself said it holds.
        let context = hub.held(&key, if row.context > 0 { row.context } else { CONTEXT_UNKNOWN });
        Conv {
            hub,
            row,
            origin: route.origin.canonical(),
            model: model.into(),
            system: system.into(),
            history: vec![],
            partial: String::new(),
            open_turn: false,
            tokens: None,
            alone: false,
            sees,
            context,
            effort,
            key,
        }
    }

    /// A turn that was dropped: what it said stays as the model's unfinished answer.
    fn settle(&mut self) {
        if self.open_turn && !self.partial.is_empty() {
            self.history.push(assistant(&self.partial));
        }
        self.open_turn = false;
        self.partial.clear();
    }

    /// Keeps the request within what the model can hold: the oldest turns and the oldest pictures go first.
    fn fit(&mut self) -> Result<(), Failed> {
        // Reserve the actual requested output allowance. Never truncate the user's newest request.
        let budget = (self.context.saturating_sub(MAX_OUT) as usize).saturating_sub(estimate(&json!(self.system)));
        let size = |h: &[Value]| h.iter().map(estimate).sum::<usize>();
        let last_user = self.history.len().saturating_sub(1);
        if size(&self.history[last_user..]) > budget {
            return Err(Failed::of("too_large"));
        }
        if size(&self.history) > budget {
            for m in &mut self.history[..last_user] {
                drop_pictures(m);
            }
        }
        while size(&self.history) > budget && self.history.len() > 1 {
            self.history.remove(0);
            // A conversation starts with a user message.
            while self.history.first().is_some_and(|m| m["role"] != "user") && self.history.len() > 1 {
                self.history.remove(0);
            }
        }
        Ok(())
    }

    async fn turn(&mut self, content: Value, on: &mut dyn FnMut(TurnEv)) -> Result<String, String> {
        self.settle();
        let blocks = blocks_of(content);
        if !self.sees && blocks.iter().any(|b| b["type"] == "image") {
            self.hub.fault(self.row, "no_images");
            return Err(code(self.row.id, "no_images"));
        }
        self.history.push(json!({"role": "user", "content": blocks}));
        let (mut said, mut attempt, started) = (false, 0, Instant::now());
        // A refusal that teaches something is answered at once, within these: the effort field has three steps, and the
        // context shrinks once.
        let (mut lessons, mut shrunk) = (0, false);
        self.partial.clear();
        self.tokens = None;
        self.open_turn = true;
        let result = loop {
            match self.once(&mut said, on).await {
                Ok(text) => break Ok(text),
                Err(e) if e.what == "effort" && lessons < 4 => lessons += 1,
                Err(e) if e.what == "too_large" && !shrunk && self.context >= 4000 && self.history.len() > 1 => {
                    // The model holds less than was assumed: half, and asked again with the older turns left out. It is
                    // remembered for this provider, address and model.
                    shrunk = true;
                    self.context /= 2;
                    self.hub.learn_context(&self.key, self.context);
                }
                Err(e) => {
                    let spread = {
                        let mut b = [0u8; 1];
                        let _ = getrandom::fill(&mut b);
                        f64::from(b[0]) / 255.0
                    };
                    let again = if said { None } else { self.hub.0.retry.get().wait(attempt, started.elapsed(), e.after, self.alone, e.what, spread) };
                    match again {
                        Some(wait) => {
                            attempt += 1;
                            tokio::time::sleep(wait).await;
                        }
                        None => break Err(e.what),
                    }
                }
            }
        };
        self.open_turn = false;
        match result {
            Ok(text) => {
                self.history.push(assistant(&text));
                self.partial.clear();
                self.hub.worked(self.row);
                Ok(text)
            }
            Err(what) => {
                // The conversation is as it was before the turn.
                self.history.pop();
                self.partial.clear();
                self.hub.fault(self.row, what);
                Err(code(self.row.id, what))
            }
        }
    }

    /// One try: a request and its answer.
    async fn once(&mut self, said: &mut bool, on: &mut dyn FnMut(TurnEv)) -> Result<String, Failed> {
        let route = self.hub.route(self.row.id).await.map_err(Failed::of)?;
        // The consent of the address it opened at, and no other.
        if route.origin.canonical() != self.origin {
            return Err(Failed::of("not_approved"));
        }
        self.fit()?;
        let effort = self.hub.effort_for(&self.key, self.row, &self.effort);
        let body = encode_with(self.row, &self.model, &self.system, &self.history, effort);
        let accept = if self.row.wire == Wire::Ollama { "application/x-ndjson" } else { "text/event-stream" };
        let path = match self.row.wire {
            Wire::Anthropic => "/v1/messages",
            Wire::OpenAi => "/chat/completions",
            Wire::Ollama => "/api/chat",
        };
        let req = Request { path, accept, body: Some(&body), headers: route.headers(), auth: route.auth() };
        let limits = self.hub.0.limits.get();
        let ahead = self.hub.take_ahead(&route);
        let mut resp = http::send_on(&route.origin, &req, &limits, ahead).await.map_err(|f| Failed::of(fail(f)))?;
        if resp.status != 200 {
            let raw = resp.body.all(8192).await.unwrap_or_default();
            let text = String::from_utf8_lossy(&raw);
            if let (Some(sent), 400 | 422, Some(value)) = (effort, resp.status, effort_refusal(&text)) {
                self.hub.learn_effort(&self.key, sent, value);
                eprintln!("robind: provider {} refused its effort field ({})", self.row.id, if value { "value" } else { "field" });
                return Err(Failed::of("effort"));
            }
            let what = classify(resp.status, &text);
            let after = resp.header("retry-after").and_then(|v| v.trim().parse::<u64>().ok()).map(Duration::from_secs);
            eprintln!("robind: provider {} answered status {} ({what})", self.row.id, resp.status);
            self.hub.note_failure(&route, what);
            return Err(Failed { what, after });
        }
        let mut stream = Stream::new(self.row.wire);
        let (mut sse, mut lines) = (Sse::default(), Lines::default());
        loop {
            let piece = match resp.body.next().await {
                Ok(Some(p)) => p,
                Ok(None) => break,
                Err(f) => return Err(Failed::of(fail(f))),
            };
            let fed = if self.row.wire == Wire::Ollama {
                lines.feed(&piece).map(|ls| ls.into_iter().map(|l| (String::new(), l)).collect::<Vec<_>>())
            } else {
                sse.feed(&piece).map(|es| es.into_iter().map(|e| (e.event, e.data)).collect())
            };
            for (event, data) in fed.map_err(|_| Failed::of("model"))? {
                stream.feed(&event, &data).map_err(Failed::of)?;
                self.emit(&stream, said, on);
            }
        }
        if self.row.wire == Wire::Ollama {
            if let Some(last) = lines.finish() {
                stream.feed("", &last).map_err(Failed::of)?;
            }
        }
        if !stream.ended {
            // The end mark never came: what arrived is a cut answer, never a short one.
            eprintln!("robind: provider {} stream ended without its end mark", self.row.id);
            return Err(Failed::of("model"));
        }
        let text = visible(&stream.raw, true);
        if text.trim().is_empty() {
            return Err(Failed::of("model"));
        }
        self.tokens = stream.tokens();
        if text.len() > self.partial.len() {
            self.partial = text.clone();
            if !*said {
                *said = true;
                on(TurnEv::FirstToken);
            }
            on(TurnEv::Text(&self.partial));
        }
        Ok(text)
    }

    /// Tells the caller the text so far, as far as it is no part of the model's own markup.
    fn emit(&mut self, stream: &Stream, said: &mut bool, on: &mut dyn FnMut(TurnEv)) {
        let text = visible(&stream.raw, false);
        if text.len() > self.partial.len() {
            self.partial = text;
            if !*said {
                *said = true;
                on(TurnEv::FirstToken);
            }
            on(TurnEv::Text(&self.partial));
        }
    }
}

impl Conversation for Conv {
    fn turn<'a>(&'a mut self, content: Value, on: &'a mut dyn FnMut(TurnEv)) -> LocalFut<'a, Result<String, String>> {
        Box::pin(Conv::turn(self, content, on))
    }

    /// Nothing runs once the turn's future is dropped: its connection closed with it.
    fn interrupt(&mut self) -> LocalFut<'_, bool> {
        self.settle();
        Box::pin(async { true })
    }

    fn alone(&mut self, yes: bool) {
        self.alone = yes;
    }

    fn tokens(&self) -> Option<Tokens> {
        self.tokens
    }

    fn context(&self) -> Option<u32> {
        Some(self.context)
    }

    fn sees_images(&self) -> bool {
        self.sees
    }
}

fn assistant(text: &str) -> Value {
    json!({"role": "assistant", "content": [{"type": "text", "text": text}]})
}

/// The blocks of a message: text and pictures only, whether the caller gave a list of blocks or plain text.
pub(crate) fn blocks_of(content: Value) -> Vec<Value> {
    match content {
        Value::String(s) => vec![json!({"type": "text", "text": s})],
        Value::Array(a) => a
            .into_iter()
            .filter_map(|b| match b["type"].as_str()? {
                "text" => Some(json!({"type": "text", "text": b["text"].as_str().unwrap_or("")})),
                "image" if b["source"]["type"] == "base64" => Some(json!({"type": "image", "source": b["source"]})),
                _ => None,
            })
            .collect(),
        _ => vec![],
    }
}

/// Tokens of a message, counted high: 3 bytes of text to one, and a picture as 1,600.
fn estimate(m: &Value) -> usize {
    m["content"].as_array().map_or_else(
        || m.as_str().map_or(0, |s| s.len() / 3),
        |blocks| blocks.iter().map(|b| if b["type"] == "image" { 1600 } else { b["text"].as_str().map_or(0, |t| t.len() / 3 + 4) }).sum(),
    )
}

fn drop_pictures(m: &mut Value) {
    if let Some(blocks) = m["content"].as_array_mut() {
        for b in blocks {
            if b["type"] == "image" {
                *b = json!({"type": "text", "text": "[picture removed]"});
            }
        }
    }
}

/// The body of a request for `wire`.
pub fn encode(row: &Row, model: &str, system: &str, history: &[Value]) -> Vec<u8> {
    encode_with(row, model, system, history, None)
}

/// The body of a request with an effort, for a wire that has the field (the OpenAI style).
fn encode_with(row: &Row, model: &str, system: &str, history: &[Value], effort: Option<&str>) -> Vec<u8> {
    let v = match row.wire {
        Wire::Anthropic => {
            let mut messages = history.to_vec();
            // The system text and the newest user block are where a provider's cache may end its prefix.
            if let Some(b) = messages.iter_mut().rev().find(|m| m["role"] == "user").and_then(|m| m["content"].as_array_mut()).and_then(|b| b.last_mut()) {
                b["cache_control"] = json!({"type": "ephemeral"});
            }
            let mut v = json!({"model": model, "max_tokens": MAX_OUT, "stream": true, "messages": messages});
            if !system.is_empty() {
                v["system"] = json!([{"type": "text", "text": system, "cache_control": {"type": "ephemeral"}}]);
            }
            v
        }
        Wire::OpenAi => {
            let mut messages = vec![];
            if !system.is_empty() {
                messages.push(json!({"role": "system", "content": system}));
            }
            for m in history {
                let blocks = m["content"].as_array().cloned().unwrap_or_default();
                let content = if blocks.iter().any(|b| b["type"] == "image") {
                    json!(blocks
                        .iter()
                        .map(|b| match b["type"].as_str() {
                            Some("image") => json!({"type": "image_url", "image_url": {"url": format!("data:{};base64,{}", b["source"]["media_type"].as_str().unwrap_or("image/png"), b["source"]["data"].as_str().unwrap_or(""))}}),
                            _ => json!({"type": "text", "text": b["text"]}),
                        })
                        .collect::<Vec<_>>())
                } else {
                    json!(text_of(&blocks))
                };
                messages.push(json!({"role": m["role"], "content": content}));
            }
            // OpenAI's own models take `max_completion_tokens`, the others `max_tokens`.
            let limit = if row.id == "openai" { "max_completion_tokens" } else { "max_tokens" };
            let mut v = json!({"model": model, "messages": messages, "stream": true, "stream_options": {"include_usage": true}, limit: MAX_OUT});
            if let Some(e) = effort {
                v["reasoning_effort"] = json!(e);
            }
            v
        }
        Wire::Ollama => {
            let mut messages = vec![];
            if !system.is_empty() {
                messages.push(json!({"role": "system", "content": system}));
            }
            for m in history {
                let blocks = m["content"].as_array().cloned().unwrap_or_default();
                let images: Vec<&Value> = blocks.iter().filter(|b| b["type"] == "image").map(|b| &b["source"]["data"]).collect();
                let mut msg = json!({"role": m["role"], "content": text_of(&blocks)});
                if !images.is_empty() {
                    msg["images"] = json!(images);
                }
                messages.push(msg);
            }
            json!({"model": model, "messages": messages, "stream": true, "think": false, "keep_alive": "30m", "options": {"num_ctx": OLLAMA_CONTEXT, "num_predict": MAX_OUT}})
        }
    };
    v.to_string().into_bytes()
}

fn text_of(blocks: &[Value]) -> String {
    blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n")
}

/// What a stream says so far.
struct Stream {
    wire: Wire,
    /// The answer's own text, with whatever markup the model wrote into it.
    raw: String,
    ended: bool,
    input: u64,
    cached: u64,
    output: u64,
    seen_usage: bool,
}

impl Stream {
    fn new(wire: Wire) -> Stream {
        Stream { wire, raw: String::new(), ended: false, input: 0, cached: 0, output: 0, seen_usage: false }
    }

    fn tokens(&self) -> Option<Tokens> {
        self.seen_usage.then_some(Tokens { input: self.input, cached: self.cached, output: self.output })
    }

    /// One event. The error is a code: an error inside the stream, or an answer that is not a whole one.
    fn feed(&mut self, event: &str, data: &str) -> Result<(), &'static str> {
        let v: Value = match (self.wire, data.trim()) {
            (_, "") => return Ok(()),
            (Wire::OpenAi, "[DONE]") => {
                self.ended = true;
                return Ok(());
            }
            (_, d) => serde_json::from_str(d).map_err(|_| "model")?,
        };
        // A provider may send its error as a list with one object.
        let v = if v.is_array() { v[0].clone() } else { v };
        match self.wire {
            Wire::Anthropic => self.anthropic(event, &v),
            Wire::OpenAi => self.openai(&v),
            Wire::Ollama => self.ollama(&v),
        }
    }

    fn error_in(v: &Value) -> Option<&'static str> {
        let e = if v["type"] == "error" || v.get("error").is_some() { &v["error"] } else { return None };
        let text = format!("{} {} {}", e["type"].as_str().unwrap_or(""), e["code"].as_str().unwrap_or(""), e.as_str().unwrap_or_else(|| e["message"].as_str().unwrap_or("")));
        Some(match e["type"].as_str() {
            Some("overloaded_error" | "api_error") => "busy",
            Some("rate_limit_error") => "limit",
            Some("authentication_error" | "permission_error") => "bad_key",
            Some("not_found_error") => "no_model",
            _ => classify(0, &text),
        })
    }

    fn anthropic(&mut self, event: &str, v: &Value) -> Result<(), &'static str> {
        if let Some(e) = Self::error_in(v) {
            return Err(e);
        }
        let kind = v["type"].as_str().unwrap_or(event);
        match kind {
            "message_start" => self.usage(&v["message"]["usage"], "input_tokens", "output_tokens", Some("cache_read_input_tokens"), Some("cache_creation_input_tokens")),
            "content_block_delta" => {
                if v["delta"]["type"] == "text_delta" {
                    self.raw.push_str(v["delta"]["text"].as_str().unwrap_or(""));
                }
            }
            "message_delta" => {
                if let Some(o) = v["usage"]["output_tokens"].as_u64() {
                    self.output = o;
                }
                // `end_turn` and `stop_sequence` are a whole answer. The output limit, a refusal and a tool call are not.
                if let Some(r) = v["delta"]["stop_reason"].as_str() {
                    if !matches!(r, "end_turn" | "stop_sequence") {
                        return Err("model");
                    }
                }
            }
            "message_stop" => self.ended = true,
            _ => {}
        }
        Ok(())
    }

    fn openai(&mut self, v: &Value) -> Result<(), &'static str> {
        if let Some(e) = Self::error_in(v) {
            return Err(e);
        }
        let choice = &v["choices"][0];
        if let Some(t) = choice["delta"]["content"].as_str() {
            self.raw.push_str(t);
        }
        if choice["delta"]["refusal"].as_str().is_some_and(|r| !r.is_empty()) {
            return Err("model");
        }
        if let Some(r) = choice["finish_reason"].as_str() {
            if r != "stop" {
                return Err("model");
            }
        }
        if v["usage"].is_object() {
            self.input = v["usage"]["prompt_tokens"].as_u64().unwrap_or(0);
            self.cached = v["usage"]["prompt_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0);
            self.output = v["usage"]["completion_tokens"].as_u64().unwrap_or(0);
            self.seen_usage = true;
        }
        Ok(())
    }

    fn ollama(&mut self, v: &Value) -> Result<(), &'static str> {
        if v.get("error").is_some() {
            return Err(classify(0, v["error"].as_str().unwrap_or("")));
        }
        if let Some(t) = v["message"]["content"].as_str() {
            self.raw.push_str(t);
        }
        if v["done"] == true {
            if v["done_reason"].as_str().is_some_and(|r| r != "stop" && r != "load") {
                return Err("model");
            }
            self.input = v["prompt_eval_count"].as_u64().unwrap_or(0);
            self.output = v["eval_count"].as_u64().unwrap_or(0);
            self.seen_usage = v["prompt_eval_count"].is_u64();
            self.ended = true;
        }
        Ok(())
    }

    fn usage(&mut self, u: &Value, input: &str, output: &str, cached: Option<&str>, created: Option<&str>) {
        let n = |k: Option<&str>| k.and_then(|k| u[k].as_u64()).unwrap_or(0);
        self.cached = n(cached);
        self.input = u[input].as_u64().unwrap_or(0) + self.cached + n(created);
        self.output = u[output].as_u64().unwrap_or(0);
        self.seen_usage = u.is_object();
    }
}

/// The answer as the reader of actions sees it: without the model's reasoning (`<think>` to `</think>`), with a command
/// that a DeepSeek model wrapped in its own tool markup unpacked, and without a part that may still turn into either.
/// What it returns for a text is the start of what it returns for any longer text. `end`: the stream is over, and a
/// part that was held back is let go.
pub fn visible(raw: &str, end: bool) -> String {
    const OPEN: &str = "<think>";
    const CLOSE: &str = "</think>";
    let (mut shown, mut rest, mut hidden) = (String::new(), raw, false);
    loop {
        if hidden {
            match rest.find(CLOSE) {
                Some(i) => (rest, hidden) = (&rest[i + CLOSE.len()..], false),
                None => break,
            }
        } else if let Some(i) = rest.find(OPEN) {
            shown.push_str(&rest[..i]);
            (rest, hidden) = (&rest[i + OPEN.len()..], true);
        } else {
            // The end of the text may be the start of a tag.
            let held = if end { 0 } else { [OPEN, CLOSE].iter().filter_map(|t| (1..t.len()).rev().find(|k| rest.ends_with(&t[..*k]))).max().unwrap_or(0) };
            shown.push_str(&rest[..rest.len() - held]);
            break;
        }
    }
    let shown = shown.replace(CLOSE, "");
    unpack(&shown, end).trim_start().to_string()
}

/// DeepSeek models sometimes write a command inside their own tool markup instead of on a line of its own:
/// `<｜DSML｜ invoke name="click #15</｜DSML｜ parameter>`. That line becomes the command. A line of the markup around it
/// goes. A last line that may still become one waits for its end.
fn unpack(text: &str, end: bool) -> String {
    const MARK: &str = "<\u{ff5c}DSML";
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let whole = line.ends_with('\n');
        if !whole && !end && (body.contains("DSML") || (!body.trim_start().is_empty() && MARK.starts_with(body.trim_start()))) {
            break;
        }
        if !(body.contains("DSML") && body.contains('<')) {
            out.push_str(line);
            continue;
        }
        if let Some((_, after)) = body.split_once("invoke name=\"") {
            let cmd = after.find("</").map_or(after, |i| &after[..i]);
            let cmd = cmd.strip_suffix("\">").unwrap_or(cmd).trim();
            if !cmd.is_empty() {
                out.push_str(cmd);
                out.push('\n');
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "http_warm_tests.rs"]
mod warm_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake::*;
    use crate::settings::parse;
    use std::sync::Mutex;

    /// The Keychain of a test: items by account, and how many reads were made.
    #[derive(Default)]
    struct Items {
        items: Mutex<HashMap<String, String>>,
        reads: Mutex<u32>,
    }

    impl Items {
        fn put(&self, account: &str, value: &str) {
            self.items.lock().unwrap().insert(account.into(), value.into());
        }
    }

    impl KeyStore for Items {
        fn read(&self, account: &str) -> Result<Option<String>, String> {
            *self.reads.lock().unwrap() += 1;
            Ok(self.items.lock().unwrap().get(account).cloned())
        }
    }

    const MARKER: &str = "sk-marker-7f3a91c2";

    struct World {
        hub: ProviderHub,
        keys: Arc<Items>,
    }

    /// A hub whose Keychain is `keys` and whose settings are `file`. Retries wait a few milliseconds.
    fn world(file: Value) -> World {
        let keys = Arc::new(Items::default());
        let hub = ProviderHub::new(keys.clone());
        hub.set(&parse(&file.to_string(), &|_| None).unwrap());
        hub.tune(Limits { head: Duration::from_millis(600), idle: Duration::from_millis(600), connect: Duration::from_secs(2), body: 1 << 20 }, Retry { waits: [Duration::from_millis(5), Duration::from_millis(10)], budget: Duration::from_secs(1), after_max: Duration::from_millis(50) });
        World { hub, keys }
    }

    fn at(fake: &Fake, id: &str) -> Value {
        json!({"providers": {id: {"base_url": fake.url()}}})
    }

    fn sse(events: &[(&str, &str)]) -> String {
        events.iter().map(|(e, d)| if e.is_empty() { format!("data: {d}\n\n") } else { format!("event: {e}\ndata: {d}\n\n") }).collect()
    }

    fn anthropic_ok(pieces: &[&str]) -> String {
        let mut ev = vec![("message_start", r#"{"type":"message_start","message":{"usage":{"input_tokens":12,"cache_read_input_tokens":5,"output_tokens":1}}}"#.to_string())];
        for p in pieces {
            ev.push(("content_block_delta", json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": p}}).to_string()));
        }
        ev.push(("message_delta", r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":9}}"#.into()));
        ev.push(("message_stop", r#"{"type":"message_stop"}"#.into()));
        ev.iter().map(|(e, d)| format!("event: {e}\ndata: {d}\n\n")).collect()
    }

    fn openai_ok(pieces: &[&str]) -> String {
        let mut s: String = pieces.iter().map(|p| format!("data: {}\n\n", json!({"choices": [{"delta": {"content": p}, "finish_reason": null}]}))).collect();
        s += "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":20,\"completion_tokens\":4,\"prompt_tokens_details\":{\"cached_tokens\":8}}}\n\ndata: [DONE]\n\n";
        s
    }

    fn ollama_ok(pieces: &[&str]) -> String {
        let mut s: String = pieces.iter().map(|p| format!("{}\n", json!({"message": {"role": "assistant", "content": p}, "done": false}))).collect();
        s += "{\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":30,\"eval_count\":6}\n";
        s
    }

    /// The conversation a hub opens for `id`, and what a turn of "hi" gave: its text and the events it passed on.
    async fn ask(w: &World, id: &str) -> (Result<String, String>, Vec<String>) {
        let backend = HttpBackend::new(w.hub.clone(), providers::table(id).unwrap());
        let mut conv = match backend.open("m", "system text", "", Some("warm")).await {
            Ok(c) => c,
            Err(e) => return (Err(e), vec![]),
        };
        // This request has no fallback. The provider chain marks its last conversation the same way.
        conv.alone(true);
        let mut evs = vec![];
        let r = conv.turn(json!([{"type": "text", "text": "hi"}]), &mut |ev| evs.push(match ev {
            TurnEv::FirstToken => "first".to_string(),
            TurnEv::Text(t) => t.to_string(),
        }))
        .await;
        (r, evs)
    }

    fn approve(w: &World, fake: &Fake, id: &str) {
        w.keys.put(&format!("{id} http://127.0.0.1:{}", fake.port), "none");
    }

    #[tokio::test]
    async fn every_wire_gives_the_same_text_in_every_byte_split_of_its_stream() {
        let texts = ["Hel", "lo ", "wor", "ld \u{1f600}", "!\n"];
        for (id, body) in [("custom", anthropic_ok(&texts)), ("custom-openai", openai_ok(&texts)), ("ollama", ollama_ok(&texts))] {
            // The stream in pieces of every size, with a pause between them so each piece arrives alone.
            for n in [1usize, 2, 3, 5, 7, 13, 64, body.len()] {
                let pieces: Vec<Vec<u8>> = chunked("text/event-stream", &[body.as_str()]).chunks(n).map(<[u8]>::to_vec).collect();
                let fake = Fake::start(vec![Reply::Pieces(pieces, if n <= 3 { Duration::from_millis(1) } else { Duration::ZERO })]);
                let w = world(at(&fake, id));
                approve(&w, &fake, id);
                let (r, _) = ask(&w, id).await;
                assert_eq!(r.as_deref(), Ok("Hello world \u{1f600}!\n"), "{id} split {n}");
            }
        }
    }

    #[tokio::test]
    async fn text_reaches_the_caller_as_it_arrives_and_tokens_are_counted() {
        let fake = Fake::start(vec![Reply::Pieces(vec![chunked("text/event-stream", &[anthropic_ok(&["a", "b", "c"]).as_str()])], Duration::ZERO)]);
        let w = world(at(&fake, "custom"));
        approve(&w, &fake, "custom");
        let (r, evs) = ask(&w, "custom").await;
        assert_eq!(r.as_deref(), Ok("abc"));
        assert_eq!(evs, ["first", "a", "ab", "abc"]);
        let backend = HttpBackend::new(w.hub.clone(), providers::table("custom").unwrap());
        let mut conv = backend.open("m", "s", "", None).await.unwrap();
        conv.turn(json!("hi"), &mut |_| {}).await.unwrap();
        assert_eq!(conv.tokens(), Some(Tokens { input: 17, cached: 5, output: 9 }));
        assert_eq!(conv.context(), Some(CONTEXT_UNKNOWN));
    }

    #[tokio::test]
    async fn a_stream_that_is_cut_or_fails_inside_a_200_or_hits_its_limit_is_an_error() {
        let cut = |s: String| Reply::Raw(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{s}").into_bytes());
        let anth = anthropic_ok(&["run ", "a line"]);
        let no_stop = anth[..anth.find("event: message_stop").unwrap()].to_string();
        let limit = anth.replace("end_turn", "max_tokens");
        let inside = sse(&[("error", r#"{"type":"error","error":{"type":"overloaded_error","message":"x"}}"#)]);
        let openai_cut = openai_ok(&["a"]).replace("data: [DONE]\n\n", "");
        let openai_len = openai_ok(&["a"]).replace("\"stop\"", "\"length\"");
        let openai_err = sse(&[("", r#"{"error":{"message":"The model `x` does not exist","code":"model_not_found"}}"#)]);
        let ollama_cut = ollama_ok(&["a"]).replace("{\"done\":true", "{\"done\":false");
        let ollama_len = ollama_ok(&["a"]).replace("\"stop\"", "\"length\"");
        let ollama_err = "{\"error\":\"model 'x' not found\"}\n".to_string();
        for (id, body, want) in [
            ("custom", no_stop, "custom_model"),
            ("custom", limit, "custom_model"),
            ("custom", inside, "custom_busy"),
            ("custom-openai", openai_cut, "custom-openai_model"),
            ("custom-openai", openai_len, "custom-openai_model"),
            ("custom-openai", openai_err, "custom-openai_no_model"),
            ("ollama", ollama_cut, "ollama_model"),
            ("ollama", ollama_len, "ollama_model"),
            ("ollama", ollama_err, "ollama_no_model"),
        ] {
            let fake = Fake::start(vec![cut(body)]);
            let w = world(at(&fake, id));
            approve(&w, &fake, id);
            let (r, _) = ask(&w, id).await;
            assert_eq!(r, Err(want.to_string()), "{id}");
        }
        // An empty answer is an error as well.
        let fake = Fake::start(vec![cut(anthropic_ok(&[]))]);
        let w = world(at(&fake, "custom"));
        approve(&w, &fake, "custom");
        assert_eq!(ask(&w, "custom").await.0, Err("custom_model".into()));
    }

    #[tokio::test]
    async fn reasoning_never_reaches_the_caller_and_a_deepseek_command_is_unpacked() {
        let body = anthropic_ok(&["<thi", "nk>I should click", " the button</th", "ink>\n\n", "click #15\n", "<\u{ff5c}DSML\u{ff5c} invoke name=\"type \"hi\"\">\n", "done"]);
        let fake = Fake::start(vec![Reply::Raw(format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{body}").into_bytes())]);
        let w = world(at(&fake, "custom"));
        approve(&w, &fake, "custom");
        let (r, evs) = ask(&w, "custom").await;
        assert_eq!(r.as_deref(), Ok("click #15\ntype \"hi\"\ndone"));
        assert!(evs.iter().all(|e| !e.contains("think") && !e.contains("should click") && !e.contains("DSML")), "{evs:?}");
        // The thinking blocks of Anthropic's own wire are not text either.
        let thinking = r#"{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"secret thoughts"}}"#;
        let ok = anthropic_ok(&["answer"]).replace("event: content_block_delta", &format!("event: content_block_delta\ndata: {thinking}\n\nevent: content_block_delta"));
        let fake = Fake::start(vec![Reply::Raw(format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{ok}").into_bytes())]);
        let w = world(at(&fake, "custom"));
        approve(&w, &fake, "custom");
        assert_eq!(ask(&w, "custom").await.0.as_deref(), Ok("answer"));
    }

    #[test]
    fn what_the_reader_sees_only_grows_and_hides_what_may_still_become_markup() {
        let raw = "<think>plan: click</think>\nclick #1\n<\u{ff5c}DSML\u{ff5c} invoke name=\"key cmd+t</\u{ff5c}DSML\u{ff5c} parameter>\n<\u{ff5c}DSML\u{ff5c} calls>\nsay caf\u{e9} \u{1f600}\n</think>";
        let full = visible(raw, true);
        assert_eq!(full, "click #1\nkey cmd+t\nsay caf\u{e9} \u{1f600}\n");
        for i in (0..=raw.len()).filter(|i| raw.is_char_boundary(*i)) {
            let part = visible(&raw[..i], false);
            assert!(full.starts_with(&part), "{i}: {part:?} is not the start of {full:?}");
        }
        // A tag that has not been completed waits. At the end it is only text.
        assert_eq!(visible("go <thi", false), "go ");
        assert_eq!(visible("go <thi", true), "go <thi");
        assert_eq!(visible("<think>never closed", true), "");
        assert_eq!(visible("click #1\n<\u{ff5c}DS", false), "click #1\n");
        assert_eq!(visible("a < b and <b>", false), "a < b and <b>");
    }

    #[tokio::test]
    async fn a_busy_answer_before_any_text_is_asked_again_and_an_error_after_text_is_not() {
        let busy = status(503, "", r#"{"error":{"type":"overloaded_error"}}"#);
        let ok = Reply::Raw(format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{}", anthropic_ok(&["fine"])).into_bytes());
        let fake = Fake::start(vec![busy, ok]);
        let w = world(at(&fake, "custom"));
        approve(&w, &fake, "custom");
        assert_eq!(ask(&w, "custom").await.0.as_deref(), Ok("fine"));
        assert_eq!(fake.requests().len(), 2);

        // Two tries and then it gives up.
        let fake = Fake::start(vec![status(429, "", "{}")]);
        let w = world(at(&fake, "custom"));
        approve(&w, &fake, "custom");
        assert_eq!(ask(&w, "custom").await.0, Err("custom_limit".into()));
        assert_eq!(fake.requests().len(), 3, "the first and two retries");

        // After text, the turn fails and nothing is asked again.
        let cut_after_text = anthropic_ok(&["partial"]).replace("event: message_delta", "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\"}}\n\nevent: message_delta");
        let fake = Fake::start(vec![Reply::Raw(format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{cut_after_text}").into_bytes())]);
        let w = world(at(&fake, "custom"));
        approve(&w, &fake, "custom");
        let (r, evs) = ask(&w, "custom").await;
        assert_eq!(r, Err("custom_busy".into()));
        assert_eq!(evs, ["first", "partial"]);
        assert_eq!(fake.requests().len(), 1);
    }

    #[tokio::test]
    async fn answers_that_a_retry_cannot_mend_are_not_retried_and_say_what_is_wrong() {
        for (status_code, body, want) in [
            (401, "{}", "custom_bad_key"),
            (402, "{}", "custom_no_credit"),
            (403, "{}", "custom_bad_key"),
            (404, "{}", "custom_no_model"),
            (413, "{}", "custom_too_large"),
            (429, r#"{"error":{"type":"insufficient_quota"}}"#, "custom_no_credit"),
            (400, r#"{"error":{"message":"prompt is too long: 300000 tokens"}}"#, "custom_too_large"),
            (400, r#"{"error":{"message":"this model does not support image input"}}"#, "custom_no_images"),
            (400, r#"{"error":{"message":"something else"}}"#, "custom_model"),
        ] {
            let fake = Fake::start(vec![status(status_code, "", body)]);
            let w = world(at(&fake, "custom"));
            approve(&w, &fake, "custom");
            assert_eq!(ask(&w, "custom").await.0, Err(want.to_string()), "{status_code}");
            assert_eq!(fake.requests().len(), 1, "{status_code}");
        }
    }

    #[test]
    fn the_retry_rule_waits_at_most_twice_within_its_budget_and_not_for_a_long_retry_after() {
        let r = Retry::default();
        let ms = Duration::from_millis;
        let wait = |attempt, spent, after: Option<u64>, alone, what| r.wait(attempt, ms(spent), after.map(Duration::from_secs), alone, what, 0.5);
        assert_eq!(wait(0, 0, None, true, "busy"), Some(ms(400)));
        assert_eq!(wait(1, 500, None, true, "limit"), Some(ms(1200)));
        assert_eq!(wait(2, 2000, None, true, "busy"), None, "two retries at most");
        assert_eq!(wait(1, 0, None, false, "busy"), None, "once when another model can take over");
        assert_eq!(wait(0, 0, Some(2), true, "limit"), Some(ms(2000)), "a short Retry-After is waited for");
        assert_eq!(wait(0, 0, Some(4), true, "limit"), None, "a long one is left to the fallback");
        assert_eq!(wait(1, 5000, None, true, "busy"), None, "the budget of 6 s");
        for never in ["bad_key", "no_credit", "no_model", "too_large", "not_running", "tls", "model"] {
            assert_eq!(wait(0, 0, None, true, never), None, "{never}");
        }
        assert_eq!(wait(0, 0, None, true, "offline"), Some(ms(400)));
        assert_eq!(r.wait(0, ms(0), None, true, "busy", 0.0), Some(ms(300)));
        assert_eq!(r.wait(0, ms(0), None, true, "busy", 1.0), Some(ms(500)));
    }

    #[tokio::test]
    async fn the_key_is_sent_only_over_a_secure_connection_to_the_address_the_user_approved() {
        // The fake provider speaks TLS with a certificate that tests trust.
        let fake = Fake::start_tls(vec![ok_stream(&anthropic_ok(&["ok"]))]);
        let url = format!("https://localhost:{}", fake.port);
        let w = world(json!({"providers": {"custom": {"base_url": url}}}));
        w.keys.put(&format!("custom https://localhost:{}", fake.port), MARKER);
        assert_eq!(ask(&w, "custom").await.0.as_deref(), Ok("ok"));
        let seen = &fake.requests()[0];
        assert!(seen.head.contains(&format!("x-api-key: {MARKER}\r\n")) && seen.head.contains(&format!("Authorization: Bearer {MARKER}\r\n")));
        // The body and the address hold no key.
        assert!(!String::from_utf8_lossy(&seen.body).contains(MARKER));

        // The same key at a plain http address: refused before any connection.
        let plain = Fake::start(vec![ok_stream(&anthropic_ok(&["no"]))]);
        let w = world(at(&plain, "custom"));
        w.keys.put(&format!("custom http://127.0.0.1:{}", plain.port), MARKER);
        assert_eq!(ask(&w, "custom").await.0, Err("custom_tls".into()));
        assert_eq!(plain.requests().len(), 0);
    }

    fn ok_stream(body: &str) -> Reply {
        // Frame a complete response even when the test server closes without a TLS close_notify.
        Reply::Raw(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).into_bytes())
    }

    #[tokio::test]
    async fn a_key_the_provider_echoes_back_is_in_no_error_no_state_and_no_log_line() {
        let fake = Fake::start_tls(vec![status(401, "", &format!("{{\"error\":{{\"message\":\"Incorrect API key provided: {MARKER}\"}}}}"))]);
        let w = world(json!({"providers": {"custom-openai": {"base_url": format!("https://localhost:{}", fake.port)}}}));
        w.keys.put(&format!("custom-openai https://localhost:{}", fake.port), MARKER);
        let (r, evs) = ask(&w, "custom-openai").await;
        assert_eq!(r, Err("custom-openai_bad_key".into()));
        w.hub.refresh(None).await;
        let shown = format!("{r:?} {evs:?} {:?} {}", w.hub.states(), serde_json::to_string(&w.hub.states().iter().map(|p| (&p.id, p.has_key, &p.origin)).collect::<Vec<_>>()).unwrap());
        assert!(!shown.contains(MARKER), "{shown}");
        let state = w.hub.states().into_iter().find(|p| p.id == "custom-openai").unwrap();
        assert_eq!((state.state, state.has_key), (ProviderStatus::Not(ProviderCode::BadKey), true));
    }

    #[tokio::test]
    async fn a_new_address_has_no_consent_and_the_new_host_gets_no_request() {
        let old = Fake::start(vec![ok_stream(&anthropic_ok(&["old"]))]);
        let new = Fake::start(vec![ok_stream(&anthropic_ok(&["new"]))]);
        let w = world(at(&old, "custom"));
        approve(&w, &old, "custom");
        assert_eq!(ask(&w, "custom").await.0.as_deref(), Ok("old"));
        // settings.json now names another address. The item of the old one does not follow it.
        let changed = w.hub.set(&parse(&at(&new, "custom").to_string(), &|_| None).unwrap());
        assert_eq!(changed, ["custom"]);
        assert_eq!(ask(&w, "custom").await.0, Err("custom_not_approved".into()));
        assert_eq!(new.requests().len(), 0, "no request at all");
        // The user allows the new one, and then it is asked.
        approve(&w, &new, "custom");
        assert_eq!(ask(&w, "custom").await.0.as_deref(), Ok("new"));
        // And back: the old consent was never taken away, but this conversation is a new one.
        assert_eq!(old.requests().len(), 1);
    }

    #[tokio::test]
    async fn a_conversation_that_is_open_does_not_follow_a_new_address() {
        let old = Fake::start(vec![ok_stream(&anthropic_ok(&["old"]))]);
        let new = Fake::start(vec![ok_stream(&anthropic_ok(&["new"]))]);
        let w = world(at(&old, "custom"));
        approve(&w, &old, "custom");
        approve(&w, &new, "custom");
        let backend = HttpBackend::new(w.hub.clone(), providers::table("custom").unwrap());
        let mut conv = backend.open("m", "s", "", None).await.unwrap();
        w.hub.set(&parse(&at(&new, "custom").to_string(), &|_| None).unwrap());
        assert_eq!(conv.turn(json!("hi"), &mut |_| {}).await, Err("custom_not_approved".into()));
        assert_eq!((old.requests().len(), new.requests().len()), (0, 0));
    }

    #[tokio::test]
    async fn an_address_the_file_got_wrong_is_never_replaced_by_another() {
        // `providers.ollama` is refused (a bad images value), so the default address is not used in its place.
        let fake = Fake::start(vec![Reply::Raw(ollama_ok(&["x"]).into_bytes())]);
        let w = world(json!({"providers": {"ollama": {"base_url": fake.url(), "images": "sometimes"}}}));
        w.keys.put("ollama http://localhost:11434", "none");
        assert_eq!(ask(&w, "ollama").await.0, Err("ollama_not_approved".into()));
        assert_eq!(fake.requests().len(), 0);
        // A custom address that was never set has none.
        let w = world(json!({}));
        assert_eq!(ask(&w, "custom").await.0, Err("custom_not_approved".into()));
    }

    #[tokio::test]
    async fn without_an_item_nothing_is_asked_and_a_machine_on_the_network_needs_its_own_switch() {
        let fake = Fake::start(vec![ok_stream(&anthropic_ok(&["x"]))]);
        let w = world(at(&fake, "custom"));
        assert_eq!(ask(&w, "custom").await.0, Err("custom_not_approved".into()));
        // A provider with a fixed address and no key says so.
        let w = world(json!({}));
        assert_eq!(ask(&w, "gemini").await.0, Err("gemini_no_key".into()));
        // A consent item without a key is not enough for a provider that needs one.
        w.keys.put("gemini https://generativelanguage.googleapis.com:443", "none");
        w.hub.forget("gemini");
        assert_eq!(ask(&w, "gemini").await.0, Err("gemini_no_key".into()));
        // A machine on the network over plain http: the plain consent is not the second switch.
        let w = world(json!({"providers": {"custom-openai": {"base_url": "http://192.168.1.77:1234/v1"}}}));
        w.keys.put("custom-openai http://192.168.1.77:1234", "none");
        assert_eq!(ask(&w, "custom-openai").await.0, Err("custom-openai_not_approved".into()));
        // Nor may a key go there.
        w.keys.put("custom-openai http://192.168.1.77:1234", MARKER);
        w.hub.forget("custom-openai");
        assert_eq!(ask(&w, "custom-openai").await.0, Err("custom-openai_tls".into()));
        // Plain http to a name on the internet is refused with or without consent.
        let w = world(json!({"providers": {"custom-openai": {"base_url": "http://api.example.com/v1"}}}));
        w.keys.put("custom-openai http://api.example.com:80", "network");
        assert_eq!(ask(&w, "custom-openai").await.0, Err("custom-openai_tls".into()));
    }

    #[tokio::test]
    async fn a_conversation_that_opens_sends_nothing_and_a_key_is_read_once_while_it_is_fresh() {
        let fake = Fake::start(vec![ok_stream(&anthropic_ok(&["x"]))]);
        let w = world(at(&fake, "custom"));
        approve(&w, &fake, "custom");
        let backend = HttpBackend::new(w.hub.clone(), providers::table("custom").unwrap());
        let mut convs = vec![];
        for _ in 0..3 {
            convs.push(backend.open("m", "s", "", Some("Warm-up, no screenshot yet.")).await.unwrap());
        }
        assert_eq!(fake.requests().len(), 0, "a warm-up is not sent");
        assert_eq!(*w.keys.reads.lock().unwrap(), 1);
        // The app wrote or removed an item: the next request reads it again.
        w.hub.forget("custom");
        w.keys.items.lock().unwrap().clear();
        assert_eq!(backend.open("m", "s", "", None).await.err(), Some("custom_not_approved".into()));
        assert_eq!(*w.keys.reads.lock().unwrap(), 2);
    }

    #[tokio::test]
    async fn a_dropped_turn_keeps_its_text_as_an_unfinished_answer_and_the_next_turn_goes_on() {
        let event = |t: &str| sse(&[("content_block_delta", &json!({"type": "content_block_delta", "delta": {"type": "text_delta", "text": t}}).to_string())]);
        let slow = Reply::Pieces(vec![format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{}", event("half an ans")).into_bytes(), event("wer").into_bytes()], Duration::from_millis(600));
        let fake = Fake::start(vec![slow, ok_stream(&anthropic_ok(&["whole"]))]);
        let w = world(at(&fake, "custom"));
        approve(&w, &fake, "custom");
        let backend = HttpBackend::new(w.hub.clone(), providers::table("custom").unwrap());
        let mut conv = backend.open("m", "s", "", None).await.unwrap();
        let mut heard = String::new();
        let mut record = |ev: TurnEv<'_>| {
            if let TurnEv::Text(t) = ev {
                heard = t.to_string();
            }
        };
        let first = conv.turn(json!("one"), &mut record);
        assert!(tokio::time::timeout(Duration::from_millis(150), first).await.is_err(), "the caller gave up");
        assert!(conv.interrupt().await);
        conv.turn(json!("two"), &mut |_| {}).await.unwrap();
        let second: Value = serde_json::from_slice(&fake.requests()[1].body).unwrap();
        let said: Vec<(String, String)> = second["messages"].as_array().unwrap().iter().map(|m| (m["role"].as_str().unwrap().into(), m["content"][0]["text"].as_str().unwrap().into())).collect();
        assert_eq!(heard, "half an ans");
        assert_eq!(said, [("user".into(), "one".into()), ("assistant".into(), "half an ans".into()), ("user".into(), "two".into())]);
        // The late text of the dropped turn is not in the answer of the next one.
    }

    #[test]
    fn each_wire_gets_its_own_form_of_the_same_conversation() {
        let history = vec![
            json!({"role": "user", "content": [{"type": "text", "text": "what is this"}, {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}]}),
            assistant("a button"),
            json!({"role": "user", "content": [{"type": "text", "text": "click it"}]}),
        ];
        let body = |id: &str| -> Value { serde_json::from_slice(&encode(providers::table(id).unwrap(), "m1", "be brief", &history)).unwrap() };
        let a = body("anthropic");
        assert_eq!((a["model"].as_str(), a["stream"].as_bool(), a["max_tokens"].as_u64()), (Some("m1"), Some(true), Some(4096)));
        assert_eq!(a["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(a["messages"][2]["content"][0]["cache_control"]["type"], "ephemeral", "the newest user block");
        assert!(a["messages"][0]["content"][1].get("cache_control").is_none());
        assert_eq!(a["messages"][0]["content"][1]["source"]["data"], "AAAA");
        let o = body("openai");
        assert_eq!(o["messages"][0], json!({"role": "system", "content": "be brief"}));
        assert_eq!(o["messages"][1]["content"][1]["image_url"]["url"], "data:image/png;base64,AAAA");
        assert_eq!(o["messages"][2], json!({"role": "assistant", "content": "a button"}));
        assert_eq!((o["max_completion_tokens"].as_u64(), o.get("max_tokens")), (Some(4096), None));
        assert_eq!(o["stream_options"]["include_usage"], true);
        assert_eq!((body("groq")["max_tokens"].as_u64(), body("groq").get("max_completion_tokens")), (Some(4096), None));
        let l = body("ollama");
        assert_eq!(l["messages"][1], json!({"role": "user", "content": "what is this", "images": ["AAAA"]}));
        assert_eq!((l["think"].clone(), l["keep_alive"].clone(), l["options"]["num_ctx"].clone()), (json!(false), json!("30m"), json!(16384)));
    }

    #[tokio::test]
    async fn a_twenty_step_task_on_a_model_of_16000_tokens_never_sends_more_than_it_holds() {
        let fake = Fake::start((0..20).map(|_| ok_stream(&anthropic_ok(&["step done. ".repeat(30).as_str()]))).collect());
        let w = world(json!({"providers": {"custom": {"base_url": fake.url(), "images": "on"}}}));
        approve(&w, &fake, "custom");
        let backend = HttpBackend::new(w.hub.clone(), providers::table("custom").unwrap());
        // A model that sees pictures: the screen goes with every step.
        let mut conv = backend.open("claude-m", "system ".repeat(300).as_str(), "", None).await.unwrap();
        let picture = json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}});
        for step in 0..20 {
            let text = format!("step {step}: {}", "the screen lists many controls. ".repeat(80));
            conv.turn(json!([{"type": "text", "text": text}, picture]), &mut |_| {}).await.unwrap();
        }
        let sizes: Vec<usize> = fake
            .requests()
            .iter()
            .map(|r| {
                let v: Value = serde_json::from_slice(&r.body).unwrap();
                v["messages"].as_array().unwrap().iter().map(estimate).sum::<usize>() + estimate(&json!(v["system"][0]["text"].as_str().unwrap()))
            })
            .collect();
        assert!(sizes.iter().all(|s| *s <= 16_000 - 4096), "{sizes:?}");
        // The newest message is always there, and old pictures were left out before old words.
        let last: Value = serde_json::from_slice(&fake.requests()[19].body).unwrap();
        assert!(last["messages"].as_array().unwrap().last().unwrap()["content"][0]["text"].as_str().unwrap().starts_with("step 19"));
        assert_eq!(last["messages"][0]["role"], "user");
        assert_eq!(last["messages"].as_array().unwrap().last().unwrap()["content"][1]["type"], "image");
        let too_big = json!([{"type": "text", "text": "x".repeat(36_000)}]);
        assert_eq!(conv.turn(too_big, &mut |_| {}).await, Err("custom_too_large".into()));
        assert_eq!(fake.requests().len(), 20, "a request that cannot fit is never sent");
        conv.turn(json!([{"type": "text", "text": "shorter request"}]), &mut |_| {}).await.unwrap();
        let next: Value = serde_json::from_slice(&fake.requests()[20].body).unwrap();
        let messages = next["messages"].as_array().unwrap();
        assert_eq!(messages.last().unwrap()["content"][0]["text"], "shorter request");
        assert!(messages.iter().any(|m| m["content"][0]["text"].as_str().is_some_and(|t| t.starts_with("step 19"))));
    }

    #[tokio::test]
    async fn a_picture_goes_only_to_a_model_that_sees_and_a_text_only_one_is_told_so_before_any_request() {
        let fake = Fake::start(vec![ok_stream(&anthropic_ok(&["x"]))]);
        let w = world(json!({"providers": {"custom": {"base_url": fake.url(), "images": "off"}}}));
        approve(&w, &fake, "custom");
        let backend = HttpBackend::new(w.hub.clone(), providers::table("custom").unwrap());
        let mut conv = backend.open("m", "s", "", None).await.unwrap();
        assert!(!conv.sees_images());
        let picture = json!([{"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}]);
        assert_eq!(conv.turn(picture.clone(), &mut |_| {}).await, Err("custom_no_images".into()));
        assert_eq!(fake.requests().len(), 0);
        for (images, want) in [("on", true), ("auto", false)] {
            let w = world(json!({"providers": {"custom": {"base_url": fake.url(), "images": images}}}));
            approve(&w, &fake, "custom");
            let conv = HttpBackend::new(w.hub.clone(), providers::table("custom").unwrap()).open("m", "s", "", None).await.unwrap();
            assert_eq!(conv.sees_images(), want, "{images}");
        }
    }

    #[tokio::test]
    async fn the_model_list_and_the_connection_test_reach_the_provider_and_answer_with_codes() {
        let models = r#"{"data":[{"id":"models/a-1"},{"id":"b/c"},{"id":"a-1"},{"id":"has space"}]}"#;
        let fake = Fake::start(vec![ok("application/json", models), ok_stream(&openai_ok(&["ok"])), status(401, "", "{}")]);
        let w = world(at(&fake, "custom-openai"));
        approve(&w, &fake, "custom-openai");
        assert_eq!(w.hub.models("custom-openai").await, Ok(vec!["a-1".to_string(), "b/c".to_string()]));
        let first_ms = w.hub.test("custom-openai", "a-1").await.unwrap();
        assert!(first_ms < 5000);
        let reqs = fake.requests();
        assert!(reqs[0].head.starts_with("GET /models HTTP/1.1"), "{}", reqs[0].head);
        let sent: Value = serde_json::from_slice(&reqs[1].body).unwrap();
        assert_eq!(sent["model"], "a-1");
        assert_eq!(sent["messages"][1]["content"], "Reply with the word ok.", "the test holds nothing of the user's");
        assert_eq!(w.hub.test("custom-openai", "a-1").await, Err("custom-openai_bad_key".into()));
        // Ollama lists its models in its own form, and a missing one is not running.
        let fake = Fake::start(vec![ok("application/json", r#"{"models":[{"name":"qwen3-vl:8b"},{"name":"gemma4"}]}"#)]);
        let w = world(at(&fake, "ollama"));
        approve(&w, &fake, "ollama");
        assert_eq!(w.hub.models("ollama").await, Ok(vec!["qwen3-vl:8b".to_string(), "gemma4".to_string()]));
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let w = world(json!({"providers": {"ollama": {"base_url": format!("http://127.0.0.1:{port}")}}}));
        w.keys.put(&format!("ollama http://127.0.0.1:{port}"), "none");
        assert_eq!(w.hub.models("ollama").await, Err("ollama_not_running".into()));
        assert_eq!(w.hub.test("nobody", "x").await, Err("no_provider".into()));
    }

    #[tokio::test]
    async fn the_state_of_each_provider_says_what_the_user_can_do() {
        let fake = Fake::start(vec![ok_stream("")]);
        let w = world(json!({"providers": {"ollama": {"base_url": fake.url()}, "custom": {"base_url": "https://llm.example.com/v1"}}}));
        assert!(w.hub.states().is_empty(), "until the Keychain was read");
        approve(&w, &fake, "ollama");
        w.keys.put("openai https://api.openai.com:443", MARKER);
        w.keys.put("gemini https://generativelanguage.googleapis.com:443", "none");
        w.hub.refresh(None).await;
        let by = |id: &str| w.hub.states().into_iter().find(|p| p.id == id).unwrap();
        let tell = |p: &ProviderState| (p.state, p.has_key, p.approved, p.place, p.origin.clone());
        assert_eq!(tell(&by("openai")), (ProviderStatus::Ready, true, true, Some(Where::Internet), Some("https://api.openai.com:443".into())));
        assert_eq!(tell(&by("ollama")), (ProviderStatus::Ready, false, true, Some(Where::ThisMac), Some(format!("http://127.0.0.1:{}", fake.port))));
        assert_eq!(by("gemini").state, ProviderStatus::Not(ProviderCode::NoKey));
        assert_eq!(by("anthropic").state, ProviderStatus::Not(ProviderCode::NoKey));
        assert_eq!(tell(&by("custom")), (ProviderStatus::Not(ProviderCode::NotApproved), false, false, Some(Where::Internet), Some("https://llm.example.com:443".into())));
        assert_eq!(by("custom-openai").origin, None, "no address is guessed");
        assert!(w.hub.states().iter().all(|p| !p.tested), "nobody ran one with a real key");
        assert_eq!(w.hub.states().len(), TABLE.len() + 1, "the table, and OpenCode after it");
        assert_eq!(w.hub.states().last().map(|p| p.id.as_str()), Some("opencode"));
        assert!(!format!("{:?}", w.hub.states()).contains(MARKER));
    }

    #[tokio::test]
    async fn a_key_that_could_not_be_a_header_is_refused_before_any_request() {
        let fake = Fake::start(vec![ok_stream(&anthropic_ok(&["x"]))]);
        let w = world(json!({"providers": {"custom": {"base_url": format!("https://localhost:{}", fake.port)}}}));
        w.keys.put(&format!("custom https://localhost:{}", fake.port), "sk-a\r\nHost: evil.example.com");
        assert_eq!(ask(&w, "custom").await.0, Err("custom_bad_key".into()));
        assert_eq!(fake.requests().len(), 0);
    }

    #[test]
    fn a_status_and_what_its_text_names_become_one_code() {
        for (status, text, want) in [
            (200, "Rate limit reached", "limit"),
            (200, "The server is overloaded", "busy"),
            (400, "Invalid API key", "bad_key"),
            (400, "Your credit balance is too low", "no_credit"),
            (400, "maximum context length is 8192 tokens", "too_large"),
            (400, "The model `foo` does not exist", "no_model"),
            (400, "images are not supported by this model", "no_images"),
            (500, "", "busy"),
            (529, "", "busy"),
            (418, "", "model"),
        ] {
            assert_eq!(classify(status, text), want, "{status} {text}");
        }
    }

    /// A turn of `text` on `model` with `effort`, in a conversation of its own.
    async fn turn_on(w: &World, id: &str, model: &str, effort: &str, text: &str) -> (Result<String, String>, Box<dyn Conversation>) {
        let backend = HttpBackend::new(w.hub.clone(), providers::table(id).unwrap());
        let mut conv = backend.open(model, "system text", effort, None).await.unwrap();
        let r = conv.turn(json!([{"type": "text", "text": text}]), &mut |_| {}).await;
        (r, conv)
    }

    fn sent(fake: &Fake, i: usize) -> Value {
        serde_json::from_slice(&fake.requests()[i].body).unwrap()
    }

    #[tokio::test]
    async fn a_model_that_refuses_the_effort_field_is_asked_again_without_it_and_remembered_for_its_address_and_model() {
        let refuse = status(400, "", r#"{"error":{"message":"Unsupported parameter: 'reasoning_effort' is not supported with this model.","type":"invalid_request_error"}}"#);
        let fake = Fake::start(vec![refuse, ok_stream(&openai_ok(&["one"])), ok_stream(&openai_ok(&["two"])), ok_stream(&openai_ok(&["three"]))]);
        let w = world(at(&fake, "custom-openai"));
        approve(&w, &fake, "custom-openai");
        assert_eq!(turn_on(&w, "custom-openai", "m", "low", "hi").await.0.as_deref(), Ok("one"));
        assert_eq!(sent(&fake, 0)["reasoning_effort"], "low");
        assert!(sent(&fake, 1).get("reasoning_effort").is_none(), "asked again without it");
        // Another conversation on the same model leaves it out at once. Another model starts from nothing.
        assert_eq!(turn_on(&w, "custom-openai", "m", "low", "hi").await.0.as_deref(), Ok("two"));
        assert!(sent(&fake, 2).get("reasoning_effort").is_none());
        assert_eq!(turn_on(&w, "custom-openai", "n", "low", "hi").await.0.as_deref(), Ok("three"));
        assert_eq!(sent(&fake, 3)["reasoning_effort"], "low");
        assert_eq!(fake.requests().len(), 4);
    }

    #[tokio::test]
    async fn a_model_that_refuses_the_value_is_given_the_next_level_and_at_last_none() {
        let value = || status(400, "", r#"{"error":{"message":"Invalid value: 'x'. Supported values for reasoning_effort are 'medium' and 'high'."}}"#);
        let fake = Fake::start(vec![value(), value(), value(), ok_stream(&openai_ok(&["ok"]))]);
        let w = world(at(&fake, "custom-openai"));
        approve(&w, &fake, "custom-openai");
        assert_eq!(turn_on(&w, "custom-openai", "m", "low", "hi").await.0.as_deref(), Ok("ok"));
        let levels: Vec<Option<String>> = (0..4).map(|i| sent(&fake, i)["reasoning_effort"].as_str().map(String::from)).collect();
        assert_eq!(levels, [Some("low".into()), Some("medium".into()), Some("high".into()), None]);
        // What a model took stays the floor: a strong tier that asks `medium` after a `low` was refused is not sent `low`.
        assert_eq!(w.hub.effort_for(&ProviderHub::learned_key(providers::table("custom-openai").unwrap(), &Origin::parse(&fake.url()).unwrap(), "m"), providers::table("custom-openai").unwrap(), "low"), None);
    }

    #[tokio::test]
    async fn an_error_that_is_not_about_the_effort_field_teaches_nothing() {
        let other = status(400, "", r#"{"error":{"message":"messages: text content blocks must be non-empty"}}"#);
        let fake = Fake::start(vec![other, ok_stream(&openai_ok(&["ok"]))]);
        let w = world(at(&fake, "custom-openai"));
        approve(&w, &fake, "custom-openai");
        assert_eq!(turn_on(&w, "custom-openai", "m", "low", "hi").await.0, Err("custom-openai_model".into()));
        assert_eq!(turn_on(&w, "custom-openai", "m", "low", "hi").await.0.as_deref(), Ok("ok"));
        assert_eq!(sent(&fake, 1)["reasoning_effort"], "low", "still sent");
    }

    #[tokio::test]
    async fn only_the_openai_style_wire_gets_an_effort_and_only_a_level_that_exists() {
        let fake = Fake::start(vec![ok_stream(&anthropic_ok(&["a"])), ok_stream(&openai_ok(&["b"])), ok_stream(&openai_ok(&["c"]))]);
        let w = world(at(&fake, "custom"));
        approve(&w, &fake, "custom");
        turn_on(&w, "custom", "m", "high", "hi").await.0.unwrap();
        let v = sent(&fake, 0);
        assert!(v.get("reasoning_effort").is_none() && v.get("thinking").is_none() && v.get("effort").is_none(), "{v}");
        let fake = Fake::start(vec![ok_stream(&openai_ok(&["b"])), ok_stream(&openai_ok(&["c"]))]);
        let w = world(at(&fake, "custom-openai"));
        approve(&w, &fake, "custom-openai");
        turn_on(&w, "custom-openai", "m", "extreme", "hi").await.0.unwrap();
        turn_on(&w, "custom-openai", "m", "", "hi").await.0.unwrap();
        assert!(sent(&fake, 0).get("reasoning_effort").is_none() && sent(&fake, 1).get("reasoning_effort").is_none());
    }

    #[tokio::test]
    async fn a_model_that_holds_less_than_assumed_is_asked_again_with_less_and_remembered() {
        let big = "x".repeat(30_000);
        let too_big = status(400, "", r#"{"error":{"message":"This model's maximum context length is 8192 tokens. Please reduce the length."}}"#);
        let fake = Fake::start(vec![ok_stream(&openai_ok(&["one"])), too_big, ok_stream(&openai_ok(&["two"])), ok_stream(&openai_ok(&["three"]))]);
        let w = world(at(&fake, "custom-openai"));
        approve(&w, &fake, "custom-openai");
        let backend = HttpBackend::new(w.hub.clone(), providers::table("custom-openai").unwrap());
        let mut conv = backend.open("m", "system text", "", None).await.unwrap();
        assert_eq!(conv.context(), Some(CONTEXT_UNKNOWN), "no number is made up");
        conv.turn(json!([{"type": "text", "text": big}]), &mut |_| {}).await.unwrap();
        assert_eq!(conv.turn(json!("next"), &mut |_| {}).await.as_deref(), Ok("two"));
        assert_eq!(conv.context(), Some(CONTEXT_UNKNOWN / 2));
        // The retry left the old turn out: only the question is there.
        assert_eq!(sent(&fake, 2)["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "user").count(), 1);
        // The next conversation of that model starts from what was learned. Another model does not.
        let again = backend.open("m", "system text", "", None).await.unwrap();
        assert_eq!(again.context(), Some(CONTEXT_UNKNOWN / 2));
        let other = backend.open("n", "system text", "", None).await.unwrap();
        assert_eq!(other.context(), Some(CONTEXT_UNKNOWN));
        assert_eq!(fake.requests().len(), 3, "one request was asked again, and no more");
    }

    #[tokio::test]
    async fn a_new_address_after_a_picker_change_never_gets_the_words_of_the_old_conversation() {
        let old = Fake::start(vec![ok_stream(&anthropic_ok(&["old answer"])), ok_stream(&anthropic_ok(&["more"]))]);
        let new = Fake::start(vec![ok_stream(&anthropic_ok(&["new answer"]))]);
        let w = world(at(&old, "custom"));
        approve(&w, &old, "custom");
        approve(&w, &new, "custom");
        let backend = HttpBackend::new(w.hub.clone(), providers::table("custom").unwrap());
        let mut first = backend.open("claude-m", "system one", "", None).await.unwrap();
        first.turn(json!([{"type": "text", "text": "SECRET-SCREEN-TEXT"}, {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "SECRETPIXELS"}}]), &mut |_| {}).await.unwrap();
        // The user picks the same provider at another address.
        w.hub.set(&parse(&at(&new, "custom").to_string(), &|_| None).unwrap());
        let mut second = backend.open("claude-m", "system two", "", None).await.unwrap();
        second.turn(json!("a new question"), &mut |_| {}).await.unwrap();
        let body = String::from_utf8(new.requests()[0].body.clone()).unwrap();
        for leaked in ["SECRET-SCREEN-TEXT", "SECRETPIXELS", "old answer", "system one"] {
            assert!(!body.contains(leaked), "{leaked} reached the new address");
        }
        assert_eq!(sent(&new, 0)["messages"].as_array().unwrap().len(), 1);
        // The old conversation does not move there either, and the old address is not asked again.
        assert_eq!(first.turn(json!("and again"), &mut |_| {}).await, Err("custom_not_approved".into()));
        assert_eq!((old.requests().len(), new.requests().len()), (1, 1));
    }

    #[test]
    fn no_row_of_the_table_states_a_context_that_was_not_read_from_its_documents() {
        // PK3b: the table fills a context size only from a provider's document. Until then 16,000 counts, and Ollama is the
        // one that is asked for a size of its own.
        for r in &TABLE {
            assert_eq!(r.context, if r.id == "ollama" { OLLAMA_CONTEXT } else { 0 }, "{}", r.id);
        }
        assert_eq!(CONTEXT_UNKNOWN, 16_000);
    }

    #[tokio::test]
    async fn the_hidden_reasoning_fields_of_every_wire_are_never_text_and_a_tool_call_is_never_an_answer() {
        let openai_think = format!("data: {}\n\n{}", json!({"choices": [{"delta": {"reasoning_content": "SECRET-THOUGHT"}, "finish_reason": null}]}), openai_ok(&["click #1\n", "done"]));
        let ollama_think = format!("{}\n{}", json!({"message": {"role": "assistant", "thinking": "SECRET-THOUGHT", "content": ""}, "done": false}), ollama_ok(&["click #1\n", "done"]));
        for (id, body) in [("custom-openai", openai_think), ("ollama", ollama_think)] {
            let fake = Fake::start(vec![ok_stream(&body)]);
            let w = world(at(&fake, id));
            approve(&w, &fake, id);
            let (r, evs) = ask(&w, id).await;
            assert_eq!(r.as_deref(), Ok("click #1\ndone"), "{id}");
            assert!(evs.iter().all(|e| !e.contains("SECRET")), "{id}: {evs:?}");
        }
        // The wire says the model stopped to call a tool: that is no answer, whatever text came before it.
        for (id, body) in [("custom", anthropic_ok(&["click #1\n"]).replace("end_turn", "tool_use")), ("custom-openai", openai_ok(&["click #1\n"]).replace("\"stop\"", "\"tool_calls\""))] {
            let fake = Fake::start(vec![ok_stream(&body)]);
            let w = world(at(&fake, id));
            approve(&w, &fake, id);
            assert_eq!(ask(&w, id).await.0, Err(format!("{id}_model")), "{id}");
        }
    }
}
