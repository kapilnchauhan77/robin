# Robin: architecture

Robin is an always-on desktop agent. It runs quietly in the background, watches what you do, answers when you address it, and does work on your computer and in your connected services. It does what it is told, and it also offers help on its own when it sees a reason to.

The benchmark is OpenAI's Skydive. Robin should match it on speed and on screen work. It should go further on proactive help, on connected services, and on choice of model.

## 1. What Robin must do

Each target is split by path. Local paths use no network. Model paths include a cloud model call. Times are from the moment you stop speaking.

| # | Capability | Local path (p50 / p95) | Model path (p50 / p95) |
|---|---|---|---|
| C1 | Hear you at any time, tell whether you are talking to Robin, start before you finish | Known command starts: 0.5 s / 0.9 s (end-of-speech detection alone takes 0.3 to 0.7 s) | First action: 1.5 s / 3 s |
| C2 | See the screen continuously | New frame and accessibility change on the bus: 100 ms / 250 ms | n/a |
| C3 | Act on any app (skill, connector, accessibility, keys, pointer) | Action plus check: 150 ms / 400 ms | Next action after a check: 1.5 s / 3 s |
| C4 | Build whole things through the app's best channel (a diagram pasted into Excalidraw) | Paste: 200 ms | First shapes on the canvas: 3 s / 6 s, then more batches while you talk |
| C5 | Draw on top of the screen to point things out | Ink: 50 ms | Ink placed by the model: 1.5 s / 3 s |
| C6 | Offer help on events (meeting starting, build failed, a form you keep filling) | n/a | Suggestion acceptance of 40% or more, with at least 2 suggestions a day |
| C7 | Reach your services through MCP connectors | n/a | First result: 2 s / 5 s |
| C8 | Remember preferences, people and ongoing work | Recall: 50 ms | n/a |
| C9 | Stop the moment you take over, resume on "go on" | Pause: 150 ms / 300 ms | n/a |
| C10 | Never take a consequential action without your OK | Always | Always |

The prototype's numbers set the bar to beat. Model round trips took 2 to 4 s per step, with one screenshot per step and one shape per step. Excalidraw took 30 to 140 s for a single shape.

## 2. What decides speed

Model latency decides most of Robin's speed. The implementation language does not. Rust is chosen for the daemon because it is always on: small idle cost, predictable latency on the event path, safe concurrency, one binary. The speed comes from four design choices:

1. **Local first.** End-of-speech detection, speech-to-text, the "is this for me?" decision, and known commands all run on the device.
2. **Realtime sessions for the model path.** A request/response API cannot take new input mid-stream. Robin uses a realtime (bidirectional) model session, so audio, screen changes and action results flow in while the model is still thinking. Where only request/response is available, Robin cancels the call and re-issues it with the new state. That is a deliberate fallback, not the main path.
3. **Prompt caching.** Each model call re-sends the screen as an image. The system prompt, tools and the unchanged part of the context are cached, so a call costs about what changed.
4. **Whole-artifact actions.** Where an app has a better channel than the pointer (clipboard formats, URLs, an extension, MCP), Robin uses it.

**Subscription CLIs** (Claude Code, Codex, Gemini CLI, OpenCode) are not on the latency path. They cannot stream partial tool calls to an outside executor, and using them as a product's backend may break their terms. Robin uses them only for long background work the user starts ("research this and write it up"), on the user's own account, through each CLI's normal interface.

## 3. Shape of the system

Two processes:

```
┌────────────────────────── Robin.app (Swift, signed) ───────────────────────────┐
│ Sensors: ScreenCaptureKit, Accessibility, CoreAudio, event tap, CGEvent        │
│ Shell:   presence mark, command bar, ink overlay, cards, approvals, builder    │
└───────────────────────────────▲────────────────────────────────────────────────┘
                                │ local socket (length-prefixed messages)
┌───────────────────────────────┴──────── robind (Rust, tokio) ──────────────────┐
│ Event bus ─► Attention ─► Planner ─► Executor ─► Verifier                      │
│                 │             │          │                                      │
│                 │      model sessions  skills · MCP · AX · keys · pointer       │
│                 └─► Memory (SQLite, timeline, facts, embeddings)                │
│ Safety: risk policy · provenance · approvals · audit log · kill switch         │
└────────────────────────────────────────────────────────────────────────────────┘
```

