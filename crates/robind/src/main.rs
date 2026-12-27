use robind::eprintln;
use robind::ambient::{self, AOut, Ambient, Gate};
use robind::apps::{default_roots, AppIndex};
use robind::audit::Audit;
use robind::brain::{self, Brain, Pool, Session, TurnEv};
use robind::hands::{self, Format, Hands, Tier};
use robind::lang;
use robind::look::{self, Look};
use robind::diagram::{self, DgIn};
use robind::dot::{self, DOut, Dot};
use robind::diagram::split::{Part, Splitter};
use robind::engine::{self, Engine, Out};
use robind::guide::{self, Guides};
use robind::teach::{self, TOut, Teach};
use robind::contacts::{self, Contacts};
use robind::history::{self, History};
use robind::history_build;
use robind::agents::{self, Agents, GOut};
use robind::codemap;
use robind::jobs::{self, JOut, Jobs};
use robind::ipc::{act_owner, read_frame, write_frame, ActOwner, Incoming, Outgoing, TaskDo, TypedAs};
use robind::dropped::{Inbox, Subject};
use robind::mcp::{self, Hub, ToolInfo};
use robind::memory::{self, KeychainKey, Memory};
use robind::monitor::{self, MOut, Monitor};
use robind::notify::{self, Decide, NOut, Notify};
use robind::offers::{CardsUp, Offers, Unasked};
use robind::proactive::{self, Trigger, TriggerKind};
use robind::http_model::ProviderHub;
use robind::providers::{self, Chains, States};
use robind::reach::endpoint::{self, Inbound};
use robind::reach::Msg;
use robind::remote::{self, Remote};
use robind::rules::{self, FileStatus, Live, Me, Rules};
use robind::sign_in::{self, Account, End, SignIn};
use robind::settings::{
    self, Activity, ActivityStatus, Ai, AiStates, AiStatus, Connectors, JobState, MeState, Models, People, PeopleStatus, ProviderCode, Role, RulesState, Server, Settings, State, Work,
};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::UnixListener;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

mod headless;

/// With no app connected for this long, robind exits: it never outlives its app.
const ALONE_EXIT_MS: f64 = 5000.0;
/// How long robind waits for the first connection after it starts.
const FIRST_CONNECT_MS: f64 = 60_000.0;
/// Pause after a failed accept.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

/// The next connection on `l`.
async fn accept(l: &UnixListener) -> tokio::net::UnixStream {
    retried(|| l.accept()).await.0
}

/// An accept that fails (out of file descriptors) is tried again after a pause: the waiting connection stays queued,
/// so trying at once would spin the event loop. The first failure of a run is logged.
async fn retried<T, F: std::future::Future<Output = std::io::Result<T>>>(mut accept: impl FnMut() -> F) -> T {
    let mut said = false;
    loop {
        match accept().await {
            Ok(v) => return v,
            Err(e) => {
                if !std::mem::replace(&mut said, true) {
                    eprintln!("robind: accept failed kind={:?}", e.kind());
                }
                tokio::time::sleep(ACCEPT_RETRY).await;
            }
        }
    }
}
/// How often robind checks that the app that said hello is still running.
const PID_CHECK_MS: f64 = 1000.0;

