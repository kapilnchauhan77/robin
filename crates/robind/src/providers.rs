//! Which model each role asks (docs/BRAINS.md, "Which model answers"), the rows of the model picker, the words that pick
//! one by voice, and what the user is told when a model fails. Codex and Claude, the two signed-in AIs.

use crate::brain::{find_claude, Step};
use crate::codex::{find_codex, DEFAULT_MODEL};
use crate::look;
use crate::settings::{split_model, Ai, AiStatus, Choice, Effort, Images, ModelState, ProviderCode, ProviderState, ProviderStatus, Role, Settings, Source, Val, Why, OWN_ADDRESS};

/// The three ways a provider talks (docs/BRAINS.md, "Providers").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wire {
    /// `/v1/messages`
    Anthropic,
    /// `/chat/completions`
    OpenAi,
    /// `/api/chat`
    Ollama,
}

/// How a provider wants its key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyHeader {
    XApiKey,
    Bearer,
    /// Both headers: an address of the user's own that speaks the Anthropic way.
    Both,
    /// None: a key of this provider is never sent.
    Never,
}

/// Whether a provider's models get pictures when `images` says `auto`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sees {
    Yes,
    No,
    /// By the name of the model, and no when the name says nothing.
    ByName,
}

/// One row of the table of providers besides the two signed-in AIs. The addresses, header names and default models are
/// the providers' own documents as Freefall's table has them (docs/PROVIDERS.md there). No row was run with a real key.
#[derive(Debug, Clone, Copy)]
pub struct Row {
    pub id: &'static str,
    pub name: &'static str,
    pub wire: Wire,
    /// The fixed address. For an id of [`OWN_ADDRESS`] it is the default, if there is one.
    pub base: Option<&'static str>,
    pub key: KeyHeader,
    /// The model of a pick that names none. Empty: the user names it.
    pub model: &'static str,
    pub sees: Sees,
    /// Tokens the models can hold. 0: not known, and [`CONTEXT_UNKNOWN`] counts.
    pub context: u32,
    /// Robin's makers ran it with a real key.
    pub tested: bool,
}

impl Row {
    /// The user sets the address.
    pub fn own_address(&self) -> bool {
        OWN_ADDRESS.contains(&self.id)
    }
}

/// What a model can hold while its provider's number is not in the table.
pub const CONTEXT_UNKNOWN: u32 = 16_000;
/// Ollama is asked for this much, and keeps the model for 30 minutes.
pub const OLLAMA_CONTEXT: u32 = 16_384;

#[expect(clippy::too_many_arguments, reason = "Provider rows list every field except tested, which defaults to false")]
const fn row(id: &'static str, name: &'static str, wire: Wire, base: Option<&'static str>, key: KeyHeader, model: &'static str, sees: Sees, context: u32) -> Row {
    Row { id, name, wire, base, key, model, sees, context, tested: false }
}

/// Every provider that runs over HTTP. Codex and Claude are the two signed-in AIs (`brain::Ai`): `anthropic` is the API
/// key of the first company and `claude` the plan, and the same holds for `openai` and `codex`.
pub const TABLE: [Row; 12] = [
    row("anthropic", "Anthropic", Wire::Anthropic, Some("https://api.anthropic.com"), KeyHeader::XApiKey, "claude-haiku-5-5", Sees::Yes, 0),
    row("minimax", "MiniMax", Wire::Anthropic, Some("https://api.minimax.io/anthropic"), KeyHeader::XApiKey, "DeepSeek-Flash", Sees::Yes, 0),
    row("deepseek", "DeepSeek", Wire::Anthropic, Some("https://api.deepseek.com/anthropic"), KeyHeader::XApiKey, "deepseek-flash", Sees::No, 0),
    row("kimi", "Kimi", Wire::Anthropic, Some("https://api.moonshot.ai/anthropic"), KeyHeader::Bearer, "kimi-k2.7-code-highspeed", Sees::Yes, 0),
    row("openrouter", "OpenRouter", Wire::Anthropic, Some("https://openrouter.ai/api"), KeyHeader::Bearer, "deepseek/deepseek-v4.1-flash", Sees::ByName, 0),
    row("openai", "OpenAI", Wire::OpenAi, Some("https://api.openai.com/v1"), KeyHeader::Bearer, "gpt-5.4-mini", Sees::Yes, 0),
    row("gemini", "Gemini", Wire::OpenAi, Some("https://generativelanguage.googleapis.com/v1beta/openai"), KeyHeader::Bearer, "gemini-3.8-flash", Sees::Yes, 0),
    row("groq", "Groq", Wire::OpenAi, Some("https://api.groq.com/openai/v1"), KeyHeader::Bearer, "openai/gpt-oss-120b", Sees::ByName, 0),
    row("ollama", "Ollama", Wire::Ollama, Some("http://localhost:11434"), KeyHeader::Never, "qwen3.6:27b-q4_K_M", Sees::ByName, OLLAMA_CONTEXT),
    row("lmstudio", "LM Studio", Wire::OpenAi, Some("http://localhost:1234/v1"), KeyHeader::Never, "", Sees::ByName, 0),
    row("custom", "Custom address", Wire::Anthropic, None, KeyHeader::Both, "", Sees::ByName, 0),
    row("custom-openai", "Custom address (OpenAI style)", Wire::OpenAi, None, KeyHeader::Bearer, "", Sees::ByName, 0),
];

/// OpenCode, the one provider that is no HTTP wire of this table: a private `opencode serve` that `opencode.rs` starts only
/// for a user who picked it (docs/BRAINS.md, "OpenCode"). It is not in [`TABLE`], so nothing that walks the table starts it
/// or asks it. `wire` and `key` are not used. The model is `<providerID>/<model>` or just `<model>` (provider `opencode`).
pub const OPENCODE: Row = Row { id: "opencode", name: "OpenCode", wire: Wire::Anthropic, base: None, key: KeyHeader::Never, model: "deepseek-v4.1-flash-free", sees: Sees::ByName, context: 0, tested: false };

/// The row of a provider id. None for `codex`, `claude` and what is not a provider.
pub fn table(id: &str) -> Option<&'static Row> {
    TABLE.iter().find(|r| r.id == id)
}

/// The row of a provider id, OpenCode included. For what only names a provider: the picker, a failure's card, the model's
/// default. Anything that talks HTTP uses [`table`].
pub fn row_of(id: &str) -> Option<&'static Row> {
    table(id).or((id == OPENCODE.id).then_some(&OPENCODE))
}