### 3.1 Why the sensors live in the app

macOS grants Screen Recording, Microphone, Accessibility and Input Monitoring to the responsible signed app bundle. A bare background binary either fails or shows confusing prompts. So every sensor and actuator lives inside `Robin.app`. `robind` is a login item launched by the app, and it holds no permissions of its own.

| Part | Language | Notes |
|---|---|---|
| `robind` | Rust (tokio) | Bus, attention, planner, executor logic, memory, safety, MCP client |
| `Robin.app` | Swift and SwiftUI | Sensors, actuators, all UI. Distributed with Developer ID and notarized. Accessibility access rules out the App Store |
| On-device speech | Apple `SpeechAnalyzer` in `Robin.app` | Measured 19 Dec 2026: a streaming partial result 0.16 s after speech ended, no model download, and the microphone permission already sits with the app. Replaces the earlier plan of whisper or Parakeet inside `robind` |
| Small local model (later) | llama.cpp or MLX, linked into `robind` | For intent beyond the fixed grammar |
| Extensions | MCP servers | One extension system. A separate plugin runtime is deferred |
| Browser bridge | A Chrome/Safari extension with native messaging | Recent Chrome blocks DevTools Protocol on the default profile |

### 3.2 Senses

- **Screen.** A ScreenCaptureKit stream at a low rate, raised to 10 fps while a task runs. Frames are diffed, so only changes cross to `robind`. Windows marked secure, private browser windows and a denylist of apps (password managers, banking) are skipped before capture.
- **Accessibility.** The tree of the front app, refreshed on change. Chromium and Electron apps expose nothing until Robin sets `AXManualAccessibility` (Electron) or `AXEnhancedUserInterface` on them. Canvas apps such as Excalidraw have no tree at all, so they need a skill.
- **Audio.** Always-on capture, voice activity detection, and streaming speech-to-text on the device. Robin keeps no raw audio, only transcripts, and only within the retention you set.
- **Your input.** An event tap (Input Monitoring permission) tells Robin when you use the mouse or keyboard, so it can pause. It goes blind while a secure field has focus, which is acceptable because Robin also stops acting then.
- **Activity.** Front app, window titles, notifications, calendar. Clipboard and the window-title timeline are opt-in.
- **Services.** Webhooks and polling from connectors: new mail, PR review requested, build failed.

### 3.3 Attention: "is this for me?"

A small local model scores each utterance and each event:

- **Addressed:** you said "Robin", pressed the hotkey, or continued a conversation within 8 s. On by default.
- **Implied:** you are talking about the work Robin is doing, as in Skydive drawing along while two people talk. **Off by default.** You turn it on per session, and a distinct indicator shows while it is on. Other people's speech can count as recording them, and in all-party-consent places that needs their agreement.
- **Proactive:** an event matches a trigger and the score passes your threshold.
- **Ignore:** everything else. Nothing leaves the device.

### 3.4 Planner: three tiers

| Tier | Examples | Used for |
|---|---|---|
| T0 local | small on-device model plus a command grammar | wake, intent, known commands |
| T1 fast | Haiku 5.5, GPT-6 Luna, Gemini Flash, or a realtime voice model | one-step actions, short answers, live drawing batches |
| T2 strong | Sonnet 5.5 or Opus 5.5, GPT-6.3 Astra | planning, hard screens, long writing |

Providers sit behind one `Brain` trait (Anthropic, OpenAI including realtime, Gemini, local). When a provider reports a usage limit, Robin reads the reset time and skips that provider until then.

### 3.5 Executor and skills

The executor picks the most reliable channel available:

1. **Skill:** an app-specific recipe. First skills: Excalidraw (paste diagrams as clipboard JSON, in batches so the drawing grows as you talk), browser (through the extension), Mail, Calendar, Finder.
2. **Connector:** an MCP tool for a service.
3. **Accessibility:** press, set value, focus, without moving your pointer.
4. **Keys:** shortcuts and typing.
5. **Pointer:** a click or drag after a hit-test confirms the target. This moves your cursor, so Robin uses it last and treats your next pointer move as taking over.