/// The process `pid` is gone (not merely someone else's).
fn pid_gone(pid: i32) -> bool {
    // SAFETY: kill with signal 0 only checks that the process exists; it sends nothing.
    let result = unsafe { libc::kill(pid, 0) };
    result != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

/// Lines mode takes its limits from the settings: the steps, the picture rule and what the user's own use does.
fn hands_settings(hands: &mut Hands, s: &Settings) {
    hands.set_max_steps(s.max_steps.value);
    hands.set_take_over(s.take_over.value);
    hands.set_screenshots(s.screenshots.value);
    hands.set_picture_width(s.screenshot_width.value);
    // T1 to T4 change the model only when it is Automatic.
    hands.set_automatic(s.model_hands.value.is_none());
}

/// How a model turn in flight is stopped when nobody waits for its answer any more. A turn of lines mode is cancelled: it
/// interrupts its conversation and keeps it (K6). Any other is aborted with its conversation.
enum JobStop {
    Abort(tokio::task::AbortHandle),
    Cancel(robind::hands::worker::Cancel),
}

enum Ev {
    Connected { id: u64, tx: mpsc::UnboundedSender<Vec<u8>>, reader: JoinHandle<()>, writer: JoinHandle<()> },
    Msg(u64, Incoming),
    Closed(u64),
    /// From a Look model task: first token time, the marks array (complete), or the whole answer.
    LookFirst(String, u32, f64),
    LookMarks(String, u32, String),
    /// The answer's text so far.
    LookSay(String, u32, String),
    LookDone(String, u32, Result<String, String>),
    /// From a Hands model task: the whole answer to one plan.
    HandsDone(String, u32, Result<String, String>),
    /// Lines mode: a line of the model's text, complete, and the end of its turn (`ROBIN_HANDS_FORMAT=lines`).
    HandsLine(String, u32, lang::Line),
    HandsStreamEnd(String, u32, Result<(), String>),
    /// Eval only: a final transcript from the eval socket.
    Inject(String),
    /// P4: a connector tool call finished (its text, or an error), and the hub's tool list with how many servers failed.
    ToolDone(String, Result<String, String>),
    Tools(Vec<ToolInfo>, usize),
    /// P6: the phone link.
    Reach(Inbound),
    /// P5 ambient help: a need check or an answer job finished.
    AmbientDetect(u64, Result<String, String>),
    AmbientAnswer(u64, Result<String, String>),
    /// P5 running user monitor: a picture refresh or a stuck check finished.
    MonitorRefreshed(u64, Result<String, String>),
    MonitorChecked(u64, Result<String, String>),
    /// P5 notification summary: a decision job finished.
    NotifyDecided(u64, Result<String, String>),
    /// A demo guide from `robin-guide` (guide socket): its text, whether to run it now, and where the answer goes.
    GuideIn(String, bool, tokio::sync::oneshot::Sender<serde_json::Value>),
    /// Teaching mode: a lesson turn finished.
    TeachDone(String, Result<String, String>),
    /// Coding agents (docs/AGENTS.md): a hook event, a fresh session list (and a question's project), a run's end.
    AgentEvent(agents::Event),
    AgentEventLive(agents::Event, bool),
    AgentsScanned(u64, Vec<agents::Session>, Option<agents::Project>),
    AgentJobDone(String, Result<agents::Done, String>),
    /// "Open" found no app for the session in this folder.
    AgentNoWindow(Option<i32>, String),
    /// `robin-history refresh` ended: its exit code and when it started.
    HistoryDone(Option<i32>, f64),
    /// News that nobody asked for: its card, and what is said with it.
    News(Vec<Outgoing>),
    /// `graph.json` read and parsed on a worker thread (None: unreadable, the loaded graph stays).
    HistoryLoaded(Option<history::Loaded>),
    /// Explain tours (docs/TEACH.md section 9): the code to explain, found off the loop.
    ExplainFound(Result<Found, String>),
    /// A code map job (docs/JOBS.md): Codex's events so far, then its verified map (or why not).
    JobSteps(String, u32),
    /// A map job ended: the map's key (repository or document path), what it was made for (`codemap::ident`), the map.
    CodemapDone(String, Result<(PathBuf, String, codemap::Map, codemap::Stats), String>),
    /// The user's project folders, for "Robin, how does <name> work".
    Projects(Vec<(PathBuf, bool)>),
    /// The text of a request for the dot is on the clipboard, or not: its reference, whether that worked, and whether
    /// the dot's web page opens after it.
    DotCopied(String, bool, bool),
    /// settings.json changed on disk.
    Settings,
    /// A sign-in check answered: which AI, the check's number and what it found.
    Account(Ai, u32, Account),
    /// A connection test or a model list of a provider ended: `provider_done`.
    Provider(Outgoing),
}

/// The code an explain tour is about.
enum Found {
    /// Its map is cached for this commit (or, for a document, this content). `doc`: a document's file name in `root`.
    Ready { root: PathBuf, name: String, map: codemap::Map, doc: Option<String> },
    /// No map yet: a job makes one. `files`: the job's size (a document's lines); `cache`: where the map goes (None
    /// outside git).
    NeedsMap { root: PathBuf, name: String, files: u32, cache: Option<PathBuf>, doc: Option<String> },
    /// The words fit several projects (or documents, `true`): the user picks.
    Choose(Vec<PathBuf>, bool),
}

/// A code map takes at most this long.
const CODEMAP_TIMEOUT_MS: f64 = 15.0 * 60_000.0;
/// The front window is asked for its document this long before Robin asks which project.
const EXPLAIN_GLANCE_MS: f64 = 3000.0;

/// The settings window: open or not, what it was sent last, and when to look for changes again.
#[derive(Default)]
struct Watch {
    on: bool,
    sent: Option<State>,
    next: f64,
}

/// While the settings window is open, a change reaches it at most this often.
const WATCH_MS: f64 = 1000.0;
/// An opened settings window uses a sign-in check that is younger than this. Longer than a check takes
/// (`sign_in::CHECK_LIMIT`), so two never run at once for it.
const CHECK_AGAIN_MS: f64 = 10_000.0;
/// People in one `people_names`.
const MAX_NAMES: usize = 500;

/// The sign-in checks of one AI: what the newest one said (`Checking` until one answered), how many were started and
/// when the last one was.
struct Checked {
    state: AiStatus,
    n: u32,
    at: f64,
}

impl Default for Checked {
    fn default() -> Self {
        Checked { state: AiStatus::Checking, n: 0, at: f64::NEG_INFINITY }
    }
}

/// The sign-in that runs, from `ai_sign_in` until the check after it answered.
struct SigningIn {
    ai: Ai,
    /// Whom to answer. None once the connection that asked is gone.
    reply_to: Option<i64>,
    run: SignIn,
    /// How it ended, and the number of the check after it.
    ended: Option<(End, u32)>,
}

/// Waits until the program of a sign-in ends. Without one that runs it waits for ever.
async fn sign_in_end(s: &mut Option<SigningIn>) -> End {
    match s {
        Some(s) if s.ended.is_none() => s.run.wait().await,
        _ => std::future::pending().await,
    }
}

fn settings_done(id: i64, code: Option<&'static str>) -> Out {
    Out::Send(Outgoing::SettingsDone { id, ok: code.is_none(), code })
}

/// The audit record of one action in the settings window: never a name or a value.
fn settings_audit(now: f64, event: &str, ok: bool) -> Out {
    Out::Audit(serde_json::json!({"t": now, "kind": "settings", "event": event, "ok": ok}))
}

fn first_model(steps: &[brain::Step]) -> String {
    steps.first().map(|s| s.model.clone()).unwrap_or_default()
}

/// Who draws, for the live diagram: it runs its own sessions.
fn drawing_models(c: &Chains) -> diagram::Models {
    diagram::Models { steps: c.drawing.clone(), claude: brain::find_claude(), codex: Brain::current().codex() }
}

/// The last question, or the last task the user started on this Mac, so that a card about its model can ask it again. In
/// memory only, and never logged.
struct Asked {
    /// The question or task it became (`l3`, `h2`).
    id: String,
    /// The question as the engine handed it over, and what was dropped for it. None for a task: Hands keeps its last one
    /// with the words that were added to it (`Hands::again`).
    what: Option<(Out, Option<Subject>)>,
    /// The user chose a model for this one request: its pool, and the one for when a task gets hard.
    once: Option<(Pool, Pool)>,
}

/// The card up about a model that failed: its id, the role, its button, and the models it lists (`provider/model`).
struct ModelCard {
    id: String,
    role: Role,
    offer: providers::Offer,
    models: Vec<String>,
}

/// How long a card about a failed model waits for a click.
const MODEL_CARD_MS: u64 = 30_000;

/// The model-backed parts: Look and its pool, Hands and its two tiers (the strong one started on first use),
/// and what P4 to P6 add around them.
struct Brains {
    look: Look,
    pool: Pool,
    hands: Hands,
    hands_planner: settings::HandsPlanner,
    fast: Pool,
    strong: Option<Pool>,
    strong_model: String,
    /// The brain the strong tier opens on.
    hands_brain: Brain,
    /// The models every role asks now. `hands_wait`: another model for tasks waits for the end of this one: the id the
    /// next task gets (`Hands::next_task_id`).
    chains: Chains,
    hands_wait: Option<String>,
    /// Which AIs were on this Mac when `chains` was made.
    found: States,
    /// The providers over HTTP: their addresses, the user's consent and keys from the Keychain, and why each failed last.
    provider_hub: ProviderHub,
    /// Connection tests and model lists that are running.
    provider_jobs: u32,
    question: Option<Asked>,
    task: Option<Asked>,
    model_card: Option<ModelCard>,
    /// The next request is a retry when present. Retry on the original model if the user chose Try Again.
    retry: Option<Option<providers::Once>>,
    /// Each local role can have its own pending choice. An unrelated question or retry leaves it in place.
    spoken_once: std::collections::HashMap<Role, providers::Once>,
    /// The model picker's rows changed (a model, an AI): the engine learns them again ("use Sonnet").
    choices_dirty: bool,
    /// The live diagram, to tell it about another model (None while robind starts).
    drawing: Option<mpsc::UnboundedSender<DgIn>>,
    /// P4: the MCP hub (only with `~/Robin/mcp.json`), and whether its tools were asked for.
    hub: Option<Hub>,
    tools_asked: bool,
    /// P5: memory (None when it could not open) and suggestion cards.
    mem: Option<Memory>,
    offers: Offers,
    /// P6: `rules.md`, `me.md`, a dropped subject, the phone link and the front app.
    rules: Arc<Live<Rules>>,
    /// The apps that were ignored when [`Brains::follow_rules`] ran last.
    ignored_seen: rules::Ignored,
    me: Arc<Live<Me>>,
    inbox: Inbox,
    remote: Option<(Remote, mpsc::UnboundedSender<Msg>)>,
    front: Option<String>,
    /// The front app's name and all of its names, as they came: rules.md can change while it is in front.
    front_sent: (String, Vec<String>),
    /// P4: the connector call in flight (its act id), so it can be aborted when its task ends.
    tool_call: Option<(String, tokio::task::AbortHandle)>,
    /// The ambient answer job running now, to abort when ambient help is turned off.
    ambient_job: Option<(u64, tokio::task::AbortHandle)>,
    /// The ambient need check running now, aborted the same way.
    ambient_check: Option<(u64, tokio::task::AbortHandle)>,
    /// P5 ambient help (off until the app's toggle turns it on).
    ambient: Ambient,
    /// P5 running user monitor (follows the Ambient help toggle), and its model jobs in flight.
    monitor: Monitor,
    monitor_jobs: Vec<(u64, tokio::task::AbortHandle)>,
    /// Hands and Look model turns in flight (id, attempt), to abort when nobody waits for the answer any more.
    model_jobs: Vec<(String, u32, JobStop)>,
    /// Lines mode: the conversation of each task between its batches. A turn that was dropped does not come back (K6).
    kept: robind::hands::worker::Keep,
    /// P5 notification summary (its card on screen and its decision job, to end both when it is turned off), and the
    /// engine that decides priorities.
    notify: Notify,
    notify_card: Option<String>,
    notify_job: Option<tokio::task::AbortHandle>,
    decider: std::rc::Rc<dyn Decide>,
    /// The Claude model the notification summary asks for (audit records).
    notify_model: String,
    /// P6 demo guides: the latest guide and the run.
    guide: Guides,
    /// Teaching mode, and its model turn in flight (to abort on stop or pause).
    teach: Teach,
    teach_job: Option<(String, tokio::task::AbortHandle)>,
    /// Answers and job news are said aloud: `speak_answers`, "Robin, quiet" and "Robin, speak".
    voice_on: bool,
    /// settings.json, and the version of it that is in effect.
    settings: Arc<Live<Settings>>,
    applied: Arc<Settings>,
    /// The locale answers about the screen are written and spoken in, when it is not English (tongues.rs).
    answer_locale: Option<String>,
    /// mcp.json for the settings window (its entries without a command), and its `rev` when the hub read it.
    connectors: Arc<Live<usize>>,
    connectors_rev: String,
    codex_check: Checked,
    claude_check: Checked,
    sign_in: Option<SigningIn>,
    /// Why there is no `mem`, or `On`.
    activity: ActivityStatus,
    watch: Watch,
    /// The user's Claude Code and Codex sessions.
    agents: Agents,
    /// Agent runs in flight by job id, aborted when cancelled and at shutdown (which kills each run's process group).
    agent_runs: Vec<(String, tokio::task::AbortHandle)>,
    /// Runs of jobs that wait for a place (jobs.rs holds their names): they start in the order they came.
    job_wait: Vec<agents::Job>,
    /// Background jobs (docs/JOBS.md), their code map runs, and the maps just made (for the tours that wait on them).
    jobs: Jobs,
    job_runs: Vec<(String, tokio::task::AbortHandle)>,
    recent: codemap::Recent,
    /// What each speech still playing says, by id: when it ends the engine checks finals against it (echo, C4).
    speech: robind::engine::Speech,
    /// What is on screen, so a job's start card does not replace it.
    screen: jobs::Screen,
    /// Region "dot": the requests for the user's dot, and what puts text on the clipboard (None: not the app's own daemon).
    dot: Dot,
    pbcopy: Option<PathBuf>,
    /// What waits for the screen ([`Brains::when_free`]).
    later: std::collections::VecDeque<Ev>,
    next_job: u64,
    /// Explain tours: the glance that finds the project in front (its id and deadline), the "which project?" card,
    /// the user's project folders. `eval`: no tours that need code, no jobs.
    explain_glance: Option<(String, f64)>,
    explain_card: Option<(String, Vec<PathBuf>, bool)>,
    folders: Vec<(PathBuf, bool)>,
    eval: bool,
    ev_tx: mpsc::UnboundedSender<Ev>,
    /// Whom the user talks with (G2), in `names_dir` (~/Robin/history). None while `remember_people` is off, and in an
    /// eval or a run outside the app's own folder, which has no `names_dir`.
    contacts: Option<Contacts>,
    names_dir: Option<PathBuf>,
    /// How many names are stored while `contacts` is None: read when that changes, not each second a window is open.
    stored_count: usize,
    /// The names changed: the engine gets them again.
    names_dirty: bool,
    /// The "Forget <name>?" card up: its id, the name it shows and every name to forget (`history::forget_ask`).
    forget_card: Option<(String, String, Vec<String>)>,
    /// The user's history graph (history.rs). None in an eval or a run outside the app's own folder.
    history: Option<History>,
    /// A `robin-history refresh` this daemon started is running (since when).
    history_job: Option<f64>,
}

impl Brains {
    /// A task, a question or a demo is running: no unasked card now.
    fn busy(&self) -> bool {
        self.hands.mode() != hands::Mode::Idle || self.look.busy() || self.guide.active() || self.teach.active()
    }

    /// Turns ambient help and the running user monitor on or off.
    fn set_ambient(&mut self, now: f64, on: bool) -> Vec<Out> {
        let on = on && !self.eval;
        let r = self.ambient.set_on(now, on);
        let mut outs = self.ambient_outs(r);
        let r = self.monitor.set_on(now, on);
        outs.extend(self.monitor_outs(r));
        // The read-only connector tools, if no wake word asked for them yet.
        if let (true, Some(hub), false) = (on, &self.hub, self.tools_asked) {
            self.tools_asked = true;
            let (hub, tx) = (hub.clone(), self.ev_tx.clone());
            tokio::spawn(async move {
                let (list, failed) = hub.list_tools().await;
                let _ = tx.send(Ev::Tools(list, failed));
            });
        }
        outs
    }

    /// Notification summaries were turned off: what was read so far goes, an open card ends as expired, and a question
    /// that waits for them is told.
    fn drop_notifications(&mut self, now: f64) -> Vec<Out> {
        if let Some(h) = self.notify_job.take() {
            h.abort();
        }
        let card = self.notify_card.take().filter(|id| self.notify.owns(id));
        let mut r = self.notify.replaced(now);
        r.extend(self.notify.turned_off(self.busy()));
        let mut outs = self.notify_outs(r);
        outs.extend(card.map(|id| Out::Send(Outgoing::DismissChoice { id })));
        self.notify = Notify::new();
        outs
    }

    /// Starts or stops remembering the people the user talks with. The files stay either way.
    fn set_remember(&mut self, now: f64, on: bool) {
        if let Some(Err(e)) = self.contacts.as_mut().map(|c| c.flush(now, true)) {
            eprintln!("robind: contacts write failed: {}", e.kind());
        }
        self.contacts = Contacts::start(on, self.names_dir.clone());
        if let (Some(c), Some(h)) = (self.contacts.as_mut(), &self.history) {
            c.set_known(h.people());
        }
        self.count_stored();
        self.names_dirty = true;
    }

    fn count_stored(&mut self) {
        self.stored_count = self.stored_names().map_or(0, |c| c.count());
    }

    /// The names on disk while Robin adds none to them (`remember_people` is off): the user can see them, and what they
    /// want gone goes from there too. Open it for one request only, so nothing is remembered with it.
    fn stored_names(&self) -> Option<Contacts> {
        Contacts::start(self.contacts.is_none(), self.names_dir.clone())
    }

    // Region "models" (with the pool setup in `run`): which model each role asks, a change of it while robind runs, and
    // what the settings window shows of both.

    /// The model each role asks now.
    fn models(&self) -> Models {
        let s = &self.applied;
        let name = |there: bool, (backend, model): (&str, String)| there.then(|| format!("{backend}/{model}"));
        let brain = Brain::current().with_chain(self.chains.drawing.clone());
        // The one after an AI that failed last, as `Pool::active` says for the others.
        let works = |st: &&brain::Step| [Ai::Codex, Ai::Claude].iter().any(|a| a.name() == st.backend && brain.ais().installed(&st.backend) && brain.fault(*a).is_none());
        let first = brain.steps().iter().find(works).cloned();
        let drawing = first.map_or_else(|| brain.active(""), |st| brain.with_chain(vec![st]).active(""));
        Models {
            hands: providers::state(Role::Hands, s, name(self.fast.available(), self.fast.active())),
            answers: providers::state(Role::Answers, s, name(self.pool.available(), self.pool.active())),
            drawing: providers::state(Role::Drawing, s, name(brain.available(), drawing)),
        }
    }

    /// The next request of each role goes to the model the settings name now. What did not change keeps its warm
    /// sessions, and a task keeps its models: another one for tasks waits for [`Brains::new_task_models`].
    fn apply_models(&mut self, now: f64) {
        self.choices_dirty = true;
        let s = &self.applied;
        brain::choose_programs(s.codex_path.value.as_ref().map(PathBuf::from), s.claude_path.value.as_ref().map(PathBuf::from));
        self.found = States::found();
        let mut new = Chains::of(s, &self.found);
        let (hands, strong) = (new.hands.clone(), new.strong.clone());
        self.hands_wait = None;
        if (&hands, &strong) != (&self.chains.hands, &self.chains.strong) && self.hands.mode() != hands::Mode::Idle {
            // Codex goes on for the task that runs on it.
            (new.hands, new.strong) = (self.chains.hands.clone(), self.chains.strong.clone());
            self.hands_wait = Some(self.hands.next_task_id());
        }
        let codex = new.ask_codex() || Chains { hands, strong, ..new.clone() }.ask_codex();
        let current = Brain::current();
        let mut moved = current.ais().refresh(codex);
        // A provider whose address changed has no consent at the new one, and keeps no conversation at the old.
        let changed = self.provider_hub.set(s);
        moved |= current.ais().use_providers(&self.provider_hub, &changed);
        if !changed.is_empty() {
            self.read_providers(None);
        }
        if new.background != self.chains.background {
            current.with_chain(new.background.clone()).install();
        }
        if moved || new.drawing != self.chains.drawing {
            if let Some(tx) = &self.drawing {
                let _ = tx.send(DgIn::Models(drawing_models(&new)));
            }
        }
        if new != self.chains {
            eprintln!("robind: models changed");
        }
        self.pool.set_chain(new.answers.clone(), now);
        self.fast.set_chain(new.hands.clone(), now);
        if let Some(p) = &self.strong {
            p.set_chain(new.strong.clone(), now);
        }
        self.strong_model = first_model(&new.strong);
        self.hands_brain = current.with_chain(new.strong.clone());
        self.chains = new;
    }

    /// Reads the Keychain items of one provider, or of all, beside the loop. The settings window shows the result at its
    /// next look for changes.
    fn read_providers(&self, only: Option<&str>) {
        let (hub, only) = (self.provider_hub.clone(), only.map(str::to_string));
        tokio::task::spawn_local(async move { hub.refresh(only.as_deref()).await });
    }

    /// The app wrote or removed the Keychain item of a provider: what was read of it is dropped, and read again.
    fn provider_key_changed(&mut self, provider: &str) {
        let Some(row) = providers::row_of(provider) else { return };
        self.provider_hub.forget(row.id);
        eprintln!("robind: provider {} item changed", row.id);
        self.read_providers(Some(row.id));
    }

    /// A connection test (`test`) or a model list of a provider. The answer is `provider_done` with the same id. It asks
    /// the provider only with what the user set up: a test holds one fixed question and nothing else.
    fn provider_job(&mut self, id: i64, provider: String, model: String, test: bool) -> Vec<Out> {
        const LIMIT: std::time::Duration = std::time::Duration::from_secs(45);
        const MAX_JOBS: u32 = 4;
        let done = |ok: bool, code: Option<ProviderCode>, first_ms: Option<u64>, models: Vec<String>| Out::Send(Outgoing::ProviderDone { id, ok, code, first_ms, models });
        let valid = providers::table(&provider).is_some() && (model.is_empty() || settings::split_model(&format!("{provider}/{model}")).is_some());
        if !valid {
            return vec![done(false, Some(ProviderCode::NoModel), None, vec![])];
        }
        if self.provider_jobs >= MAX_JOBS {
            return vec![done(false, Some(ProviderCode::Overloaded), None, vec![])];
        }
        self.provider_jobs += 1;
        let (hub, tx) = (self.provider_hub.clone(), self.ev_tx.clone());
        tokio::task::spawn_local(async move {
            let ran = tokio::time::timeout(LIMIT, async {
                if test { hub.test(&provider, &model).await.map(|ms| (Some(ms), vec![])) } else { hub.models(&provider).await.map(|m| (None, m)) }
            })
            .await;
            let ran = ran.unwrap_or_else(|_| Err(format!("{provider}_offline")));
            // A code, a time and names of models: never what the provider said.
            let kind = |e: &str| e.split_once('_').and_then(|(_, k)| providers::code_of(k));
            let msg = match ran {
                Ok((first_ms, models)) => Outgoing::ProviderDone { id, ok: true, code: None, first_ms, models },
                Err(e) => {
                    eprintln!("robind: provider {} {} failed ({})", provider, if test { "test" } else { "model list" }, e.split_once('_').map_or("model", |(_, k)| k));
                    Outgoing::ProviderDone { id, ok: false, code: kind(&e), first_ms: None, models: vec![] }
                }
            };
            let _ = tx.send(Ev::Provider(msg));
        });
        vec![]
    }

    /// An AI was installed or Claude went since the last look: the roles ask the models they have with it. A Codex that
    /// runs is kept when its program goes.
    fn look_for_ais(&mut self, now: f64) {
        let found = States::found();
        if found.claude != self.found.claude || (found.codex != self.found.codex && found.codex == AiStatus::Ready) {
            self.apply_models(now);
        }
        self.found = found;
    }

    /// The task that kept its models is over, or another one began: tasks use the models of the settings.
    fn new_task_models(&mut self, now: f64) {
        let over = |next: &String| self.hands.mode() == hands::Mode::Idle || self.hands.next_task_id() != *next;
        if self.hands_wait.as_ref().is_some_and(over) {
            // `apply_models` would see the new task and wait again.
            let mine = Chains::of(&self.applied, &States::found());
            (self.chains.hands, self.chains.strong) = (mine.hands, mine.strong);
            self.apply_models(now);
        }
    }

    /// Remembers a request in case its model fails. The card about an older one goes, and so does its button.
    fn remember(&mut self, now: f64, role: Role, id: String, what: Option<(Out, Option<Subject>)>) -> Option<Out> {
        // A model for the next task is not for the question asked first.
        let once = self.retry.take().unwrap_or_else(|| {
            if id.is_empty() { None } else { self.spoken_once.remove(&role) }
        });
        let once = once.map(|o| match role {
            // Its own effort for the model of hard tasks, as `spawn_jobs` asks for.
            Role::Hands => {
                let strong = first_model(&o.strong);
                (self.fast.once(o.first, now), Pool::with_options(self.hands_brain.with_chain(o.strong), &strong, hands::system(self.hands.format()), 0, now, "medium", hands::WARM))
            }
            _ => (self.pool.once(o.first, now), self.pool.once(o.strong, now)),
        });
        let asked = Some(Asked { id, what, once });
        if role == Role::Hands {
            self.task = asked;
        } else {
            self.question = asked;
        }
        self.drop_model_card()
    }

    fn drop_model_card(&mut self) -> Option<Out> {
        self.model_card.take().map(|c| Out::Send(Outgoing::DismissChoice { id: c.id }))
    }

    /// The pools of a request that runs on a model of its own.
    fn once_pools(&self, id: &str) -> Option<&(Pool, Pool)> {
        [&self.question, &self.task].into_iter().flatten().find(|a| a.id == id)?.once.as_ref()
    }

    /// When `outs` end the last question or task because its model failed, the error card gets the button that helps, if
    /// there is one. `code`: of the task's last turn (the record of a question has its own). Only for what was said on
    /// this Mac: nobody is there to click for a task from the phone.
    fn model_failed(&mut self, now: f64, code: Option<&str>, mut outs: Vec<Out>) -> Vec<Out> {
        // Not for a question whose marks are up (its record has no error): a card with buttons would take them down.
        let ended = outs.iter().find_map(|o| match o {
            Out::Audit(v) if v["kind"] == "look" && self.question.is_some() => Some((Role::Answers, v["error"].as_str()?.to_string())),
            Out::Audit(v) if v["ended"] == "failed" && self.task.as_ref().is_some_and(|t| v["id"] == t.id.as_str()) => Some((Role::Hands, code?.to_string())),
            _ => None,
        });
        let Some((role, code)) = ended else { return outs };
        let card = outs.iter().position(|o| matches!(o, Out::Send(Outgoing::Card { error: true, .. } | Outgoing::AnswerCard { error: true, .. })));
        let ready = self.model_states();
        let (Some(at), Some(t)) = (card, providers::trouble(&code, &ready)) else { return outs };
        if t.offer == providers::Offer::PickModel && providers::instead(role, &self.applied, &ready, &self.provider_hub.states()).is_empty() {
            return outs;
        }
        // The half of an answer that is up already goes.
        let half = match &outs[at] {
            Out::Send(Outgoing::AnswerCard { id, .. }) => Some(Out::Send(Outgoing::CardText { id: id.clone(), text: String::new() })),
            _ => None,
        };
        let card = self.model_choice(now, role, t.offer, t.say, vec![]);
        outs.splice(at..=at, half.into_iter().chain([card]));
        outs
    }

    fn model_choice(&mut self, now: f64, role: Role, offer: providers::Offer, text: String, models: Vec<(String, String)>) -> Out {
        let id = format!("mc{}", (now as u64) % 1_000_000);
        let (options, values): (Vec<String>, Vec<String>) = models.into_iter().unzip();
        let yes = if options.is_empty() { offer.label().into() } else { String::new() };
        self.model_card = Some(ModelCard { id: id.clone(), role, offer, models: values });
        // A click only: the screen goes to another company.
        Out::Send(Outgoing::ChoiceCard { id, text, yes, no: "Cancel".into(), ttl_ms: MODEL_CARD_MS, options, click_only: true })
    }

    /// The answer to the card about a failed model: the same request again, on the model it names. True: it is the last
    /// task, which the caller starts.
    fn on_model_card(&mut self, now: f64, ok: bool, option: Option<usize>) -> (Vec<Out>, bool) {
        let Some(c) = self.model_card.take().filter(|_| ok) else { return (vec![], false) };
        let mut outs = vec![];
        let once = match (c.offer, option.and_then(|i| c.models.get(i))) {
            (providers::Offer::PickModel, None) => {
                let models = providers::instead(c.role, &self.applied, &self.model_states(), &self.provider_hub.states());
                let text = if c.role == Role::Hands { "Which model for tasks from now on?" } else { "Which model for questions from now on?" };
                return (vec![self.model_choice(now, c.role, c.offer, text.into(), models)], false);
            }
            (providers::Offer::PickModel, Some(value)) => {
                // The app writes it to settings.json and says so: later requests are on it then. This one is now.
                let key = if c.role == Role::Hands { "model_hands" } else { "model_answers" };
                outs.push(Out::Send(Outgoing::SettingsSet { key, value: value.as_str().into() }));
                providers::picked(value, &self.applied)
            }
            (providers::Offer::Use(ai), _) => Some(providers::this_time(ai, c.role, &self.applied)),
            (providers::Offer::TryAgain, _) => None,
        };
        let Some(a) = (if c.role == Role::Hands { self.task.take() } else { self.question.take() }) else { return (vec![], false) };
        self.retry = Some(once);
        let Some((what, subject)) = a.what else { return (outs, true) };
        if let Some(s) = subject {
            self.inbox.put(now, s);
        }
        outs.push(what);
        (outs, false)
    }

    fn model_states(&self) -> States {
        let s = self.ai_states();
        States { codex: s.codex.state, claude: s.claude.state }
    }

    /// Puts the settings.json read last into effect: only the keys that changed. `voice` is the app's.
    fn apply_settings(&mut self, now: f64, engine: &mut Engine) -> Vec<Out> {
        let new = self.settings.get();
        let old = std::mem::replace(&mut self.applied, new.clone());
        if old.voice_language.value != new.voice_language.value {
            engine.set_voice_language(new.voice_language.value.as_deref());
        }
        if old.model_hands.value != new.model_hands.value { self.spoken_once.remove(&Role::Hands); }
        if old.model_answers.value != new.model_answers.value { self.spoken_once.remove(&Role::Answers); }
        let mut outs = if old.voice_language.value != new.voice_language.value
            || old.voice_accuracy.value != new.voice_accuracy.value
        {
            self.hands.clear_refinement(now)
        } else {
            vec![]
        };
        self.apply_models(now);
        // With what is in effect, which "Robin, quiet" may have changed. The same file again changes nothing: the app may
        // not have written that yet.
        if !Arc::ptr_eq(&new, &old) && new.speak_answers.value != self.voice_on {
            self.voice_on = new.speak_answers.value;
            eprintln!("robind: speak_answers changed");
            // A lesson has its own mute.
            if !self.voice_on && !self.teach.active() {
                outs.push(Out::Send(Outgoing::SpeakStop));
            }
        }
        if new.ambient_help.value != old.ambient_help.value {
            eprintln!("robind: ambient_help changed");
            outs.extend(self.set_ambient(now, new.ambient_help.value));
        }
        if new.notification_summaries.value != old.notification_summaries.value {
            eprintln!("robind: notification_summaries changed");
            if new.notification_summaries.value {
                self.notify.turned_on(now);
            } else {
                outs.extend(self.drop_notifications(now));
            }
        }
        if new.remember_people.value != old.remember_people.value {
            eprintln!("robind: remember_people changed");
            self.set_remember(now, new.remember_people.value);
        }
        hands_settings(&mut self.hands, &new);
        // Region "dot".
        self.dot.set_settings(new.dot_channel.value, new.dot_confirmed.value.as_deref());
        self.dot.set_mail(new.dot_address.value.as_deref(), new.dot_from.value.as_deref());
        outs
    }

    /// Reads the user's files in ~/Robin now. True when each one is missing or in use as it is on disk.
    fn reload_files(&self) -> bool {
        self.settings.reload();
        self.rules.reload();
        self.me.reload();
        self.connectors.reload();
        [self.settings.state(), self.rules.state(), self.me.state(), self.connectors.state()].iter().all(|f| matches!(f.state, FileStatus::Ok | FileStatus::Missing))
    }

    fn ai_states(&self) -> AiStates {
        let brain = Brain::current();
        // Codex, installed while this robind runs, starts here: what follows is about the one it uses.
        brain.ais().look();
        let state = |installed: bool, check: AiStatus, ai: Ai| {
            let last = brain.fault(ai).map_or(AiStatus::Ready, |code| AiStatus::of_error(&code));
            if !installed {
                AiStatus::NotInstalled
            } else if self.signing_in(ai) {
                AiStatus::SigningIn
            } else {
                check.min(last)
            }
        };
        let codex = state(robind::codex::find_codex().is_some(), self.codex_check.state, Ai::Codex);
        let claude = state(robind::brain::find_claude().is_some(), self.claude_check.state, Ai::Claude);
        AiStates::new(codex, claude, &brain.order(), brain.fallback())
    }

    fn checked(&mut self, ai: Ai) -> &mut Checked {
        match ai {
            Ai::Codex => &mut self.codex_check,
            Ai::Claude => &mut self.claude_check,
        }
    }

    /// Asks the AI's own program whether it is signed in, beside the loop: the answer is `Ev::Account`. Returns the
    /// check's number.
    fn check_account(&mut self, now: f64, ai: Ai, limit: Duration) -> u32 {
        let c = self.checked(ai);
        c.n += 1;
        c.at = now;
        let (n, tx) = (c.n, self.ev_tx.clone());
        let (program, env) = sign_in::program(ai);
        tokio::spawn(async move {
            let _ = tx.send(Ev::Account(ai, n, sign_in::check(ai, program.as_deref(), &env, limit).await));
        });
        n
    }

    /// A sign-in ends with a check of its own, and a newer one would make that answer an old one.
    fn signing_in(&self, ai: Ai) -> bool {
        self.sign_in.as_ref().is_some_and(|s| s.ai == ai)
    }

    /// The settings window opened: how both AIs are signed in, unless that was asked a moment ago.
    fn check_accounts(&mut self, now: f64) {
        for ai in [Ai::Codex, Ai::Claude] {
            if now - self.checked(ai).at >= CHECK_AGAIN_MS && !self.signing_in(ai) {
                self.check_account(now, ai, sign_in::CHECK_LIMIT);
            }
        }
    }

    /// A program that was missing at its last check is there now: checked again, so the window does not wait for the next
    /// time it opens.
    fn check_installed(&mut self, now: f64) {
        for ai in [Ai::Codex, Ai::Claude] {
            let signing_in = self.signing_in(ai);
            let c = self.checked(ai);
            if c.state == AiStatus::NotInstalled && now - c.at >= CHECK_AGAIN_MS && !signing_in && sign_in::program(ai).0.is_some() {
                self.check_account(now, ai, sign_in::CHECK_LIMIT);
            }
        }
    }

    /// A check answered. The one after a sign-in decides whether that worked, not how the program ended.
    fn on_account(&mut self, now: f64, ai: Ai, n: u32, account: Account) -> Vec<Out> {
        let c = self.checked(ai);
        // An older check that answers late says nothing new.
        let was = (c.n == n).then(|| std::mem::replace(&mut c.state, account.into()));
        let ended = self.sign_in.take_if(|s| s.ai == ai && s.ended.is_some_and(|e| e.1 == n));
        // Also a sign-in outside Robin, in Terminal: an earlier check or the last request found no account. While Robin's
        // copy is out of sync the user's own Codex has an account all along, so only a new start can tell
        // (`codex::link_auth`). At most one new start per check, and a check runs only for the user, so an account that is
        // refused again starts no loop.
        let no_account = |s: AiStatus| matches!(s, AiStatus::SignedOut | AiStatus::ApiKey);
        let brain = Brain::current();
        let outside = was.is_some_and(|s| no_account(s) || brain.fault(ai).is_some_and(|code| code == "codex_auth_split" || no_account(AiStatus::of_error(&code))));
        // A sign-in that ended by itself, with no answer to whether it worked: what failed before it says nothing now.
        let maybe = account == Account::Unknown && ended.as_ref().is_some_and(|s| s.ended.is_some_and(|e| e.0 == End::Finished));
        if maybe || account == Account::SignedIn && (ended.is_some() || outside) {
            brain.signed_in(ai);
        }
        let Some((s, (end, _))) = ended.and_then(|s| s.ended.map(|e| (s, e))) else { return vec![] };
        let code = sign_in::done_code(end, account);
        eprintln!("robind: sign-in {} ended ({})", ai.name(), code.unwrap_or("ok"));
        let mut outs = vec![settings_audit(now, "sign_in", code.is_none())];
        outs.extend(s.reply_to.map(|id| settings_done(id, code)));
        outs
    }

    fn start_sign_in(&mut self, now: f64, id: i64, ai: Ai) -> Vec<Out> {
        let (program, env) = sign_in::program(ai);
        let r = if self.sign_in.is_some() { Err("busy") } else { SignIn::start(ai, program.as_deref(), &env) };
        match r {
            Ok(run) => {
                eprintln!("robind: sign-in {} started", ai.name());
                self.sign_in = Some(SigningIn { ai, reply_to: Some(id), run, ended: None });
                vec![]
            }
            Err(code) => vec![settings_audit(now, "sign_in", false), settings_done(id, Some(code))],
        }
    }

    /// The program of the sign-in ended: now the check decides.
    fn on_sign_in_end(&mut self, now: f64, end: End) {
        let Some(ai) = self.sign_in.as_ref().map(|s| s.ai) else { return };
        let limit = if end == End::Finished { sign_in::CHECK_AFTER_LIMIT } else { sign_in::CHECK_LIMIT };
        let n = self.check_account(now, ai, limit);
        if let Some(s) = &mut self.sign_in {
            s.ended = Some((end, n));
        }
    }

    /// The app went away: its settings window is closed, and a sign-in nobody waits for ends.
    fn close_settings(&mut self) {
        self.watch = Watch::default();
        if let Some(s) = &mut self.sign_in {
            s.reply_to = None;
            s.run.cancel();
        }
    }

    /// Forgets the people with these names (normalised) for good, in the names seen on screen and in the history graph.
    /// False when a file could not be written.
    fn forget_people(&mut self, now: f64, names: &[String]) -> (bool, Vec<Out>) {
        let mut outs = vec![];
        let mut ok = true;
        let mut stored = self.stored_names();
        if let Some(c) = self.contacts.as_mut().or(stored.as_mut()) {
            let removed = c.forget(now, names).unwrap_or_else(|e| {
                ok = false;
                eprintln!("robind: contacts forget failed: {}", e.kind());
                0
            });
            outs.push(Out::Audit(serde_json::json!({"t": now, "kind": "contacts_forget", "removed": removed})));
        }
        // Also after a failure above: contacts.rs tries its files again by itself.
        if let Some(h) = self.history.as_mut() {
            let r = h.forget_people(names, self.contacts.as_mut());
            if let Err(e) = &r {
                ok = false;
                eprintln!("robind: history forget failed: {}", e.kind());
            }
            let gone = r.as_ref().map_or(0, |n| *n);
            outs.push(Out::Audit(serde_json::json!({"t": now, "kind": "history", "event": "forget", "counts": {"entities": gone}, "ms": 0, "ok": r.is_ok()})));
        }
        self.count_stored();
        self.names_dirty = true;
        (ok, outs)
    }

    /// The names Robin has seen, for the settings window's list.
    fn people_names(&self, id: i64) -> Out {
        let stored = self.stored_names();
        let mut names = self.contacts.as_ref().or(stored.as_ref()).map(Contacts::names).unwrap_or_default();
        let more = names.len().saturating_sub(MAX_NAMES);
        names.truncate(MAX_NAMES);
        names.iter_mut().for_each(settings::cut);
        Out::Send(Outgoing::PeopleNames { id, names, more })
    }

    /// "Forget Jonas" from that list, without the card of the spoken command: the window asked already.
    fn people_forget(&mut self, now: f64, id: i64, name: &str) -> Vec<Out> {
        let mut outs = vec![];
        let mut stored = self.stored_names();
        let found = self.contacts.as_mut().or(stored.as_mut()).map(|c| match c.damaged() {
            Some(_) => Err("io"),
            None => history::forget_names(self.history.as_ref(), c, name),
        });
        let code = match found {
            None => Some("off"),
            Some(Err(code)) => Some(code),
            Some(Ok(names)) => {
                let (ok, o) = self.forget_people(now, &names);
                outs = o;
                (!ok).then_some("io")
            }
        };
        outs.extend([settings_audit(now, "people_forget", code.is_none()), settings_done(id, code)]);
        outs
    }

    fn people_clear(&mut self, now: f64, id: i64) -> Vec<Out> {
        let mut stored = self.stored_names();
        let code = match self.contacts.as_mut().or(stored.as_mut()).map(|c| c.clear(now)) {
            None => Some("off"),
            Some(Err(e)) => {
                eprintln!("robind: contacts clear failed: {}", e.kind());
                Some("io")
            }
            Some(Ok(())) => None,
        };
        self.count_stored();
        self.names_dirty = true;
        vec![settings_audit(now, "people_clear", code.is_none()), settings_done(id, code)]
    }

    fn activity_erase(&mut self, now: f64, id: i64) -> Vec<Out> {
        let mut outs = vec![];
        let code = match self.mem.as_mut() {
            None => Some("off"),
            Some(m) => {
                outs = self.offers.end_card(now, m);
                m.erase().err().map(|_| {
                    eprintln!("robind: memory erase failed");
                    "io"
                })
            }
        };
        outs.extend([settings_audit(now, "activity_erase", code.is_none()), settings_done(id, code)]);
        outs
    }

    /// Everything the settings window shows (docs/PROTOCOL.md).
    fn settings_state(&self, now: f64, drawing: bool, reply_to: Option<i64>) -> State {
        let (rules, me, s) = (self.rules.get(), self.me.get(), (now / 1000.0) as i64);
        let connectors = self.connectors.state();
        let restart = [("connectors", connectors.rev != self.connectors_rev)];
        let ai = self.ai_states();
        let provider_states = self.provider_hub.states();
        let choices = providers::choices(&self.applied, &States { codex: ai.codex.state, claude: ai.claude.state }, &provider_states);
        let servers = self.hub.as_ref().map(Hub::states).unwrap_or_default();
        let mut jobs: Vec<&jobs::Job> = self.job_runs.iter().chain(&self.agent_runs).filter_map(|(id, _)| self.jobs.get(id)).collect();
        jobs.sort_by(|a, b| a.started.total_cmp(&b.started));
        let people = match &self.contacts {
            None => People { state: PeopleStatus::Off, count: self.stored_count },
            Some(c) => People { state: if c.loaded() && history::read_forgotten(c.dir()).is_ok() { PeopleStatus::On } else { PeopleStatus::Damaged }, count: c.count() },
        };
        let counts = self.mem.as_ref().and_then(|m| m.counts().ok());
        // What is in effect: after "Robin, quiet" the file says otherwise until the app wrote it, if it can.
        let mut settings = (*self.applied).clone();
        settings.speak_answers.value = self.voice_on;
        State {
            v: 1,
            reply_to,
            settings_file: self.settings.state(),
            hands_planner: self.hands_planner.state(&settings),
            settings,
            english_locales: robind::tongues::ENGLISH_LOCALES,
            restart_needed: restart.into_iter().filter(|r| r.1).map(|r| r.0).collect(),
            lessons_silent: lessons_silent(),
            ai,
            models: self.models(),
            choices,
            providers: provider_states,
            connectors: Connectors::new(
                connectors.state,
                *self.connectors.get(),
                servers.into_iter().map(|s| Server { name: s.name, state: s.state.into(), tools: s.tools }).collect(),
            ),
            rules: RulesState::new(self.rules.state(), &rules, self.hands.apps(), proactive::in_quiet_hours(&rules, s, proactive::local_offset_secs(s))),
            me: MeState::new(self.me.state(), &me),
            busy: [("drawing", drawing), ("task", self.busy()), ("job", !jobs.is_empty())].into_iter().filter(|b| b.1).map(|b| b.0).collect(),
            work: Work {
                busy: self.busy(),
                jobs: jobs.into_iter().map(|j| JobState { label: j.label.clone(), started_ms: j.started as i64, eta_ms: (j.started + j.eta_ms) as i64 }).collect(),
            },
            people,
            activity: Activity {
                state: self.activity,
                app_switches: counts.as_ref().map_or(0, |c| c.app_switches),
                facts: counts.as_ref().map_or(0, |c| c.facts),
                lesson_concepts: counts.as_ref().map_or(0, |c| c.lesson_concepts),
            },
        }
        .fit(robind::ipc::MAX_FRAME - 64)
    }

    /// Names that could not be read may be readable by now.
    fn retry_names(&mut self) {
        if let Some(c) = self.contacts.as_mut().filter(|c| !c.loaded()) {
            self.names_dirty |= c.ready().is_ok();
        }
    }

    /// `drawing`: a diagram is being drawn, which its own task does.
    fn send_state(&mut self, now: f64, drawing: bool, reply_to: Option<i64>) -> Out {
        self.retry_names();
        let state = self.settings_state(now, drawing, reply_to);
        self.watch.sent = Some(State { reply_to: None, ..state.clone() });
        self.watch.next = now + WATCH_MS;
        Out::Send(Outgoing::SettingsState(Box::new(state)))
    }

    /// While the settings window is open: the state again, when it changed.
    fn watch_tick(&mut self, now: f64, drawing: bool) -> Option<Out> {
        if self.watch_deadline().is_none_or(|t| now + 0.5 < t) {
            return None;
        }
        self.watch.next = now + WATCH_MS;
        self.connectors.poll_now();
        self.check_installed(now);
        self.look_for_ais(now);
        self.retry_names();
        let state = self.settings_state(now, drawing, None);
        if self.watch.sent.as_ref() == Some(&state) {
            return None;
        }
        self.watch.sent = Some(state.clone());
        Some(Out::Send(Outgoing::SettingsState(Box::new(state))))
    }

    /// None with the window closed: no timer runs.
    fn watch_deadline(&self) -> Option<f64> {
        self.watch.on.then_some(self.watch.next)
    }

    /// The cards on screen now that an unasked card must not replace.
    fn cards_up(&self) -> CardsUp {
        CardsUp {
            suggestion: self.offers.showing(),
            ambient: self.ambient.showing(),
            notify: self.notify.showing(),
            guide: self.guide.showing(),
            monitor: self.monitor.showing(),
            agents: self.agents.showing(),
            asked: self.jobs.asked_card_up(&self.screen, now_ms(), [self.forget_card.as_ref().map(|f| f.0.as_str()), self.explain_card.as_ref().map(|c| c.0.as_str()), self.model_card.as_ref().map(|c| c.id.as_str()), self.dot.card()]),
        }
    }

    /// A busy Robin, another unasked card, or an answer or ink that is still on screen: `me` must not show its card now.
    /// A demo's Run card counts the time of the answer itself ([`Guides::hold`]).
    fn held_back(&self, me: Unasked) -> bool {
        self.taken(me) || (me != Unasked::Guide && !self.screen.free(now_ms()))
    }

    /// As [`Brains::held_back`], without the answer on screen.
    fn taken(&self, me: Unasked) -> bool {
        self.busy() || self.cards_up().besides(me)
    }

    /// Something is on screen, or an answer is on its way there.
    fn reading(&self, now: f64) -> bool {
        self.look.busy() || !self.screen.free(now)
    }

    /// A card that nobody asked for never takes the place of what is on screen: `ev`, which would show one, waits here
    /// until the screen is free. The loop then sends it again, one at a time, so each comes once.
    fn when_free(&mut self, now: f64, ev: Ev) -> Option<Ev> {
        let unasked = match &ev {
            Ev::News(_) | Ev::AmbientAnswer(_, Ok(_)) => true,
            Ev::MonitorChecked(id, Ok(_)) => !self.monitor.asked_for(*id),
            _ => false,
        };
        if unasked && self.reading(now) {
            self.later.push_back(ev);
            return None;
        }
        Some(ev)
    }

    /// Sends the cards among `outs` once the screen is free, with what is said. The rest is for now.
    fn news(&self, outs: Vec<Out>) -> Vec<Out> {
        let (cards, rest): (Vec<Out>, Vec<Out>) = outs.into_iter().partition(|o| matches!(o, Out::Send(Outgoing::Card { .. } | Outgoing::Speak { .. })));
        let cards: Vec<Outgoing> = cards.into_iter().filter_map(|o| if let Out::Send(m) = o { Some(m) } else { None }).collect();
        if !cards.is_empty() {
            let _ = self.ev_tx.send(Ev::News(cards));
        }
        rest
    }

    /// Runs before anything uses the rules: when more apps are ignored than before, what was already read from them goes.
    /// That is after a new line, when an app of the list is found only now, and when the rules cannot be read any more.
    fn follow_rules(&mut self, now: f64) -> Vec<Out> {
        let rules = self.rules.get();
        let changed = follow(now, &rules, self.me.get(), &mut self.hands, &mut self.ignored_seen, &mut self.notify, &mut self.monitor);
        self.dot.follow_rules(&rules);
        let Some(f) = changed else {
            return vec![];
        };
        let mut outs = self.notify_outs(f.notify);
        outs.extend(f.card.map(|id| Out::Send(Outgoing::DismissChoice { id })));
        outs.extend(self.monitor_outs(f.monitor));
        outs
    }

    /// When `graph.json` changed (a refresh replaced it), reads and parses it on a worker thread: the result comes back
    /// as `Ev::HistoryLoaded` (history.rs `changed`, `read`, `install`).
    fn history_poll(&mut self, now: f64, force: bool) {
        if let Some(dir) = self.history.as_mut().and_then(|h| h.changed(now, force)) {
            let tx = self.ev_tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Ev::HistoryLoaded(History::read(&dir)));
            });
        }
    }

    /// History facts for a model prompt that names known people, organisations or projects (history.rs), and the
    /// audit record of how many (never which).
    fn history_context(&mut self, text: &str, queue: &mut std::collections::VecDeque<Out>) -> Option<String> {
        let now = now_ms();
        self.history_poll(now, false);
        let c = self.history.as_ref()?.context(text)?;
        let n = c.lines().filter(|l| l.starts_with("- ")).count();
        eprintln!("robind: history context facts={n}");
        queue.push_back(Out::Audit(serde_json::json!({"t": now, "kind": "history", "event": "context", "counts": {"facts": n}, "ms": 0, "ok": true})));
        Some(c)
    }

    /// A Hands task or its approval is up: a demo Run must not replace it.
    fn hands_busy(&self) -> bool {
        self.hands.mode() != hands::Mode::Idle
    }

    /// The front app by the name that the rules of now have it under. "" for none.
    fn front_name(&self) -> String {
        self.rules.get().name_of(&self.front_sent.0, &self.front_sent.1)
    }

    /// `name` is in front. An ignored app coming to the front ends a running task.
    fn set_front(&mut self, now: f64, name: &str) -> Vec<Out> {
        self.front = (!name.is_empty()).then(|| name.to_string());
        let outs = self.hands.set_front_app(now, self.front.clone());
        self.look.set_front_app(self.front.clone());
        self.ambient.on_front_app(&self.rules.get(), self.front.as_deref());
        self.monitor.on_front_app(now, &self.rules.get(), self.front.as_deref());
        outs
    }

    /// Runs one step of ambient help with what else is going on, and turns its output into daemon output.
    fn ambient(&mut self, now: f64, f: impl FnOnce(&mut Ambient, &Gate) -> Vec<AOut>) -> Vec<Out> {
        let rules = self.rules.get();
        let front = self.front.clone();
        let s = (now / 1000.0) as i64;
        let gate = Gate {
            busy: self.busy(),
            card_up: self.cards_up().besides(Unasked::Ambient),
            quiet: proactive::in_quiet_hours(&rules, s, proactive::local_offset_secs(s)),
            rules: &rules,
            front: front.as_deref(),
        };
        let outs = f(&mut self.ambient, &gate);
        self.ambient_outs(outs)
    }

    /// Runs one step of the running user monitor with what else is going on (and ambient's room talk, RAM only).
    fn monitor(&mut self, now: f64, f: impl FnOnce(&mut Monitor, &monitor::Gate) -> Vec<MOut>) -> Vec<Out> {
        let rules = self.rules.get();
        let front = self.front.clone();
        let talk = self.ambient.recent_talk(4000);
        let s = (now / 1000.0) as i64;
        let gate = monitor::Gate {
            busy: self.busy(),
            card_up: self.cards_up().besides(Unasked::Monitor),
            quiet: proactive::in_quiet_hours(&rules, s, proactive::local_offset_secs(s)),
            rules: &rules,
            front: front.as_deref(),
            talk: &talk,
        };
        let outs = f(&mut self.monitor, &gate);
        self.monitor_outs(outs)
    }

    /// Monitor output: model jobs run off the loop on the brain (nothing they carry is logged); "Show me" starts an
    /// untrusted Hands task.
    fn monitor_outs(&mut self, outs: Vec<MOut>) -> Vec<Out> {
        let mut res = vec![];
        for o in outs {
            if let Some(line) = monitor::log_line(&o) {
                eprintln!("{line}");
            }
            match o {
                MOut::Send(m) => res.push(Out::Send(m)),
                MOut::Audit(v) => res.push(Out::Audit(v)),
                MOut::Refresh { id, content } => self.monitor_job(id, monitor::SUMMARY_SYSTEM, content, Ev::MonitorRefreshed),
                MOut::Check { id, content } => self.monitor_job(id, monitor::CHECK_SYSTEM, content, Ev::MonitorChecked),
                MOut::Task { goal } => res.extend(self.hands.on_hook(now_ms(), &Monitor::task_hook(goal))),
                MOut::Cancel { id } => self.monitor_jobs.retain(|(j, h)| {
                    if *j == id {
                        h.abort();
                    }
                    *j != id
                }),
            }
        }
        res
    }

    /// One turn on the brain (the warm Codex app-server, or Claude when it is down).
    fn monitor_job(&mut self, id: u64, system: &'static str, content: String, done: fn(u64, Result<String, String>) -> Ev) {
        let tx = self.ev_tx.clone();
        let model = monitor_model();
        let h = tokio::task::spawn_local(async move {
            let run = async {
                let mut s = Session::open(&model, system, "low").await?;
                s.turn(serde_json::json!([{"type": "text", "text": content}]), |_| {}).await
            };
            let r = tokio::time::timeout(MONITOR_WAIT, run).await.unwrap_or_else(|_| Err("model_timeout".into()));
            let _ = tx.send(done(id, r));
        });
        self.monitor_jobs.retain(|(_, h)| !h.is_finished());
        self.monitor_jobs.push((id, h.abort_handle()));
    }

    /// What the notification summary needs to know about the rest.
    fn notify_gate(&self, now: f64) -> notify::Gate {
        let s = (now / 1000.0) as i64;
        notify::Gate {
            busy: self.busy(),
            card_up: self.cards_up().besides(Unasked::Notify) || !self.screen.free(now),
            quiet: proactive::in_quiet_hours(&self.rules.get(), s, proactive::local_offset_secs(s)),
        }
    }

    /// Jobs output (docs/JOBS.md). Ids and counts are logged, never a label, a goal or a path.
    fn jobs_outs(&mut self, outs: Vec<JOut>) -> Vec<Out> {
        let mut res = vec![];
        // The run just cancelled had the user's reply to a question: its card says that it can be given again.
        let mut again = false;
        for o in outs {
            match o {
                JOut::Send(mut m) => {
                    if let (true, robind::ipc::Outgoing::Card { text, .. }) = (std::mem::take(&mut again), &mut m) {
                        text.push_str(robind::agents::AGAIN);
                    }
                    res.push(Out::Send(m));
                }
                JOut::Audit(v) => res.push(Out::Audit(v)),
                JOut::Kill { id } => {
                    eprintln!("robind: jobs kill {id}");
                    // A job that never started: its run is dropped, and nothing was written.
                    if let Some(i) = self.job_wait.iter().position(|j| j.id == id) {
                        self.job_wait.remove(i);
                        self.agents.cancelled(now_ms(), &id);
                    }
                    if let Some(i) = self.job_runs.iter().position(|(j, _)| *j == id) {
                        self.job_runs.remove(i).1.abort();
                    }
                    if let Some(i) = self.agent_runs.iter().position(|(j, _)| *j == id) {
                        self.agent_runs.remove(i).1.abort();
                        again = self.agents.cancelled(now_ms(), &id);
                    }
                }
                JOut::Continue(jobs::Then::Tour { root, name, doc }) => self.explain_prepare(root, name, doc),
                JOut::Continue(jobs::Then::Agents) | JOut::Discard(jobs::Then::Agents) => {}
                JOut::Discard(jobs::Then::Tour { root, doc, .. }) => self.recent.forget(&doc.map_or(root.clone(), |d| root.join(d))),
                // The project the words name, else the one in front. A lone common word ("work") asks first: that
                // project or the one in front (an empty path on the card).
                JOut::Dot { reference, end } => {
                    let r = self.dot.on_codex(now_ms(), &reference, end);
                    res.extend(self.dot_outs(r));
                }
                JOut::StartHeavy { goal, kind } => match kind {
                    jobs::Kind::Codemap => {
                        if self.folders.is_empty() {
                            self.folders = project_folders(&home_dir());
                        }
                        match codemap::named_in(&goal, &self.folders, &home_dir()) {
                            Some((name, true)) => res.push(Out::Teach(teach::Hook::Explain { target: teach::Target::Named(name) })),
                            Some((name, false)) => {
                                let mut paths: Vec<PathBuf> = codemap::candidates(&name, &self.folders, &home_dir()).into_iter().take(3).collect();
                                paths.push(PathBuf::new());
                                let (t, _) = self.explain_found(now_ms(), Ok(Found::Choose(paths, false)));
                                res.extend(t.into_iter().filter_map(|o| if let TOut::Send(m) = o { Some(Out::Send(m)) } else { None }));
                            }
                            None => res.push(Out::Teach(teach::Hook::Explain { target: teach::Target::Front })),
                        }
                    }
                    _ => {
                        let r = self.agents.research(now_ms(), goal);
                        res.extend(self.agents_outs(r));
                    }
                },
                JOut::DoHere(jobs::Here::Hands { goal }) => {
                    self.hands.set_no_heavy();
                    res.push(Out::Hands(hands::Hook::Start { utt: 0, goal, speech_end: None, trust: Default::default() }));
                }
                JOut::DoHere(jobs::Here::Look { say, .. }) => {
                    if !say.is_empty() {
                        res.push(Out::Send(robind::ipc::Outgoing::Card { ttl_ms: look::card_ttl(&say), text: say, error: false }));
                    }
                }
            }
        }
        res
    }

    // Region "dot".
    /// Use the cards already sent this tick, including updates from jobs.
    fn dot_screen(&mut self, connected: bool) {
        let now = now_ms();
        self.dot.set_connected(connected);
        let free = connected && !self.teach.active() && self.screen.waiting(now).is_none_or(|id| self.dot.owns(id));
        self.dot.set_screen(free, !self.busy() && !self.screen.reading(now));
    }

    fn dot_outs(&mut self, outs: Vec<DOut>) -> Vec<Out> {
        let mut res = vec![];
        for o in outs {
            match o {
                DOut::Send(m) => res.push(Out::Send(m)),
                DOut::Audit(v) => {
                    eprintln!("robind: dot {} {} {}", v["event"].as_str().unwrap_or(""), v["ref"].as_str().unwrap_or(""), v["state"].as_str().unwrap_or(""));
                    res.push(Out::Audit(v));
                }
                DOut::Codex { reference, words } => {
                    let r = self.jobs.for_dot(now_ms(), &reference, &words);
                    res.extend(self.jobs_outs(r));
                }
                DOut::Here { goal } => res.extend(self.jobs_outs(vec![JOut::DoHere(jobs::Here::Hands { goal })])),
                DOut::Jobs(h) => res.push(Out::Jobs(h)),
                DOut::Copy { reference, text, page } => {
                    let (tx, program) = (self.ev_tx.clone(), self.pbcopy.clone());
                    std::thread::spawn(move || {
                        let ok = program.is_some_and(|p| dot::copy(&p, &text));
                        let _ = tx.send(Ev::DotCopied(reference, ok, page));
                    });
                }
            }
        }
        res
    }

    /// What memory.db knows of a lesson topic.
    fn prior(&self, key: &str, now: f64) -> Vec<teach::Prior> {
        let s = (now / 1000.0) as i64;
        self.mem.as_ref().and_then(|m| m.lesson_concepts(key).ok()).unwrap_or_default().into_iter()
            .map(|r| teach::Prior { status: teach::Status::parse(&r.status), due: r.due.is_some_and(|d| d <= s), concept: r.concept })
            .collect()
    }

    /// "Explain your code / this project / the <name> code / <topic> to me". A topic starts now; code is found off
    /// the loop (Ev::ExplainFound), the project in front through a glance at its window.
    fn explain(&mut self, now: f64, target: teach::Target) -> Vec<TOut> {
        let voice = !lessons_silent();
        if self.eval && !matches!(target, teach::Target::Topic(_)) {
            return vec![TOut::Send(robind::ipc::Outgoing::Card { text: "Lessons are off during an eval run.".into(), ttl_ms: 6000, error: false })];
        }
        match target {
            teach::Target::Topic(topic) => {
                let prior = self.prior(&teach::topic_key(&topic), now);
                self.teach.start_tour(now, teach::TourSrc::Topic { topic }, prior, self.front.clone(), voice)
            }
            teach::Target::Robin => {
                let home = home_dir();
                let md = std::fs::read_to_string(home.join("Robin/teach.md")).ok();
                match codemap::robin_repo(std::env::var("ROBIN_REPO").ok().as_deref(), md.as_deref(), std::env::current_exe().ok().as_deref(), &home) {
                    Some(root) => {
                        self.explain_prepare(root, "robin".into(), None);
                        vec![]
                    }
                    None => vec![TOut::Send(robind::ipc::Outgoing::Card { text: "I couldn\u{2019}t find my own code. Add robin_repo: <folder> to ~/Robin/teach.md.".into(), ttl_ms: 8000, error: true })],
                }
            }
            teach::Target::Named(name) => {
                let tx = self.ev_tx.clone();
                tokio::task::spawn_blocking(move || {
                    let home = home_dir();
                    let folders = project_folders(&home);
                    let found = match codemap::candidates(&name, &folders, &home).as_slice() {
                        [] => Err(format!("I couldn\u{2019}t find a project called {name}.")),
                        [one] => explain_found(&home, one.clone(), folder_name(one)),
                        many => Ok(Found::Choose(many.to_vec(), false)),
                    };
                    let _ = tx.send(Ev::Projects(folders));
                    let _ = tx.send(Ev::ExplainFound(found));
                });
                vec![]
            }
            teach::Target::Doc(words) => {
                let tx = self.ev_tx.clone();
                tokio::task::spawn_blocking(move || {
                    let dir = codemap::docs_dir(&home_dir());
                    let files = codemap::doc_files(&dir);
                    let found = match codemap::doc_match(&words, &files).as_slice() {
                        [] if files.is_empty() => Err("There are no documents in ~/Robin/docs yet. Put a .md or .txt file there.".to_string()),
                        [] => Err(format!("No document in ~/Robin/docs matches \u{201c}{words}\u{201d}.")),
                        [one] => Ok(doc_found(&home_dir(), &dir, one)),
                        many => Ok(Found::Choose(many.iter().map(|f| dir.join(f)).collect(), true)),
                    };
                    let _ = tx.send(Ev::ExplainFound(found));
                });
                vec![]
            }
            teach::Target::Front => {
                self.next_job += 1;
                let id = format!("ex{}", self.next_job);
                self.explain_glance = Some((id.clone(), now + EXPLAIN_GLANCE_MS));
                vec![TOut::Send(robind::ipc::Outgoing::Glance { id, ax: true, ax_only: true })]
            }
        }
    }

    /// The project in front, from its window's document or title (`None`: the glance did not come back).
    fn explain_front(&mut self, doc: Option<String>, title: Option<String>) {
        let (tx, folders) = (self.ev_tx.clone(), self.folders.clone());
        tokio::task::spawn_blocking(move || {
            let home = home_dir();
            let folders = if folders.is_empty() { project_folders(&home) } else { folders };
            let found = match codemap::front_root(doc.as_deref(), title.as_deref(), &folders, &home).as_slice() {
                [] => Err("Which project? Open one of its files, or say \u{201c}Robin, explain the <name> code\u{201d}.".to_string()),
                [one] => explain_found(&home, one.clone(), folder_name(one)),
                many => Ok(Found::Choose(many.to_vec(), false)),
            };
            let _ = tx.send(Ev::ExplainFound(found));
        });
    }

    /// Looks for the cached map of `root` (or of the document `doc` in it) off the loop. Not cached (outside git, or
    /// not saved): the map just made for it, if it was made for the same commit or document content.
    fn explain_prepare(&mut self, root: PathBuf, name: String, doc: Option<String>) {
        let key = doc.as_ref().map_or_else(|| root.clone(), |d| root.join(d));
        let recent = self.recent.take(&key);
        let tx = self.ev_tx.clone();
        tokio::task::spawn_blocking(move || {
            let found = match doc {
                Some(d) => Ok(doc_found(&home_dir(), &root, &d)),
                None => explain_found(&home_dir(), root, name),
            };
            let found = match (found, recent) {
                (Ok(Found::NeedsMap { root, name, cache, doc, .. }), Some((made, map))) => match codemap::still_fits(&made, map, cache.as_deref(), &root, doc.is_some()) {
                    Some(map) => Ok(Found::Ready { root, name, map, doc }),
                    // A finished job never starts another one on its own.
                    None => Err(format!("The {} changed while I read it. Ask again for a new map.", if doc.is_some() { "document" } else { "code" })),
                },
                (f, _) => f,
            };
            let _ = tx.send(Ev::ExplainFound(found));
        });
    }

    /// The code was found: a tour now (map cached), a job for the map, or a card to pick the project.
    fn explain_found(&mut self, now: f64, found: Result<Found, String>) -> (Vec<TOut>, Vec<Out>) {
        if !matches!(found, Ok(Found::NeedsMap { .. })) {
            self.jobs.drop_answer();
        }
        match found {
            Err(text) => (vec![TOut::Send(robind::ipc::Outgoing::Card { text, ttl_ms: 8000, error: false })], vec![]),
            Ok(Found::Choose(mut paths, doc)) => {
                paths.truncate(4); // the app shows 4 buttons
                self.next_job += 1;
                let id = format!("ex.c{}", self.next_job);
                let names: Vec<String> = paths
                    .iter()
                    .map(|p| match (doc, p.as_os_str().is_empty()) {
                        (true, _) => codemap::doc_title(&folder_name(p)),
                        (false, true) => "The one in front".into(),
                        (false, false) => agents::short_path(p, &home_dir()),
                    })
                    .collect();
                let mut t = vec![];
                if let Some((old, _, _)) = self.explain_card.replace((id.clone(), paths, doc)) {
                    t.push(TOut::Send(robind::ipc::Outgoing::DismissChoice { id: old }));
                }
                let text = if doc { "Which document should I explain?" } else { "Which project should I explain?" };
                let (text, options) = teach::pick_card(text, names);
                t.push(TOut::Send(robind::ipc::Outgoing::LessonCard { id, text, yes: String::new(), no: "Cancel".into(), ttl_ms: 60_000, keys: false, input: false, options }));
                (t, vec![])
            }
            Ok(Found::Ready { root, name, map, doc }) => {
                eprintln!("robind: explain map cached components={} doc={}", map.components.len(), doc.is_some());
                let voice = !lessons_silent();
                let topic = if doc.is_some() { format!("the {name}") } else { format!("the {name} code") };
                let prior = self.prior(&teach::topic_key(&topic), now);
                (self.teach.start_tour(now, teach::TourSrc::Code { root, name, map, cached: true, doc: doc.is_some() }, prior, self.front.clone(), voice), vec![])
            }
            Ok(Found::NeedsMap { root, name, files, cache, doc }) => (vec![], self.codemap_job(now, root, name, files, cache, doc)),
        }
    }

    /// Starts a code map job: Codex reads the repository read-only; its map is verified, cached, then the tour starts.
    /// With `doc`, a document map: Codex reads that one file in `root` (~/Robin/docs).
    fn codemap_job(&mut self, now: f64, root: PathBuf, name: String, files: u32, cache: Option<PathBuf>, doc: Option<String>) -> Vec<Out> {
        self.next_job += 1;
        let id = format!("cm{}", self.next_job);
        let key = doc.as_ref().map_or_else(|| root.clone(), |d| root.join(d));
        let (kind, label) = match &doc {
            Some(_) => (jobs::Kind::Docmap, format!("reading {name}")),
            None => (jobs::Kind::Codemap, format!("reading the {name} code")),
        };
        let then = jobs::Then::Tour { root: root.clone(), name: name.clone(), doc: doc.clone() };
        self.jobs.set_screen_free(!self.busy() && self.screen.free(now));
        let r = self.jobs.start(now, &id, kind, &label, files, then, Some(key.to_string_lossy().into_owned()));
        let started = self.jobs.get(&id).is_some();
        let res = self.jobs_outs(r);
        if !started {
            return res;
        }
        eprintln!("robind: codemap {id} start kind={} size={files}", kind.as_str());
        let raw = codemap::cache_dir(&home_dir()).join(format!("{id}-{}.raw", now as u64));
        // Removed however the job ends, a cancel (its task dropped) included.
        let guard = codemap::RawFile(raw.clone());
        let prompt = doc.as_deref().map_or_else(codemap::prompt, codemap::doc_prompt);
        let job = agents::Job {
            id: id.clone(), agent: agents::Agent::Codex, args: codemap::codex_args(&raw, prompt), stdin: None, cwd: root.clone(), mkdir: false, answer_file: raw.clone(),
            robin_codex_home: true, claude_json: false, timeout_ms: CODEMAP_TIMEOUT_MS, track: None, copy_of: None,
        };
        let tx = self.ev_tx.clone();
        let jid = id.clone();
        let h = tokio::task::spawn_local(async move {
            let _guard = guard;
            // What the map is made for, taken before Codex reads (a folder outside git: its files now).
            let made = {
                let (c, r) = (cache.clone(), root.clone());
                tokio::task::spawn_blocking(move || codemap::ident(c.as_deref(), &r)).await.unwrap_or_default()
            };
            let (steps_tx, sid) = (tx.clone(), jid.clone());
            let mut told = 0;
            let r = run_agent_job_counting(job, move |n| {
                if n >= told + 5 {
                    told = n;
                    let _ = steps_tx.send(Ev::JobSteps(sid.clone(), n));
                }
            })
            .await;
            let res = match r {
                Ok(done) => tokio::task::spawn_blocking(move || {
                    let v = match &doc {
                        Some(d) => codemap::verify_doc(&root, d, &done.text),
                        None => codemap::verify(&root, &done.text),
                    };
                    if let (Ok((m, _)), Some(c)) = (&v, &cache) {
                        // A document's map is cached as Codex wrote it (secret shapes removed) and checked again on load.
                        let saved = match &doc {
                            Some(_) => codemap::doc_cache_object(&done.text).map_or(Ok(()), |o| codemap::save(c, &o)),
                            None => codemap::save(c, m),
                        };
                        if let Err(e) = saved {
                            eprintln!("robind: codemap not cached ({})", e.kind());
                        }
                    }
                    v.map(|(m, st)| (key, made, m, st))
                })
                .await
                .unwrap_or_else(|_| Err("it could not be checked".into())),
                Err(e) => Err(e),
            };
            let _ = tx.send(Ev::CodemapDone(jid, res));
        });
        self.job_runs.push((id, h.abort_handle()));
        res
    }

    /// Notification summary output. The decision runs off the loop; notification text is never logged. A task from
    /// "do it" carries the notification as untrusted content (any text it passes on needs the OK).
    fn notify_outs(&mut self, outs: Vec<NOut>) -> Vec<Out> {
        let mut res = vec![];
        for o in outs {
            match o {
                NOut::Send(m) => res.push(Out::Send(m)),
                NOut::Audit(v) => res.push(Out::Audit(v)),
                NOut::Decide { id, notes } => {
                    eprintln!("robind: notify decide {id} n={}", notes.len());
                    let input = notify::decide_input(&notes, &self.me.get().text);
                    let (tx, decider) = (self.ev_tx.clone(), self.decider.clone());
                    let h = tokio::task::spawn_local(async move {
                        let r = tokio::time::timeout(NOTIFY_WAIT, decider.decide(input)).await.unwrap_or_else(|_| Err("model_timeout".into()));
                        let _ = tx.send(Ev::NotifyDecided(id, r));
                    });
                    self.notify_job = Some(h.abort_handle());
                }
                NOut::Task { goal, content } => {
                    eprintln!("robind: notify task words={}", goal.split_whitespace().count());
                    self.hands.set_subject(Some(Subject::Content { what: "a notification", text: content }));
                    res.extend(self.hands.on_hook(now_ms(), &Notify::task_hook(goal)));
                }
            }
        }
        res
    }

    /// What the agents cards need to know about the rest.
    fn agents_gate(&self, now: f64) -> agents::Gate {
        let s = (now / 1000.0) as i64;
        agents::Gate {
            busy: self.busy(),
            card_up: self.cards_up().besides(Unasked::Agents),
            quiet: proactive::in_quiet_hours(&self.rules.get(), s, proactive::local_offset_secs(s)),
            screen_free: self.screen.free(now),
            // A job that finds both places taken waits: only a full line refuses.
            jobs_full: self.jobs.running() >= jobs::MAX_JOBS && !self.jobs.can_wait(),
        }
    }

    /// Agents output. Listing, opening and agent runs happen off the loop. Ids and counts are logged, never a
    /// message, a question, an answer or a folder.
    fn agents_outs(&mut self, outs: Vec<GOut>) -> Vec<Out> {
        let mut res = vec![];
        for o in outs {
            match o {
                GOut::Send(m) => res.push(Out::Send(m)),
                GOut::Audit(v) => res.push(Out::Audit(v)),
                GOut::Scan { id, question } => {
                    let tx = self.ev_tx.clone();
                    tokio::task::spawn_blocking(move || {
                        let home = home_dir();
                        let sessions = agents::discover(&home, now_ms(), &|pid| !pid_gone(pid));
                        let project = question.map(|q| {
                            let folders: Vec<(PathBuf, bool)> = agents::list_folders(&agents::project_roots(&home)).into_iter().map(|p| {
                                let git = p.join(".git").exists();
                                (p, git)
                            }).collect();
                            match agents::best_project(&q, &folders, &home) {
                                Some(path) => agents::Project { path, new: false },
                                None => agents::Project { path: home.join("Robin/projects").join(agents::slug(&q)), new: true },
                            }
                        });
                        eprintln!("robind: agents listed {} session(s)", sessions.len());
                        let _ = tx.send(Ev::AgentsScanned(id, sessions, project));
                    });
                }
                GOut::Run(job) => res.extend(self.run_agent(job)),
                GOut::FindProject { id, name } => {
                    let tx = self.ev_tx.clone();
                    tokio::task::spawn_blocking(move || {
                        let home = home_dir();
                        let folders = project_folders(&home);
                        let project = agents::exact_project(&name, &folders, &home).map(|path| agents::Project { path, new: false });
                        eprintln!("robind: agents project found={}", project.is_some());
                        let _ = tx.send(Ev::AgentsScanned(id, vec![], project));
                    });
                }
                GOut::OpenSession { session, cwd } => {
                    let tx = self.ev_tx.clone();
                    tokio::task::spawn_blocking(move || {
                        let pid = agents::claude_pid(&home_dir(), &session, &|p| !pid_gone(p));
                        let app = pid.and_then(|pid| agents::host_app(pid, &ps_parent));
                        eprintln!("robind: agents open found={}", app.is_some());
                        if let Some(app) = app {
                            let _ = std::process::Command::new("/usr/bin/open").args(["-a", &app]).stdin(std::process::Stdio::null()).status();
                        } else {
                            let _ = tx.send(Ev::AgentNoWindow(pid, cwd));
                        }
                    });
                }
                GOut::DocLines { root, file, start, end } => res.push(Out::Teach(teach::Hook::ShowLines { root, file, start, end })),
                GOut::OpenFile(p) => {
                    let ok = p.is_file();
                    eprintln!("robind: agents open answer ok={ok}");
                    if ok {
                        tokio::spawn(async move {
                            let _ = tokio::process::Command::new("/usr/bin/open").arg("--").arg(&p).stdin(std::process::Stdio::null()).status().await;
                        });
                    } else {
                        res.push(Out::Send(robind::ipc::Outgoing::Card { text: "That answer file is gone.".into(), ttl_ms: 6000, error: true }));
                    }
                }
            }
        }
        res
    }

    /// Starts an agent run, or lets it wait for a place when both are taken. A hand-off or a message is a job
    /// (docs/JOBS.md): its card, ETA and status come from jobs.rs.
    fn run_agent(&mut self, job: agents::Job) -> Vec<Out> {
        let mut res = vec![];
        eprintln!("robind: agents run {} {}", job.id, job.agent.as_str());
        if let Some((kind, label)) = &job.track {
            self.jobs.set_screen_free(!self.busy() && self.screen.free(now_ms()));
            if !self.jobs.room() && self.jobs.can_wait() {
                eprintln!("robind: agents run {} waits", job.id);
                let r = self.jobs.wait(now_ms(), &job.id, *kind, label);
                res.extend(self.jobs_outs(r));
                self.job_wait.push(job);
                return res;
            }
            self.jobs.claim(job.stdin.as_deref().filter(|_| *kind == jobs::Kind::Research));
            let r = self.jobs.start(now_ms(), &job.id, *kind, label, 0, jobs::Then::Agents, None);
            res.extend(self.jobs_outs(r));
            // jobs.rs refused it (no room and no line): it never runs.
            if self.jobs.get(&job.id).is_none() {
                eprintln!("robind: agents run {} refused", job.id);
                self.agents.cancelled(now_ms(), &job.id);
                return res;
            }
        }
        let tx = self.ev_tx.clone();
        self.agent_runs.retain(|(_, h)| !h.is_finished());
        let id = job.id.clone();
        let h = tokio::task::spawn_local(async move {
            let id = job.id.clone();
            let (steps_tx, sid) = (tx.clone(), id.clone());
            let mut told = 0;
            // `--json` events are the steps of the job. Nothing of them is kept.
            let r = run_agent_job_counting(job, move |n| {
                if n >= told + 5 {
                    told = n;
                    let _ = steps_tx.send(Ev::JobSteps(sid.clone(), n));
                }
            })
            .await;
            let _ = tx.send(Ev::AgentJobDone(id, r));
        });
        self.agent_runs.push((id, h.abort_handle()));
        res
    }

    /// A place came free: the job that waited longest starts, after the same checks as any other.
    fn start_waiting(&mut self) -> Vec<Out> {
        let mut res = vec![];
        while let Some(id) = self.jobs.next_waiting() {
            let Some(i) = self.job_wait.iter().position(|j| j.id == id) else { continue };
            let job = self.job_wait.remove(i);
            res.extend(self.run_agent(job));
        }
        res
    }

    /// Cards and audit records go out as usual. Model jobs run off the loop; nothing they carry is logged.
    fn ambient_outs(&mut self, outs: Vec<AOut>) -> Vec<Out> {
        let mut res = vec![];
        for o in outs {
            match o {
                AOut::Send(m) => res.push(Out::Send(m)),
                AOut::Audit(v) => res.push(Out::Audit(v)),
                AOut::Detect { id, content } => {
                    eprintln!("robind: ambient check {id}");
                    let tx = self.ev_tx.clone();
                    let h = tokio::task::spawn_local(async move {
                        let r = ambient_detect(content).await;
                        let _ = tx.send(Ev::AmbientDetect(id, r));
                    });
                    self.ambient_check = Some((id, h.abort_handle()));
                }
                AOut::Answer { id, content, tools } => {
                    eprintln!("robind: ambient answer {id} tools={}", tools.len());
                    let (tx, hub) = (self.ev_tx.clone(), self.hub.clone());
                    let h = tokio::task::spawn_local(async move {
                        let r = ambient_answer(content, tools, hub).await;
                        let _ = tx.send(Ev::AmbientAnswer(id, r));
                    });
                    self.ambient_job = Some((id, h.abort_handle()));
                }
                // Dropping the job's future kills its model process (kill_on_drop) and any tool call in it.
                AOut::Cancel { id } => {
                    if let Some((_, h)) = self.ambient_check.take_if(|(jid, _)| *jid == id) {
                        eprintln!("robind: ambient check {id} cancelled");
                        h.abort();
                    }
                    if let Some((jid, h)) = self.ambient_job.take() {
                        if jid == id {
                            eprintln!("robind: ambient answer {id} cancelled");
                            h.abort();
                        } else {
                            self.ambient_job = Some((jid, h));
                        }
                    }
                }
            }
        }
        res
    }
}