/// Whether the model of `row` gets pictures. A text-only model is refused for tasks and answers.
pub fn sees_images(row: &Row, setting: Images, model: &str) -> bool {
    match (setting, row.sees) {
        (Images::On, _) => true,
        (Images::Off, _) => false,
        (Images::Auto, Sees::Yes) => true,
        (Images::Auto, Sees::No) => false,
        (Images::Auto, Sees::ByName) => name_sees_images(model),
    }
}

/// A model whose name says it sees pictures.
pub fn name_sees_images(model: &str) -> bool {
    let m = model.to_lowercase();
    ["-vl", "vl:", "vl-", "vision", "llava", "gemma3", "gemma4", "pixtral", "minicpm-v", "multimodal", "gpt-4o", "gpt-4.1", "gpt-5", "gemini", "claude"].iter().any(|k| m.contains(k))
}

/// What robind knows of the two signed-in AIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct States {
    pub codex: AiStatus,
    pub claude: AiStatus,
}

impl States {
    /// Which of the two programs are on this Mac. That is all a chain depends on, so a sign-in costs no warm session.
    pub fn found() -> States {
        let of = |there: bool| if there { AiStatus::Ready } else { AiStatus::NotInstalled };
        States { codex: of(find_codex().is_some()), claude: of(find_claude().is_some()) }
    }

    fn of(&self, ai: Ai) -> AiStatus {
        match ai {
            Ai::Codex => self.codex,
            Ai::Claude => self.claude,
        }
    }
}

/// Which model of a task: the first one, or the one that takes over when it gets hard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tier {
    Fast,
    Strong,
}

/// The models `role` asks, first to last: the environment, then the pick in the file, then `brain` (never for tasks),
/// then Automatic. For tasks these are the ones a task starts with.
pub fn chain(role: Role, s: &Settings, ready: &States) -> Vec<Step> {
    steps(role, Tier::Fast, s, ready)
}

/// The models that take over when a task gets hard. A model the user picked stays.
pub fn strong(s: &Settings, ready: &States) -> Vec<Step> {
    steps(Role::Hands, Tier::Strong, s, ready)
}

/// The models of one request: the first ones, and those that take over when a task gets hard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Once {
    pub first: Vec<Step>,
    pub strong: Vec<Step>,
}

/// One signed-in AI on its usual models for `role`, for "Use Claude this time" (`Pool::once`): the user's click, so no
/// other AI is asked after it.
pub fn this_time(ai: Ai, role: Role, s: &Settings) -> Once {
    Once { first: vec![usual(ai, role, Tier::Fast, s)], strong: vec![usual(ai, role, Tier::Strong, s)] }
}

/// The model the user picked on a card (`provider/model`), alone.
pub fn picked(value: &str, s: &Settings) -> Option<Once> {
    let (provider, model) = split_model(value)?;
    let steps = vec![step(provider, model, s)];
    Some(Once { first: steps.clone(), strong: steps })
}

/// The models to offer when the one of `role` cannot be used: name and value. At most as many as a card has buttons.
pub fn instead(role: Role, s: &Settings, ready: &States, providers: &[ProviderState]) -> Vec<(String, String)> {
    const BUTTONS: usize = 4;
    let failed = pick(role, s).value.as_deref();
    let good = choices(s, ready, providers).into_iter().filter(|c| c.ready && c.roles.contains(&role) && c.value.as_deref() != failed);
    good.filter_map(|c| Some((c.name, c.value?))).take(BUTTONS).collect()
}

/// The models of every role with these settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chains {
    /// The two tiers of a task.
    pub hands: Vec<Step>,
    pub strong: Vec<Step>,
    pub answers: Vec<Step>,
    /// Lessons, ambient help, notifications and the monitor: the AI of the answers. Without a pick each asks for a Claude
    /// model of its own, and `effort` leaves them alone, because their time limits are short.
    pub background: Vec<Step>,
    pub drawing: Vec<Step>,
}

impl Chains {
    pub fn of(s: &Settings, ready: &States) -> Chains {
        let mut own = s.clone();
        own.named.look = None;
        own.effort.value = Effort::Auto;
        Chains {
            hands: chain(Role::Hands, s, ready),
            strong: strong(s, ready),
            answers: chain(Role::Answers, s, ready),
            background: chain(Role::Answers, &own, ready),
            drawing: chain(Role::Drawing, s, ready),
        }
    }

    /// Some role asks Codex: its app-server has to run.
    pub fn ask_codex(&self) -> bool {
        [&self.hands, &self.strong, &self.answers, &self.background, &self.drawing].into_iter().flatten().any(|s| s.backend == Ai::Codex.name())
    }
}

fn pick(role: Role, s: &Settings) -> &Val<Option<String>> {
    match role {
        Role::Hands => &s.model_hands,
        Role::Answers => &s.model_answers,
        Role::Drawing => &s.model_drawing,
    }
}

/// The name an environment variable gives the model of `ai` for this role.
fn named(ai: Ai, role: Role, tier: Tier, s: &Settings) -> Option<&String> {
    let n = &s.named;
    match (ai, role, tier) {
        (Ai::Codex, ..) => n.codex.as_ref(),
        (Ai::Claude, Role::Hands, Tier::Fast) => n.fast.as_ref(),
        (Ai::Claude, Role::Hands, Tier::Strong) => n.strong.as_ref(),
        (Ai::Claude, Role::Answers, _) => n.look.as_ref(),
        (Ai::Claude, Role::Drawing, _) => n.drawing.as_ref(),
    }
}

fn step(backend: &str, model: &str, s: &Settings) -> Step {
    let effort = match s.effort.value {
        // The caller's own: low, and medium for the strong model of a task.
        Effort::Auto => "",
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
    };
    Step::new(backend, model, effort)
}

/// The model `ai` runs for a role when the user picked none.
fn usual(ai: Ai, role: Role, tier: Tier, s: &Settings) -> Step {
    let default = match (ai, role, tier) {
        (Ai::Codex, ..) => DEFAULT_MODEL,
        (Ai::Claude, Role::Hands, Tier::Strong) => "sonnet",
        // Lessons, ambient help and the monitor each ask for a Claude model of their own.
        (Ai::Claude, Role::Answers, _) => "",
        (Ai::Claude, ..) => "haiku",
    };
    step(ai.name(), named(ai, role, tier, s).map_or(default, String::as_str), s)
}