### 3.6 Safety

- **Risk policy** per action kind (read, write, send, pay, delete), enforced by the executor, not by the prompt.
- **Provenance.** Every argument is tagged with where it came from: your words, Robin's own reasoning, or observed content (screen, mail, web pages). An action with any argument from observed content needs your approval, whatever its risk class. This is the defence against instructions planted on screen or in mail.
- **Approval sheets** say exactly what will happen ("Send this email to Dana").
- **Pause and stop:** any input from you pauses the task. Esc twice stops it.
- **Audit log:** append-only, every action.
- Robin's overlay windows are excluded from its own capture.

### 3.7 Proactive engine

- **Rules** you set, by sentence or in the builder ("when a meeting starts, open the notes doc and mute Slack").
- **Learned patterns:** the same action sequence, within 10 minutes after the same kind of event, on 3 different days. Robin then offers to take it over.
- Suggestions are cards. Enter accepts and Esc dismisses. A dismissal lowers that trigger's score. Success means acceptance stays at 40% or more, not that few cards appear.

### 3.8 Memory

A timeline of activity (7 days by default), facts you state (each one can be reviewed and deleted), and on-device embeddings for recall. All of it lives in SQLite under `~/Library/Application Support/Robin`, encrypted with a Keychain key.

### 3.9 macOS realities to design for

- Screen Recording shows a persistent indicator and asks again from time to time. The microphone shows the orange dot. Onboarding says so plainly, and Robin's presence mark explains what it is doing.
- Not every Mac has a notch. The presence mark sits in the notch where there is one, otherwise at the top centre of the screen or in the menu bar.

## 3.10 Lessons carried over from the prototype

Robin is new code. These behaviours were proven in the earlier prototype and are requirements here.