/// teach.md says `voice: off`: no speech in lessons, and no job news aloud.
fn lessons_silent() -> bool {
    std::fs::read_to_string(home_dir().join("Robin/teach.md")).is_ok_and(|t| teach::voice_off(&t))
}

/// Speech of an answer (`an.`) or of a job (`jb.`): dropped while muted, and an answer's during a lesson.
fn speech_muted(m: &robind::ipc::Outgoing, voice_on: bool, lesson: bool) -> bool {
    match m {
        robind::ipc::Outgoing::Speak { id, .. } => (!voice_on && (id.starts_with("an.") || id.starts_with("jb."))) || (lesson && id.starts_with("an.")),
        _ => false,
    }
}

fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

/// A process's parent and executable path (`ps`), for finding the app an agent runs in.
fn ps_parent(pid: i32) -> Option<(i32, String)> {
    let o = std::process::Command::new("/bin/ps").args(["-o", "ppid=,comm=", "-p", &pid.to_string()]).stderr(std::process::Stdio::null()).output().ok()?;
    let line = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let (pp, exe) = line.split_once(char::is_whitespace)?;
    Some((pp.trim().parse().ok()?, exe.trim().to_string()))
}

/// PATH with the usual tool folders first.
fn tool_path(home: &std::path::Path) -> std::ffi::OsString {
    let mut path: Vec<PathBuf> = [".local/bin", ".cargo/bin", ".bun/bin"].iter().map(|d| home.join(d)).collect();
    path.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    path.extend(std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default());
    std::env::join_paths(path).unwrap_or_default()
}

