# Robin: architecture

Robin is an always-on desktop agent. It runs quietly in the background, watches what you do, answers when you address it, and does work on your computer and in your connected services. It does what it is told, and it also offers help on its own when it sees a reason to.

The benchmark is OpenAI's Skydive. Robin should match it on speed and on screen work. It should go further on proactive help, on connected services, and on choice of model.

## 1. What Robin must do

| # | Capability | Target |
|---|---|---|
| C1 | Hear you at any time, tell whether you are talking to Robin, and start acting before you finish the sentence | Simple commands start within 300 ms of speech end |
| C2 | See the screen continuously, not one screenshot per step | Fresh view within 100 ms of any change |
| C3 | Act on any app: accessibility actions first, then keys, then pointer | One UI action, including the check, under 1 s |
| C4 | Build whole things in one step where an app allows it (a diagram pasted into Excalidraw, a doc through its API) | A 10-box diagram in under 10 s |
| C5 | Draw on top of the screen to point things out | Ink appears within 100 ms |
| C6 | Notice events and offer help unprompted: a meeting starting, a failing build, a long email thread, a form you keep filling | Suggestions are rare, relevant, and dismissible with one key |
| C7 | Reach your services: mail, calendar, chat, code hosts, docs, through MCP connectors and your subscriptions | No API keys required where a subscription CLI exists |
| C8 | Remember preferences, people and ongoing work across days | Recall a fact from last week in one turn |
| C9 | Stop the moment you take over, and resume on "go on" | Pause within 150 ms of your input |
| C10 | Never take a consequential action without your OK | All sends, payments and deletes go through approval |

## 2. Where the time goes today (lessons from the Node prototype)

The Node prototype was slow because of how it was designed, more than because of Node. The measurements:

- Model round trips cost 2 to 4 s each, and a task took one round trip per step.
- Each step took a fresh screenshot and accessibility read before the model call.
- Subscription CLIs add start-up time to every call. A warm process pool reduced this but did not remove it.
- The model drew one shape per step. Excalidraw took 30 to 140 s for a single shape.

A Rust core lowers idle CPU and memory and gives predictable latency on the event path. Most of the speed, though, comes from three design choices:

1. **Streaming everything.** Audio, screen and the model's output are all streams. Robin acts on partial results.
2. **Fast local paths.** A small on-device model handles wake detection, intent and common commands with no network call.
3. **Whole-artifact actions.** Where an app has a better channel than the pointer (clipboard formats, URLs, APIs, MCP), Robin uses it.

## 3. Shape of the system

```
          ┌──────────────────────── Shell (Swift, macOS) ─────────────────────────┐
          │ menu bar · overlay/ink · approvals · settings · automation builder    │
          └───────────────▲───────────────────────────────────────▲──────────────┘
                          │ local IPC (Unix socket, protobuf)     │
┌─────────────────────────┴──────────── robind (Rust, tokio) ─────┴──────────────┐
│                                                                                │
│  Senses ──► Event bus ──► Attention ──► Planner ──► Executor ──► Verifier      │
│   screen      (typed     (is this      (tiered     (skills,     (screen diff, │
│   audio        events,    for me?      models)      AX, keys,    AX check)    │
│   activity     ring       proactive?)               pointer,                  │
│   services     buffer)                              MCP)                      │
│                    │                                                          │
│                    └──► Memory (SQLite + vectors, timeline, preferences)       │
│                                                                                │
│  Safety: risk policy · approvals · audit log · kill switch                    │
└────────────────────────────────────────────────────────────────────────────────┘
          ▲                         ▲                            ▲
   native sensors           model providers                connectors
   (Swift helper:           (APIs, subscription CLIs,      (MCP servers, plugins
   ScreenCaptureKit,        realtime voice, local          in WASM)
   AX, CoreAudio)           models)
```

### 3.1 Processes and languages