| # | Behaviour | Where in Robin |
|---|---|---|
| L1 | Known commands ("open X", "search YouTube for Y", "pause", "next tab") run with no model, in under 0.5 s. Web apps with no Mac app (Excalidraw, Canva, Miro, Linear) open by name. A known site beats a loose app-name match | T0 command grammar |
| L2 | Dictation runs on the device (Parakeet through Hex took about 0.2 s). Plain speech is tidied without a model | Senses: audio |
| L3 | The mic stays warm between uses, with a 400 ms pre-roll so the first word is never cut. End of speech after 0.7 s of silence. At a 250 ms pause, the words so far are checked: a complete command runs at once | Senses: audio, attention |
| L4 | Answers only to its name when always listening. A follow-up within 8 s needs no name, but only after a named request, so room talk cannot keep the window open | Attention |
| L5 | Fast model first, strong model when the fast one gives up, repeats itself, or passes 4 steps. Low effort for the fast model, medium for the strong one | Planner |
| L6 | Never says "done" after a click, drag or typing without one more look. Only opening, shortcuts, scrolling and pointing can finish unseen | Verifier |
| L7 | A step that repeats counts as a loop only when it does the same thing with every point within 30 px. Pressing a different element, the next shape in a row, or new text is progress. Waits and looks are not | Verifier |
| L8 | In a browser, a web button gets a real click, and only after a hit-test at its centre finds that same element. Otherwise an accessibility press | Executor |
| L9 | Canvas apps: pick tools by their keys (Excalidraw: r, o, d, a, l, t). Drags pause 30 ms around mouse-down. Better still, paste whole diagrams | Skills |
| L10 | A page or app that was just opened gets up to 1.5 s to load before the next look. An app whose window is ready gets it sooner ([HANDS.md](HANDS.md) 1.2) | Verifier |
| L11 | You take over by moving the mouse about 30 points, clicking, scrolling or typing. Robin's own events are tagged and ignored. Before the task's first action the pointer and scrolling do not pause it: Robin looks again before it acts, and plans again only when the window changed. After it they pause the task, and it goes on by itself after 3 s without input, but not when the Mac slept in between. A click, a key or "Robin, wait" pauses it until "go on". Every pause ends with a fresh look, and what was done so far is kept | Safety, executor |
| L12 | Speed setting: Fast (quick model first, one-step finishes, quick pointer) or Careful (strong model, a check after every step, slower pointer) | Settings |
| L13 | Ink overlay: circles, boxes, arrows and labels, click-through, left out of screenshots, fading after 8 s. Robin says in words what it marked | Shell, skills |
| L14 | "Talk to Claude" opens the Claude app's own voice mode | Skills |
| L15 | Service work through Claude Code with your MCP connectors when you ask ("check my calendar") | Connectors |
| L16 | Every turn of a chat is remembered, including ones that went straight to an action | Memory |
| L17 | Typing into a search or address field and pressing Return needs no approval. Sends, payments and deletes do | Safety |
| L18 | A provider that reports a usage limit is skipped until the reset time it states (including Codex's "try again at Dec 23rd, 2026 1:11 AM" and "try again at 3:59 PM"). Only the provider's own error lines count | Brain |
| L19 | Logs say what happened (timings, step counts, how a task ended), never what you said | Audit log |
| L20 | macOS Full Keyboard Access makes Space press buttons. Onboarding checks for it | Onboarding |

## 4. Look and feel

Robin has its own identity: a small, quick sidekick that stays out of the way until needed. The palette is crimson and deep green with gold accents on a dark glass base, with a simple original robin-bird mark. It uses no DC character art, logos, costumes or emblems. "Robin" is a common word and a bird, and the look stays original.

Surfaces: presence mark, command bar (live transcript and plan), ink overlay, cards, settings, automation builder.

## 5. Decisions (confirmed by Kapil, 19 Dec 2026)

- **Networks** means all four: services (MCP connectors), your other devices (start a task on the phone, run it on the Mac, through an end-to-end encrypted relay), switching networks (Wi-Fi, VPN, offline) without losing a task, and several model providers with free switching.
- **Drag-and-drop** means all three: the automation builder, dropping files or text onto Robin to work on, and dragging Robin's results into other apps.
- **Source files**, two of them, both plain Markdown you can read and edit:
  - `~/Robin/me.md`: what Robin knows about you (preferences, people, projects, routines). Robin proposes changes, and you can edit it directly.
  - `~/Robin/rules.md`: how Robin behaves (what it may do unasked, quiet hours, apps it must ignore, proactive rules). Robin reads it on every change.
- **Repository:** public, under `kapilnchauhan77/robin`. Licence still open: until one is added, all rights are reserved.

## 6. Roadmap

The riskiest assumption is the Skydive loop: conversation, then attention, then a streamed plan, then something visibly built on screen. P0 proves or disproves it before any infrastructure.

| Phase | Delivers | Exit test |
|---|---|---|
| P0 Spike (2 weeks) | Throwaway: on-device speech-to-text, a hard-coded Implied trigger, a realtime model session, the Excalidraw paste skill | Two people talk for 2 minutes and a diagram grows on the canvas. Report p50/p95 from speech to first shape and from speech to each batch |
| P1 Spine | `Robin.app` with sensors and presence mark, `robind`, socket, event bus, safety core, audit log | Spoken "Robin, open Calculator" opens it in 0.5 s p50 (local path). Room talk is ignored |
| P2 Hands | Planner on T1/T2, executor, verifier, provenance, pause and resume | 20 scripted desktop tasks at 90% or better, median under 15 s |
| P3 Skills | Excalidraw, browser extension, Mail, Calendar, Finder, ink overlay | The Skydive Excalidraw demo reproduced with Implied mode turned on |
| P4 Services | MCP hub and connectors for mail, calendar, Slack, GitHub | "Summarise my unread mail" and "create an issue" |
| P5 Proactive | Triggers, cards, learned patterns, automation builder | One week of use: at least 2 suggestions a day, 40% or more accepted |
| P6 Reach | Passed, with a stand-in phone | 21 Dec 10:15–10:18: a `robin-phone` task (TextEdit, 3 steps) ran on the Mac through the TLS relay on omarch-dev over Tailscale (pinned certificate). Kapil turned a second VPN on at 10:17:46, mid-task, and the task finished (`done 3`). The link did not need to redial, because the Tailscale path survived; redial and resume are covered by tests. Still missing: a real phone app, since the phone was the CLI stand-in on the Mac. `robin-pair` is the Mac-side pairing step. The mic crash on an audio device change found during the test is fixed (8e83bdf) |
| Later | Windows, a plugin runtime if MCP proves too limited | Decided after P6 |

## 7. Status and open work (24 Dec 2026)

This section keeps track of what is done, what is being built and what waits on someone, so nothing is lost between sessions. The code audit of 22 Dec, with every function, its bottleneck and its issues, is in [audit/](audit/README.md). Settings, sign-in and streaming functions added since are listed at the end of [audit/FUNCTIONS.md](audit/FUNCTIONS.md) and were not part of that audit.

### 7.1 Exit tests

| Phase | State | Evidence or next step |
|---|---|---|
| P0, P1 | Passed | Shipped |
| P2 Hands | Passed | 19 of 20 tasks, median 6.0 s, Hands on Claude (Haiku, then Sonnet) |
| P3 Skills | Not run | Kapil runs the Skydive demo with Implied mode on ("Robin, start a diagram of …", 2 minutes of talk, "Robin, stop drawing"). Then measure speech to first shape and to each batch from the logs |
| P4 Services | Passed | "Summarise my unread mail" (Gmail connector, 5.8 s) and "create an issue" (GitHub connector, issue #1) |
| P5 Proactive | Running | One week of use. The count runs automatically on 28 Dec 2026 from `audit.jsonl` |
| P6 Reach | Passed, with a stand-in phone | See the phase table in section 6. A real phone app is still missing |

### 7.2 Features beyond the roadmap

| Feature | State | Notes |
|---|---|---|
| Warm Codex brain (gpt-6.1-terra) for Look, ambient, monitor, notify, diagram and teach | Done | Hands stays on Claude because terra scored 14 of 20 |
| Live monitor and guide ("Robin, what next?", stuck cards) | Done | |
| Clarifying questions (Hands asks on a card) | Done | See 7.3 |
| Settings window: Status, General, Privacy | Built | Permissions, the AI and its sign-in, connectors, voice, quiet hours, agent alerts, about you, ignored apps, rules, remembered names and activity. The app writes `settings.json`, `rules.md` and `me.md`, and robind confirms the version it read (`docs/PROTOCOL.md`, Settings) |
| Screen answers on the card while they arrive | Built | Speech waits for the whole answer. Esc on the growing text ends the question |
| Teaching mode (`docs/TEACH.md`) | Done | Starts on "teach me …", "start teaching mode", "lesson on …" and similar phrases |
| Agent hub: list Claude and Codex sessions, show a card when one waits for Kapil, pass a message after an OK, hand complex questions to ChatGPT (default) or Claude in a project folder (an existing one, or a new `~/Robin/projects/<name>`), report the result on a card | Done, hooks installed | `docs/AGENTS.md`. Resumed runs are limited to their folder (Codex workspace-write, checked with a real resume). `Robin.app/Contents/MacOS/robin-hook install --dry-run` shows the lines it adds |
| Explain tour and heavy jobs (Kapil, 21 Dec) | Built, not yet tried live by Kapil | "Explain your code": a Codex job reads the repo into a checked code map (cached per commit). Robin draws the architecture one part at a time, with a callout and spoken explanation, then asks one question per part and re-explains on a wrong answer. Next it shows each part's code in its own code panel, with notes above the lines and "Open in editor", then goes deeper. Heavy tasks become Codex jobs: Robin says it started one, gives an ETA, updates on request and on its own, and continues when the job is done. Robin speaks explanations aloud, and "quiet" mutes it |
| History graph of the user (`docs/HISTORY.md`) | Built, nightly job not installed | `robin-history refresh` rebuilds `~/Robin/history/graph.json` incrementally: only new and changed notes go to terra through Ontology Anything (pinned commit, `tools/history/setup.sh`). Calendar, Contacts, git and Hex stay offline. Cleanup merges one name under several types, joins the user's own addresses to the user, drops one-note topics and sums commit counts per e-mail. Robin answers "what do you know about X" from the graph (no model), adds up to 5 facts to Look, Hands, lesson and hand-off prompts that name a known person, organisation or project, refreshes on request and forgets on a click. Install the 03:30 launchd agent with `robin-history install` after review. The scheduled run does not get Robin.app's Calendar, Contacts or removable-volume access and keeps those sources' last results until `robin-history` is given access (`docs/HISTORY.md` section 1) |

### 7.3 Fixes from earlier reviews

From the review of clarifying questions and teaching mode:

- [x] F1 A lesson cannot open a URL that carries screen text. A new host asks first
- [x] F2 Code lessons open only files inside the project. No dot folders, symlinks out of the project or secret files
- [x] F3 Speech heard while Robin thinks joins the current answer and is never sent to an unseen question
- [x] F4 Lessons and tasks no longer cancel each other's cards. A lesson does not start while a task runs
- [x] F5 Explain-back counts only after a correct answer on that concept
- [x] F6 Three turns with no question pause the lesson
- [x] F7 The leak guard compares content words and never strips a question that lists options
- [x] F8 The lesson board is not saved and closes when the lesson ends
- [x] F9 When Hands asks a question on an untrusted task, an answer given without the wake word needs an OK before Robin acts on it
- [x] F10, F11 The forget card takes no keys. Escape three times stops a lesson
- [x] F12 Review scheduling, notes on another display, opening a file at a line

From Kapil's live session:

- [x] G1 "Open X" where X is not an app (a chat, a channel or a person) goes to Hands instead of being dropped
- [x] G2 Robin always remembers whom Kapil talks to and when: name, app, first and last seen, never message text. It is stored in the ontology at `~/Robin/history/` (`interactions.jsonl` and `contacts.json`, readable by Kapil only), so "Siddarth" means the Slack chat. When the name is ambiguous, Robin asks. "Robin, forget <name>" removes a person
- [x] G3 "His chat" and "click on it" refer back to the last task
- [x] G4 A wake word at the end ("…, Robin") and corrections ("no, it's right there") are heard
- [x] G5 "Start teaching mode", "lesson on …", "explain … to me" and similar phrases start a lesson
- [x] G6 Look marks the element its answer names

From the final review of the F and G fixes:

- [x] N1 "Explain this to me" and "explain this error to me" stay questions for Look, not lessons
- [x] N2 A lesson opens pages without asking only on a short allowlist. Every other address is shown in full on a click-only card, every time. Redirectors are refused
- [x] N3 A code lesson never takes the home folder, Desktop, Documents or Downloads as its folder
- [x] N4 Corrections need at least 4 words and a pointer at the target. Without the wake word they come only within 60 s of a task, never after a dismissal, and need the OK for effects
- [x] N5 The name at the end needs a break before it and at most 6 words. "Open X" goes to Hands only for a chat, a remembered name or a chat app in front. Otherwise the "No app called" card stays
- [x] N6 Forget writes `forgotten.json`, which also hides the name in graph.json, and the card says where the name came from
- [x] N7 A WhatsApp or Messages name comes only from a selected row in the sidebar. Slack group names pass the plain-name check
- [x] N8 The AX walk again never sends a secure field's value (the `selected` line had broken the else chain)
- [x] N9 Look's fallback box skips denied labels, prefers what the question names, and draws nothing on a tie

### 7.4 Release steps

- [x] Re-run the stale 100x checks (`codex-no-tools`, `codex-lifecycle`, `brain-fallback`)
- [x] Opus review of the fixes and the agent hub, at most 2 fix rounds
- [x] Agent hub merged and its hooks installed
- [x] LR-1 to LR-7, LR-9 and LR-11 fixed. OP-1 to OP-14 in [audit/ISSUES.md](audit/ISSUES.md) accepted as open for the release
- [x] Check in the running app: recovery after `robind` or the app crashes, and Open at login
- [ ] Check drawing in a live meeting with several speakers
- [ ] Kapil retries opening a chat by name, a lesson and an annotated question

### 7.5 Known open risks

- Codex terra keeps two harmless tools (`list_agents`, `request_user_input`) that cannot be disabled
- Room talk can still be mistaken for a command when it starts with the wake word
- Phone tasks during a lesson are refused (F4), not queued
- Colour, size, position and line style of a drawing cannot be changed by voice, and Robin does not say so