fn steps(role: Role, tier: Tier, s: &Settings, ready: &States) -> Vec<Step> {
    let usual = |ai: Ai| usual(ai, role, tier, s);
    if let Some((provider, model)) = pick(role, s).value.as_deref().and_then(split_model) {
        let ai = ai_of(provider);
        let mut v = vec![match ai {
            Some(ai) => step(provider, named(ai, role, tier, s).map_or(model, String::as_str), s),
            None => step(provider, model, s),
        }];
        // Only to an AI the user signed in to, and never from an address or a Mac of the user's own.
        // OpenCode is no fallback of anything and nothing falls back from it: the user picked it alone.
        if s.model_fallback.value && !OWN_ADDRESS.contains(&provider) && provider != OPENCODE.id {
            let mut others = automatic(role, s, ready);
            others.extend([Ai::Codex, Ai::Claude].into_iter().filter(|a| !others.contains(a)).collect::<Vec<_>>());
            v.extend(others.into_iter().filter(|a| Some(*a) != ai).map(usual));
        }
        return v;
    }
    automatic(role, s, ready).into_iter().map(usual).collect()
}

fn ai_of(provider: &str) -> Option<Ai> {
    [Ai::Codex, Ai::Claude].into_iter().find(|a| a.name() == provider)
}

/// The AIs of a role without a pick, first to last.
fn automatic(role: Role, s: &Settings, ready: &States) -> Vec<Ai> {
    // Claude alone, where `brain` says so: nothing goes to Codex then unless a variable or a pick says it.
    let others = if s.brain.value == Ai::Claude { vec![Ai::Claude] } else { vec![Ai::Codex, Ai::Claude] };
    match (role, s.named.hands) {
        (Role::Hands, Some(Ai::Codex)) => vec![Ai::Codex, Ai::Claude],
        (Role::Hands, _) if s.brain.value == Ai::Codex && ready.claude != AiStatus::NotInstalled => vec![Ai::Claude, Ai::Codex],
        _ => others,
    }
}

/// A role's pick for the settings window. `active` is the model that runs: when the environment chose it, or its name
/// inside the picked AI, it is the value.
pub fn state(role: Role, s: &Settings, active: Option<String>) -> ModelState {
    let mut m = ModelState::new(pick(role, s), active);
    if m.value.as_deref().and_then(split_model).and_then(|(p, _)| ai_of(p)).is_some_and(|ai| named(ai, role, Tier::Fast, s).is_some()) {
        m.source = Source::Env;
    }
    if m.source == Source::Env {
        m.value = m.active.clone();
    }
    m
}

/// The row of a model of a provider. Ready when the provider is, and offered to the roles that can use it: a text-only model
/// only to drawing.
fn provider_row(row: &Row, state: Option<&ProviderState>, model: &str, s: &Settings) -> Choice {
    const ALL: [Role; 3] = [Role::Hands, Role::Answers, Role::Drawing];
    let images = s.providers.value.get(row.id).map(|p| p.images).unwrap_or_default();
    let why = match state.map(|p| p.state) {
        Some(ProviderStatus::Not(c)) => Some(c),
        Some(ProviderStatus::Ready) => None,
        None => Some(ProviderCode::NotApproved),
    };
    Choice {
        value: Some(format!("{}/{model}", row.id)),
        name: model.into(),
        note: if row.tested { String::new() } else { "Not tested yet by Robin\u{2019}s makers".into() },
        group: row.name.into(),
        ready: why.is_none(),
        why: why.map(Why::Provider),
        // OpenCode's pictures are an assumption of the contract it was written from: only when the user says `on`.
        roles: if (row.id == OPENCODE.id && images == Images::On) || (row.id != OPENCODE.id && sees_images(row, images, model)) { ALL.into() } else { vec![Role::Drawing] },
    }
}

/// The rows of the model picker. `providers`: what robind knows of each provider (empty until the Keychain was read).
pub fn choices(s: &Settings, ready: &States, providers: &[ProviderState]) -> Vec<Choice> {
    const ALL: [Role; 3] = [Role::Hands, Role::Answers, Role::Drawing];
    let row = |ai: Ai, model: &str, name: &str, note: &str, roles: &[Role]| {
        let state = ready.of(ai);
        Choice {
            value: Some(format!("{}/{model}", ai.name())),
            name: name.into(),
            note: note.into(),
            group: title(ai).into(),
            ready: state.usable(),
            why: (!state.usable()).then_some(Why::Ai(state)),
            roles: roles.into(),
        }
    };
    let codex = s.named.codex.as_deref().unwrap_or(DEFAULT_MODEL);
    let any = ready.codex.usable() || ready.claude.usable();
    let rest = if s.brain.value == Ai::Claude { "Claude" } else { "Codex" };
    let mut v = vec![
        Choice {
            value: None,
            name: "Automatic".into(),
            note: format!("Haiku, then Sonnet when a task gets hard. {rest} for the rest"),
            group: String::new(),
            ready: any,
            why: (!any).then_some(Why::Ai(ready.claude)),
            roles: ALL.into(),
        },
        row(Ai::Claude, "haiku", "Haiku", "Fastest", &ALL),
        row(Ai::Claude, "sonnet", "Sonnet", "Better at long tasks", &ALL),
        row(Ai::Claude, "opus", "Opus", "Best for hard tasks, slowest", &ALL[..2]),
        row(Ai::Codex, codex, "Codex", "Uses your ChatGPT account", &ALL),
    ];
    // The models of the providers the user set up, and any other that a role picks.
    let state = |id: &str| providers.iter().find(|p| p.id == id);
    for r in TABLE.iter().chain([&OPENCODE]) {
        let model = s.providers.value.get(r.id).and_then(|p| p.model.clone()).unwrap_or_else(|| r.model.to_string());
        let set_up = state(r.id).is_some_and(|p| p.approved);
        if set_up && !model.is_empty() {
            v.push(provider_row(r, state(r.id), &model, s));
        }
    }
    // A model the user wrote into the file: the picker shows what is picked.
    for role in ALL {
        let Some(picked) = pick(role, s).value.as_deref() else { continue };
        let Some((provider, model)) = split_model(picked) else { continue };
        let found = v.iter().position(|c| c.value.as_deref() == Some(picked));
        match (found, ai_of(provider), row_of(provider)) {
            (Some(i), ..) if !v[i].roles.contains(&role) => v[i].roles.push(role),
            (Some(_), ..) => {}
            (None, Some(ai), _) => v.push(row(ai, model, model, "", &[role])),
            (None, None, Some(r)) => {
                let mut c = provider_row(r, state(r.id), model, s);
                c.roles = vec![role];
                v.push(c);
            }
            _ => {}
        }
    }
    v
}

fn title(ai: Ai) -> &'static str {
    match ai {
        Ai::Codex => "Codex",
        Ai::Claude => "Claude",
    }
}