| Part | Language | Why |
|---|---|---|
| `robind` core daemon | Rust (tokio) | Always on, low idle cost, safe concurrency, one binary |
| macOS sensors and actuators | Swift, as a small helper or a static library over C ABI | ScreenCaptureKit, Accessibility, CoreAudio and CGEvent are Apple APIs. Swift is the shortest path |
| Shell UI | SwiftUI | Native overlay, menu bar, approval sheets |
| On-device speech and models | C/C++ libraries (whisper.cpp or Parakeet through sherpa-onnx, llama.cpp or MLX) linked from Rust | Already fast and maintained |
| Plugins | WASM (wasmtime) | Sandboxed third-party skills |
| Windows and Linux later | Same Rust core, a new sensor helper per OS | Only the helper and shell change |

C++ is used only through existing libraries. Writing Robin's own logic in C++ adds risk without a speed gain over Rust.

### 3.2 Senses

- **Screen.** A ScreenCaptureKit stream at a low frame rate, raised to 10 fps while a task runs. Frames are diffed. Only changed regions and the accessibility tree changes go upstream. The model sees a keyframe plus deltas, not a new screenshot per step.
- **Audio.** Always-on capture, voice activity detection, and streaming speech-to-text on the device. Partial transcripts flow onto the bus every 200 ms.
- **Activity.** Front app, window titles, focused element, clipboard (opt-in), file changes in chosen folders, notifications, calendar.
- **Services.** Webhooks and polling from connectors: new mail, PR review requested, build failed, message mentioning you.

Every sense writes typed events onto the bus. Each kind of event has a retention limit and a privacy class.

### 3.3 Attention: "is this for me?"

A small local model scores each utterance and each event:

- **Addressed:** you said Robin's name, pressed the hotkey, or continued a conversation within 8 s.
- **Implied:** you are talking about the work on screen while Robin is drawing or acting for you. This is how Skydive draws along while two people talk.
- **Proactive:** an event matches a trigger and Robin's confidence passes your threshold.
- **Ignore:** everything else. Nothing leaves the device.

### 3.4 Planner: three tiers of models

| Tier | Model (examples) | Used for | Budget |
|---|---|---|---|
| T0 local | small on-device model | wake, intent, slot filling, known commands ("open", "search", "pause") | under 100 ms |
| T1 fast | Haiku 5.5, GPT-6 Luna, Gemini Flash | one-step actions, short answers | under 1.5 s to first action |
| T2 strong | Sonnet 5.5 or Opus 5.5, GPT-6.3 Astra | planning, hard screens, writing | streams actions as it thinks |

Providers sit behind one `Brain` trait: Anthropic API, OpenAI API (including realtime voice), Gemini, local models, and subscription CLIs (Claude Code, Codex, Gemini CLI, OpenCode) through warm process pools. When a provider reports a usage limit, Robin reads the reset time and skips that provider until then.

The planner returns a stream of actions, not one reply per step. The executor runs each action as soon as it arrives, and the verifier feeds the result back while the model is still writing.

### 3.5 Executor and skills

The executor picks the most reliable channel available:

1. **Skill:** an app-specific recipe. Examples: Excalidraw (paste a whole diagram as clipboard JSON), browsers (Chrome DevTools Protocol for tabs and the DOM), Mail, Calendar, Finder, Terminal, Figma.
2. **Connector:** an MCP tool or a subscription CLI for a service (send mail, create an issue).
3. **Accessibility:** press, set value, focus. This runs without moving your pointer.
4. **Keys:** shortcuts and typing.
5. **Pointer:** click and drag at screen coordinates, verified by a hit-test first.

Skills are plugins with a manifest (which apps and sites they cover, their actions, their risk levels). First-party skills are Rust. Third-party skills are WASM.

### 3.6 Proactive engine

Triggers come in two kinds:

- **Rules** you set, or build in the automation builder: "When a meeting starts, open the notes doc and mute Slack."
- **Learned** patterns: Robin notices that you do the same thing after the same event three times and offers to take it over.

A suggestion appears as a small card by the notch. Enter accepts it, Esc dismisses it, and a dismissal lowers that trigger's score. Robin never acts on a proactive suggestion that needs approval without asking.

### 3.7 Automation builder (drag and drop)

A canvas where you drag a trigger (event, time, voice phrase), conditions, and actions (skills, connectors, "ask Robin"), then connect them. Saved as a small JSON graph that the proactive engine runs. Robin can also draft a graph from a sentence ("every Friday at 5, summarise my PRs into Slack"), and you edit it.