/// One agent run (docs/AGENTS.md): the agent's own CLI in the folder, prompt on stdin, with `ROBIN_AGENT_JOB` set so its hooks
/// stay quiet, the usual tool folders on PATH (a login item gets a bare one), killed at the time limit. The answer:
/// Codex's `-o` file or the standard output, saved to the answer file when there is one. Untrusted: shown only.
async fn run_agent_job_counting(job: agents::Job, on_line: impl FnMut(u32)) -> Result<agents::Done, String> {
    let bin = match job.agent {
        agents::Agent::Claude => robind::brain::find_claude(),
        agents::Agent::Codex => robind::codex::find_codex(),
    };
    let Some(bin) = bin else { return Err(format!("{} is not installed", job.agent.as_str())) };
    let home = home_dir();
    let mut env = vec![("PATH", tool_path(&home))];
    if job.robin_codex_home {
        let dir = agents::handoff_codex_home(&home).map_err(|_| "cannot prepare Codex".to_string())?;
        robind::codex::link_auth(&dir.join("auth.json"), &robind::codex::user_auth()).map_err(|e| agents::auth_error(&e))?;
        env.push(("CODEX_HOME", dir.into_os_string()));
    }
    agents::run_counting(&job, &bin, &env, on_line).await
}

/// The folders a project can be in (agents.rs roots), with whether each is a git repository.
fn project_folders(home: &std::path::Path) -> Vec<(PathBuf, bool)> {
    agents::list_folders(&agents::project_roots(home)).into_iter().map(|p| {
        let git = p.join(".git").exists();
        (p, git)
    }).collect()
}

fn folder_name(p: &std::path::Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "this".into())
}

/// Blocking: the map of `root` cached for its commit, else what a map job needs. A folder that is not one project
/// (several repositories in it, or over 2000 files outside git): the repositories in it to pick from, never a map of
/// all of it.
fn explain_found(home: &std::path::Path, root: PathBuf, name: String) -> Result<Found, String> {
    if let Some(repos) = codemap::broad_folder(&root) {
        return match repos.len() {
            0 => Err(format!("{name} is a big folder, not one project. Open a project in it, or say \u{201c}Robin, explain the <name> code\u{201d}.")),
            _ => Ok(Found::Choose(repos, false)),
        };
    }
    let head = codemap::head(&root);
    let cache = head.as_deref().map(|h| codemap::cache_path(home, &root, h));
    if let Some(map) = cache.as_deref().and_then(|c| codemap::load(c, &root)) {
        return Ok(Found::Ready { root, name, map, doc: None });
    }
    let files = codemap::count_files(&root);
    Ok(Found::NeedsMap { root, name, files, cache, doc: None })
}

/// Blocking: the map of the document `file` in `dir` (~/Robin/docs) cached for its name and content, else what a
/// document map job needs (its size in lines).
fn doc_found(home: &std::path::Path, dir: &std::path::Path, file: &str) -> Found {
    let root = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let body = codemap::repo_file(&root, file).and_then(|p| std::fs::read(p).ok()).unwrap_or_default();
    let cache = codemap::doc_cache_path(home, file, &body);
    let name = codemap::doc_title(file);
    if let Some(map) = codemap::load_doc(&cache, &root, file) {
        return Found::Ready { root, name, map, doc: Some(file.to_string()) };
    }
    let lines = String::from_utf8_lossy(&body).lines().count() as u32;
    Found::NeedsMap { root, name, files: lines, cache: Some(cache), doc: Some(file.to_string()) }
}

/// One `robin-hook` connection on the agents socket (`agents::read_events`).
async fn agents_conn(mut stream: tokio::net::UnixStream, etx: mpsc::UnboundedSender<Ev>) {
    let refused = agents::read_events(&mut stream, agents::READ_WAIT, |e| {
        let _ = etx.send(Ev::AgentEvent(e));
    })
    .await;
    if refused > 0 {
        eprintln!("robind: agents event refused {refused}");
    }
}

const NOTIFY_WAIT: Duration = Duration::from_secs(90);
const AMBIENT_DETECT_WAIT: Duration = Duration::from_secs(30);
const AMBIENT_ANSWER_WAIT: Duration = Duration::from_secs(90);
const MONITOR_WAIT: Duration = Duration::from_secs(30);

/// Puts text on the clipboard. The socket tests put a fake in its place, so that they never touch the user's clipboard.
/// Not in a release build: there no variable can take its place.
fn pbcopy() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(fake) = std::env::var_os("ROBIN_PBCOPY") {
        return fake.into();
    }
    "/usr/bin/pbcopy".into()
}

/// The model a lesson asks for on Claude (`ROBIN_TEACH_MODEL`); on Codex every role uses `ROBIN_CODEX_MODEL`.
fn teach_model() -> String {
    ambient_model("ROBIN_TEACH_MODEL", "sonnet")
}

/// `~/Robin/teach.md`: the mock interview style (docs/TEACH.md).
fn interview_socratic_setting() -> bool {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    std::fs::read_to_string(home.join("Robin/teach.md")).is_ok_and(|t| teach::interview_socratic(&t))
}

/// The model the monitor asks for on Claude (`ROBIN_MONITOR_MODEL`); on Codex every role uses `ROBIN_CODEX_MODEL`.
fn monitor_model() -> String {
    ambient_model("ROBIN_MONITOR_MODEL", "haiku")
}

fn ambient_model(var: &str, default: &str) -> String {
    std::env::var(var).ok().filter(|m| !m.is_empty()).unwrap_or_else(|| default.into())
}

/// One turn of the small model: is help needed? A fresh process each time, gone when the turn ends.
async fn ambient_detect(content: String) -> Result<String, String> {
    let model = ambient_model("ROBIN_AMBIENT_DETECT", "haiku");
    let run = async {
        let mut s = Session::open(&model, ambient::DETECT_SYSTEM, "low").await?;
        s.turn(serde_json::json!([{"type": "text", "text": content}]), |_| {}).await
    };
    tokio::time::timeout(AMBIENT_DETECT_WAIT, run).await.map_err(|_| "model_timeout".to_string())?
}

/// The answer job: the larger model, which may call only the `read` connector tools it was given, at most
/// `MAX_TOOL_ROUNDS` times. A tool outside that list ends the job with no card.
async fn ambient_answer(content: String, tools: Vec<ToolInfo>, hub: Option<Hub>) -> Result<String, String> {
    let model = ambient_model("ROBIN_AMBIENT_ANSWER", "sonnet");
    let run = async {
        let mut s = Session::open(&model, ambient::ANSWER_SYSTEM, "low").await?;
        let mut msg = format!("{content}\n{}", ambient::tools_note(&tools));
        for round in 0..=ambient::MAX_TOOL_ROUNDS {
            let text = s.turn(serde_json::json!([{"type": "text", "text": msg}]), |_| {}).await?;
            match ambient::parse_step(&text) {
                ambient::Step::Answer(a) => return Ok(a),
                ambient::Step::Tool { server, name, args } if ambient::may_call(round, &tools, &server, &name) => {
                    let r = match &hub {
                        Some(h) => h.call(&server, &name, args).await.map_err(|e| e.to_string()),
                        None => Err("no connectors".to_string()),
                    };
                    eprintln!("robind: ambient tool ok={}", r.is_ok());
                    msg = ambient::tool_result_text(&server, &name, &r);
                }
                ambient::Step::Tool { .. } => return Err("tool_refused".into()),
                ambient::Step::Bad => return Err("model".into()),
            }
        }
        Err("too_many_tools".into())
    };
    tokio::time::timeout(AMBIENT_ANSWER_WAIT, run).await.map_err(|_| "model_timeout".to_string())?
}

/// A dropped file's path and text for [`guide::Guides::dropped`]. Of a larger one only a little more than a guide may
/// have, which is refused as too large.
fn dropped_text(path: &str) -> Option<(String, String)> {
    use std::io::Read;
    if !guide::looks_like_guide(path, "robin-guide") || !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut buf = vec![];
    std::fs::File::open(path).ok()?.take(guide::MAX_BYTES as u64 + 1).read_to_end(&mut buf).ok()?;
    let text = if buf.len() > guide::MAX_BYTES { String::from_utf8_lossy(&buf).into_owned() } else { String::from_utf8(buf).ok()? };
    Some((path.to_string(), text))
}

/// One `robin-guide` connection: `{"type":"guide","text","run"}` frames, each answered with `guide_ok` or `guide_error`.
async fn guide_conn(mut stream: tokio::net::UnixStream, etx: mpsc::UnboundedSender<Ev>) {
    while let Ok(Some(buf)) = read_frame(&mut stream).await {
        let v: serde_json::Value = serde_json::from_slice(&buf).unwrap_or_default();
        let ans = match (v["type"].as_str(), v["text"].as_str()) {
            (Some("guide"), Some(text)) => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                if etx.send(Ev::GuideIn(text.to_string(), v["run"].as_bool().unwrap_or(false), tx)).is_err() {
                    break;
                }
                rx.await.unwrap_or_else(|_| serde_json::json!({"type": "guide_error", "error": "robind is stopping"}))
            }
            _ => serde_json::json!({"type": "guide_error", "error": "expected {\"type\":\"guide\",\"text\":…}"}),
        };
        let Ok(out) = serde_json::to_vec(&ans) else { break };
        if write_frame(&mut stream, &out).await.is_err() {
            break;
        }
    }
}

struct Client {
    id: u64,
    tx: mpsc::UnboundedSender<Vec<u8>>,
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}

impl Client {
    fn kill(self) {
        self.reader.abort();
        self.writer.abort();
    }
}

fn parse_args() -> Result<(Option<PathBuf>, Option<PathBuf>), String> {
    let mut socket = None;
    let mut audit = None;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = Some(PathBuf::from(it.next().ok_or("--socket needs a path")?)),
            "--audit" => audit = Some(PathBuf::from(it.next().ok_or("--audit needs a path")?)),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok((socket, audit))
}