/// What a whole phrase about models asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spoken {
    /// "Use Sonnet", "use Haiku for tasks", "go back to automatic".
    Use {
        choice: Choice,
        /// None: the user named no role.
        role: Option<Role>,
        /// "This time": the next request only, and nothing is saved.
        once: bool,
    },
    /// "Which model are you using?"
    Which,
}

/// `words` when the whole of it is about models, else None: "use Sonnet to write a poem" is an ordinary request. The
/// caller looks at `choice.ready` and `choice.roles` before it uses one.
pub fn spoken(words: &str, choices: &[Choice]) -> Option<Spoken> {
    let clean: String = words.to_lowercase().chars().map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '/') { c } else { ' ' }).collect();
    let tokens: Vec<&str> = clean.split_whitespace().map(|w| w.trim_matches('.')).filter(|w| !w.is_empty()).collect();
    let mut t = tokens.as_slice();
    let starts = |t: &mut &[&str], p: &[&str]| {
        if !t.starts_with(p) {
            return false;
        }
        *t = &t[p.len()..];
        true
    };
    let ends = |t: &mut &[&str], p: &[&str]| {
        if !t.ends_with(p) {
            return false;
        }
        *t = &t[..t.len() - p.len()];
        true
    };
    for p in ["hey", "robin", "please"] {
        starts(&mut t, &[p]);
    }
    ends(&mut t, &["please"]);
    if matches!(t, ["which" | "what", "model", "are", "you", "using" | "on"]) {
        return Some(Spoken::Which);
    }
    let _ = [&["go", "back", "to"][..], &["switch", "back", "to"], &["switch", "to"], &["change", "to"], &["use"]]
        .iter().any(|p| starts(&mut t, p));
    let (mut once, mut role) = (false, None);
    // In either order: "use Sonnet for tasks this time".
    for _ in 0..2 {
        once |= [&["just", "this", "time"][..], &["this", "time"], &["just", "once"], &["once"]]
            .iter().any(|p| ends(&mut t, p));
        for (word, r) in [("tasks", Role::Hands), ("answers", Role::Answers), ("questions", Role::Answers), ("drawing", Role::Drawing), ("drawings", Role::Drawing)] {
            if role.is_none() && ends(&mut t, &["for", word]) {
                role = Some(r);
            }
        }
    }
    starts(&mut t, &["the"]);
    ends(&mut t, &["model"]);
    let name = t.join(" ");
    let value = match name.as_str() {
        "fast" | "fastest" => Some("claude/haiku"),
        "smart" | "smartest" | "best" => Some("claude/opus"),
        _ => None,
    };
    let is = |c: &&Choice| {
        let model = c.value.as_deref().and_then(split_model).map(|(_, m)| m.to_lowercase());
        value.map_or(c.name.to_lowercase() == name || model.as_ref() == Some(&name), |v| c.value.as_deref() == Some(v))
    };
    let choice = choices.iter().find(is)?.clone();
    Some(Spoken::Use { choice, role, once })
}

/// What a card says when a model failed, and its button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trouble {
    pub code: ProviderCode,
    pub say: String,
    pub offer: Offer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// "Use Claude this time": one request ([`this_time`]).
    Use(Ai),
    TryAgain,
    PickModel,
}

impl Offer {
    pub fn label(self) -> &'static str {
        match self {
            Offer::Use(Ai::Claude) => "Use Claude this time",
            Offer::Use(Ai::Codex) => "Use Codex this time",
            Offer::TryAgain => "Try again",
            Offer::PickModel => "Pick a model",
        }
    }
}

/// The error code of a turn (docs/BRAINS.md) as words. None for one that says nothing the user can act on, and for a
/// missing sign-in, which has its own card.
pub fn trouble(code: &str, ready: &States) -> Option<Trouble> {
    let fixed = |say: &str, code, offer| Some(Trouble { code, say: say.into(), offer });
    if code == "no_provider" {
        return fixed(look::ERR_NO_PROVIDER, ProviderCode::NoModel, Offer::PickModel);
    }
    let (name, what) = code.split_once('_')?;
    if let Some(row) = row_of(name) {
        return of_provider(row, what, ready);
    }
    let (ai, other) = match ai_of(name)? {
        Ai::Codex => (Ai::Codex, Ai::Claude),
        Ai::Claude => (Ai::Claude, Ai::Codex),
    };
    let instead = if ready.of(other).usable() { Offer::Use(other) } else { Offer::TryAgain };
    let n = title(ai);
    let (code, say, offer) = match what {
        "limit" => (ProviderCode::Limit, format!("{n} is at its limit."), instead),
        "busy" => (ProviderCode::Overloaded, format!("{n} is busy."), instead),
        "offline" => (ProviderCode::Offline, format!("I can\u{2019}t reach {n}."), Offer::TryAgain),
        "no_model" => return fixed(look::model_down(code)?, ProviderCode::NoModel, Offer::PickModel),
        "missing" => return fixed(look::model_down(code)?, ProviderCode::NotRunning, instead),
        _ => return None,
    };
    Some(Trouble { code, say, offer })
}

/// A failure of a provider. A missing key, a refused key and an address nobody allowed have no button here: they are
/// mended in Settings, and their card says so (`look::model_down`).
fn of_provider(row: &Row, what: &str, ready: &States) -> Option<Trouble> {
    let n = row.name;
    // The user's click may send this one request to the AI they signed in to.
    let instead = [Ai::Claude, Ai::Codex].into_iter().find(|a| ready.of(*a).usable()).map_or(Offer::TryAgain, Offer::Use);
    let (code, say, offer) = match what {
        "limit" => (ProviderCode::Limit, format!("{n} is at its limit."), instead),
        "busy" => (ProviderCode::Overloaded, format!("{n} is busy."), instead),
        "no_credit" => (ProviderCode::NoCredit, format!("Your {n} account has no credit left."), instead),
        "offline" => (ProviderCode::Offline, format!("I can\u{2019}t reach {n}."), Offer::TryAgain),
        "moved" => (ProviderCode::Offline, format!("{n} answered from another address. Robin does not follow that."), Offer::TryAgain),
        "not_running" | "down" => (ProviderCode::NotRunning, format!("{n} isn\u{2019}t running."), Offer::TryAgain),
        // OpenCode only: its private server could not be shown to be isolated and Robin's own, or it asked for a tool.
        "unverified" => (ProviderCode::NotRunning, format!("Robin could not start {n} in a way that keeps it contained, so it was not used."), Offer::TryAgain),
        "tool_refused" => (ProviderCode::NoModel, format!("{n} asked to use a tool. Robin does not allow that."), Offer::PickModel),
        "tls" => (ProviderCode::Tls, format!("Couldn\u{2019}t make a secure connection to {n}."), Offer::TryAgain),
        "no_model" => (ProviderCode::NoModel, format!("{n} doesn\u{2019}t know that model."), Offer::PickModel),
        "no_images" => (ProviderCode::NoImages, "This model can\u{2019}t see pictures.".into(), Offer::PickModel),
        "too_large" => (ProviderCode::TooLarge, "The screen was too big for this model.".into(), Offer::PickModel),
        _ => return None,
    };
    Some(Trouble { code, say, offer })
}