### 3.8 Memory

- **Timeline:** a rolling log of activity events (titles, apps, files), kept 7 days by default.
- **Facts:** people, preferences, projects. Robin writes them when you state them, and you can review and delete each one.
- **Embeddings** for recall, computed on the device.

All of it lives in SQLite in `~/Library/Application Support/Robin`, encrypted with a key held in the Keychain.

### 3.9 Safety

- A risk policy for each action kind (read, write, send, pay, delete). The policy is enforced by the executor, not by the model's prompt.
- Approval sheets show exactly what will happen ("Send this email to Dana").
- Any input from you pauses the current task. Esc twice stops it.
- An append-only audit log of every action Robin took.
- Robin's own overlay windows are excluded from screen capture.

### 3.10 Networks: devices and services

- **Services** through MCP connectors and subscription CLIs (section 3.4).
- **Devices:** a Robin on another Mac, or a phone, pairs through an end-to-end encrypted relay. A task can start on your phone ("Robin, send me the deck from my Mac") and run on the Mac.
- **Offline:** T0 and local models keep wake, dictation and known commands working without a network.

## 4. Look and feel

Robin has its own identity: a small, quick sidekick that stays out of the way until it is needed. The palette is crimson, deep green and gold accents on a dark glass base, with a simple original robin-bird mark.

Robin must not copy any trademarked character art. No DC logos, costume designs or emblems. "Robin" is a common word and a bird, and the visual identity must stay original.

Surfaces:
- **Notch presence:** a small animated mark that shows listening, thinking and acting.
- **Command bar:** opens with the hotkey or the name, and shows the live transcript and the plan.
- **Ink overlay:** circles, arrows and labels drawn over any app.
- **Cards:** suggestions and approvals.
- **Settings and the automation builder.**

## 5. Repository layout

```
robin/
  crates/
    robind/          daemon: bus, attention, planner, executor, verifier, safety
    robin-brain/     Brain trait + providers (APIs, CLIs, realtime, local)
    robin-memory/    SQLite timeline, facts, embeddings
    robin-skills/    first-party skills (excalidraw, browser, mail, calendar, ...)
    robin-proto/     IPC messages (protobuf)
    robin-plugin/    WASM plugin host and SDK
  native/macos/
    Sensors/         ScreenCaptureKit, AX, CoreAudio, CGEvent (Swift)
    Shell/           SwiftUI app: notch, command bar, overlay, cards, builder
  docs/
  bench/             latency benchmarks against the C1-C10 targets
```

## 6. Roadmap

| Phase | Delivers | Exit test |
|---|---|---|
| P0 Spine | robind, event bus, Swift sensor helper, IPC, shell with notch mark and command bar | Hotkey, then typed "open Safari" opens it in under 300 ms |
| P1 Voice | Always-on audio, local streaming speech-to-text, attention model, T0 commands | Spoken "Robin, open Calculator" in under 500 ms. Room talk is ignored |
| P2 Hands | Streaming planner on T1/T2, executor with AX, keys, pointer, verifier, pause and resume | 20 scripted desktop tasks at 90% or better, median under 15 s |
| P3 Skills | Excalidraw, browser (CDP), Mail, Calendar, Finder. Ink overlay | The Skydive Excalidraw demo reproduced: a diagram drawn live from conversation |
| P4 Services | MCP hub, subscription CLIs, connectors for mail, calendar, Slack, GitHub | "Summarise my unread mail" and "create an issue" without API keys |
| P5 Proactive | Triggers, suggestion cards, learned patterns, automation builder | A week of daily use with at most 3 dismissed suggestions a day |
| P6 Memory and devices | Facts, recall, encrypted device pairing | A fact from last week recalled. A task started from the phone |
| P7 Platforms | Windows sensor helper and shell | P0 to P3 exit tests pass on Windows |

## 7. Open decisions

- D1: Repository visibility (public or private) and licence.
- D2: Swift helper as a separate process, or linked into robind as a library. A separate process is simpler to crash-isolate. A library saves about 1 ms per call.
- D3: Default realtime voice provider, if any, for speech in and out.
- D4: Whether the clipboard and the window-title timeline are on by default or opt-in.