fn ensure_dir(dir: &std::path::Path, private: bool) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    if private {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Some(status) = headless::run(&std::env::args_os().skip(1).collect::<Vec<_>>()).await {
        std::process::exit(status);
    }
    // Look's model sessions live on this thread (spawn_local).
    let local = tokio::task::LocalSet::new();
    if let Err(e) = local.run_until(run()).await {
        eprintln!("robind: fatal: {e}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let started = SystemTime::now();
    let (socket_arg, audit_arg) = parse_args()?;
    let default_dir = PathBuf::from(std::env::var_os("HOME").ok_or("HOME not set")?).join("Library/Application Support/Robin");
    let socket_path = socket_arg.clone().unwrap_or_else(|| default_dir.join("robind.sock"));
    let audit_path = audit_arg.clone().unwrap_or_else(|| default_dir.join("audit.jsonl"));
    if socket_arg.is_none() || audit_arg.is_none() {
        ensure_dir(&default_dir, true)?;
    }
    for p in [&socket_path, &audit_path] {
        if let Some(parent) = p.parent() {
            if !parent.exists() {
                ensure_dir(parent, false)?;
            }
        }
    }

    // One daemon per directory. Only the holder of the lock may touch the socket.
    let lock_path = socket_path.parent().map(|d| d.join("robind.lock")).unwrap_or_else(|| PathBuf::from("robind.lock"));
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&lock_path)?;
    // SAFETY: flock on a file descriptor we own and keep open for the life of the process.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        eprintln!("robind: another robind is already running (lock held). Exiting.");
        std::process::exit(2);
    }
    // The app reads this to stop a daemon it did not start (an older one still holding the lock).
    {
        use std::io::Write;
        // On a full disk the pid is missing and the app finds the holder with lsof.
        let _ = lock.set_len(0);
        let _ = (&lock).write_all(format!("{}\n", std::process::id()).as_bytes());
    }
    // An earlier robind that was killed could not end its agents: they would go on in a project with nobody to stop them.
    let left = agents::keep_runs_in(lock_path.with_file_name("runs"));
    if left > 0 {
        eprintln!("robind: ended {left} agent run(s) that an earlier robind left behind");
    }

    let mut audit = Audit::open(&audit_path)?;
    let mut engine = Engine::new(AppIndex::scan(default_roots()));
    eprintln!("robind: indexed {} apps", engine.app_count());
    // Connectors, memory, the settings and the phone belong to the app's own daemon, not to one run elsewhere (tests,
    // evals). An eval run (ROBIN_EVAL=1) measures Hands alone: no connectors, memory, suggestions, phone, ambient or
    // notification cards, so nothing unasked starts a task or covers the screen while the eval drives the desktop.
    let eval_mode = std::env::var("ROBIN_EVAL").as_deref() == Ok("1");
    let home_run = socket_path.parent() == Some(default_dir.as_path()) && !eval_mode;
    let settings_live = Live::open(&settings::path(home_run), settings::format());
    let applied = settings_live.get();
    engine.set_voice_language(applied.voice_language.value.as_deref());
    let hands_planner = settings::HandsPlanner::start(&applied, std::env::var_os("ROBIN_HANDS_FORMAT").as_deref());
    // Region "models": the brain and the pools.
    // The warm Codex app-server starts now when a role asks it. Everything but Look, tasks and the drawing asks the
    // installed brain.
    brain::choose_programs(applied.codex_path.value.as_ref().map(PathBuf::from), applied.claude_path.value.as_ref().map(PathBuf::from));
    let found = States::found();
    let chains = Chains::of(&applied, &found);
    let ais = brain::Ais::default();
    ais.refresh(chains.ask_codex());
    let provider_hub = ProviderHub::real();
    let changed = provider_hub.set(&applied);
    ais.use_providers(&provider_hub, &changed);
    ais.brain(chains.background.clone()).install();
    let spares = std::env::var("ROBIN_LOOK_SPARES").ok().and_then(|s| s.parse().ok()).unwrap_or(2usize);
    let look_model = applied.named.look.clone().unwrap_or_else(|| "haiku".into());
    let pool = Pool::with_brain(ais.brain(chains.answers.clone()), &look_model, look::SYSTEM, spares, now_ms());
    let look = Look::new(&look_model);
    let strong_model = first_model(&chains.strong);
    // Warmed on the first wake word, like Look's.
    let hands_brain = ais.brain(chains.strong.clone());
    let format = hands_planner.format;
    let fast = Pool::with_options(ais.brain(chains.hands.clone()), &first_model(&chains.hands), hands::system(format), hands::spares(format), now_ms(), "low", hands::WARM);
    let mut hands = Hands::new(AppIndex::scan(default_roots()));
    hands.set_format(format);
    hands_settings(&mut hands, &applied);
    hands.apps().read_names_ahead();
    match fast.active() {
        ("codex", m) => eprintln!("robind: hands model codex {m} (strong tier at medium effort)"),
        (_, m) => eprintln!("robind: hands models {m} / {strong_model}"),
    }
    if pool.available() {
        pool.fill();
        let (backend, model) = pool.active();
        eprintln!("robind: look model {backend} {model}, warming {spares} session(s)");
    } else {
        eprintln!("robind: no model CLI found (codex or claude), questions about the screen will fail");
    }

    let _ = std::fs::remove_file(&socket_path);
    let listener = UnixListener::bind(&socket_path)?;
    std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;
    eprintln!("robind: listening");

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Ev>();
    // P6: rules.md and me.md, reloaded on change (polled every 2 s). A missing file is empty.
    let rules_live = rules::watch_rules(&rules::default_rules_path());
    let me_live = rules::watch_me(&rules::default_me_path());
    hands.watch(rules_live.clone());
    hands.watch_app_notes(robind::app_notes::watch(&robind::app_notes::default_path()));
    let etx = ev_tx.clone();
    let mut background = vec![
        rules_live.spawn_poller(rules::POLL_EVERY, || {}),
        me_live.spawn_poller(rules::POLL_EVERY, || {}),
        settings_live.spawn_poller(rules::POLL_EVERY, move || {
            let _ = etx.send(Ev::Settings);
        }),
    ];
    // P4: connectors only when ~/Robin/mcp.json exists. Servers start when first needed.
    let mcp_path = mcp::default_config_path();
    let connectors = Live::open(&settings::robin_file(home_run, "mcp.json"), settings::connectors_format());
    let hub = match (home_run && mcp_path.exists()).then(|| Hub::from_file(&mcp_path)) {
        None => {
            eprintln!("robind: no mcp.json, connectors off");
            None
        }
        Some(Err(e)) => {
            eprintln!("robind: mcp.json not usable ({e}), connectors off");
            None
        }
        Some(Ok(h)) => {
            eprintln!("robind: connectors: {} server(s)", h.server_names().len());
            background.push(h.spawn_reaper(Duration::from_secs(60)));
            Some(h)
        }
    };
    // P5: memory, encrypted with a key in the Keychain. Without it Robin runs with no timeline and no suggestions.
    let mut mem_off = None;
    let mut activity = ActivityStatus::Off;
    let mem = if home_run {
        match Memory::open(&memory::default_db_path(), &KeychainKey::default()) {
            Ok(m) => {
                eprintln!("robind: memory on (encrypted={})", m.encrypted);
                activity = ActivityStatus::On;
                Some(m)
            }
            Err(e) => {
                eprintln!("robind: memory off ({})", e.split(':').next().unwrap_or(""));
                mem_off = Some(memory::off_text(&e));
                activity = ActivityStatus::of_error(&e);
                None
            }
        }
    } else {
        None
    };
    // P6: the phone, only with a pairing file. It dials out to the relay; nothing listens here.
    let remote = match home_run.then(|| remote::load_pairing(&remote::default_pairing_path())) {
        Some(Ok(Some((relay, peer)))) => {
            eprintln!("robind: phone link on");
            let (in_tx, mut in_rx) = mpsc::unbounded_channel::<Inbound>();
            let (out_tx, out_rx) = mpsc::unbounded_channel::<Msg>();
            background.push(tokio::spawn(endpoint::run_forever(relay, peer, in_tx, out_rx)));
            let etx = ev_tx.clone();
            background.push(tokio::spawn(async move {
                while let Some(i) = in_rx.recv().await {
                    if etx.send(Ev::Reach(i)).is_err() {
                        break;
                    }
                }
            }));
            // Phone tasks are kept across restarts, so a Start the Mac already ran is answered, never run again.
            Some((Remote::open(default_dir.join("reach-tasks.json")), out_tx))
        }
        Some(Err(code)) => {
            eprintln!("robind: reach.json not usable ({code}), phone link off");
            if let Some(h) = remote::pairing_hint(code) {
                eprintln!("robind: {h}");
            }
            None
        }
        _ => None,
    };
    // Answer files of map jobs a stopped daemon left behind.
    let swept = codemap::sweep_raw(&home_dir());
    if swept > 0 {
        eprintln!("robind: removed {swept} stale code map answer file(s)");
    }
    let names_dir = Contacts::default_dir().filter(|_| home_run);
    // This looks up the apps on the ignore list: `ignored_seen` starts with all of their names.
    hands.set_context(rules_live.get(), me_live.get());
    let mut b = Brains {
        look, pool, hands, hands_planner, fast, strong: None, strong_model, hands_brain, chains, found, hands_wait: None, provider_hub, provider_jobs: 0, question: None, task: None, model_card: None, retry: None, spoken_once: Default::default(), choices_dirty: true, drawing: None, hub, tools_asked: false, mem, offers: Offers::new(),
        ignored_seen: rules_live.get().ignored(), rules: rules_live, me: me_live, inbox: Inbox::default(), remote, front: None, front_sent: Default::default(), tool_call: None, ambient_job: None, ambient_check: None, ambient: Ambient::new(), monitor: Monitor::new(eval_mode), monitor_jobs: vec![], model_jobs: vec![], kept: Default::default(),
        notify: Notify::started(now_ms()), notify_card: None, notify_job: None, notify_model: notify::ClaudeDecide::from_env().model, decider: std::rc::Rc::new(notify::ClaudeDecide::from_env()), guide: Guides::new(), teach: Teach::new(), teach_job: None, agents: Agents::new(home_dir()), ev_tx: ev_tx.clone(),
        contacts: Contacts::start(applied.remember_people.value, names_dir.clone()), names_dir, stored_count: 0, names_dirty: true, forget_card: None,
        history: History::start(home_run, history::default_dir()), history_job: None,
        agent_runs: Vec::new(), job_wait: Vec::new(),
        jobs: Jobs::new(Some(jobs::history_path(&home_dir()))), job_runs: Vec::new(), recent: codemap::Recent::default(), speech: Default::default(), screen: Default::default(), later: Default::default(), next_job: 0,
        explain_glance: None, explain_card: None, folders: vec![], eval: eval_mode,
        voice_on: applied.speak_answers.value, settings: settings_live, applied, answer_locale: None, connectors_rev: connectors.state().rev, connectors,
        codex_check: Checked::default(), claude_check: Checked::default(), sign_in: None, activity, watch: Watch::default(),
        // Region "dot".
        dot: Dot::open(home_run.then(|| home_dir().join("Robin/outbox")), now_ms()), pbcopy: home_run.then(pbcopy),
    };
    b.count_stored();
    b.dot.set_eval(eval_mode);
    b.dot.follow_rules(&b.rules.get());
    if home_run {
        b.agents.restore(now_ms());
    }
    b.dot.set_settings(b.applied.dot_channel.value, b.applied.dot_confirmed.value.as_deref());
    b.dot.set_mail(b.applied.dot_address.value.as_deref(), b.applied.dot_from.value.as_deref());
    eprintln!("robind: contacts {}", b.contacts.as_ref().map_or(0, Contacts::len));
    eprintln!("robind: history {}", b.history.as_ref().map_or(0, History::len));
    // An eval drives the desktop alone: no demo Run card, no guide over the socket.
    b.guide.set_eval(eval_mode);
    b.teach.set_eval(eval_mode);
    b.agents.set_eval(eval_mode);
    b.jobs.set_eval(eval_mode);
    b.jobs.set_voice(!lessons_silent());
    // The project folders, for "Robin, how does <name> work" (names only reach the engine, nothing is logged).
    {
        let tx = ev_tx.clone();
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(Ev::Projects(project_folders(&home_dir())));
        });
    }
    // Eval only: a second socket that takes `inject_transcript`, so hands-eval can speak while the app stays connected.
    let eval_path = eval_mode.then(|| {
        let mut p = socket_path.clone().into_os_string();
        p.push(".eval");
        PathBuf::from(p)
    });
    let eval_accept = match &eval_path {
        Some(p) => {
            let _ = std::fs::remove_file(p);
            let l = UnixListener::bind(p)?;
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600))?;
            eprintln!("robind: eval socket listening");
            let etx = ev_tx.clone();
            Some(tokio::spawn(async move {
                loop {
                    let mut stream = accept(&l).await;
                    let etx = etx.clone();
                    tokio::spawn(async move {
                        while let Ok(Some(buf)) = read_frame(&mut stream).await {
                            if let Ok(Incoming::InjectTranscript { text }) = serde_json::from_slice::<Incoming>(&buf) {
                                let _ = etx.send(Ev::Inject(text));
                            }
                        }
                    });
                }
            }))
        }
        None => None,
    };
    // P6: `robin-guide` hands over demo guides on its own socket (mode 0600, same user only), so it never takes the
    // app's place on the main socket.
    // An eval run does not listen there (nor remove the app's own socket).
    let guide_path = socket_path.with_file_name("guide.sock");
    let guide_accept = if eval_mode {
        None
    } else {
        let _ = std::fs::remove_file(&guide_path);
        let l = UnixListener::bind(&guide_path)?;
        std::fs::set_permissions(&guide_path, std::fs::Permissions::from_mode(0o600))?;
        let etx = ev_tx.clone();
        Some(tokio::spawn(async move {
            loop {
                let stream = accept(&l).await;
                // SAFETY: geteuid has no preconditions.
                let me = unsafe { libc::geteuid() };
                if stream.peer_cred().map(|c| c.uid()).ok() != Some(me) {
                    continue;
                }
                let etx = etx.clone();
                tokio::spawn(guide_conn(stream, etx));
            }
        }))
    };
    // Coding agents: `robin-hook` sends events on its own socket (mode 0600, same user only). Not in an eval run.
    let agents_path = socket_path.with_file_name("agents.sock");
    let agents_accept = if eval_mode {
        None
    } else {
        let _ = std::fs::remove_file(&agents_path);
        let l = UnixListener::bind(&agents_path)?;
        std::fs::set_permissions(&agents_path, std::fs::Permissions::from_mode(0o600))?;
        let etx = ev_tx.clone();
        Some(tokio::spawn(async move {
            loop {
                let stream = accept(&l).await;
                // SAFETY: geteuid has no preconditions.
                let me = unsafe { libc::geteuid() };
                if stream.peer_cred().map(|c| c.uid()).ok() != Some(me) {
                    continue;
                }
                tokio::spawn(agents_conn(stream, etx.clone()));
            }
        }))
    };
    let accept_tx = ev_tx.clone();
    let accept = tokio::spawn(async move {
        let mut next = 0u64;
        loop {
            let stream = accept(&listener).await;
            next += 1;
            let id = next;
            let (mut rd, mut wr) = stream.into_split();
            let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
            let writer = tokio::spawn(async move {
                while let Some(buf) = rx.recv().await {
                    if write_frame(&mut wr, &buf).await.is_err() {
                        break;
                    }
                }
            });
            let etx = accept_tx.clone();
            let reader = tokio::spawn(async move {
                loop {
                    match read_frame(&mut rd).await {
                        Ok(Some(buf)) => match serde_json::from_slice::<Incoming>(&buf) {
                            Ok(m) => {
                                let _ = etx.send(Ev::Msg(id, m));
                            }
                            Err(_) => eprintln!("robind: skipped malformed message ({} bytes)", buf.len()),
                        },
                        Ok(None) => break,
                        Err(e) => {
                            eprintln!("robind: read error: {e}");
                            break;
                        }
                    }
                }
                let _ = etx.send(Ev::Closed(id));
            });
            if accept_tx.send(Ev::Connected { id, tx, reader, writer }).is_err() {
                break;
            }
        }
    });

    let mut sigterm = signal(SignalKind::terminate())?;
    let mut sigint = signal(SignalKind::interrupt())?;
    let mut client: Option<Client> = None;
    // Since when no app is connected, and the pid the connected app gave in its hello. An app that dies before it ever
    // connects must not leave robind running: the first connection has longer.
    let mut alone_since: Option<f64> = Some(now_ms() + FIRST_CONNECT_MS - ALONE_EXIT_MS);
    // When the app went away without stopping robind first, as in a crash.
    let mut app_gone: Option<SystemTime> = None;
    let mut app_pid: Option<i32> = None;
    let mut connected = false;
    let mut pid_check_at: Option<f64> = None;

    // P0: the diagram controller runs as its own task. Its presence, actions and audit records come back here.
    let (dg_out_tx, mut dg_out_rx) = mpsc::unbounded_channel::<Out>();
    let dg = diagram::spawn(diagram::Config::from_env(drawing_models(&b.chains)), dg_out_tx);
    b.drawing = Some(dg.tx.clone());

    /// Runs each model job Look asked for: a warmed session, the answer streamed back as events.
    fn spawn_jobs(b: &mut Brains, ev_tx: &mpsc::UnboundedSender<Ev>) {
        // Stopped, replaced or answered: end the turn (its conversation goes with it).
        let (hands, look) = (&b.hands, &b.look);
        let kept = b.kept.clone();
        b.model_jobs.retain(|(id, n, h)| {
            let wanted = hands.wants(id, *n) || look.wants(id, *n);
            if !wanted {
                match h {
                    JobStop::Abort(h) => h.abort(),
                    JobStop::Cancel(c) => kept.stop(id, c),
                }
            }
            wanted
        });
        // Region "hands": the model turns of tasks. A task that is over keeps no conversation.
        b.kept.retain_tasks(|id| b.hands.has_task(id));
        for job in b.hands.take_jobs() {
            let once = b.once_pools(&job.id).map(|(fast, strong)| if job.tier == Tier::Strong { strong.clone() } else { fast.clone() });
            let strong = once.is_none() && (b.hands.near_strong() || job.tier == Tier::Strong);
            if strong && b.strong.is_none() {
                eprintln!("robind: hands strong model {} starting", b.strong_model);
                b.strong = Some(Pool::with_options(b.hands_brain.clone(), &b.strong_model, hands::system(b.hands.format()), hands::spares(b.hands.format()), now_ms(), "medium", hands::WARM));
            }
            let pool = match (once, job.tier, &b.strong) {
                (Some(p), ..) => p,
                (_, Tier::Strong, Some(p)) => p.clone(),
                (_, _, p) => {
                    // The next steps may need it: warm by then.
                    if let Some(p) = p.as_ref().filter(|_| strong) {
                        p.wake(now_ms());
                    }
                    b.fast.clone()
                }
            };
            let tx = ev_tx.clone();
            let key = (job.id.clone(), job.attempt);
            if b.hands.format() == Format::Lines {
                // The lines the model writes run while it still writes: each complete line goes to Hands as an event. A turn
                // that nobody waits for any more is cancelled, not aborted: see `hands::worker`.
                let keep = b.kept.clone();
                let cancel = robind::hands::worker::Cancel::new();
                let stop = cancel.clone();
                tokio::task::spawn_local(async move {
                    let (id, n) = (job.id.clone(), job.attempt);
                    let out = robind::hands::worker::run_turn(&keep, &pool, job, &cancel, now_ms, |l| {
                        let _ = tx.send(Ev::HandsLine(id.clone(), n, l));
                    })
                    .await;
                    // A cancelled turn has nobody waiting for its end: Hands went on with a new attempt.
                    if let robind::hands::worker::Outcome::Ended(res) = out {
                        let _ = tx.send(Ev::HandsStreamEnd(id, n, res));
                    }
                });
                b.model_jobs.push((key.0, key.1, JobStop::Cancel(stop)));
                continue;
            }
            let h = tokio::task::spawn_local(async move {
                let (id, n) = (job.id.clone(), job.attempt);
                let res = async {
                    let mut s = pool.take(now_ms()).await?;
                    let turn = s.turn(job.content, |_| {});
                    tokio::time::timeout(Duration::from_secs_f64(hands::MODEL_WAIT_MS / 1000.0), turn)
                        .await
                        .map_err(|_| "model_timeout".to_string())?
                }
                .await;
                let _ = tx.send(Ev::HandsDone(id, n, res));
            });
            b.model_jobs.push((key.0, key.1, JobStop::Abort(h.abort_handle())));
        }
        // End of region "hands".
        for job in b.look.take_jobs() {
            let pool = b.once_pools(&job.id).map_or(&b.pool, |p| &p.0).clone();
            let tx = ev_tx.clone();
            let key = (job.id.clone(), job.attempt);
            let h = tokio::task::spawn_local(async move {
                let (id, n) = (job.id.clone(), job.attempt);
                let mut marks_sent = false;
                let mut say = look::SayStream::default();
                let res = async {
                    let mut s = pool.take(now_ms()).await?;
                    let turn = s.turn(job.content, |e| match e {
                        TurnEv::FirstToken => {
                            let _ = tx.send(Ev::LookFirst(id.clone(), n, now_ms()));
                        }
                        TurnEv::Text(t) => {
                            if !marks_sent {
                                if let Some(m) = look::early_marks(t) {
                                    marks_sent = true;
                                    let _ = tx.send(Ev::LookMarks(id.clone(), n, m.to_string()));
                                }
                            }
                            if let Some(s) = say.next(now_ms(), t) {
                                let _ = tx.send(Ev::LookSay(id.clone(), n, s));
                            }
                        }
                    });
                    tokio::time::timeout(Duration::from_secs_f64(look::MODEL_WAIT_MS / 1000.0), turn)
                        .await
                        .map_err(|_| "model_timeout".to_string())?
                }
                .await;
                let _ = tx.send(Ev::LookDone(id, n, res));
            });
            b.model_jobs.push((key.0, key.1, JobStop::Abort(h.abort_handle())));
        }
    }

    /// Lesson output: model turns run off the loop on the brain; board ops go to the drawing (started if needed);
    /// progress goes to memory.db. Nothing a lesson says, shows or hears is logged.
    fn teach_outs(b: &mut Brains, outs: Vec<TOut>, dg: &diagram::Handle) -> Vec<Out> {
        let mut res = vec![];
        let now_s = (now_ms() / 1000.0) as i64;
        for o in outs {
            match o {
                TOut::Send(m) => res.push(Out::Send(m)),
                TOut::Audit(v) => res.push(Out::Audit(v)),
                TOut::Job { id, content, system } => {
                    eprintln!("robind: teach job {id}");
                    let tx = b.ev_tx.clone();
                    let model = teach_model();
                    let jid = id.clone();
                    let h = tokio::task::spawn_local(async move {
                        let run = async {
                            let mut s = Session::open(&model, system, "medium").await?;
                            s.turn(content, |_| {}).await
                        };
                        let r = tokio::time::timeout(Duration::from_secs_f64(teach::MODEL_WAIT_MS / 1000.0), run).await.unwrap_or_else(|_| Err("model_timeout".into()));
                        let _ = tx.send(Ev::TeachDone(jid, r));
                    });
                    b.teach_job = Some((id, h.abort_handle()));
                }
                TOut::Cancel { id } => {
                    if let Some((j, h)) = b.teach_job.take() {
                        if j == id {
                            eprintln!("robind: teach job {id} cancelled");
                            h.abort();
                        } else {
                            b.teach_job = Some((j, h));
                        }
                    }
                }
                // The lesson board is its own page, never the user's drawing: while the user draws, the ops are dropped.
                TOut::Board(ops) => {
                    if dg.active.load(std::sync::atomic::Ordering::SeqCst) {
                        eprintln!("robind: teach board ops dropped (drawing)");
                        b.teach.board_busy();
                    } else {
                        let _ = dg.tx.send(DgIn::LessonOps(ops));
                    }
                }
                // A tour's callout (C1) or code panel (C2): on the lesson board only, never on the user's drawing.
                TOut::BoardMsg(m) => {
                    if dg.active.load(std::sync::atomic::Ordering::SeqCst) {
                        eprintln!("robind: teach board message dropped (drawing)");
                    } else {
                        let _ = dg.tx.send(DgIn::LessonMsg(m));
                    }
                }
                TOut::StartTopic { topic } => res.push(Out::Teach(teach::Hook::Start { kind: teach::Kind::Topic, topic, socratic: false })),
                TOut::BoardEnd => {
                    let _ = dg.tx.send(DgIn::LessonEnd);
                }
                TOut::OpenFile { path, app, line } => {
                    let ok = std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= 4 * 1024 * 1024);
                    eprintln!("robind: teach open file ok={ok}");
                    if ok {
                        tokio::spawn(async move {
                            let run = |prog: String, args: Vec<String>| {
                                tokio::process::Command::new(prog)
                                    .args(args)
                                    .env("PATH", tool_path(&home_dir()))
                                    .stdin(std::process::Stdio::null())
                                    .stdout(std::process::Stdio::null())
                                    .stderr(std::process::Stdio::null())
                                    .status()
                            };
                            let (prog, args) = teach::open_command(&app, &path, line);
                            // The editor's command line tool may be missing: then the file opens without the jump.
                            if !run(prog, args).await.is_ok_and(|s| s.success()) && line.is_some() {
                                let (prog, args) = teach::open_command(&app, &path, None);
                                let _ = run(prog, args).await;
                            }
                        });
                    }
                }
                TOut::Progress { topic, shown, concept, verdict, solid } => {
                    if let Some(m) = &b.mem {
                        if let Err(e) = m.lesson_record(&topic, &shown, &concept, verdict == teach::Verdict::Correct, solid, now_s) {
                            eprintln!("robind: teach progress not saved ({})", e.chars().take(40).collect::<String>());
                        }
                    }
                }
                TOut::Forget { topic, shown } => {
                    let n = b.mem.as_ref().and_then(|m| m.lesson_forget(&topic).ok()).unwrap_or(0);
                    eprintln!("robind: teach forget concepts={n}");
                    res.push(Out::Send(robind::ipc::Outgoing::Card { text: teach::forget_text(&shown, n), ttl_ms: 6000, error: false }));
                }
            }
        }
        res
    }

    fn flush(outs: Vec<Out>, client: &Option<Client>, audit: &mut Audit, b: &mut Brains, dg: &diagram::Handle) {
        let mut queue: std::collections::VecDeque<Out> = outs.into();
        while let Some(o) = queue.pop_front() {
            match o {
                Out::Audit(v) => {
                    // The running user monitor's picture is out of date after Robin's own task or answer.
                    if v["kind"] == "task" || v["kind"] == "look" {
                        b.monitor.on_robin_event(now_ms());
                    }
                    // P6: a task's end moves a running demo guide on.
                    if v["kind"] == "task" && b.guide.active() {
                        let nt = b.hands.next_task_id();
                        queue.extend(b.guide.on_audit(now_ms(), &v, &nt));
                    }
                    // A task the user asked for that the planner could not do: offer to ask ChatGPT (docs/AGENTS.md).
                    if v["kind"] == "task" && v["why"] == "gave_up" {
                        if let Some(goal) = b.hands.take_gave_up() {
                            let hc = b.history_context(&goal, &mut queue);
                            b.agents.set_history(hc);
                            let g = b.agents_gate(now_ms());
                            let r = b.agents.offer(now_ms(), goal, g);
                            queue.extend(b.agents_outs(r));
                        }
                    }
                    // A task or a question the planner said needs a long job: offer one (docs/JOBS.md).
                    if v["kind"] == "task" && v["why"] == "heavy" {
                        if let Some((goal, why, kind)) = b.hands.take_heavy() {
                            let r = b.jobs.heavy(now_ms(), &goal, kind, &why, jobs::Here::Hands { goal: goal.clone() });
                            queue.extend(b.jobs_outs(r));
                        }
                    }
                    if v["kind"] == "look" {
                        if let Some((q, why, kind, here)) = b.look.take_heavy() {
                            let r = b.jobs.heavy(now_ms(), &q, kind, &why, here);
                            queue.extend(b.jobs_outs(r));
                        }
                    }
                    // P6: a phone task's steps and end go back to the phone.
                    if let Some((r, tx)) = b.remote.as_mut() {
                        for m in r.on_audit(&v) {
                            let _ = tx.send(m);
                        }
                    }
                    let v = stamp_backend(v, b);
                    audit.write(&v)
                }
                Out::Tool { id, server, name, args } => {
                    eprintln!("robind: tool {id}");
                    match b.hub.clone() {
                        // Off the loop: a call may take up to a minute. Arguments and results are never logged.
                        Some(hub) => {
                            let tx = b.ev_tx.clone();
                            let call_id = id.clone();
                            let h = tokio::spawn(async move {
                                let r = hub.call(&server, &name, args).await.map_err(|e| e.to_string());
                                let _ = tx.send(Ev::ToolDone(id, r));
                            });
                            b.tool_call = Some((call_id, h.abort_handle()));
                        }
                        None => queue.extend(b.hands.on_act_result(now_ms(), &id, false, Some("no connectors"), None)),
                    }
                }
                Out::CancelTool { id } => {
                    if let Some((cid, h)) = b.tool_call.take() {
                        if cid == id {
                            eprintln!("robind: tool {id} cancelled");
                            h.abort();
                        } else {
                            b.tool_call = Some((cid, h));
                        }
                    }
                }
                Out::Timeline { kind, app, detail_hash } => {
                    if let Some(m) = &b.mem {
                        let _ = m.record_event((now_ms() / 1000.0) as i64, kind, &app, &detail_hash);
                    }
                }
                Out::Diagram(c) => {
                    if matches!(c, diagram::DiagramCmd::Start { .. }) {
                        // Drawing from now: a request said while the account is checked is queued, not refused.
                        dg.active.store(true, std::sync::atomic::Ordering::SeqCst);
                        b.look_for_ais(now_ms());
                        let _ = dg.tx.send(DgIn::Models(drawing_models(&b.chains)));
                    }
                    let _ = dg.tx.send(DgIn::Cmd(c));
                }
                Out::DiagramRequest { text, speech_end } => {
                    eprintln!("robind: diagram request words={}", text.split_whitespace().count());
                    let _ = dg.tx.send(DgIn::Request { text, speech_end });
                }
                Out::Send(m) if speech_muted(&m, b.voice_on, b.teach.active()) => {}
                // Region "words": what is said or typed to Robin.
                Out::Voice(on) => {
                    b.voice_on = on;
                    eprintln!("robind: speak_answers changed by voice");
                    let text = if on && b.teach.active() {
                        "I\u{2019}ll say my answers aloud again after the lesson."
                    } else if on { "I\u{2019}ll say my answers aloud again." } else { "Muted. Say \u{201c}Robin, speak\u{201d} to hear my answers again." };
                    queue.push_back(Out::Send(robind::ipc::Outgoing::Card { text: text.into(), ttl_ms: 5000, error: false }));
                    // The app writes it to settings.json, so it outlives a restart.
                    queue.push_back(Out::Send(Outgoing::SettingsSet { key: "speak_answers", value: on.into() }));
                }
                // "Use Sonnet", "go back to automatic", "which model are you using?" (route::model_reply).
                Out::Model(mut said) => {
                    let choices = providers::choices(&b.applied, &b.model_states(), &b.provider_hub.states());
                    // Recognition uses a cached list. A sign-in or a provider's consent can have changed since.
                    if let providers::Spoken::Use { choice, .. } = &mut said {
                        match choices.iter().find(|c| c.value == choice.value) {
                            Some(current) => *choice = current.clone(),
                            None => choice.ready = false,
                        }
                    }
                    let running = b.hands.mode() != hands::Mode::Idle;
                    let r = robind::route::model_reply(&said, &b.models(), &choices, running);
                    eprintln!("robind: model by voice set={} once={} fix={}", r.set.len(), r.once.is_some(), r.fix);
                    for (key, value) in r.set {
                        b.spoken_once.retain(|role, _| robind::route::model_key(*role) != key);
                        queue.push_back(Out::Send(Outgoing::SettingsSet { key, value }));
                    }
                    if let Some((value, role)) = r.once {
                        // The next request of that role on this model alone. Automatic takes an earlier pick back.
                        if let Some(model) = value.and_then(|v| providers::picked(&v, &b.applied)) {
                            b.spoken_once.insert(role, model);
                        } else {
                            b.spoken_once.remove(&role);
                        }
                    }
                    if r.fix {
                        // The bar offers Settings for a state that ended on a provider that is not ready.
                        let state = robind::ipc::TaskState {
                            id: format!("m{}", (now_ms() as u64) % 1_000_000), phase: robind::ipc::TaskPhase::Failed, label: String::new(), step: 0, max: 0, actions: 0, ms: 0, first_ms: None,
                            model: None, say: Some(r.say), end: Some("model_not_ready".into()), fix: Some(robind::ipc::TaskFix::Provider),
                        };
                        queue.push_back(Out::Send(Outgoing::TaskState(Box::new(state))));
                    } else {
                        if matches!(said, providers::Spoken::Which) {
                            queue.push_back(Out::Send(Outgoing::Speak { id: format!("an.model{}", (now_ms() as u64) % 1_000_000), text: r.say.clone() }));
                        }
                        queue.push_back(Out::Send(Outgoing::Card { ttl_ms: look::card_ttl(&r.say), text: r.say, error: false }));
                    }
                }
                // "Do it here": the task that follows is not offered a job, whatever its size.
                Out::Here => {
                    eprintln!("robind: next task stays here");
                    b.hands.set_no_heavy();
                }
                Out::Send(m) => {
                    b.speech.sent(&m);
                    b.screen.sent(now_ms(), &m);
                    if let Outgoing::AmbientCard { id, .. } = &m {
                        b.notify_card = Some(id.clone()).filter(|id| b.notify.owns(id)).or(b.notify_card.take());
                    }
                    if let Some(kind) = look_kind(&m) {
                        eprintln!("robind: {kind}");
                    }
                    // An approval card takes the place of a suggestion card: that one ends unanswered.
                    if let (robind::ipc::Outgoing::ChoiceCard { id, .. }, Some(mem)) = (&m, &b.mem) {
                        if !b.offers.owns(id) {
                            queue.extend(b.offers.replaced(now_ms(), mem));
                        }
                    }
                    // Any other card (an approval, a suggestion, a notification summary) takes the place of an ambient card.
                    let other_card = match &m {
                        robind::ipc::Outgoing::ChoiceCard { .. } => true,
                        robind::ipc::Outgoing::AmbientCard { id, .. } => b.offers.owns(id) || b.notify.owns(id) || b.guide.owns(id) || b.agents.owns(id),
                        _ => false,
                    };
                    if other_card {
                        let r = b.ambient.replaced(now_ms());
                        queue.extend(b.ambient_outs(r));
                    }
                    // ... and of the running user monitor's card.
                    let replaces_monitor = match &m {
                        robind::ipc::Outgoing::ChoiceCard { id, .. } | robind::ipc::Outgoing::AmbientCard { id, .. } => !b.monitor.owns(id),
                        _ => false,
                    };
                    if replaces_monitor {
                        let r = b.monitor.replaced();
                        queue.extend(b.monitor_outs(r));
                    }
                    // ... and of a notification summary card.
                    let replaces_summary = match &m {
                        robind::ipc::Outgoing::ChoiceCard { .. } => true,
                        robind::ipc::Outgoing::AmbientCard { id, .. } => !b.notify.owns(id),
                        _ => false,
                    };
                    if replaces_summary {
                        let r = b.notify.replaced(now_ms());
                        queue.extend(b.notify_outs(r));
                    }
                    // ... and of an agent's card.
                    if let robind::ipc::Outgoing::ChoiceCard { id, .. } | robind::ipc::Outgoing::AmbientCard { id, .. } | robind::ipc::Outgoing::LessonCard { id, .. } = &m {
                        if !b.agents.owns(id) {
                            b.agents.replaced();
                        }
                    }
                    // ... and of a demo guide's offer.
                    match &m {
                        robind::ipc::Outgoing::ChoiceCard { .. } => b.guide.replaced(),
                        robind::ipc::Outgoing::AmbientCard { id, .. } if !b.guide.owns(id) => b.guide.replaced(),
                        _ => {}
                    }
                    // While drawing, the mark rests on its drawing label instead of disappearing.
                    let m = match m {
                        robind::ipc::Outgoing::Presence { state: robind::ipc::PresenceState::Idle, .. }
                            if dg.active.load(std::sync::atomic::Ordering::SeqCst) =>
                        {
                            robind::ipc::Outgoing::Presence {
                                state: robind::ipc::PresenceState::Drawing,
                                label: Some(dg.resting_label()),
                            }
                        }
                        // While a task is paused, it rests on what the user has to say.
                        robind::ipc::Outgoing::Presence { state: robind::ipc::PresenceState::Idle, .. } => b.hands.pause_mark().unwrap_or(m),
                        m => m,
                    };
                    if let robind::ipc::Outgoing::Card { ttl_ms, .. } | robind::ipc::Outgoing::AnswerCard { ttl_ms, .. } = &m {
                        b.guide.hold(now_ms(), *ttl_ms);
                    }
                    let m = robind::ipc::with_language(m, b.answer_locale.as_deref());
                    if let (Some(c), Ok(buf)) = (client, look::frame(&m, &b.rules.get())) {
                        let _ = c.tx.send(buf);
                    }
                }
                Out::ForgetContact { name } => {
                    // "Robin, forget Siddarth": a click-only card first (Enter or Esc meant for an app never forgets).
                    // The history graph too (history.rs): resolved like a question, so the card names the entity it means.
                    let mut stored = b.stored_names();
                    let found = match b.contacts.as_mut().or(stored.as_mut()).and_then(Contacts::damaged) {
                        Some(text) => Err(text),
                        None => history::forget_ask(b.history.as_ref(), b.contacts.as_ref().or(stored.as_ref()), &name),
                    };
                    match found {
                        Ok((name, names, text)) => {
                            let id = format!("cf{}", (now_ms() as u64) % 1_000_000);
                            if let Some((old, ..)) = b.forget_card.replace((id.clone(), name, names)) {
                                queue.push_back(Out::Send(robind::ipc::Outgoing::DismissChoice { id: old }));
                            }
                            queue.push_back(Out::Send(robind::ipc::Outgoing::AmbientCard { id, text, yes: "Forget".into(), no: "Keep".into(), ttl_ms: 30_000, keys: false }));
                        }
                        Err(text) => {
                            queue.push_back(Out::Send(robind::ipc::Outgoing::Card { ttl_ms: look::card_ttl(&text), text, error: false }));
                        }
                    }
                }
                Out::History(h) => {
                    let now = now_ms();
                    b.history_poll(now, false);
                    let mut answer = None;
                    let text = match (h, b.history.as_mut()) {
                        (_, None) => "Your history is not available in this run.".to_string(),
                        (history::Hook::Ask { name }, Some(hi)) => {
                            let (text, facts) = history::answer(hi, b.contacts.as_ref(), &name);
                            eprintln!("robind: history ask facts={facts}");
                            if facts > 0 {
                                let id = format!("h{}", (now as u64) % 1_000_000);
                                queue.push_back(Out::Send(robind::ipc::Outgoing::Speak { id: format!("an.{id}"), text: jobs::speech_text(&text) }));
                                answer = Some(id);
                            }
                            queue.push_back(Out::Audit(serde_json::json!({"t": now, "kind": "history", "event": "ask", "counts": {"facts": facts}, "ms": (now_ms() - now).round(), "ok": facts > 0})));
                            text
                        }
                        (history::Hook::Refresh, Some(hi)) => {
                            // A plain child process (it outlives robind and holds its own lock); the done card comes
                            // from Ev::HistoryDone.
                            let exe = std::env::current_exe().ok().map(|p| p.with_file_name("robin-history")).filter(|p| p.is_file());
                            let ok = b.history_job.is_none() && exe.is_some();
                            queue.push_back(Out::Audit(serde_json::json!({"t": now, "kind": "history", "event": "refresh_start", "counts": {}, "ms": 0, "ok": ok})));
                            match (b.history_job, exe) {
                                (Some(_), _) => "Already updating your history.".to_string(),
                                (None, None) => "robin-history is not installed next to robind.".to_string(),
                                (None, Some(exe)) => {
                                    eprintln!("robind: history refresh start");
                                    let tx = b.ev_tx.clone();
                                    b.history_job = Some(now);
                                    tokio::spawn(async move {
                                        let code = tokio::process::Command::new(exe)
                                            .arg("refresh")
                                            .stdin(std::process::Stdio::null())
                                            .stdout(std::process::Stdio::null())
                                            .stderr(std::process::Stdio::null())
                                            .status()
                                            .await
                                            .ok()
                                            .and_then(|s| s.code());
                                        let _ = tx.send(Ev::HistoryDone(code, now));
                                    });
                                    match history_build::eta_min(hi.dir()) {
                                        Some(n) => format!("Updating your history, about {n} min."),
                                        None => "Updating your history. The first run can take most of an hour.".to_string(),
                                    }
                                }
                            }
                        }
                    };
                    let ttl_ms = look::card_ttl(&text);
                    queue.push_back(Out::Send(match answer {
                        Some(id) => robind::ipc::Outgoing::AnswerCard { id, text, ttl_ms, error: false },
                        None => robind::ipc::Outgoing::Card { text, ttl_ms, error: false },
                    }));
                }
                Out::Guide(h) => {
                    eprintln!("robind: guide {h:?}");
                    let nt = b.hands.next_task_id();
                    let hands_busy = b.hands_busy();
                    queue.extend(b.guide.on_hook(now_ms(), &h, hands_busy, &nt));
                }
                Out::Teach(h) => {
                    let now = now_ms();
                    let r = match h {
                        teach::Hook::Start { kind, topic, socratic } => {
                            eprintln!("robind: teach start {}", kind.as_str());
                            let key = teach::topic_key(&topic);
                            let s = (now / 1000.0) as i64;
                            let prior = b.mem.as_ref().and_then(|m| m.lesson_concepts(&key).ok()).unwrap_or_default().into_iter()
                                .map(|r| teach::Prior { status: teach::Status::parse(&r.status), due: r.due.is_some_and(|d| d <= s), concept: r.concept })
                                .collect();
                            let socratic = socratic || (kind == teach::Kind::Interview && interview_socratic_setting());
                            let front = b.front.clone();
                            let hc = b.history_context(&topic, &mut queue);
                            b.teach.set_history(hc);
                            b.teach.start(now, kind, &topic, socratic, prior, front)
                        }
                        teach::Hook::Explain { target } => {
                            eprintln!("robind: teach explain {}", match &target {
                                teach::Target::Robin => "robin",
                                teach::Target::Front => "front",
                                teach::Target::Named(_) => "named",
                                teach::Target::Topic(_) => "topic",
                                teach::Target::Doc(_) => "doc",
                            });
                            b.explain(now, target)
                        }
                        teach::Hook::Review => {
                            eprintln!("robind: teach review");
                            let text = match &b.mem {
                                Some(m) => teach::review_text(&m.lessons_due((now / 1000.0) as i64).unwrap_or_default()),
                                None => "Memory is not available, so I have no progress to review.".to_string(),
                            };
                            vec![TOut::Send(robind::ipc::Outgoing::Card { text, ttl_ms: 15_000, error: false })]
                        }
                        h => {
                            eprintln!("robind: teach {}", match &h {
                                teach::Hook::Answer { text } => format!("answer words={}", text.split_whitespace().count()),
                                teach::Hook::Forget { .. } => "forget".into(),
                                teach::Hook::OpenInEditor { .. } => "open in editor".into(),
                                teach::Hook::ShowLines { .. } => "show lines".into(),
                                other => format!("{other:?}").to_lowercase(),
                            });
                            b.teach.on_hook(now, &h)
                        }
                    };
                    queue.extend(teach_outs(b, r, dg));
                }
                Out::Notify(h) => {
                    eprintln!("robind: notify {}", if h == notify::Hook::Ask { "ask" } else { "act" });
                    let now = now_ms();
                    let r = match &h {
                        notify::Hook::Ask if !b.applied.notification_summaries.value => vec![notify::off_card()],
                        // They were dropped.
                        notify::Hook::Ask if b.rules.get().unknown => {
                            vec![notify::unread_card()]
                        }
                        notify::Hook::Ask => {
                            let busy = b.busy();
                            b.notify.ask(now, busy)
                        }
                        notify::Hook::Act(w) => b.notify.act(now, w),
                    };
                    queue.extend(b.notify_outs(r));
                }
                Out::Agents(h) => {
                    eprintln!("robind: agents {}", match &h {
                        agents::Hook::Status => "status",
                        agents::Hook::Tell { .. } => "message",
                        agents::Hook::Ask { .. } => "ask",
                        agents::Hook::DocAsk { .. } => "doc question",
                        agents::Hook::Reply(_) => "reply",
                        agents::Hook::Code { .. } => "code",
                    });
                    if let agents::Hook::Ask { question, .. } = &h {
                        let hc = b.history_context(question, &mut queue);
                        b.agents.set_history(hc);
                    }
                    let g = b.agents_gate(now_ms());
                    let r = b.agents.on_hook(now_ms(), h, g);
                    queue.extend(b.agents_outs(r));
                }
                // Nothing runs here, and a request is with the dot: that is what "how's it going" means.
                Out::Jobs(jobs::Hook::Status) if b.jobs.running() == 0 && b.dot.asked_about(now_ms()) => queue.push_back(Out::Dot(dot::Hook::Status)),
                Out::Jobs(h) => {
                    eprintln!("robind: jobs {}", match h {
                        jobs::Hook::Status => "status",
                        jobs::Hook::Cancel => "cancel",
                        jobs::Hook::Stopped => "stop with a job running",
                    });
                    let r = b.jobs.on_hook(now_ms(), &h);
                    queue.extend(b.jobs_outs(r));
                }
                // Region "dot": work handed to the user's dot.
                Out::Dot(h) => {
                    let r = b.dot.on_hook(now_ms(), h);
                    queue.extend(b.dot_outs(r));
                }
                // Region "write jobs": a coding job that may change files.
                Out::WhatNext => {
                    eprintln!("robind: monitor ask");
                    let now = now_ms();
                    let r = b.monitor(now, |m, g| m.ask(now, g));
                    queue.extend(r);
                }
                Out::Look(look::Hook::Woke) => {
                    if b.pool.idle_deadline().is_none() {
                        eprintln!("robind: look model waking up");
                    }
                    b.look_for_ais(now_ms());
                    b.pool.wake(now_ms());
                    b.fast.wake(now_ms());
                    // P4: the connector tools, listed once (this starts the servers; idle ones stop after 10 minutes).
                    if let (Some(hub), false) = (&b.hub, b.tools_asked) {
                        b.tools_asked = true;
                        let (hub, tx) = (hub.clone(), b.ev_tx.clone());
                        tokio::spawn(async move {
                            let (list, failed) = hub.list_tools().await;
                            let _ = tx.send(Ev::Tools(list, failed));
                        });
                    }
                }
                Out::Look(h) => {
                    let mut subject = None;
                    // P6: what was dropped goes with the next confirmed question.
                    if let look::Hook::Ask { question: Some(q), is_final: true, .. } = &h {
                        let sj = b.inbox.take(now_ms());
                        b.look.set_subject(sj.clone());
                        let hc = b.history_context(q, &mut queue);
                        b.look.set_history(hc);
                        subject = Some(sj);
                    }
                    let mut outs = b.look.on_hook(now_ms(), &h);
                    if let (Some(sj), look::Hook::Ask { utt, question, .. }) = (subject, h) {
                        // The end of the speech is long ago when it is asked again: no time is measured from it.
                        let what = Out::Look(look::Hook::Ask { utt, question, is_final: true, speech_end: None });
                        // Empty where Robin does not look: then no model is asked.
                        let id = b.look.asking().unwrap_or_default().to_string();
                        queue.extend(b.remember(now_ms(), Role::Answers, id, Some((what, sj))));
                        // The guess of this question may have failed before its last word.
                        outs = b.model_failed(now_ms(), None, outs);
                    }
                    queue.extend(outs)
                }
                Out::Hands(h) => {
                    // P6: what was dropped goes only with a task the user started here by voice or by typing, never with
                    // a phone task or an accepted suggestion (and it stays for the next request made here).
                    let here = h.by_voice();
                    let sj = if here { b.inbox.take(now_ms()) } else { None };
                    hands_hook(b, &h, sj, here, &mut queue);
                }
            }
        }
    }

    /// `here`: the user started the task on this Mac, so a card about its model can ask them.
    fn hands_hook(b: &mut Brains, h: &hands::Hook, subject: Option<Subject>, here: bool, queue: &mut std::collections::VecDeque<Out>) {
        eprintln!("robind: hands {}", match h {
            hands::Hook::Start { goal, .. } => format!("start words={}", goal.split_whitespace().count()),
            hands::Hook::Answer { text, .. } => format!("answer words={}", text.split_whitespace().count()),
            hands::Hook::Steer { text, trust } => format!("steer words={} by_user={}", text.split_whitespace().count(), *trust == hands::Trust::User),
            // The kind of action only: the words of a phrase and the address of a link are the user's.
            hands::Hook::Quick { quick, .. } => format!("quick kind={}", quick.action.kind()),
            other => format!("{other:?}").to_lowercase(),
        });
        if let hands::Hook::Start { goal, .. } = h {
            b.look_for_ais(now_ms());
            b.hands.set_subject(subject);
            let id = if here { b.hands.next_task_id() } else { String::new() };
            queue.extend(b.remember(now_ms(), Role::Hands, id, None));
            // G2: the people and chats whose names the goal mentions, for the planner.
            let people = b.contacts.as_ref().map(|c| c.lookup(goal)).unwrap_or_default();
            eprintln!("robind: contacts matched={}", people.len());
            b.hands.set_people(people);
            let hc = b.history_context(goal, queue);
            b.hands.set_history(hc);
        }
        queue.extend(b.hands.on_hook(now_ms(), h));
    }

    /// The last task once more, when none runs.
    fn task_again(b: &mut Brains, queue: &mut std::collections::VecDeque<Out>) {
        if let Some((h, subject)) = b.hands.again() {
            hands_hook(b, &h, subject, true, queue);
        }
        // For that task only.
        b.retry = None;
    }

    /// `task_state` for the app, when a task changed.
    fn task_states(b: &mut Brains) -> Vec<Out> {
        let (fast, strong) = match b.task.as_ref().and_then(|t| t.once.as_ref()) {
            Some((fast, strong)) => (fast.active(), strong.active()),
            None => (b.fast.active(), b.hands_brain.active(&b.strong_model)),
        };
        b.hands.set_models(model_name(&fast.1), model_name(&strong.1));
        b.hands.take_states(now_ms()).into_iter().map(|s| Out::Send(Outgoing::TaskState(Box::new(s)))).collect()
    }

    /// `haiku` as the user reads it: Haiku. A full model id stays as it is.
    fn model_name(m: &str) -> String {
        let mut c = m.chars();
        match c.next() {
            Some(f) if m.chars().all(char::is_alphabetic) => f.to_uppercase().chain(c).collect(),
            _ => m.to_string(),
        }
    }

    /// Model-backed records name the backend and model in use (never content).
    fn stamp_backend(v: serde_json::Value, b: &Brains) -> serde_json::Value {
        let asked = match v["kind"].as_str() {
            Some("look") => {
                let id = b.question.as_ref().map_or("", |q| &q.id);
                return stamp(v, b.once_pools(id).map_or(&b.pool, |p| &p.0).active());
            }
            Some("task") => {
                let pool = b.once_pools(v["id"].as_str().unwrap_or("")).map_or(&b.fast, |p| &p.0);
                return stamp(v, pool.active());
            }
            Some("ambient") => ambient_model("ROBIN_AMBIENT_ANSWER", "sonnet"),
            Some("monitor") => monitor_model(),
            Some("notify") => b.notify_model.clone(),
            Some("teach") => teach_model(),
            _ => return v,
        };
        stamp(v, Brain::current().active(&asked))
    }

    fn stamp(mut v: serde_json::Value, (backend, model): (&'static str, String)) -> serde_json::Value {
        v["backend"] = backend.into();
        v["model"] = model.into();
        v
    }

    /// Log line for Look messages: kind, id and mark count only.
    fn look_kind(m: &robind::ipc::Outgoing) -> Option<String> {
        use robind::ipc::Outgoing as O;
        match m {
            O::CaptureScreen { id, ax, .. } => Some(format!("capture_screen {id} ax={ax}")),
            O::Ink { id, marks, .. } => Some(format!("ink {id} marks={}", marks.len())),
            O::Card { error, .. } | O::AnswerCard { error, .. } => Some(format!("card error={error}")),
            O::ClearInk => Some("clear_ink".into()),
            O::DismissChoice { id } => Some(format!("dismiss_choice {id}")),
            O::ClearMark { .. } => Some("clear_ink one".into()),
            O::ActCancel { id } => Some(format!("act_cancel {id}")),
            O::Act { id, action, .. } => Some(format!("act {id} {}", action["kind"].as_str().unwrap_or(""))),
            O::ChoiceCard { id, .. } => Some(format!("choice_card {id}")),
            O::Glance { id, .. } => Some(format!("glance {id}")),
            O::AmbientCard { id, .. } => Some(format!("ambient_card {id}")),
            _ => None,
        }
    }

    fn log_outs(outs: &[Out]) {
        for o in outs {
            match o {
                Out::Send(robind::ipc::Outgoing::Action { id, action }) => {
                    eprintln!("robind: dispatch {id} {}", serde_json::to_value(action).ok().and_then(|v| v["kind"].as_str().map(String::from)).unwrap_or_default());
                }
                Out::Send(robind::ipc::Outgoing::Presence { state, .. }) => {
                    eprintln!("robind: presence {state:?}");
                }
                _ => {}
            }
        }
    }

    // Region "words".

    /// The parts of what was said (diagram/split.rs), one after the other: what an order changes, such as drawing being
    /// on, counts for the words after it.
    fn hear(now: f64, parts: Vec<Part>, held: bool, engine: &mut Engine, client: &Option<Client>, audit: &mut Audit, b: &mut Brains, dg: &diagram::Handle, mut refining: Option<hands::RefiningFinal>) {
        for p in parts {
            if p.cut && p.t.is_final {
                eprintln!("robind: part utt={} words={}", p.t.utterance, p.t.text.split_whitespace().count());
            }
            engine.set_drawing(dg.active.load(std::sync::atomic::Ordering::SeqCst));
            engine.set_board(&dg.board_names());
            engine.set_hands(now, b.hands.mode());
            // Robin's own voice (a late echo) goes to the engine only, for its wake-word controls; the rest hears the
            // user's words without the echo before them.
            let (outs, heard) = if held { engine.hear_held(now, &p) } else { engine.hear(now, &p) };
            let refinement = refining.take().and_then(|source| {
                let (whole, _) = heard.as_ref()?;
                if whole != &p.t { return None; }
                b.hands.refinement_target(source, whole, &outs)
            });
            // Ambient help, the monitor and the drawing read English only: words in another language are the engine's alone.
            if let Some((t, robin)) = heard.filter(|(t, _)| engine.is_english(t)) {
                // P5 ambient help hears room talk too (RAM only, never logged).
                b.ambient.on_transcript(now, t.utterance, &t.text, t.is_final);
                b.monitor.on_transcript(&t.text, t.is_final, robin);
                // During a lesson the learner's answers are not talk for a board the lesson draws on.
                let lesson = matches!(b.teach.mode(), teach::Mode::Waiting | teach::Mode::Thinking);
                let _ = dg.tx.send(DgIn::Transcript { t, robin: robin || lesson, goes_on: p.goes_on });
            }
            log_outs(&outs);
            flush(outs, client, audit, b, dg);
            if let Some(target) = refinement {
                b.hands.begin_refinement(target);
            }
        }
    }

    let mut split = Splitter::default();
    let mut held_after = now_ms();
    // A screen answer to a held question cannot open a conversation, even after speech finishes.
    let mut held_looks = Vec::<String>::new();
    let mut answering_held = false;
    // The rules last checked for lines Robin cannot follow, and the settings last checked for a file it cannot read.
    let mut rules_told: std::sync::Weak<rules::Rules> = Default::default();
    let mut settings_told: std::sync::Weak<settings::Settings> = Default::default();
    let outs = b.set_ambient(now_ms(), b.applied.ambient_help.value);
    flush(outs, &client, &mut audit, &mut b, &dg);
    robind::sign_in::end_on_panic();
    // Not before: startup may wait for a Keychain prompt.
    robind::watchdog::start(robind::watchdog::EVERY, robind::watchdog::MISSED, robind::watchdog::exit);
    loop {
        // A queued demo Run card, once Robin is idle and no other card is up.
        let busy = b.held_back(Unasked::Guide);
        let queued = b.guide.show_queued(now_ms(), busy);
        if !queued.is_empty() {
            flush(queued, &client, &mut audit, &mut b, &dg);
        }
        let (rules_now, me_now) = (b.rules.get(), b.me.get());
        b.hands.set_context(rules_now.clone(), me_now.clone());
        b.look.set_context(rules_now, me_now);
        // rules.md may have the app in front on the ignore list since, or no longer.
        let name = b.front_name();
        if b.front.as_deref().unwrap_or("") != name {
            let outs = b.set_front(now_ms(), &name);
            flush(outs, &client, &mut audit, &mut b, &dg);
        }
        // Before a new task's first job: that one is on the new model already.
        b.new_task_models(now_ms());
        spawn_jobs(&mut b, &ev_tx);
        let states = task_states(&mut b);
        if !states.is_empty() {
            flush(states, &client, &mut audit, &mut b, &dg);
        }
        if client.is_some() && Brain::current().codex().is_some_and(|c| c.take_auth_split()) {
            let text = "Robin\u{2019}s ChatGPT sign-in is out of sync. Run codex login, then ask again.";
            b.news(vec![Out::Send(robind::ipc::Outgoing::Card { text: text.into(), ttl_ms: 15_000, error: true })]);
        }
        if client.is_some() && !b.reading(now_ms()) {
            if let Some(ev) = b.later.pop_front() {
                let _ = b.ev_tx.send(ev);
            }
        }
        // A task, question or demo started: the monitor's card goes, so its "Show me" cannot replace that work.
        let busy = b.busy();
        let r = b.monitor.on_busy(busy);
        if !r.is_empty() {
            let o = b.monitor_outs(r);
            flush(o, &client, &mut audit, &mut b, &dg);
        }
        // So does a suggestion, so its Accept cannot.
        if let Some(o) = b.mem.as_ref().map(|m| b.offers.on_busy(now_ms(), busy, m)).filter(|o| !o.is_empty()) {
            flush(o, &client, &mut audit, &mut b, &dg);
        }
        // rules.md was loaded or changed and has lines Robin cannot follow, or one of the two files cannot be read: say so
        // once, on one card, when nothing else is up.
        let (r, s) = (b.rules.get(), b.settings.get());
        let news = (!std::ptr::eq(rules_told.as_ptr(), Arc::as_ptr(&r)), !std::ptr::eq(settings_told.as_ptr(), Arc::as_ptr(&s)));
        if client.is_some() && (news.0 || news.1) && !b.held_back(Unasked::Suggestion) {
            (rules_told, settings_told) = (Arc::downgrade(&r), Arc::downgrade(&s));
            let rules = r.problem().filter(|_| news.0);
            if rules.is_some() && !r.unknown {
                eprintln!("robind: rules.md unread quiet={} when={}", r.unread.0, r.unread.1);
            }
            let settings = (news.1 && b.settings.unread()).then(|| settings::UNREAD.to_string());
            let text = [settings, rules].into_iter().flatten().collect::<Vec<_>>().join(" ");
            if !text.is_empty() {
                flush(vec![Out::Send(robind::ipc::Outgoing::Card { ttl_ms: look::card_ttl(&text), text, error: false })], &client, &mut audit, &mut b, &dg);
            }
        }
        let answered = b.look.take_answered();
        engine.set_look_busy(now_ms(), b.look.busy(), answered && !answering_held);
        answering_held = !held_looks.is_empty()
            && b.look.asking().is_some_and(|id| held_looks.iter().any(|held| held == id));
        engine.set_hands(now_ms(), b.hands.mode());
        // P6: a phone task that now waits for someone at the Mac says so on the phone (not a pause that ends by itself).
        if let Some((r, tx)) = b.remote.as_mut().filter(|_| !b.hands.resumes_itself()) {
            if let Some(m) = r.on_mode(b.hands.mode()) {
                let _ = tx.send(m);
            }
        }
        engine.set_notify_follow(b.notify.follow_who(now_ms()));
        engine.set_job_question(b.agents.open_question(now_ms()));
        engine.set_guide(b.guide.mode());
        engine.set_teach(b.teach.mode());
        engine.set_tour(b.teach.touring());
        engine.set_jobs(b.jobs.running() > 0);
        b.jobs.set_lesson(b.teach.active());
        b.dot_screen(client.is_some());
        engine.set_last_task_end(b.hands.last_ended_at());
        engine.set_front_app(b.front.as_deref());
        engine.set_instant(b.applied.instant_commands.value);
        b.answer_locale = engine.answer_lang().map(|(_, locale)| locale);
        let line = engine.answer_line();
        b.hands.set_voice_card(engine.card_words(), line.clone());
        b.look.set_answer_line(line);
        if std::mem::take(&mut b.choices_dirty) {
            let choices = providers::choices(&b.applied, &b.model_states(), &b.provider_hub.states());
            engine.set_choices(choices);
        }
        // The history graph is reloaded when a refresh replaced it (its mtime, checked at most once a minute).
        b.history_poll(now_ms(), false);
        if std::mem::take(&mut b.names_dirty) {
            engine.set_known_names(b.contacts.as_ref().map(Contacts::known_names).unwrap_or_default());
            let names = b.history.as_ref().map(History::names).unwrap_or_default();
            eprintln!("robind: history names={}", names.len());
            engine.set_history_names(names);
        }
        let alone_at = alone_since.map(|t| t + ALONE_EXIT_MS);
        let strong_idle = b.strong.as_ref().and_then(Pool::idle_deadline);
        let offers_at = b.mem.as_ref().and(b.offers.next_deadline());
        let deadline = [b.watch_deadline(), engine.next_deadline(), split.deadline(), b.look.next_deadline(), b.pool.idle_deadline(), b.hands.next_deadline(), b.fast.idle_deadline(), strong_idle, alone_at, pid_check_at, offers_at, b.inbox.next_deadline(), b.ambient.next_deadline(), b.monitor.next_deadline(), b.notify.next_deadline(), b.guide.next_deadline(), b.teach.next_deadline(), b.agents.next_deadline(now_ms()), b.jobs.next_deadline(), b.dot.next_deadline(), b.screen.frees_at(now_ms()), b.explain_glance.as_ref().map(|g| g.1)]
            .into_iter()
            .flatten()
            .reduce(f64::min);
        let sleep = match deadline {
            Some(d) => Duration::from_secs_f64(((d - now_ms()).max(0.0)) / 1000.0),
            None => Duration::from_secs(3600),
        };
        tokio::select! {
            _ = sigterm.recv() => break,
            _ = sigint.recv() => break,
            Some(o) = dg_out_rx.recv() => {
                if let Out::Send(robind::ipc::Outgoing::Presence { state, .. }) = &o {
                    eprintln!("robind: presence {state:?} (diagram)");
                }
                flush(vec![o], &client, &mut audit, &mut b, &dg);
            }
            end = sign_in_end(&mut b.sign_in) => b.on_sign_in_end(now_ms(), end),
            _ = tokio::time::sleep(sleep) => {
                let now = now_ms();
                if alone_at.is_some_and(|t| now + 0.5 >= t) {
                    eprintln!("robind: no app connected, exiting");
                    let closed = alone_since.filter(|_| connected).map(|t| UNIX_EPOCH + Duration::from_millis(t as u64));
                    app_gone = robind::relaunch::gone_when_alone(started, closed, app_pid.is_some_and(|p| !pid_gone(p)));
                    break;
                }
                if pid_check_at.is_some_and(|t| now + 0.5 >= t) {
                    if app_pid.is_some_and(pid_gone) {
                        eprintln!("robind: the app (pid {}) is gone, exiting", app_pid.unwrap_or(0));
                        app_gone = Some(alone_since.map_or_else(SystemTime::now, |t| UNIX_EPOCH + Duration::from_millis(t as u64)));
                        break;
                    }
                    pid_check_at = Some(now + PID_CHECK_MS);
                }
                if b.pool.sleep_if_idle(now_ms()) {
                    eprintln!("robind: look model idle, warm processes stopped");
                }
                b.fast.sleep_if_idle(now_ms());
                if let Some(p) = &b.strong {
                    p.sleep_if_idle(now_ms());
                }
                // An order in the middle of talk, once a pause ends it.
                if split.deadline().is_some_and(|t| now + 0.5 >= t) {
                    engine.set_drawing(dg.active.load(std::sync::atomic::Ordering::SeqCst));
                    engine.set_board(&dg.board_names());
                    let parts = split.tick(now, |t| engine.takes_part(now, t));
                    hear(now, parts, false, &mut engine, &client, &mut audit, &mut b, &dg, None);
                }
                // Each part's cards go out before the next part runs, so a card nobody asked for sees what is on screen by
                // then, also an answer or an error of this very round.
                let mut show = |b: &mut Brains, outs: Vec<Out>| flush(outs, &client, &mut audit, b, &dg);
                let mut outs = b.follow_rules(now);
                outs.extend(engine.tick(now_ms()));
                outs.extend(b.look.tick(now_ms()));
                outs.extend(b.hands.tick(now_ms()));
                if b.inbox.tick(now_ms()) {
                    eprintln!("robind: dropped subject expired");
                }
                let nt = b.hands.next_task_id();
                let hands_busy = b.hands_busy();
                outs.extend(b.guide.tick(now_ms(), hands_busy, &nt));
                let r = b.teach.tick(now_ms());
                outs.extend(teach_outs(&mut b, r, &dg));
                show(&mut b, outs);
                let busy = b.held_back(Unasked::Suggestion);
                if let Some(outs) = b.mem.as_ref().map(|m| b.offers.tick(now_ms(), &b.rules.get(), m, busy)) {
                    show(&mut b, outs);
                }
                let outs = b.ambient(now_ms(), |a, g| a.tick(now_ms(), g));
                show(&mut b, outs);
                let outs = b.monitor(now_ms(), |m, g| m.tick(now_ms(), g));
                show(&mut b, outs);
                let g = b.notify_gate(now_ms());
                let r = b.notify.tick(now_ms(), &g);
                let outs = b.notify_outs(r);
                show(&mut b, outs);
                let g = b.agents_gate(now_ms());
                let r = b.agents.tick(now_ms(), g);
                let outs = b.agents_outs(r);
                show(&mut b, outs);
                let busy = b.busy();
                b.jobs.set_screen_free(b.screen.free(now_ms()));
                let r = b.jobs.tick(now_ms(), busy);
                let outs = b.jobs_outs(r);
                show(&mut b, outs);
                b.dot_screen(client.is_some());
                let r = b.dot.tick(now_ms());
                let mut outs = b.dot_outs(r);
                outs.extend(b.watch_tick(now_ms(), dg.active.load(std::sync::atomic::Ordering::SeqCst)));
                // The front window never answered: ask which project.
                if b.explain_glance.as_ref().is_some_and(|g| now_ms() + 0.5 >= g.1) {
                    b.explain_glance = None;
                    b.explain_front(None, None);
                }
                flush(outs, &client, &mut audit, &mut b, &dg);
            }
            ev = ev_rx.recv() => {
                let Some(ev) = ev else { break };
                let outs = b.follow_rules(now_ms());
                flush(outs, &client, &mut audit, &mut b, &dg);
                let Some(ev) = b.when_free(now_ms(), ev) else { continue };
                match ev {
                    Ev::News(cards) => flush(cards.into_iter().map(Out::Send).collect(), &client, &mut audit, &mut b, &dg),
                    Ev::Connected { id, tx, reader, writer } => {
                        if let Some(old) = client.take() {
                            eprintln!("robind: connection {} replaced by {id}", old.id);
                            old.kill();
                            let mut outs = engine.on_disconnect(now_ms());
                            b.model_card = None;
                            outs.extend(b.look.on_disconnect(now_ms()));
                            outs.extend(b.hands.on_disconnect(now_ms()));
                            let r = b.teach.on_disconnect(now_ms());
                            outs.extend(teach_outs(&mut b, r, &dg));
                            let r = b.dot.on_disconnect(now_ms());
                            outs.extend(b.dot_outs(r));
                            flush(outs, &None, &mut audit, &mut b, &dg);
                        } else {
                            eprintln!("robind: connection {id}");
                        }
                        client = Some(Client { id, tx, reader, writer });
                        held_after = now_ms();
                        alone_since = None;
                        connected = true;
                        app_pid = None;
                        pid_check_at = None;
                        b.close_settings();
                        // A new app numbers its utterances from the start: what the drawing heard so far goes now.
                        let held = split.reset();
                        hear(now_ms(), held, false, &mut engine, &client, &mut audit, &mut b, &dg, None);
                        let _ = dg.tx.send(DgIn::Reset);
                        // The app forgot the mark when it went away: while drawing, show its drawing label again.
                        if dg.active.load(std::sync::atomic::Ordering::SeqCst) {
                            let p = robind::ipc::Outgoing::Presence {
                                state: robind::ipc::PresenceState::Drawing,
                                label: Some(dg.resting_label()),
                            };
                            flush(vec![Out::Send(p)], &client, &mut audit, &mut b, &dg);
                        }
                        // Memory did not open: said once, to the first app that connects.
                        if let Some(text) = mem_off.take() {
                            flush(vec![Out::Send(robind::ipc::Outgoing::Card { ttl_ms: look::card_ttl(&text), text, error: true })], &client, &mut audit, &mut b, &dg);
                        }
                        let state = b.send_state(now_ms(), dg.active.load(std::sync::atomic::Ordering::SeqCst), None);
                        flush(vec![state], &client, &mut audit, &mut b, &dg);
                    }
                    Ev::Closed(id) => {
                        if client.as_ref().is_some_and(|c| c.id == id) {
                            eprintln!("robind: connection {id} closed");
                            b.close_settings();
                            if let Some(c) = client.take() { c.kill(); }
                            // The app's pid stays watched: if it died, there is no need to wait the 5 s.
                            alone_since = Some(now_ms());
                            let held = split.reset();
                            hear(now_ms(), held, false, &mut engine, &client, &mut audit, &mut b, &dg, None);
                            let _ = dg.tx.send(DgIn::Reset);
                            let mut outs = engine.on_disconnect(now_ms());
                            b.model_card = None;
                            outs.extend(b.look.on_disconnect(now_ms()));
                            outs.extend(b.hands.on_disconnect(now_ms()));
                            let r = b.teach.on_disconnect(now_ms());
                            outs.extend(teach_outs(&mut b, r, &dg));
                            let r = b.dot.on_disconnect(now_ms());
                            outs.extend(b.dot_outs(r));
                            flush(outs, &None, &mut audit, &mut b, &dg);
                        }
                    }
                    Ev::LookFirst(id, n, t) => b.look.on_first_token(t, &id, n),
                    Ev::LookMarks(id, n, m) => {
                        let outs = b.look.on_marks(now_ms(), &id, n, &m);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::LookSay(id, n, s) => {
                        let outs = b.look.on_say(now_ms(), &id, n, s);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::LookDone(id, n, res) => {
                        eprintln!("robind: look {id}.{n} model {}", if res.is_ok() { "ok" } else { "failed" });
                        let outs = b.look.on_model_done(now_ms(), &id, n, res);
                        let outs = b.model_failed(now_ms(), None, outs);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    // Region "hands".
                    Ev::HandsDone(id, n, res) => {
                        eprintln!("robind: hands {id}.{n} model {}", if res.is_ok() { "ok" } else { "failed" });
                        let code = res.as_ref().err().cloned();
                        let outs = b.hands.on_model_done(now_ms(), &id, n, res);
                        let outs = b.model_failed(now_ms(), code.as_deref(), outs);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::HandsLine(id, n, line) => {
                        let outs = b.hands.on_line(now_ms(), &id, n, line);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::HandsStreamEnd(id, n, res) => {
                        eprintln!("robind: hands {id}.{n} stream {}", if res.is_ok() { "ok" } else { "failed" });
                        let code = res.as_ref().err().cloned();
                        let outs = b.hands.on_stream_end(now_ms(), &id, n, res);
                        let outs = b.model_failed(now_ms(), code.as_deref(), outs);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::ToolDone(id, res) => {
                        eprintln!("robind: tool {id} ok={}", res.is_ok());
                        if b.tool_call.as_ref().is_some_and(|(c, _)| *c == id) {
                            b.tool_call = None;
                        }
                        let outs = match res {
                            Ok(text) => b.hands.on_act_result(now_ms(), &id, true, None, Some(&serde_json::Value::String(text))),
                            Err(e) => b.hands.on_act_result(now_ms(), &id, false, Some(&e), None),
                        };
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::Tools(list, failed) => {
                        eprintln!("robind: connector tools {} failed_servers={failed}", list.len());
                        // A server did not answer: ask it again on a later wake word.
                        b.tools_asked = failed == 0;
                        b.ambient.set_tools(&list);
                        b.hands.set_tools(list);
                    }
                    Ev::Reach(i) => {
                        let msg = match i {
                            Inbound::Linked | Inbound::Unlinked => {
                                eprintln!("robind: phone {}", if i == Inbound::Linked { "linked" } else { "unlinked" });
                                None
                            }
                            Inbound::Msg(m) => Some(m),
                        };
                        let lesson = b.teach.active();
                        let start = match (msg, b.remote.as_mut()) {
                            (Some(m), Some((r, tx))) => {
                                let (start, replies) = r.on_msg(&m);
                                for m in replies {
                                    let _ = tx.send(m);
                                }
                                if let Some((task, _)) = start.as_ref().filter(|_| !lesson) {
                                    // A phone task still running is replaced: it fails to the phone now.
                                    for m in r.bind(task, &b.hands.next_task_id()) {
                                        let _ = tx.send(m);
                                    }
                                }
                                start
                            }
                            _ => None,
                        };
                        match start {
                            // A lesson owns the screen: the phone task is refused, on the phone and on a card.
                            Some((task, _)) if lesson => {
                                eprintln!("robind: phone task refused (lesson)");
                                if let Some((r, tx)) = b.remote.as_mut() {
                                    for m in r.refuse(&task, "lesson_running") {
                                        let _ = tx.send(m);
                                    }
                                }
                                let card = robind::ipc::Outgoing::Card { text: teach::PHONE_REFUSED.into(), ttl_ms: 8000, error: false };
                                flush(vec![Out::Send(card)], &client, &mut audit, &mut b, &dg);
                            }
                            Some((_, goal)) => {
                                let h = hands::Hook::Start { utt: 0, goal, speech_end: None, trust: Default::default() };
                                flush(vec![Out::Hands(h)], &client, &mut audit, &mut b, &dg);
                            }
                            None => {}
                        }
                    }
                    Ev::AmbientDetect(id, res) => {
                        eprintln!("robind: ambient check {id} {}", if res.is_ok() { "ok" } else { "failed" });
                        let me = b.me.get();
                        let outs = b.ambient(now_ms(), |a, g| a.on_detect_done(now_ms(), id, res, g, &me.text));
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::AmbientAnswer(id, res) => {
                        eprintln!("robind: ambient answer {id} {}", if res.is_ok() { "ok" } else { "failed" });
                        if b.ambient_job.as_ref().is_some_and(|(j, _)| *j == id) {
                            b.ambient_job = None;
                        }
                        let outs = b.ambient(now_ms(), |a, g| a.on_answer_done(now_ms(), id, res, g));
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::MonitorRefreshed(id, res) => {
                        eprintln!("robind: monitor refresh {id} {}", if res.is_ok() { "ok" } else { "failed" });
                        b.monitor.on_refresh_done(id, res);
                        eprintln!("robind: monitor picture chars={}", b.monitor.summary_chars());
                    }
                    Ev::MonitorChecked(id, res) => {
                        eprintln!("robind: monitor check {id} {}", if res.is_ok() { "ok" } else { "failed" });
                        let outs = b.monitor(now_ms(), |m, g| m.on_check_done(now_ms(), id, res, g));
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::GuideIn(text, run, reply) => {
                        // Never starts by itself: with `run` the Run card asks the user (queued while busy).
                        let busy = b.held_back(Unasked::Guide);
                        let (ans, outs) = b.guide.from_socket(now_ms(), &text, run, busy);
                        eprintln!("robind: guide from socket {} run={run}", if ans["type"] == "guide_ok" { "loaded" } else { "refused" });
                        let _ = reply.send(ans);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::TeachDone(id, res) => {
                        eprintln!("robind: teach {id} model {}", if res.is_ok() { "ok" } else { "failed" });
                        if b.teach_job.as_ref().is_some_and(|(j, _)| *j == id) {
                            b.teach_job = None;
                        }
                        let r = b.teach.on_model_done(now_ms(), &id, res);
                        let outs = teach_outs(&mut b, r, &dg);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::AgentEvent(e) => {
                        // Is the session's process still running? Claude's from its pid file; a Codex notify comes
                        // from a running Codex.
                        let tx = b.ev_tx.clone();
                        tokio::task::spawn_blocking(move || {
                            let live = e.agent == agents::Agent::Codex || agents::claude_pid(&home_dir(), &e.session, &|p| !pid_gone(p)).is_some();
                            let _ = tx.send(Ev::AgentEventLive(e, live));
                        });
                    }
                    Ev::HistoryLoaded(l) => {
                        if let Some(h) = b.history.as_mut() {
                            match l {
                                Some(l) => {
                                    h.install(l);
                                    if let Some(c) = b.contacts.as_mut() {
                                        c.set_known(h.people());
                                    }
                                    b.names_dirty = true;
                                    eprintln!("robind: history loaded entities={} relations={}", h.len(), h.relations());
                                }
                                None => {
                                    if let Some(text) = h.load_failed(client.is_some()) {
                                        let _ = b.ev_tx.send(Ev::News(vec![robind::ipc::Outgoing::Card { ttl_ms: look::card_ttl(&text), text, error: true }]));
                                    }
                                }
                            }
                        }
                    }
                    Ev::HistoryDone(code, t0) => {
                        b.history_job = None;
                        let now = now_ms();
                        let st = b.history.as_ref().and_then(|h| history_build::read_status(h.dir()));
                        let failed = st.as_ref().and_then(|s| s["notes"]["failed"].as_u64()).unwrap_or(0);
                        let done = history_build::Done::from_code(code);
                        let text = match (b.history.is_some(), done) {
                            (true, history_build::Done::Ok | history_build::Done::Partial) => {
                                // The new graph loads off the loop (Ev::HistoryLoaded); the card counts from status.json.
                                b.history_poll(now, true);
                                history_build::done_text(st.as_ref().unwrap_or(&serde_json::Value::Null))
                            }
                            (_, history_build::Done::Busy) => "A history update is already running.".to_string(),
                            _ => b.history.as_ref().and_then(|h| history::forgotten_damaged(h.dir())).unwrap_or_else(|| "The history update failed. Say \u{201c}Robin, refresh my history\u{201d} to try again.".to_string()),
                        };
                        eprintln!("robind: history refresh done code={code:?}");
                        let counts = st.as_ref().map(|s| serde_json::json!({"entities": s["after"]["entities"], "relations": s["after"]["relations"], "to_model": s["notes"]["to_model"], "failed": failed})).unwrap_or_default();
                        let outs = vec![
                            Out::Audit(serde_json::json!({"t": now, "kind": "history", "event": "refresh_done", "counts": counts, "ms": (now - t0).round(), "ok": done == history_build::Done::Ok})),
                            Out::Send(robind::ipc::Outgoing::Card { ttl_ms: look::card_ttl(&text), text, error: done == history_build::Done::Failed }),
                        ];
                        let outs = b.news(outs);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::AgentEventLive(e, live) => {
                        eprintln!("robind: agents event {} {} {} live={live}", e.agent.as_str(), if e.kind == agents::EventKind::NeedsInput { "needs_input" } else { "done" }, e.session);
                        let g = b.agents_gate(now_ms());
                        let r = b.agents.on_event(now_ms(), e, live, g);
                        let outs = b.agents_outs(r);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::AgentsScanned(id, sessions, project) => {
                        let g = b.agents_gate(now_ms());
                        let r = b.agents.on_scanned(now_ms(), id, sessions, project, g);
                        let outs = b.agents_outs(r);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::AgentJobDone(id, res) => {
                        eprintln!("robind: agents run {id} ok={}", res.is_ok());
                        b.agent_runs.retain(|(j, _)| *j != id);
                        let busy = b.busy();
                        let r = b.jobs.finish(now_ms(), &id, res.is_ok(), None, busy);
                        let outs = b.jobs_outs(r);
                        // First, as it takes the job's start card down: the result can then show at once.
                        flush(outs, &client, &mut audit, &mut b, &dg);
                        let g = b.agents_gate(now_ms());
                        let r = b.agents.on_job_done(now_ms(), &id, res, g);
                        let mut outs = b.agents_outs(r);
                        outs.extend(b.start_waiting());
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::AgentNoWindow(pid, cwd) => {
                        let text = agents::no_window_text(pid, &cwd, &home_dir());
                        flush(vec![Out::Send(robind::ipc::Outgoing::Card { text, ttl_ms: 6000, error: true })], &client, &mut audit, &mut b, &dg);
                    }
                    Ev::Projects(folders) => {
                        engine.set_project_names(folders.iter().filter(|(_, git)| *git).filter_map(|(p, _)| p.file_name().map(|n| n.to_string_lossy().into_owned())).collect());
                        b.hands.set_project_names(engine.project_names().clone());
                        b.folders = folders;
                    }
                    Ev::ExplainFound(found) => {
                        let (t, mut outs) = b.explain_found(now_ms(), found);
                        outs.extend(teach_outs(&mut b, t, &dg));
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::DotCopied(reference, ok, page) => {
                        let r = b.dot.on_copied(now_ms(), &reference, ok, page);
                        let outs = b.dot_outs(r);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::JobSteps(id, n) => b.jobs.progress(&id, n),
                    Ev::CodemapDone(id, res) => {
                        b.job_runs.retain(|(j, _)| *j != id);
                        let why = match &res {
                            Ok((_, _, _, st)) => {
                                eprintln!("robind: codemap {id} components={} kept_files={} dropped={}", st.components, st.files, st.dropped());
                                None
                            }
                            Err(e) => {
                                eprintln!("robind: codemap {id} failed");
                                Some(e.clone())
                            }
                        };
                        if let Ok((key, made, map, _)) = res {
                            b.recent.put(key, made, map);
                        }
                        // Nor over the user's own drawing: the tour would take every word said to it.
                        let busy = b.busy() || dg.active.load(std::sync::atomic::Ordering::SeqCst);
                        let r = b.jobs.finish(now_ms(), &id, why.is_none(), why.as_deref(), busy);
                        let mut outs = b.jobs_outs(r);
                        if why.is_some() {
                            outs = b.news(outs);
                        }
                        outs.extend(b.start_waiting());
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::NotifyDecided(id, res) => {
                        eprintln!("robind: notify decide {id} {}", if res.is_ok() { "ok" } else { "failed" });
                        let g = b.notify_gate(now_ms());
                        let r = b.notify.on_decided(now_ms(), id, res, &g);
                        let outs = b.notify_outs(r);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::Account(ai, n, account) => {
                        let outs = b.on_account(now_ms(), ai, n, account);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::Settings => {
                        let outs = b.apply_settings(now_ms(), &mut engine);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::Provider(msg) => {
                        b.provider_jobs = b.provider_jobs.saturating_sub(1);
                        flush(vec![Out::Send(msg)], &client, &mut audit, &mut b, &dg);
                    }
                    Ev::Inject(text) => {
                        eprintln!("robind: injected transcript words={}", text.split_whitespace().count());
                        engine.set_drawing(dg.active.load(std::sync::atomic::Ordering::SeqCst));
                        engine.set_hands(now_ms(), b.hands.mode());
                        engine.set_notify_follow(b.notify.follow_who(now_ms()));
                        engine.set_job_question(b.agents.open_question(now_ms()));
                        engine.set_guide(b.guide.mode());
                        engine.set_teach(b.teach.mode());
        engine.set_tour(b.teach.touring());
        engine.set_jobs(b.jobs.running() > 0);
                        let outs = engine.on_injected(now_ms(), &text);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                    Ev::Msg(id, msg) => {
                        if client.as_ref().is_none_or(|c| c.id != id) { continue; }
                        let now = now_ms();
                        let outs = match msg {
                            Incoming::Hello { version, pid } => {
                                eprintln!("robind: hello version={version} pid={pid}");
                                engine.on_hello();
                                if let Ok(p) = i32::try_from(pid) {
                                    if p > 0 && p as u32 != std::process::id() {
                                        app_pid = Some(p);
                                        pid_check_at = Some(now + PID_CHECK_MS);
                                    }
                                }
                                b.hands.clear_refinement(now)
                            }
                            Incoming::Spoke { id, ok } => {
                                eprintln!("robind: spoke {id} ok={ok}");
                                if let Some(text) = b.speech.done(&id) {
                                    engine.spoke(now, &text);
                                    // A spoken answer used up some of the follow-up window: it runs from the speech's end.
                                    // One that was stopped opens nothing.
                                    let held_answer = id.strip_prefix("an.").is_some_and(|answer| {
                                        let question = answer.strip_suffix(".2").unwrap_or(answer);
                                        held_looks.iter().any(|held| held == question)
                                    });
                                    if ok && id.starts_with("an.") && !held_answer {
                                        engine.answer_spoken(now);
                                    }
                                }
                                let r = b.teach.on_spoke(now, &id);
                                teach_outs(&mut b, r, &dg)
                            }
                            msg @ (Incoming::Transcript(_) | Incoming::HeldTranscript(_)) => {
                                let (t, held, refining) = match msg {
                                    Incoming::Transcript(frame) => (frame.transcript, false, frame.refining),
                                    Incoming::HeldTranscript(t) => (t, true, None),
                                    _ => unreachable!(),
                                };
                                // Partials arrive many times a second: only the final text is logged.
                                if t.is_final {
                                    let own = if t.speaking { " speaking" } else { "" };
                                    eprintln!("robind: transcript utt={} words={} final=true{own}", t.utterance, t.text.split_whitespace().count());
                                }
                                engine.set_drawing(dg.active.load(std::sync::atomic::Ordering::SeqCst));
                                engine.set_board(&dg.board_names());
                                // An answer that just went out opens the conversation before this text is judged.
                                let answered = b.look.take_answered();
                                engine.set_look_busy(now, b.look.busy(), answered && !answering_held);
                                engine.set_notify_follow(b.notify.follow_who(now));
                                engine.set_job_question(b.agents.open_question(now));
                                engine.set_guide(b.guide.mode());
                                engine.set_teach(b.teach.mode());
                                engine.set_tour(b.teach.touring());
                                engine.set_jobs(b.jobs.running() > 0);
                                if held {
                                    let after = held_after.max(b.hands.last_ended_at().unwrap_or(0.0));
                                    if let Some(part) = split.held_final(now, after, t) {
                                        let previous = b.look.asking().map(str::to_owned);
                                        hear(now, vec![part], true, &mut engine, &client, &mut audit, &mut b, &dg, None);
                                        if let Some(id) = b.look.asking().filter(|id| Some(*id) != previous.as_deref()) {
                                            held_looks.retain(|held| b.speech.has_answer(held));
                                            held_looks.push(id.to_owned());
                                        }
                                    }
                                } else {
                                    let parts = split.on_transcript(now, &t, engine.view(now));
                                    let refining = if b.applied.voice_accuracy.value == settings::VoiceAccuracy::Best {
                                        refining.as_ref().and_then(serde_json::Value::as_str)
                                            .filter(|locale| engine.refining_locale(locale) && split.refining_part(&t, &parts))
                                            .and_then(|locale| hands::RefiningFinal::new(now, id, &t, locale))
                                    } else { None };
                                    hear(now, parts, false, &mut engine, &client, &mut audit, &mut b, &dg, refining);
                                }
                                // The drawing does not see an order that is held back until it is whole: it learns that somebody speaks.
                                if !held && split.holds_order() {
                                    let _ = dg.tx.send(DgIn::Voice { t: now, held_the: split.held_the() });
                                }
                                vec![]
                            }
                            Incoming::TranscriptBetter(better) => {
                                if b.applied.voice_accuracy.value == settings::VoiceAccuracy::Best
                                    && b.hands.refinement_locale() == Some(better.lang.as_str())
                                    && engine.refining_locale(&better.lang)
                                {
                                    b.hands.on_transcript_better(now, id, better, engine.refinement_names())
                                } else { vec![] }
                            }
                            Incoming::Voice { t } => {
                                let _ = dg.tx.send(DgIn::Voice { t, held_the: None });
                                vec![]
                            }
                            // Region "words": the language the recogniser runs in (tongues.rs).
                            Incoming::Speech { lang, wanted } => {
                                engine.on_speech(&lang, &wanted);
                                if b.hands.refinement_locale().is_some_and(|locale| !engine.refining_locale(locale)) {
                                    b.hands.clear_refinement(now)
                                } else { vec![] }
                            }
                            Incoming::FrontApp { name, names, bundle_id } => {
                                eprintln!("robind: front_app");
                                b.front_sent = (name, names);
                                let name = b.front_name();
                                // P5: an app switch is a timeline row and an `app_opened` trigger, never for an ignored app.
                                let record = robind::offers::records_app_switch(&b.rules.get(), b.front.as_deref(), &name);
                                let opened = b.offers.opened(now, b.front.as_deref(), &name);
                                let mut outs = b.set_front(now, &name);
                                if let (Some(m), true) = (&b.mem, record) {
                                    let s = (now / 1000.0) as i64;
                                    let _ = m.record_event(s, "app", &name, &memory::detail_hash(bundle_id.as_deref().unwrap_or("")));
                                    let busy = b.held_back(Unasked::Suggestion);
                                    let trig = Trigger { kind: TriggerKind::AppOpened, name, t: s };
                                    if opened && busy && !b.taken(Unasked::Suggestion) && !b.offers.showing() {
                                        b.offers.wait(&trig, m);
                                    } else if opened {
                                        outs.extend(b.offers.on_trigger(now, &trig, &b.rules.get(), m, busy));
                                    }
                                }
                                outs
                            }
                            Incoming::Dropped { kind, paths, text, .. } => {
                                let mut outs = vec![];
                                match Subject::from_msg(&kind, &paths, text.as_deref()) {
                                    Some(sj) => {
                                        eprintln!("robind: dropped kind={} count={}", sj.kind(), sj.count());
                                        // P6: a dropped demo guide becomes the latest guide, offered on a card.
                                        if let Subject::Files(ps) = &sj {
                                            match b.guide.dropped(&ps.iter().filter_map(|p| dropped_text(p)).collect::<Vec<_>>()) {
                                                Some(Ok(g)) => {
                                                    eprintln!("robind: dropped guide steps={}", g.steps.len());
                                                    let busy = b.held_back(Unasked::Guide);
                                                    outs.extend(b.guide.load(now, g, true, busy));
                                                }
                                                Some(Err(e)) => {
                                                    eprintln!("robind: dropped guide refused");
                                                    outs.extend(b.guide.refuse(&e));
                                                }
                                                None => {}
                                            }
                                        }
                                        b.inbox.put(now, sj);
                                    }
                                    None => eprintln!("robind: dropped (unusable)"),
                                }
                                outs
                            }
                            Incoming::ActResult { id, ok, error, t_done: _, data, undo, after, typed: _ } => {
                                eprintln!("robind: act_result {id} ok={ok}");
                                match act_owner(&id) {
                                    // Region "hands".
                                    Some(ActOwner::Hands) => {
                                        b.hands.note_undo(&id, ok, undo);
                                        b.hands.on_act_done(now, &id, ok, error.as_deref(), data.as_ref(), after.as_deref())
                                    }
                                    // Region "dot": what Mail did for an email to the dot, or found. Never logged.
                                    Some(ActOwner::Dot) => {
                                        let body = serde_json::json!({"error": error, "data": data});
                                        let r = b.dot.on_act_result(now, &id, ok, &body);
                                        b.dot_outs(r)
                                    }
                                    None => vec![],
                                }
                            }
                            // Region "hands": the bar and its buttons.
                            Incoming::Prepare => vec![],
                            Incoming::Bar { focus } => {
                                if focus {
                                    held_after = now;
                                }
                                b.hands.on_bar(now, focus)
                            }
                            Incoming::Task { what } => {
                                eprintln!("robind: task {what:?}");
                                match what {
                                    TaskDo::Stop => {
                                        held_after = now;
                                        vec![Out::Hands(hands::Hook::Stop)]
                                    }
                                    TaskDo::GoOn => vec![Out::Hands(hands::Hook::Resume)],
                                    TaskDo::Again => {
                                        let mut queue = std::collections::VecDeque::new();
                                        task_again(&mut b, &mut queue);
                                        queue.into()
                                    }
                                    TaskDo::Unknown => vec![],
                                }
                            }
                            // Region "dot".
                            Incoming::DotDrafted { reference, ok, code } => {
                                let r = b.dot.on_drafted(now, &reference, ok, code.as_deref());
                                b.dot_outs(r)
                            }
                            Incoming::DotTest => {
                                let r = b.dot.on_hook(now, dot::Hook::Test);
                                b.dot_outs(r)
                            }
                            // Region "words".
                            Incoming::Listen { on } => {
                                eprintln!("robind: listen {on}");
                                let outs = engine.listen(now, on);
                                log_outs(&outs);
                                outs
                            }
                            Incoming::Typed { id, text, pasted, .. } => {
                                engine.set_drawing(dg.active.load(std::sync::atomic::Ordering::SeqCst));
                                engine.set_board(&dg.board_names());
                                engine.set_hands(now, b.hands.mode());
                                engine.set_notify_follow(b.notify.follow_who(now));
                                engine.set_job_question(b.agents.open_question(now));
                                engine.set_guide(b.guide.mode());
                                engine.set_teach(b.teach.mode());
                                engine.set_tour(b.teach.touring());
                                engine.set_jobs(b.jobs.running() > 0);
                                let text: String = text.chars().take(robind::ipc::MAX_TYPED).collect();
                                let mut outs = engine.on_typed(now, &text, &pasted);
                                let taken = engine::typed_as(&outs);
                                let (own, other) = engine::typed_parts(&text, &pasted);
                                eprintln!("robind: typed words={} pasted={} as={taken:?}", own.split_whitespace().count(), other.chars().count());
                                // What was pasted is what the new task or the question is about.
                                if matches!(taken, TypedAs::Task | TypedAs::Question) && !other.is_empty() {
                                    b.inbox.put(now, Subject::Content { what: "text the user pasted", text: other });
                                }
                                outs.insert(0, Out::Send(Outgoing::TypedOk { id, taken }));
                                log_outs(&outs);
                                outs
                            }
                            // Region "providers".
                            Incoming::ProviderKeyChanged { provider } => {
                                b.provider_key_changed(&provider);
                                vec![]
                            }
                            Incoming::ProviderTest { id, provider, model } => b.provider_job(id, provider, model, true),
                            Incoming::ProviderModels { id, provider } => b.provider_job(id, provider, String::new(), false),
                            Incoming::UserInput { kind, key, .. } => {
                                let cancels_held = matches!(kind.as_str(), "esc" | "stop")
                                    || key.as_deref().is_some_and(|k| k.eq_ignore_ascii_case("esc") || k.eq_ignore_ascii_case("escape"))
                                    || b.hands.mode() != hands::Mode::Idle && matches!(kind.as_str(), "click" | "key");
                                // Pointer, click, scroll and key reports arrive up to ten a second each: not logged.
                                if kind == "esc" || key.is_some() {
                                    eprintln!("robind: user_input {kind}");
                                }
                                b.ambient.on_user_input(now);
                                b.monitor.on_user_input(now, &kind, key.as_deref());
                                b.notify.on_user_input(now);
                                let r = b.teach.on_user_input(now, &kind, key.as_deref());
                                let mut o = teach_outs(&mut b, r, &dg);
                                o.extend(b.guide.on_user_input(now, &kind, key.as_deref()));
                                o.extend(b.hands.on_user_input(now, &kind, key.as_deref()));
                                // A nudge can just make the look stale, or be ignored with take-over off.
                                if cancels_held || matches!(kind.as_str(), "scroll" | "pointer") && b.hands.nudge_blocks_held() {
                                    held_after = now;
                                }
                                o
                            }
                            Incoming::CardClosed { id } => {
                                eprintln!("robind: card_closed {id}");
                                let outs = b.look.on_card_closed(now, &id);
                                // The question still running, or the newest whole answer. After Esc on an older one the
                                // newest keeps its conversation.
                                if !outs.is_empty() || b.screen.newest_answer(&id) {
                                    engine.answer_closed();
                                }
                                outs
                            }
                            Incoming::Choice { id, ok, option, text, why } => {
                                b.screen.answered(&id);
                                // Another card took this one's place: the user never answered it, so it is not a dismissal.
                                let replaced = why.as_deref() == Some("replaced");
                                if !ok && !replaced {
                                    held_after = now;
                                }
                                eprintln!("robind: choice {id} ok={ok}{}{}", option.map(|i| format!(" option={i}")).unwrap_or_default(), if text.is_some() { " typed" } else { "" });
                                match &b.mem {
                                    _ if b.forget_card.as_ref().is_some_and(|f| f.0 == id) => {
                                        let (_, name, names) = b.forget_card.take().unwrap_or_default();
                                        let mut outs = vec![];
                                        if ok {
                                            let (done, o) = b.forget_people(now, &names);
                                            outs.extend(o);
                                            let text = if done { format!("Forgot {name}.") } else { format!("Robin couldn\u{2019}t remove everything about {name}. Say it again to retry.") };
                                            outs.push(Out::Send(robind::ipc::Outgoing::Card { ttl_ms: look::card_ttl(&text), text, error: !done }));
                                        }
                                        outs
                                    }
                                    _ if b.model_card.as_ref().is_some_and(|c| c.id == id) => {
                                        let (outs, again) = b.on_model_card(now, ok, option);
                                        let mut queue = std::collections::VecDeque::from(outs);
                                        if again {
                                            task_again(&mut b, &mut queue);
                                        }
                                        queue.into()
                                    }
                                    // Region "dot".
                                    _ if b.dot.owns(&id) => {
                                        let r = b.dot.on_choice(now, &id, ok, option, why.as_deref());
                                        b.dot_outs(r)
                                    }
                                    _ if b.jobs.owns(&id) => {
                                        let r = b.jobs.on_choice(now, &id, ok, option);
                                        b.jobs_outs(r)
                                    }
                                    _ if b.explain_card.as_ref().is_some_and(|c| c.0 == id) => {
                                        let (_, paths, doc) = b.explain_card.take().unwrap_or_default();
                                        match option.filter(|_| ok).and_then(|i| paths.get(i)) {
                                            Some(p) if p.as_os_str().is_empty() => vec![Out::Teach(teach::Hook::Explain { target: teach::Target::Front })],
                                            Some(p) if doc => {
                                                let (dir, file) = (p.parent().map(PathBuf::from).unwrap_or_default(), folder_name(p));
                                                b.explain_prepare(dir, codemap::doc_title(&file), Some(file));
                                                vec![]
                                            }
                                            Some(p) => {
                                                let name = folder_name(p);
                                                b.explain_prepare(p.clone(), name, None);
                                                vec![]
                                            }
                                            None => vec![],
                                        }
                                    }
                                    _ if b.teach.owns(&id) => {
                                        let r = b.teach.on_choice(now, &id, ok, option, text.as_deref(), why.as_deref());
                                        teach_outs(&mut b, r, &dg)
                                    }
                                    _ if b.monitor.owns(&id) => {
                                        let busy = b.busy();
                                        let r = if replaced { b.monitor.replaced() } else { b.monitor.on_choice(now, &id, ok, busy) };
                                        b.monitor_outs(r)
                                    }
                                    _ if b.ambient.owns(&id) => {
                                        let r = if replaced { b.ambient.replaced(now) } else { b.ambient.on_choice(now, &id, ok) };
                                        b.ambient_outs(r)
                                    }
                                    _ if b.guide.owns(&id) => {
                                        let nt = b.hands.next_task_id();
                                        let hands_busy = b.hands_busy();
                                        b.guide.on_choice(now, &id, ok, hands_busy, &nt)
                                    }
                                    _ if b.notify.owns(&id) => {
                                        let r = if replaced { b.notify.replaced(now) } else { b.notify.on_choice(now, &id, ok) };
                                        b.notify_outs(r)
                                    }
                                    _ if b.agents.owns(&id) => {
                                        let g = b.agents_gate(now);
                                        let reply = agents::Reply { ok, option, text: text.as_deref(), why: why.as_deref() };
                                        let r = b.agents.on_choice(now, &id, reply, g);
                                        b.agents_outs(r)
                                    }
                                    Some(m) if b.offers.owns(&id) && replaced => b.offers.replaced(now, m),
                                    Some(m) if b.offers.owns(&id) => {
                                        let busy = b.busy();
                                        b.offers.on_choice(now, &id, ok, busy, m)
                                    }
                                    _ => match option {
                                        Some(i) if ok => b.hands.on_pick(now, &id, i),
                                        _ => b.hands.on_choice(now, &id, ok, why.as_deref()),
                                    },
                                }
                            }
                            Incoming::Ambient { on } => b.set_ambient(now, on),
                            Incoming::SettingsWatch { id, on } => {
                                b.watch.on = on;
                                if on {
                                    b.check_accounts(now);
                                    b.read_providers(None);
                                    vec![b.send_state(now, dg.active.load(std::sync::atomic::Ordering::SeqCst), Some(id))]
                                } else {
                                    vec![]
                                }
                            }
                            Incoming::SettingsReload { id } => {
                                let ok = b.reload_files();
                                let mut outs = b.apply_settings(now, &mut engine);
                                outs.push(settings_audit(now, "reload", ok));
                                outs.push(b.send_state(now, dg.active.load(std::sync::atomic::Ordering::SeqCst), Some(id)));
                                outs
                            }
                            Incoming::RuleCheck { id, text } => {
                                let mut r = b.hands.check_rule(&text);
                                r.words.iter_mut().chain(&mut r.app).for_each(settings::cut);
                                vec![Out::Send(Outgoing::RuleChecked { id, words: r.words, app: r.app })]
                            }
                            Incoming::AiSignIn { id, ai } => b.start_sign_in(now, id, ai),
                            Incoming::AiSignInCancel { id } => {
                                if let Some(s) = &mut b.sign_in {
                                    s.run.cancel();
                                }
                                vec![settings_done(id, None)]
                            }
                            Incoming::PeopleList { id } => vec![b.people_names(id)],
                            Incoming::PeopleForget { id, name } => b.people_forget(now, id, &name),
                            Incoming::PeopleClear { id } => b.people_clear(now, id),
                            Incoming::ActivityErase { id } => b.activity_erase(now, id),
                            // Only on the eval socket.
                            Incoming::InjectTranscript { .. } => vec![],
                            Incoming::Notification { .. } if eval_mode || !b.applied.notification_summaries.value => vec![],
                            Incoming::Notification { app, names, title, body, .. } => {
                                // Counts only: the app name, title and text are never logged.
                                eprintln!("robind: notification (buffered {})", b.notify.len());
                                let g = b.notify_gate(now);
                                let rules = b.rules.get();
                                let r = take_note(&mut b.notify, &rules, now, &app, names, (&title, &body), &g);
                                b.notify_outs(r)
                            }
                            Incoming::ActionResult { id, ok, error, t_done } => {
                                eprintln!("robind: action_result {id} ok={ok}");
                                engine.on_action_result(now, &id, ok, error.as_deref(), t_done)
                            }
                            Incoming::Screen(mut sc) => {
                                sc.front_app = sc.front_app.map(|a| b.rules.get().name_of(&a, &sc.names));
                                eprintln!("robind: screen {} image={} elements={} error={}", sc.id, sc.image_b64.as_ref().map_or(0, String::len), sc.elements.len(), sc.error.is_some());
                                // G2: a conversation on screen is remembered by name only (never an ignored app, and
                                // nobody while it is unknown which apps those are).
                                let rules = b.rules.get();
                                let ignored = rules.unknown || sc.front_app.as_deref().is_some_and(|a| rules.ignores_app(a));
                                if let (Some(c), Some(seen), false) = (b.contacts.as_mut(), contacts::from_screen(&sc), ignored) {
                                    let n = c.len();
                                    if let Err(e) = c.record(now, &seen) {
                                        eprintln!("robind: contacts write failed: {}", e.kind());
                                    }
                                    if c.len() != n {
                                        b.names_dirty = true;
                                        eprintln!("robind: contacts {}", c.len());
                                    }
                                }
                                if b.explain_glance.as_ref().is_some_and(|g| g.0 == sc.id) {
                                    // Only the document and the title are used, to find the project in front.
                                    b.explain_glance = None;
                                    b.explain_front(sc.document.clone(), sc.window_title.clone());
                                    vec![]
                                } else if b.teach.owns_screen(&sc.id) {
                                    // An ignored app's screen is never shown to the lesson model.
                                    let ignored = sc.front_app.as_deref().is_some_and(|a| b.rules.get().ignores_app(a));
                                    let r = b.teach.on_screen(now, &sc, ignored);
                                    teach_outs(&mut b, r, &dg)
                                } else if b.guide.owns_screen(&sc.id) {
                                    b.guide.on_screen(now, &sc)
                                } else if b.ambient.owns_screen(&sc.id) {
                                    // Ambient's glance also feeds the running user monitor.
                                    b.ambient.on_screen(now, &sc, &b.rules.get());
                                    b.monitor(now, |m, g| m.on_screen(now, &sc, g))
                                } else if b.monitor.owns_screen(&sc.id) {
                                    b.monitor(now, |m, g| m.on_screen(now, &sc, g))
                                } else if b.hands.owns_screen(&sc.id) { b.hands.on_screen(now, &sc) } else { b.look.on_screen(now, &sc) }
                            }
                            Incoming::InkShown { id, t_shown, snapped } => {
                                eprintln!("robind: ink_shown {id} snapped={snapped}");
                                b.look.on_ink_shown(now, &id, t_shown, snapped)
                            }
                            Incoming::Unknown => vec![],
                        };
                        log_outs(&outs);
                        flush(outs, &client, &mut audit, &mut b, &dg);
                    }
                }
            }
        }
    }

    eprintln!("robind: shutting down");
    if let Some(c) = b.contacts.as_mut() {
        let _ = c.flush(now_ms(), true);
    }
    let mut outs = engine.on_shutdown(now_ms());
    b.model_card = None;
    outs.extend(b.look.on_disconnect(now_ms()));
    outs.extend(b.hands.on_disconnect(now_ms()));
    let r = b.teach.on_disconnect(now_ms());
    outs.extend(teach_outs(&mut b, r, &dg));
    flush(outs, &None, &mut audit, &mut b, &dg);
    // Let the diagram controller save the board and write its last records.
    let _ = dg.tx.send(DgIn::Shutdown);
    let _ = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            tokio::select! {
                o = dg_out_rx.recv() => match o {
                    Some(o) => flush(vec![o], &None, &mut audit, &mut b, &dg),
                    None => break,
                },
                _ = tokio::time::sleep(Duration::from_millis(50)) => if dg.task.is_finished() { break },
            }
        }
    })
    .await;
    while let Ok(o) = dg_out_rx.try_recv() {
        flush(vec![o], &None, &mut audit, &mut b, &dg);
    }
    accept.abort();
    // The next app kills a daemon that is slow to go, so first what must not outlive it: a sign-in, agent and job runs,
    // then the connectors, one second at most.
    b.sign_in = None;
    for (_, h) in b.agent_runs.drain(..).chain(b.job_runs.drain(..)) {
        h.abort();
    }
    if let Some((_, h)) = b.ambient_job.take() {
        h.abort();
    }
    tokio::task::yield_now().await;
    if let Some(c) = Brain::current().codex() {
        c.stop();
    }
    if let Some(h) = &b.hub {
        let _ = tokio::time::timeout(Duration::from_secs(1), h.shutdown()).await;
    }
    for t in background {
        t.abort();
    }
    if let Some(a) = eval_accept {
        a.abort();
    }
    if let Some(g) = guide_accept {
        g.abort();
        let _ = std::fs::remove_file(&guide_path);
    }
    if let Some(a) = agents_accept {
        a.abort();
        let _ = std::fs::remove_file(&agents_path);
    }
    if let Some(p) = &eval_path {
        let _ = std::fs::remove_file(p);
    }
    if let Some(c) = client.take() {
        c.kill();
    }
    let _ = std::fs::remove_file(&socket_path);
    drop(lock);
    if let Some(t) = app_gone.filter(|_| home_run) {
        robind::relaunch::reopen_after_crash(t, &lock_path).await;
    }
    Ok(())
}

#[test]
fn task_picture_policy_uses_the_current_settings_on_the_wire() {
    use robind::engine::Out;
    use robind::ipc::{Outgoing, Picture};
    let mut h = Hands::new(AppIndex::from_entries(vec![]));
    let settings = robind::settings::parse(r#"{"screenshots":"never","screenshot_width":1568}"#, &|_| None).unwrap();
    hands_settings(&mut h, &settings);
    let out = h.on_hook(1000.0, &hands::Hook::Start { utt: 1, goal: "make a note".into(), speech_end: None, trust: Default::default() });
    let look = out.iter().find_map(|o| match o { Out::Send(Outgoing::CaptureScreen { look, .. }) => Some(look), _ => None }).unwrap();
    assert_eq!((look.task.as_deref(), look.picture, look.width), (Some("h1"), Some(Picture::No), Some(1568)));
}

/// What [`follow`] takes away: a card to take down, and the output of what went from the notifications and the monitor.
struct Followed {
    card: Option<String>,
    notify: Vec<NOut>,
    monitor: Vec<MOut>,
}

/// The part of [`Brains::follow_rules`] that decides: `rules` are the ones in use now.
fn follow(now: f64, rules: &Arc<Rules>, me: Arc<Me>, hands: &mut Hands, seen: &mut rules::Ignored, notify: &mut Notify, monitor: &mut Monitor) -> Option<Followed> {
    // This looks up the apps that the lines mean: "Zoom" is also what came from zoom.us. A file that was read again
    // needs it whatever line changed.
    hands.set_context(rules.clone(), me);
    let ignored = rules.ignored();
    let more = ignored.more_than(seen);
    *seen = ignored;
    if !more {
        return None;
    }
    let (card, notify) = notify.on_rules(now, rules);
    Some(Followed { card, notify, monitor: monitor.on_ignored(rules) })
}

/// A banner from the app, by the name that the rules of now have for it. Where it goes unseen is [`Notify::on_note`].
fn take_note(notify: &mut Notify, rules: &Rules, now: f64, app: &str, names: Vec<String>, (title, body): (&str, &str), gate: &notify::Gate) -> Vec<NOut> {
    let app = rules.name_of(app, &names);
    if !rules.unknown && !rules.ignores_app(&app) {
        notify.app_names(&app, names);
    }
    notify.on_note(now, &app, title, body, rules, gate)
}

#[cfg(test)]
mod voice_tests {
    use super::speech_muted;
    use robind::ipc::Outgoing;

    #[test]
    fn muted_drops_answer_and_job_speech_and_a_lesson_drops_answer_speech_only() {
        let sp = |id: &str| Outgoing::Speak { id: id.into(), text: "x".into() };
        assert!(!speech_muted(&sp("an.3"), true, false));
        assert!(speech_muted(&sp("an.3"), false, false));
        assert!(speech_muted(&sp("jb.s1"), false, false));
        assert!(!speech_muted(&sp("l1.s3"), false, false), "a tour has its own mute");
        assert!(speech_muted(&sp("an.h1"), true, true));
        assert!(!speech_muted(&sp("jb.s1"), true, true));
        assert!(!speech_muted(&Outgoing::SpeakStop, false, true));
    }
}

#[cfg(test)]
mod accept_tests {
    use super::{retried, ACCEPT_RETRY};

    #[tokio::test(start_paused = true)]
    async fn a_failing_accept_pauses_before_the_next_try() {
        let t0 = tokio::time::Instant::now();
        let mut tries = 0;
        let got = retried(|| {
            tries += 1;
            let n = tries;
            async move { if n < 3 { Err(std::io::Error::other("too many open files")) } else { Ok(n) } }
        })
        .await;
        assert_eq!(got, 3);
        assert_eq!(t0.elapsed(), ACCEPT_RETRY * 2);
    }
}

/// The first event after rules.md changed, with the real parser, `Live`, `Hands`, `Notify` and `Monitor` and an app index
/// of two apps. Nothing here waits for the loop's tick, which would look the apps up before the event does.
#[cfg(test)]
mod reload_tests {
    use super::{follow, take_note};
    use robind::apps::{AppEntry, AppIndex};
    use robind::hands::Hands;
    use robind::look::Screen;
    use robind::monitor::{self, Monitor};
    use robind::notify::{self, Notify};
    use robind::rules::{self, Live, Me, Rules};
    use std::sync::Arc;

    const T0: f64 = 1_798_189_200_000.0;

    /// The daemon's rules, its apps and what it keeps, started on `first`.
    struct Daemon {
        file: std::path::PathBuf,
        live: Arc<Live<Rules>>,
        hands: Hands,
        seen: rules::Ignored,
        notify: Notify,
        monitor: Monitor,
        _home: tempfile::TempDir,
    }

    impl Daemon {
        fn start(first: &str) -> Daemon {
            let home = tempfile::tempdir().unwrap();
            let file = home.path().join("rules.md");
            std::fs::write(&file, first).unwrap();
            let live = rules::watch_rules(&file);
            let apps = AppIndex::from_entries(["zoom.us", "Slack", "Mail"].map(|n| AppEntry::new(format!("/Applications/{n}.app").into(), None)).into());
            let mut hands = Hands::new(apps);
            // As at the start of the daemon.
            hands.set_context(live.get(), Arc::new(Me::default()));
            let mut monitor = Monitor::new(false);
            monitor.set_on(T0, true);
            Daemon { file, seen: live.get().ignored(), live, hands, notify: Notify::started(T0), monitor, _home: home }
        }

        /// The file changed, and the poller replaced the rules. No event has come since.
        fn rewrite(&self, text: &str) {
            std::fs::write(&self.file, text).unwrap();
            assert!(self.live.poll_now());
        }

        /// What the loop does when an event wakes it: the rules are followed, then the event is handled with them.
        fn banner(&mut self, now: f64, app: &str) {
            let rules = self.live.get();
            follow(now, &rules, Arc::new(Me::default()), &mut self.hands, &mut self.seen, &mut self.notify, &mut self.monitor);
            let rules = self.live.get();
            take_note(&mut self.notify, &rules, now, app, vec![app.to_string()], ("Dana", "Join in 5"), &notify::Gate::default());
        }

        fn glance(&mut self, app: &str) {
            let rules = self.live.get();
            let s = Screen { id: "amb1".into(), front_app: Some(app.into()), window_title: Some("Call".into()), ..Default::default() };
            self.monitor.on_screen(T0, &s, &monitor::Gate { busy: false, card_up: false, quiet: false, rules: &rules, front: Some(app), talk: "" });
        }
    }

    #[test]
    fn the_first_banner_after_an_unrelated_line_changed_is_dropped_from_an_app_the_list_names_by_its_everyday_name() {
        let mut d = Daemon::start("## Ignore apps\n- Zoom\n");
        d.rewrite("## Ignore apps\n- Zoom\n\n## Never\n- pay\n");
        d.banner(T0 + 1000.0, "zoom.us");
        assert_eq!(d.notify.len(), 0, "kept a banner of an ignored app");
        // The same event keeps what is not ignored.
        d.banner(T0 + 2000.0, "Mail");
        let out = d.notify.ask(T0 + 2000.0, false);
        let notes = out.iter().find_map(|out| match out {
            notify::NOut::Decide { notes, .. } => Some(notes),
            _ => None,
        }).expect("an allowed banner reaches the summary");
        assert_eq!(notes.len(), 1);
        let note = &notes[0];
        assert!(note.app == "Mail" && note.title == "Dana" && note.body == "Join in 5", "the summary gets the original banner fields");
    }

    #[test]
    fn what_was_read_from_an_app_goes_with_the_first_event_after_the_list_names_it_by_its_everyday_name() {
        let mut d = Daemon::start("## Ignore apps\n- Slack\n");
        d.banner(T0 + 1000.0, "zoom.us");
        d.glance("zoom.us");
        assert_eq!((d.notify.len(), d.monitor.has_glance()), (1, true), "before the line");
        d.rewrite("## Ignore apps\n- Slack\n- Zoom\n");
        d.banner(T0 + 2000.0, "zoom.us");
        assert_eq!((d.notify.len(), d.monitor.has_glance()), (0, false), "kept what an ignored app showed");
    }
}