/// The code of a provider's failure (`gemini_no_key` has the kind `no_key`) as the app reads it.
pub fn code_of(kind: &str) -> Option<ProviderCode> {
    Some(match kind {
        "no_key" => ProviderCode::NoKey,
        "bad_key" => ProviderCode::BadKey,
        "not_approved" => ProviderCode::NotApproved,
        "no_credit" => ProviderCode::NoCredit,
        "limit" => ProviderCode::Limit,
        "busy" => ProviderCode::Overloaded,
        "offline" | "moved" => ProviderCode::Offline,
        // OpenCode: its program is not there, did not start, or could not be shown to be isolated and ours.
        "not_running" | "down" | "unverified" => ProviderCode::NotRunning,
        "no_model" => ProviderCode::NoModel,
        "no_images" => ProviderCode::NoImages,
        "tls" => ProviderCode::Tls,
        "too_large" => ProviderCode::TooLarge,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::parse;
    use serde_json::{json, Value};

    const READY: States = States { codex: AiStatus::Ready, claude: AiStatus::Ready };

    fn read(file: Value, env: &[(&str, &str)]) -> Settings {
        parse(&file.to_string(), &|k| env.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())).unwrap()
    }

    #[test]
    fn phrase_cost_spoken_preserves_prefix_and_suffix_order() {
        let choice = Choice {
            value: Some("claude/custom".into()),
            name: "ΝΕΟΣ 2".into(),
            note: String::new(),
            group: String::new(),
            ready: true,
            why: None,
            roles: vec![Role::Answers],
        };
        let rows = std::slice::from_ref(&choice);
        assert_eq!(
            spoken("Hey, Robin, please switch back to the ...ΝΕΟΣ\u{2003}2. model just this time for answers, please!", rows),
            Some(Spoken::Use { choice: choice.clone(), role: Some(Role::Answers), once: true })
        );
        assert_eq!(spoken("please Robin switch back to ΝΕΟΣ 2", rows), None);
        assert_eq!(spoken("ΝΕΟΣ 2", rows), Some(Spoken::Use { choice, role: None, once: false }));
        assert_eq!(spoken("what ...model are you on, please?", &[]), Some(Spoken::Which));
    }

    /// The chain as text: `claude/haiku codex/gpt-6.1-terra`.
    fn names(steps: Vec<Step>) -> String {
        steps.iter().map(|s| format!("{}/{}{}", s.backend, s.model, if s.effort.is_empty() { String::new() } else { format!("@{}", s.effort) })).collect::<Vec<_>>().join(" ")
    }

    fn all(s: &Settings, ready: &States) -> [String; 4] {
        [names(chain(Role::Hands, s, ready)), names(strong(s, ready)), names(chain(Role::Answers, s, ready)), names(chain(Role::Drawing, s, ready))]
    }

    /// The table "Which model answers" of docs/BRAINS.md, row by row: tasks, their strong model, answers, drawing.
    #[test]
    fn the_first_setting_that_is_set_names_the_model_of_each_role() {
        let picks = json!({"model_hands": "claude/opus", "model_answers": "claude/sonnet", "model_drawing": "claude/haiku", "brain": "codex"});
        let mut claude_picks = picks.clone();
        claude_picks["model_answers"] = json!("codex/sol");
        claude_picks["model_drawing"] = json!("codex/sol");
        let terra = |s: &str| s.replace("terra", "gpt-6.1-terra");
        for (why, file, env, want) in [
            // 1: the environment, over every key of the file
            ("tasks on Codex", picks.clone(), vec![("ROBIN_HANDS_BRAIN", "codex")], ["codex/terra claude/haiku", "codex/terra claude/sonnet", "claude/sonnet", "claude/haiku"]),
            ("tasks on Claude, both tiers named", picks.clone(), vec![("ROBIN_HANDS_BRAIN", "claude"), ("ROBIN_HANDS_FAST", "f"), ("ROBIN_HANDS_STRONG", "s")], ["claude/f codex/terra", "claude/s codex/terra", "claude/sonnet", "claude/haiku"]),
            ("the rest on Codex", picks.clone(), vec![("ROBIN_BRAIN", "codex"), ("ROBIN_CODEX_MODEL", "sol")], ["claude/opus", "claude/opus", "codex/sol claude/", "codex/sol claude/haiku"]),
            ("the rest on Claude", claude_picks, vec![("ROBIN_BRAIN", "claude"), ("ROBIN_LOOK_MODEL", "l")], ["claude/opus", "claude/opus", "claude/l", "claude/haiku"]),
            // 2: the pick, alone
            ("picks", picks.clone(), vec![], ["claude/opus", "claude/opus", "claude/sonnet", "claude/haiku"]),
            ("picks on Codex", json!({"model_hands": "codex/a", "model_answers": "codex/b", "model_drawing": "codex/c", "brain": "claude"}), vec![], ["codex/a", "codex/a", "codex/b", "codex/c"]),
            // 3: a file with only `brain` moves answers and drawing, never tasks
            ("only brain claude", json!({"brain": "claude"}), vec![], ["claude/haiku", "claude/sonnet", "claude/", "claude/haiku"]),
            ("only brain codex", json!({"brain": "codex"}), vec![], ["claude/haiku codex/terra", "claude/sonnet codex/terra", "codex/terra claude/", "codex/terra claude/haiku"]),
            // 4: Automatic
            ("nothing", json!({}), vec![], ["claude/haiku codex/terra", "claude/sonnet codex/terra", "codex/terra claude/", "codex/terra claude/haiku"]),
            // A variable that names only a model changes the name inside the chosen AI and nothing else.
            ("names only", json!({}), vec![("ROBIN_HANDS_FAST", "f"), ("ROBIN_LOOK_MODEL", "l"), ("ROBIN_CODEX_MODEL", "sol")], ["claude/f codex/sol", "claude/sonnet codex/sol", "codex/sol claude/l", "codex/sol claude/haiku"]),
            ("names only, over a pick", json!({"model_hands": "claude/opus", "model_answers": "codex/b"}), vec![("ROBIN_HANDS_FAST", "f"), ("ROBIN_LOOK_MODEL", "l")], ["claude/f", "claude/opus", "codex/b", "codex/terra claude/haiku"]),
            ("blank variables", json!({}), vec![("ROBIN_HANDS_BRAIN", " "), ("ROBIN_BRAIN", ""), ("ROBIN_CODEX_MODEL", "")], ["claude/haiku codex/terra", "claude/sonnet codex/terra", "codex/terra claude/", "codex/terra claude/haiku"]),
        ] {
            assert_eq!(all(&read(file, &env), &READY), want.map(terra), "{why}");
        }
    }

    #[test]
    fn a_pick_is_left_for_another_signed_in_ai_only_when_the_user_allowed_it() {
        let s = |pick: &str, on: bool| read(json!({"model_hands": pick, "model_answers": pick, "model_fallback": on}), &[]);
        let hands = |s: &Settings| names(chain(Role::Hands, s, &READY));
        assert_eq!(hands(&s("claude/opus", false)), "claude/opus");
        assert_eq!(hands(&s("claude/opus", true)), "claude/opus codex/gpt-6.1-terra");
        assert_eq!(hands(&s("codex/sol", true)), "codex/sol claude/haiku");
        assert_eq!(names(chain(Role::Answers, &s("gemini/x", true), &READY)), "gemini/x codex/gpt-6.1-terra claude/");
        for own in ["ollama/x", "lmstudio/x", "custom/x", "custom-openai/x"] {
            assert_eq!(hands(&s(own, true)), own, "the screen stays where the user sent it");
        }
    }

    #[test]
    fn without_claude_code_tasks_ask_codex_first_and_a_sign_in_changes_no_chain() {
        let s = read(json!({}), &[]);
        let gone = States { claude: AiStatus::NotInstalled, ..READY };
        assert_eq!(names(chain(Role::Hands, &s, &gone)), "codex/gpt-6.1-terra claude/haiku");
        for state in [AiStatus::Checking, AiStatus::SignedOut, AiStatus::Limit, AiStatus::Offline] {
            assert_eq!(all(&s, &States { codex: state, claude: state }), all(&s, &READY), "a warm session stays: {state:?}");
        }
    }

    #[test]
    fn hands_ask_claude_first_once_it_is_installed() {
        let s = read(json!({}), &[]);
        let order = |claude: AiStatus| Chains::of(&s, &States { claude, ..READY }).hands.iter().map(|s| s.backend.clone()).collect::<Vec<_>>();
        assert_eq!(order(AiStatus::NotInstalled), ["codex", "claude"]);
        assert_eq!(order(AiStatus::Ready), ["claude", "codex"]);
    }

    #[test]
    fn an_effort_the_user_set_goes_to_every_role_and_auto_leaves_it_to_the_tier() {
        let s = read(json!({"effort": "high", "model_answers": "claude/opus"}), &[]);
        assert_eq!(all(&s, &READY), ["claude/haiku@high codex/gpt-6.1-terra@high", "claude/sonnet@high codex/gpt-6.1-terra@high", "claude/opus@high", "codex/gpt-6.1-terra@high claude/haiku@high"]);
    }

    /// Their own time limits are short, and `ROBIN_LOOK_MODEL` names the model for questions only.
    #[test]
    fn background_work_follows_the_ai_and_the_pick_but_no_effort() {
        let of = |file: Value| names(Chains::of(&read(file, &[("ROBIN_LOOK_MODEL", "l")]), &READY).background);
        assert_eq!(of(json!({"effort": "high"})), "codex/gpt-6.1-terra claude/");
        assert_eq!(of(json!({"effort": "high", "model_answers": "claude/sonnet"})), "claude/sonnet");
    }

    #[test]
    fn the_codex_app_server_runs_only_while_a_role_asks_it() {
        let asks = |file: Value| Chains::of(&read(file, &[]), &READY).ask_codex();
        assert!(asks(json!({})));
        assert!(!asks(json!({"brain": "claude"})));
        assert!(!asks(json!({"model_hands": "claude/haiku", "model_answers": "claude/sonnet", "model_drawing": "claude/haiku"})));
        for role in ["model_hands", "model_answers", "model_drawing"] {
            assert!(asks(json!({"brain": "claude", role: "codex/sol"})), "{role}");
        }
    }

    #[test]
    fn use_claude_this_time_asks_claude_and_nobody_after_it() {
        let s = read(json!({"model_hands": "codex/sol", "model_fallback": true}), &[]);
        let once = this_time(Ai::Claude, Role::Hands, &s);
        assert_eq!((names(once.first), names(once.strong)), ("claude/haiku".into(), "claude/sonnet".into()));
    }

    #[test]
    fn a_card_offers_only_other_models_that_are_ready_for_the_role() {
        let s = read(json!({"model_answers": "claude/opus", "model_drawing": "codex/sol", "model_fallback": true}), &[]);
        let of = |role, ready: &States| instead(role, &s, ready, &[]).into_iter().map(|m| m.1).collect::<Vec<_>>().join(" ");
        assert_eq!(of(Role::Answers, &READY), "claude/haiku claude/sonnet codex/gpt-6.1-terra");
        assert_eq!(of(Role::Drawing, &READY), "claude/haiku claude/sonnet codex/gpt-6.1-terra");
        assert_eq!(of(Role::Answers, &States { claude: AiStatus::SignedOut, ..READY }), "codex/gpt-6.1-terra");
        let once = picked("claude/sonnet", &s).unwrap();
        assert_eq!((names(once.first), names(once.strong)), ("claude/sonnet".into(), "claude/sonnet".into()), "and nobody after it");
    }

    #[test]
    fn a_model_from_the_environment_is_shown_as_the_value() {
        let s = read(json!({"model_hands": "claude/opus"}), &[("ROBIN_HANDS_BRAIN", "codex")]);
        let running = Some("codex/gpt-6.1-terra".to_string());
        let hands = state(Role::Hands, &s, running.clone());
        assert_eq!((hands.value, hands.source, hands.active), (running.clone(), Source::Env, running.clone()));
        let answers = state(Role::Answers, &s, running);
        assert_eq!((answers.value, answers.source), (None, Source::Default), "Automatic");
    }

    /// Otherwise the window says that Opus is picked while Haiku does the tasks.
    #[test]
    fn a_name_from_the_environment_that_replaced_a_pick_is_shown_as_set_there() {
        let env = [("ROBIN_HANDS_FAST", "haiku"), ("ROBIN_LOOK_MODEL", "l"), ("ROBIN_DIAGRAM_MODEL", "d"), ("ROBIN_CODEX_MODEL", "sol")];
        for (role, key, pick, runs) in [
            (Role::Hands, "model_hands", "claude/opus", "claude/haiku"),
            (Role::Answers, "model_answers", "claude/opus", "claude/l"),
            (Role::Drawing, "model_drawing", "claude/opus", "claude/d"),
            (Role::Answers, "model_answers", "codex/b", "codex/sol"),
        ] {
            let told = |env: &[(&str, &str)]| {
                let s = read(json!({key: pick}), env);
                let m = state(role, &s, Some(names(chain(role, &s, &READY))));
                (m.value.unwrap_or_default(), m.source, m.active.unwrap_or_default())
            };
            assert_eq!(told(&env), (runs.into(), Source::Env, runs.into()), "{key} {pick}");
            assert_eq!(told(&[]), (pick.into(), Source::File, pick.into()), "{key} {pick} without it");
        }
    }

    #[test]
    fn the_picker_says_which_models_are_ready_and_why_one_is_not() {
        let signed_out = States { claude: AiStatus::SignedOut, ..READY };
        let v = serde_json::to_value(choices(&read(json!({"model_drawing": "claude/opus", "model_hands": "claude/x-1"}), &[]), &signed_out, &[])).unwrap();
        let row = |name: &str| v.as_array().unwrap().iter().find(|c| c["name"] == name).unwrap_or_else(|| panic!("no {name}")).clone();
        assert_eq!((&row("Automatic")["value"], &row("Automatic")["ready"]), (&json!(null), &json!(true)));
        assert_eq!((&row("Haiku")["value"], &row("Haiku")["ready"], &row("Haiku")["why"]), (&json!("claude/haiku"), &json!(false), &json!("signed_out")));
        assert_eq!((&row("Codex")["value"], &row("Codex")["ready"], &row("Codex")["why"]), (&json!("codex/gpt-6.1-terra"), &json!(true), &json!(null)));
        assert_eq!(row("Opus")["roles"], json!(["hands", "answers", "drawing"]), "a pick from the file is on the list of its role");
        assert_eq!((&row("x-1")["value"], &row("x-1")["roles"]), (&json!("claude/x-1"), &json!(["hands"])));
    }

    #[test]
    fn a_whole_phrase_picks_a_model_and_a_longer_request_does_not() {
        let rows = choices(&read(json!({}), &[]), &READY, &[]);
        let ask = |w: &str| match spoken(w, &rows) {
            Some(Spoken::Use { choice, role, once }) => format!("{} {role:?} {once}", choice.value.unwrap_or("auto".into())),
            Some(Spoken::Which) => "which".into(),
            None => "no".into(),
        };
        for (words, want) in [
            ("Robin, use Sonnet.", "claude/sonnet None false"),
            ("use Haiku for tasks", "claude/haiku Some(Hands) false"),
            ("Use the smart model", "claude/opus None false"),
            ("the fast model", "claude/haiku None false"),
            ("use Sonnet this time", "claude/sonnet None true"),
            ("use sonnet for questions this time, please", "claude/sonnet Some(Answers) true"),
            ("go back to automatic", "auto None false"),
            ("switch to codex for drawings", "codex/gpt-6.1-terra Some(Drawing) false"),
            ("use gpt-6.1-terra", "codex/gpt-6.1-terra None false"),
            ("which model are you using?", "which"),
            ("use Opus for drawing", "claude/opus Some(Drawing) false"),
            ("use Sonnet to write a poem", "no"),
            ("use the calculator", "no"),
            ("use", "no"),
            ("", "no"),
        ] {
            assert_eq!(ask(words), want, "{words}");
        }
    }

    #[test]
    fn a_failed_model_is_told_with_the_one_button_that_helps() {
        let told = |code: &str, ready: &States| trouble(code, ready).map(|t| (t.say, t.offer.label()));
        let is = |say: &str, button| Some((say.to_string(), button));
        assert_eq!(told("codex_limit", &READY), is("Codex is at its limit.", "Use Claude this time"));
        assert_eq!(told("claude_busy", &READY), is("Claude is busy.", "Use Codex this time"));
        assert_eq!(told("claude_offline", &READY), is("I can\u{2019}t reach Claude.", "Try again"));
        assert_eq!(told("codex_no_model", &READY), is("Codex doesn\u{2019}t know that model.", "Pick a model"));
        assert_eq!(told("codex_missing", &READY), is("Codex isn\u{2019}t installed.", "Use Claude this time"));
        assert_eq!(told("no_provider", &READY), is("Robin can\u{2019}t use that model.", "Pick a model"));
        let gone = States { claude: AiStatus::NotInstalled, ..READY };
        assert_eq!(told("codex_limit", &gone), is("Codex is at its limit.", "Try again"), "no button that cannot work");
        for own_card in ["codex_signed_out", "no_claude", "model", "model_timeout"] {
            assert_eq!(told(own_card, &READY), None, "{own_card}");
        }
    }

    fn provider_at(id: &str, approved: bool) -> ProviderState {
        ProviderState { id: id.into(), state: ProviderStatus::Ready, has_key: false, origin: Some("http://127.0.0.1:11434".into()), approved, place: Some(crate::settings::Where::ThisMac), tested: false }
    }

    #[test]
    fn every_provider_has_one_row_a_known_wire_and_is_untested() {
        let ids: Vec<&str> = TABLE.iter().map(|r| r.id).collect();
        let mut once = ids.clone();
        once.sort();
        once.dedup();
        assert_eq!(once.len(), TABLE.len(), "an id twice: {ids:?}");
        for r in &TABLE {
            assert!(table(r.id).is_some_and(|t| t.id == r.id));
            assert!(!r.tested, "{} was never run with a real key", r.id);
            assert!(r.base.is_none_or(|b| b.starts_with("https://") || crate::settings::OWN_ADDRESS.contains(&r.id)), "{} sends over plain http", r.id);
        }
        assert!(table("claude").is_none() && table("codex").is_none(), "the signed-in AIs are not keyed providers");
        for own in crate::settings::OWN_ADDRESS {
            assert!(table(own).is_some(), "{own} has no row");
        }
    }

    #[test]
    fn a_provider_is_on_the_picker_only_after_the_user_allowed_its_address_or_a_role_names_it() {
        let none = read(json!({}), &[]);
        let has = |v: &[Choice], value: &str| v.iter().any(|c| c.value.as_deref() == Some(value));
        assert!(!has(&choices(&none, &READY, &[]), "ollama/qwen3.6:27b-q4_K_M"));
        assert!(!has(&choices(&none, &READY, &[provider_at("ollama", false)]), "ollama/qwen3.6:27b-q4_K_M"), "an address nobody allowed");
        assert!(has(&choices(&none, &READY, &[provider_at("ollama", true)]), "ollama/qwen3.6:27b-q4_K_M"));
        let named = read(json!({"model_answers": "gemini/gemini-3.8-flash"}), &[]);
        let v = choices(&named, &READY, &[]);
        assert_eq!(v.iter().filter(|c| c.value.as_deref() == Some("gemini/gemini-3.8-flash")).map(|c| (c.ready, c.roles.clone())).collect::<Vec<_>>(), [(false, vec![Role::Answers])], "shown, with the reason it cannot run yet");
    }

    #[test]
    fn a_provider_failure_says_who_and_offers_only_what_is_safe() {
        let t = |code: &str| trouble(code, &READY).map(|t| (t.code, t.offer));
        assert_eq!(t("gemini_limit"), Some((ProviderCode::Limit, Offer::Use(Ai::Claude))));
        assert_eq!(t("ollama_not_running"), Some((ProviderCode::NotRunning, Offer::TryAgain)));
        assert_eq!(t("custom_moved"), Some((ProviderCode::Offline, Offer::TryAgain)));
        assert_eq!(t("openai_no_images"), Some((ProviderCode::NoImages, Offer::PickModel)));
        for mended_in_settings in ["openai_no_key", "openai_bad_key", "ollama_not_approved", "openai_nonsense"] {
            assert_eq!(t(mended_in_settings), None, "{mended_in_settings} has no button here");
        }
        let said = trouble("deepseek_no_credit", &READY).unwrap().say;
        assert_eq!(said, "Your DeepSeek account has no credit left.");
        assert_eq!(trouble("gemini_limit", &States { codex: AiStatus::SignedOut, claude: AiStatus::SignedOut }).map(|t| t.offer), Some(Offer::TryAgain), "no AI to offer");
    }

    #[test]
    fn pictures_follow_the_setting_then_the_row_then_the_model_name() {
        let r = |id| table(id).unwrap();
        assert!(sees_images(r("anthropic"), Images::Auto, "x"));
        assert!(!sees_images(r("deepseek"), Images::Auto, "x"));
        assert!(sees_images(r("deepseek"), Images::On, "x"));
        assert!(!sees_images(r("anthropic"), Images::Off, "claude-haiku-5-5"));
        assert!(sees_images(r("ollama"), Images::Auto, "qwen3-vl:8b"));
        assert!(!sees_images(r("ollama"), Images::Auto, "llama3.3"));
    }

    #[test]
    fn opencode_is_nobodys_fallback_and_nothing_falls_back_from_it() {
        let on = read(json!({"model_hands": "opencode/m", "model_answers": "opencode/acme/m", "model_drawing": "claude/haiku", "model_fallback": true}), &[]);
        assert_eq!(names(chain(Role::Hands, &on, &READY)), "opencode/m", "the pick stays alone");
        assert_eq!(names(chain(Role::Answers, &on, &READY)), "opencode/acme/m");
        // A pick of Claude that may fall back goes to Codex and never to OpenCode. Automatic never names it.
        assert_eq!(names(chain(Role::Drawing, &on, &READY)), "claude/haiku codex/gpt-6.1-terra");
        for chains in [all(&read(json!({"model_fallback": true}), &[]), &READY), all(&read(json!({"brain": "claude"}), &[]), &READY)] {
            assert!(chains.iter().all(|c| !c.contains("opencode")), "{chains:?}");
        }
    }

    #[test]
    fn the_row_of_opencode_is_untested_for_drawing_only_and_ready_only_when_it_may_run() {
        let state = |s: ProviderStatus, approved: bool| ProviderState { id: "opencode".into(), state: s, has_key: false, origin: None, approved, place: Some(crate::settings::Where::Internet), tested: false };
        let row = |s: &Settings, p: &[ProviderState]| choices(s, &READY, p).into_iter().find(|c| c.group == "OpenCode");
        let plain = read(json!({}), &[]);
        assert!(row(&plain, &[]).is_none(), "nothing before the user allowed it");
        assert!(row(&plain, &[state(ProviderStatus::Not(ProviderCode::NotApproved), false)]).is_none());
        let ready = row(&plain, &[state(ProviderStatus::Ready, true)]).unwrap();
        assert_eq!((ready.value.as_deref(), ready.ready, ready.roles.clone()), (Some("opencode/deepseek-v4.1-flash-free"), true, vec![Role::Drawing]));
        assert!(ready.note.contains("Not tested"), "{}", ready.note);
        let missing = row(&plain, &[state(ProviderStatus::Not(ProviderCode::NotRunning), true)]).unwrap();
        assert_eq!((missing.ready, missing.why), (false, Some(Why::Provider(ProviderCode::NotRunning))));
        // Pictures only on the user's word, and the model the user named.
        let on = read(json!({"providers": {"opencode": {"model": "acme/m", "images": "on"}}}), &[]);
        let c = row(&on, &[state(ProviderStatus::Ready, true)]).unwrap();
        assert_eq!((c.value.as_deref(), c.roles.len()), (Some("opencode/acme/m"), 3));
        let gemini_name = read(json!({"providers": {"opencode": {"model": "gemini-x"}}}), &[]);
        assert_eq!(row(&gemini_name, &[state(ProviderStatus::Ready, true)]).unwrap().roles, [Role::Drawing], "a name that says it sees is not enough for this one");
    }

    #[test]
    fn a_failure_of_opencode_says_what_the_user_can_do() {
        for (code, say_has, offer) in [
            ("opencode_not_running", "isn\u{2019}t running", Offer::TryAgain),
            ("opencode_down", "isn\u{2019}t running", Offer::TryAgain),
            ("opencode_unverified", "contained", Offer::TryAgain),
            ("opencode_tool_refused", "tool", Offer::PickModel),
            ("opencode_no_model", "know that model", Offer::PickModel),
        ] {
            let t = trouble(code, &READY).unwrap_or_else(|| panic!("{code}"));
            assert!(t.say.contains(say_has) && t.say.contains("OpenCode"), "{code}: {}", t.say);
            assert_eq!(t.offer, offer, "{code}");
        }
        // Consent is mended in Settings: no button here.
        assert!(trouble("opencode_not_approved", &READY).is_none());
    }
}
