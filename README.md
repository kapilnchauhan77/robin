# Robin

An always-on desktop sidekick. Robin listens in the background, answers when you call it, works on your screen and in your connected services, and offers help when it sees a reason to.

Status: in development. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the architecture, the roadmap and the state of each phase.

## Build and run (P1)

You need:

- macOS 26 or later.
- Xcode or its command line tools, with Swift 6.
- Rust (`cargo`), current stable.
- Node.js and npm, for the drawing board page.
- The `codex` CLI signed in with ChatGPT, or the `claude` CLI signed in on a Claude subscription.

To keep macOS permissions across rebuilds, create a code signing certificate once: Keychain Access, Certificate Assistant, Create a Certificate, name `Robin Local`, identity type Self Signed Root, certificate type Code Signing. `scripts/build.sh` uses it when it is there.

```bash
export PATH=$HOME/.cargo/bin:$PATH
scripts/build.sh                      # builds robind (Rust) and Robin.app (Swift), ad-hoc signed without "Robin Local"
open build/Robin.app                  # menu bar bird; say "Robin, open Calculator"
```

## First start

To keep Robin, move `build/Robin.app` to `/Applications` and open it there. The first start opens the settings window on Status.

1. Press "Allow microphone" and accept the macOS prompt. Robin does not listen before that.
2. Under "AI that answers", press "Sign in to Codex" or "Sign in to Claude" if it is signed out, and finish in the browser within 5 minutes. "Get Codex" or "Get Claude Code" shows when the command line tool is missing.
3. For questions about the screen, press "Allow Screen Recording", then restart Robin. For clicking and typing, press "Allow Accessibility".

`Robin --audio-file <wav>` feeds a recording at real-time pace instead of the microphone. `scripts/exit-test-report.py` summarises the audit log at `~/Library/Application Support/Robin/audit.jsonl`, which holds actions and timings, never what was said. `scripts/test-swift.sh` runs the Swift app's logic tests. `scripts/test-joint.sh <folder with a debug robind and robin-hook>` runs the settings window's model against a real robind, on a made-up home with fake AIs (10 minutes). `Robin --settings <status|general|privacy> --settings-fixture <file.json>` opens the settings window on a made-up state and does nothing else. With `--settings-shot <file.png>` it draws the window into a picture instead and quits. `--settings-size 620x720`, `--settings-scale 1` for a display without Retina and `--appearance light` or `dark` go with it.

## Settings

"Settings…" in Robin's menu (Command-comma) opens a window with three tabs. On the first start it opens by itself.

- **Status** says in one line whether Robin can work, and has the button that helps if it can't. Below it are the microphone with its level, the permissions, the AI that answers with its sign-in, and the connectors.
- **General** has the voice, "Open at login" (off by default), quiet hours, alerts from Claude Code and Codex, and the text about you.
- **Privacy** has what Robin sends without being asked, the apps it ignores, your rules, and the names and the activity it keeps on this Mac.

The window and your editor change the same files: `~/Robin/settings.json`, `rules.md` and `me.md`. "Saved" appears only when robind has confirmed the version that was written.

## Diagrams while you talk (P0)

Say "Robin, start a diagram" (or "Robin, start a diagram of our onboarding flow", "Robin, draw this"). Robin opens a board in your default browser and the menu bar mark shows "Drawing… (say “stop drawing” to end)". From then on, just talk about anything: a process, a trip plan, an org chart, an architecture, a list of ideas. Robin collects each stretch of talk until a natural pause and sends it, as text, to one warm model session (by default a thread on the warm Codex app-server, `gpt-6.1-terra`; with `ROBIN_BRAIN=claude` or when Codex is unavailable, `claude -p` on your Claude subscription with Haiku), which answers with small graph edits and picks the title. You can also tell it what to draw: "Robin, add a box called Payments", "Robin, connect Payments to Orders", "Robin, rename Orders to Checkout", "Robin, highlight the database" (red outline, yellow fill; "Robin, remove the highlight" clears it). The mark shows the words it heard and then "Drew 3 shapes" or "Nothing to draw yet". The board lays them out (ELK: left to right, top to bottom, or, for a long process, left to right in rows that wrap like lines of text, whichever fits the window best) and draws them with Excalidraw. See [docs/p0-long-process.png](docs/p0-long-process.png): a 12-step process with labelled arrows at 98% zoom instead of one row at 44% ([before](docs/p0-long-process-before.png)). A process split into phases wraps the same way: each phase wraps on its own and the phases follow one another in rows, in process order, with side notes such as a database next to the step that uses them. See [docs/p0-grouped-process.png](docs/p0-grouped-process.png): 12 steps in three phases at 105% instead of 51% ([before](docs/p0-grouped-process-before.png)). Loops, skips, branches and a database shared by several steps keep that layout: their arrows run in the gaps between rows and round the side. See [docs/p0-phased-loop.png](docs/p0-phased-loop.png): three phases with four loops and a skip at 97% (one row was 45%). Corrections and renames change the shapes already drawn. Greetings, fillers and talk about the meeting draw nothing. Commands with the wake word ("Robin, open Calculator") still work and are not sent to the model. While drawing, an order that starts with a drawing verb ("draw a circle", "let's add a box for Payments") counts as a request even without "Robin". Say "stop drawing" or "get out of drawing mode" (with or without "Robin"), or stay quiet for 10 minutes, to end it.

- The board is served by `robind` on `127.0.0.1` with a new random token in the URL each time. You can edit, export and copy it like any Excalidraw scene. What you add stays, also when you reload the page or open it in a second tab. Robin's boxes stay where you put them, and what you rename or delete stays that way until you ask Robin for something else. Robin places the group frames, the title and the arrow labels itself, and its next change redraws the rest of its own shapes, such as their colours.
- Each board is saved as `~/Robin/boards/<date-time>.excalidraw` (opens in excalidraw.com or the Excalidraw app). The mark says "Diagram saved", or "Saved without the last changes" when the board page was closed too early.
- Robin refuses to draw unless the model CLI is signed in to your own account: Codex with a ChatGPT sign-in, or the `claude` CLI on a subscription (`apiKeySource: none`). It never uses an API key.
- The audit log records word counts and timings per turn, never text. Protocol details: [docs/PROTOCOL.md](docs/PROTOCOL.md#diagram-mode-p0).
- Test without the mic: `node board/test/p0-run.mjs --wav board/test/talk.wav --shot out.png` runs a separate `robind` and `Robin.app` on a recording (`board/test/make-talk.sh` makes it) with the board in a headless test browser, and prints the timings.

![P0 board](docs/p0-board.png)

Measured 19 Dec 2026 on `board/test/talk.wav` (a 3.5 minute two-voice `say` conversation, 29 utterances) through the real `Robin.app` and `robind`, with P1's faster recogniser, into the board in a headless browser. Speech end to the first new shape drawn, per utterance, over three runs: p50 1.23 s, 1.69 s and 1.36 s; p95 3.0 s, 2.9 s and 3.0 s. That still misses the 1.2 s / 2 s target. The final text arrives about 0.41 s after speech end. The rest is the model's first token: p50 0.63 to 0.83 s, with a tail of 1.6 to 2.4 s from the Claude service. Off-topic talk draws nothing. The whole system becomes the title, not a box. Near-duplicate labels fold into the shape already there. Loops draw as short back arrows. No arrow crosses a box. Fonts are bundled, so the board makes no requests to other hosts. If you move a box, or rename or delete one of Robin's shapes, your change stays. The model is told about the names and the deletions. Report and audit log of the third run: [docs/evidence/](docs/evidence/). Not yet tried on a live mic or in your own browser.

## P1 results (19 Dec 2026)

Recorded speech (macOS `say`), fed at real-time pace through the real app and daemon (`scripts/run-file-test.sh`, `scripts/run-voices.sh`). The live microphone is not covered.

- **Exit test** (78 s: 5 × open Calculator, 5 × quit, 3 room-talk lines, two of them inside the follow-up window), three runs, 30 of 30 commands ran, every room-talk line ignored.
  - Speech end → Calculator running: p50 263 to 315 ms, p95 370 to 392 ms, max 392 ms.
  - Speech end → Calculator quit: p50 295 to 300 ms, p95 305 to 315 ms, max 315 ms.
  - Before (same files, same build without the changes below): open p50 313 ms and max 593 ms, quit about 1.8 s.
- **Six voices** (Daniel, Samantha, Karen, Moira, Rishi, Tessa; open and quit with "Robin", "Hey Robin", "Okay Robin"): open p50 0.36 to 0.39 s (measured before the quit delay went to 550 ms). The commands that failed were misheard verbs or app names ("could Calculator", "quit texted"), not slow ones.
- **Quit pause trap** (`scripts/make-quit-traps.py`: wav of "Robin, quit Calculator", a pause, "and then come eat with us"): no quit at 300, 450 or 600 ms pauses, for "Robin, quit", "Robin, can you quit", "Robin, please quit", "Robin, could you quit" and "Okay. Robin, quit" (15 of 15 stayed one sentence, nothing quit). Since the quit wait went to 700 ms, quit runs about 0.75 s after speech ends (exit test after the change: open p50 185 ms, quit p50 742 ms, 10 of 10).
- **Trap test** (44 s). Robin did nothing for "close calculator" in the follow-up window, "Robin, quit Calculator and then come eat with us" and "Robin said open Chess". "Robin." then "Open Chess." as separate utterances opened Chess, and no longer waits 2.4 s for the final.

What made it fast: the app asks the speech analyzer to finalise after 250 ms (open), 350 ms (other text) or 700 ms (quit, or a question about the screen) of quiet instead of waiting for its own 1.5 s endpoint, the model is preloaded before the first command, the debounce on an exact partial is 100 ms, and the vocabulary now includes phrases like "Robin, quit" so "quit" is heard more often. See `docs/PROTOCOL.md` for the rules.

Not yet tested: the live microphone (permission prompt, device changes, real voices, room noise).

## Look: ask about the screen

Say "Robin, where is the search box?", "Robin, show me the merge button", "Robin, point to Wi-Fi", "Robin, what's this?" or "Robin, how do I make a new note?". Robin captures the display your pointer is on, asks the model, circles the answer on screen in crimson ink and shows a one or two sentence answer under the presence mark. The text grows on the card while it arrives, and Esc on it ends the question. It also reads: "Robin, read the last message", "Robin, summarize this email", "Robin, who messaged me?" (up to four sentences, with the part it read boxed). Anything else said to Robin that is not a command goes to Look too. Right after Robin acted (8 s), a pointing question or "read the…", "summarize…" works without "Robin", and after it answers you are in a conversation for 20 s: ask the next question without "Robin". The ink fades after 8 s and the text after 8 to 40 s, by its length. "Robin, clear" or Esc removes them sooner. Esc is only taken while ink or the answer card is showing.

- **Permissions.** Nothing is asked at launch. Press "Allow Screen Recording" in Settings, Status. macOS applies the grant only after a restart: say "Robin, restart" or use "Restart Robin" in the menu. Until then a question shows a card saying so, never an answer about the wallpaper. With Accessibility allowed, marks snap to the exact button under them.
- **Model.** By default OpenAI `gpt-6.1-terra` through one warm Codex app-server on your ChatGPT sign-in, never an API key (`ROBIN_CODEX_MODEL`, `ROBIN_CODEX_EFFORT`; see [docs/BRAINS.md](docs/BRAINS.md)). Two spare threads wait for questions (`ROBIN_LOOK_SPARES`), and one warmed session waits for the next drawing (`ROBIN_DIAGRAM_SPARE=0` turns it off). With `ROBIN_BRAIN=claude`, or when Codex is missing or signed out, Claude Code (`claude -p`) on your Claude subscription answers instead: default `haiku`, `ROBIN_LOOK_MODEL=sonnet` changes it, two warmed processes of about 150 MB each. The table below measured the Claude models.
- **Privacy.** The screenshot goes to the model for that one question only and is never written to disk or logged. The audit log records timings and the number of marks. Robin's own overlay is never in any screenshot. See [docs/PROTOCOL.md](docs/PROTOCOL.md).
- **Marks.** When the answer names something on screen and the model drew no mark, Robin boxes the front window's element with that label (from a text-only Accessibility read taken with the screenshot).
- **People you talk with.** Robin stores the names and dates of your conversations locally in `~/Robin/history/` (only you can read it): the person, channel or group, the app (Slack, Teams, WhatsApp, Messages), when it was first and last on screen and on how many days. Never message text. So "Robin, open Siddarth" opens the Siddarth chat where you talk with him, and Robin asks when the name is in several apps. "Robin, forget Siddarth" removes him after a click. Details: [docs/HANDS.md](docs/HANDS.md) section 4.4.
- **Your history.** `robin-history` keeps a graph of the people, organisations, projects and repos in your Obsidian notes, Calendar, Contacts, git repos and Hex meetings in `~/Robin/history/graph.json` (only you can read it). Only new and changed notes go to the model. "Robin, what do you know about Nikhil?" shows up to 6 facts with their sources, a request that names someone you know carries up to 5 of those facts, "Robin, refresh my history" updates it, and "Robin, forget Nikhil" removes him. Setup and the nightly job: [docs/HISTORY.md](docs/HISTORY.md).
- **Test mode.** `Robin --audio-file q.wav --screen-image shot.png` uses a fixed screenshot instead of the screen (no Screen Recording needed, no snapping). `ROBIN_INK_SNAPSHOT=out.png` writes the screenshot with Robin's ink, card and presence mark on top.

### Look results (19 Dec 2026)

Ten app-like screens (System Settings, Finder, Google, Notes, Mail, GitHub, VS Code, Calendar, Spotify, an account page) rendered in headless Chrome by `scripts/look-eval-pages.mjs`, each with one question and the target element's box.

| Model | Mark on the right element | First token p50 / p95 | Marks complete p50 / p95 |
|---|---|---|---|
| Haiku (chosen) | 10/10 | 1.03 s / 1.78 s | 1.17 s / 1.91 s |
| Sonnet | 10/10 | 1.29 s / 1.89 s | 1.60 s / 2.17 s |

Model only, from `target/release/look-eval` (raw lines in `docs/look-eval/`). End to end, through the real app and daemon (questions spoken by macOS `say`, fed at real-time pace, fixed screenshots), speech end to ink on screen over the same 10 screens: p50 1.93 s, p95 3.20 s, 10/10 marks on the right element. That is slower than the first build (p50 1.54 s, p95 2.46 s), which sent the screenshot to the model on a pause before the final text. Now the screenshot is taken on the pause but goes to the model only once the final text confirms the question, and a question waits 700 ms of quiet before it is final. The recogniser heard "Robin, point to the Run and Debug button" as "Robin going to the run in debugged button", so that case was asked as "where is". Examples: [docs/ink-notes.png](docs/ink-notes.png), [docs/ink-github.png](docs/ink-github.png), [docs/ink-music.png](docs/ink-music.png), [docs/ink-settings.png](docs/ink-settings.png), [docs/ink-error.png](docs/ink-error.png).

Not yet tested: the live microphone, the live Screen Recording prompt and capture, and Accessibility snapping on a real screen.

## Hands: tasks (P2, daemon side)

Say "Robin, make a new note that says milk", "Robin, type hello from Robin", "Robin, turn on dark mode" or "Robin, rename draft.txt to final.txt". Robin looks at the front window (screenshot and accessibility elements), asks the model for one action, does it, looks again, and repeats until the model sees the goal reached on a fresh look. The fast tier plans first and the strong tier takes over after the fourth action, after two unusable answers or when the fast tier repeats itself. Hands run on Claude: Haiku and Sonnet (`ROBIN_HANDS_FAST`, `ROBIN_HANDS_STRONG`), because hands-eval scored 19/20 there against 14/20 on `gpt-6.1-terra` (20 Dec 2026). `ROBIN_HANDS_BRAIN=codex` moves both tiers to Codex, which is also where they go when `claude` is missing, signed out or at its limit. Anything that sends, posts, pays, buys or deletes, and any text copied from the screen, waits for your OK on a card: click its button or say "yes" or "no". Esc says no too. Enter says yes only after you clicked the card. Password fields are never typed into. When a detail it needs to create, send or change something is missing or sounds misheard (which repo, what title, which person), Robin asks on a card instead of guessing: say the answer without "Robin", or click one of the offered answers. "Cancel" or Esc stops, no answer in 60 s stops, and a task asks at most twice. Touching the mouse or keyboard pauses the task ("go on" resumes), Esc twice or "Robin, stop" ends it. A task stops after 15 actions or 120 s. The audit log records step counts, outcomes and timings, never the goal or what was typed or read. Rules and messages: [docs/HANDS.md](docs/HANDS.md), [docs/PROTOCOL.md](docs/PROTOCOL.md#hands-tasks-p2).

What works: the daemon's task loop, approval rules, routing and messages, covered by unit tests with a scripted app and model. The app side (`act`, `choice_card`, `user_input`, elements in `screen`) is in `Hands.swift`, `AXSnapshot.swift` and `UserInput.swift`. The exit test (`hands-eval --run`, 20 tasks in TextEdit, Notes, Calculator, Finder, System Settings, Safari and Reminders) has not been run against a live desktop.

## Skills (P3)

Skills are app recipes that beat the pointer. They run inside `Robin.app` (`native/macos/Robin/Sources/Skills.swift`), are called as `act{action:{kind:"skill", name, args}}` and answer with `act_result{ok, error?, data?}`. `data` goes to the model and never to the log. Contract: [docs/HANDS.md](docs/HANDS.md#2-p3-skills).

| skill | does | risk | permission, asked on first use |
|---|---|---|---|
| `mail.compose` | opens a new visible Mail message with recipients, subject and body. Not sent | write | Automation: Robin controls Mail |
| `mail.send_draft` | sends a message `mail.compose` made in this run (by id). Any other id is refused | send | Automation: Mail |
| `mail.unread` | sender, subject and date of unread inbox mail, at most 20 | read | Automation: Mail |
| `calendar.today` | events from now to the end of today (or of the next `days` days, at most 31) | read | Calendars, Full Access |
| `calendar.create` | adds an event (`title`, ISO 8601 `start` and `end`, optional `notes`) to the default calendar | write | Calendars, Full Access |
| `finder.reveal` | shows a file or folder in Finder | read | none |
| `finder.find` | Spotlight search by file name, at most 20 results, skipping hidden, system and Library files | read | none |
| `finder.new_folder` | makes a folder in an existing folder | write | none (only where you can write) |
| `finder.trash` | moves up to 20 items to the Trash (never deletes for good). Refuses system folders, your home folder and its top-level folders, and `~/Library` | delete | none |
| `browser.tabs`, `browser.open`, `browser.read`, `browser.click`, `browser.fill` | list tabs, open an https page, read the page text (20 KB), click by CSS selector or visible text, fill a text field (never password or file fields) | read, write, read, write, write | the Chrome extension below |

Arguments are checked before anything runs, and text you say never becomes AppleScript source: scripts are fixed and values are passed as handler parameters. If a permission is denied the skill answers with a plain error ("Allow Robin to control Mail: System Settings > Privacy & Security > Automation.").

### Browser extension

Robin never drives your Chrome unless you install the extension and its native messaging host. Nothing is installed automatically.

1. `scripts/build.sh` (puts `robin-native-host` in `Robin.app/Contents/MacOS`), or `cargo build --release -p robind --bin robin-native-host`.
2. In Chrome open `chrome://extensions`, turn on Developer mode, choose Load unpacked and pick `extensions/chrome`. Copy the extension id (32 letters).
3. `scripts/install-browser-host.sh <extension-id>` writes `~/Library/Application Support/Google/Chrome/NativeMessagingHosts/com.robin.native.json` (pass the host path as a second argument if it is not in `build/Robin.app` or `/Applications/Robin.app`).
4. Restart Chrome. Robin answers browser skills only while Chrome is open with the extension.

The extension asks for access to all http and https pages, because Robin must read and click without you pressing anything first. It talks only to the native host. The host passes JSON between Chrome and Robin over `~/Library/Application Support/Robin/browser.sock` (created by the app, mode 0600, opened the first time a browser skill runs). Pages are read only when a skill asks.

### Drag in and out (P6)

Drag files or text from any app. While you drag, Robin's mark shows "Drop here" under the notch or menu bar. Drop on it and Robin sends the file paths (or the text) to the daemon as `dropped` ([PROTOCOL.md](docs/PROTOCOL.md)), as the subject of your next request. A shown answer card can be dragged into another app as plain text (the full answer, not the cut-down card text).

## P4 Services: MCP hub

Built: `crates/robind/src/mcp.rs`. Reads `~/Robin/mcp.json` (Claude Desktop shape, example in `docs/mcp.example.json`), starts each server over stdio on first use, speaks JSON-RPC 2.0 (`initialize`, `tools/list`, `tools/call`), times a call out at 30 s, stops servers idle for 10 minutes, restarts a dead one on the next call, and cuts results to 8 KB. Each tool gets a risk (`read`, `write`, `send`, `delete`).
Tested: 11 unit tests against a fake MCP server (`crates/robind/tests/fake_mcp.py`): lazy start, handshake order, risk classes, truncation, timeout, restart, mid-call death (reported, never re-sent), idle stop.
Wired: with `~/Robin/mcp.json`, robind lists the tools on the first wake word and gives them to the Hands planner. A `tool` action runs through the hub off the main loop. Non-read tools need the OK, and after a tool result any text the planner passes on needs the OK too.
Still needed for the exit test: real servers (mail, GitHub) configured by the user.

## P5 Proactive

Built: `memory.rs` (SQLCipher database with a Keychain key through the `security` CLI, 7-day timeline, facts, suggestion outcomes) and `proactive.rs` (triggers, `When` rule matching, scores that halve on dismissal, quiet hours, the learned-pattern detector: 2 or more app switches within 10 minutes after the same trigger on 3 different days).
Tested: 25 unit tests with synthetic days, including time zones, window edges, repeats on one day, and score recovery.
Wired: robind opens memory at start. App switches, task actions (kind and a hash of the target) and task outcomes go to the timeline. App switches and `## When` clock times fire triggers, and the top suggestion shows as an Accept / Dismiss card. Accept starts it as a task. Outcomes go to memory and `audit.jsonl`, and the timeline is pruned daily.
Still needed for the exit test: a real week of use with at least 2 suggestions a day and 40% or more accepted. `meeting_soon` and `build_failed` have no event source yet.

### Ambient help (P5)

Turn on "Ambient help" in Robin's menu or in Settings, Privacy (off by default). Robin then listens to the conversation in the room and reads the front window's text, and when you could use a fact, a lookup or something from your own mail or calendar, it shows a short answer on a card without being asked: a few restaurants while you are choosing one, or your last appointment while you search Gmail for it or talk about it. It only shows information and never clicks, types, sends or opens anything. The card has "Thanks" and "Dismiss" buttons and does not take Enter or Esc.

Privacy: what Robin hears and reads for this stays in memory for 3 minutes and is cleared when you turn it off. It is never written to disk, the memory database, logs or the audit file, which records only the kind of need, a confidence range and your answer. Apps in `## Ignore apps` of `rules.md` and password fields are never read. Lookups use only read-only connector tools from `~/Robin/mcp.json`.

Limits: at most 4 cards an hour, one per topic, none in quiet hours or while a task or another card is up. Only the Mac's microphone is heard, so the other side of a call is not. System audio capture is not built. Details in docs/HANDS.md section 4.1.

### Running user monitor (P5)

With Ambient help on, Robin also keeps a short picture of what you are doing (the front app, the window's text, what was said in the room) and offers the next step when you look stuck: the same window for 90 s while you keep typing or clicking, three undos in 30 s, a question said aloud ("how do I export this?"), switching back and forth between two apps, or an error message. The card says the step, boxes the control to use when it can see it, and has "Show me" and "Dismiss" buttons. Show me starts it as a task where every action waits for your OK. "Robin, what next?" always answers.

Privacy: the picture stays in memory, at most 600 characters, and is cleared when you turn Ambient help off. The audit file records only the signal, a confidence range and your answer. Limits: at most 3 cards an hour, the same step once in 30 minutes, none in quiet hours or while a task or another card is up. Not yet tried on a live desktop. Details in docs/HANDS.md section 4.3.

### Notification summary (P5)

Turn on "Notification summaries" in Settings, Privacy (off by default). When a banner appears (Mail, Slack, Teams or any app), Robin reads it through Accessibility, batches what came in over the next minute, and asks the model what needs you. If something does, one card shows the headline and up to three lines like "Dana: slides for the board → send her the slides". Say "do it" or "reply to her" right after and Robin starts that as a task, with any send still waiting for your OK. "Robin, what did I miss?" always answers, also with "Nothing needs you". While the setting is off, the answer says so and where to turn it on.

Privacy: notifications stay in memory for 24 hours and are never written to disk, the memory database, logs or the audit file, which records counts per app and per priority. Apps in `## Ignore apps` are dropped on arrival, and what was read from an app goes when you put it on that list. Limits: at most one unasked summary every 10 minutes, none in quiet hours or while a task or another card is up. Verified: the banner reader on macOS 27 with a real banner. Not yet tested end to end with real Mail, Slack or Teams banners. Details: [docs/HANDS.md](docs/HANDS.md) section 4.2.

## P6 Reach

Built: `rules.rs` (`rules.md` and `me.md` parsing, reload by mtime polling every 2 s, `tightens` for the safety policy, examples in `docs/rules.example.md` and `docs/me.example.md`), `reach.rs` (QR pairing with X25519, ChaCha20-Poly1305 sealing with counters, task handoff and resume), `robin-relay` (opaque frame relay: plain TCP on loopback only, TLS with `--tls-cert`/`--tls-key` for a public bind, `--gen-cert DIR` for a self-signed pair and its SHA-256 pin) and `robin-phone` (CLI stand-in for the phone).
Tested: unit tests plus `tests/reach_handover.rs`, which runs the real relay and phone binaries against a Mac-side peer on localhost, drops and re-opens the Mac's connection mid-task, and checks the task finishes once with no step repeated. It runs over plain TCP and over TLS pinned to a `--gen-cert` certificate. `reach/transport.rs` tests a pinned TLS round trip, a wrong pin failing closed (`TlsPin`), an unpinned self-signed relay refused (`Tls`) and plain TCP beyond loopback refused (`Plain`).
Wired: `rules.md` tightens every Hands action and its `Ignore apps` keep Look and Hands out of those apps, skills and connectors included. `me.md` goes to the Hands and Look prompts. A dropped file list or text is the subject of the next request for 3 minutes. With `~/Robin/reach.json` (`{"relay", "peer"}`), robind dials the relay, runs phone tasks as Hands tasks and sends their steps and outcome back.
Relay on a Linux host: build it on the Mac with `cargo zigbuild --release -p robind --bin robin-relay --target x86_64-unknown-linux-musl` (needs `rustup target add x86_64-unknown-linux-musl`, zig and cargo-zigbuild), or on the host with `cargo build --release -p robind --bin robin-relay`. On the host run `robin-relay --gen-cert ~/relay-tls` once (cert 0644, key 0600), then `robin-relay --bind 0.0.0.0:7878 --tls-cert ~/relay-tls/cert.pem --tls-key ~/relay-tls/key.pem`, and use `tls://HOST:7878#sha256=<printed hex>` as the relay address in `reach.json` and in the pairing offer. Deploy robind and the relay together: robind pings the relay every 10 s and drops a connection that hears nothing for 30 s, which an older relay does not answer.
Still needed for the exit test: a real phone app, a real Wi-Fi to VPN switch, and a Mac-side pairing step that writes `reach.json`. The memory-proposal card is engine work.

### Teaching mode

Say "Robin, teach me <topic>", "Robin, start teaching mode" (it asks what to learn), "Robin, let's learn <topic>", "Robin, quiz me on <topic>", "Robin, mock interview for <role>" or "Robin, teach me this code". Robin teaches by the Socratic method from first principles: it asks what you know, asks one question at a time, never gives the answer before you try, has you explain each idea back before it counts as learned, and ends with a mixed quiz. It writes short notes just above the line, term or control it is asking about, draws structure on the drawing board, and may open a page or a code file. Answer aloud (no "Robin" needed while a question is up) or type on the card. Progress is kept in the encrypted memory.db with spaced reviews: "Robin, what should I review?". Stop with "stop the lesson", Esc three times or the card's Stop. Mock interviews end with scores and a debrief by default; `interview: socratic` in `~/Robin/teach.md` makes them Socratic throughout. Details: [docs/TEACH.md](docs/TEACH.md). Tested: the lesson rules, routing, mark placement and memory in unit tests. Not yet tested: a lesson through the real app and a live model.

"Robin, explain your code to me" (also "explain this project", "explain the <name> code", "explain recursion to me") is a guided tour. Robin draws the architecture on the lesson board one part at a time, explains each part aloud and in a note next to it, asks one question that needs reasoning, and explains again when the answer misses. After a recap quiz it opens each part's key file in the board's code panel with notes above the lines ("Open in editor" opens it at the line), then goes deeper into the main functions. Say "next", "go deeper", "up a level", "repeat", "why?" or "slower" without "Robin"; "Robin, quiet" stops the speech. The architecture comes from a code map that Codex makes read-only and Robin checks against the files (every file and line must exist) before showing anything; it is cached per commit, so the second tour starts at once. Put a `.md` or `.txt` document in `~/Robin/docs` and Robin learns it the same way: "Robin, explain the RCM guide" tours its sections and passages, and "Robin, what does the RCM guide say about denials?" answers from that file only, with the lines it rests on. Details: [docs/TEACH.md](docs/TEACH.md) section 9.

Work that takes minutes runs as a background job: a code or document map, a question on a document, "Robin, ask ChatGPT …", or a task the planner says needs one. Robin says it started a job and about how long it takes, tells you half way and when it is late, answers "Robin, how's the job going?", cancels on "Robin, cancel the job" after a click, and goes on with the result when it is done. At most 2 jobs at once. Details: [docs/JOBS.md](docs/JOBS.md).

### Coding agents

Robin watches your Claude Code and Codex sessions. "Robin, what are my agents doing?" lists them with their state. When one needs you or finishes, a card says so ("Claude in robin is waiting for you"): open its window, or type a reply if the session has ended. "Robin, tell the robin agent to run the tests" resumes that session after you press Send (a copy of it if it is open in a terminal), sandboxed to its folder and never with your own bypass settings, and shows the reply. "Robin, ask ChatGPT about …" (or Claude, or "Robin, research …") picks a project folder on this Mac, or offers a new one under `~/Robin/projects`, runs a read-only Codex or Claude there after your pick without the project's own hooks or MCP servers, saves the answer in `~/Robin/answers` and shows it. Replies are shown, never acted on. Cards wait while Robin is busy and in quiet hours. The hooks are opt-in: turn them on in Settings, General (Robin.app has to be in Applications for that), or use the command, which also works from `build/`. `robin-hook install --dry-run` shows the exact change to `~/.claude/settings.json` and `~/.codex/config.toml`, `robin-hook install` makes it (with backups), `robin-hook uninstall` takes it back out. Details: [docs/AGENTS.md](docs/AGENTS.md). Tested: unit tests for payloads, the installer on copies of real files, discovery, cards and routing, and the hook binary against a test socket. Not yet tested: real agents calling the hook, a real resume or hand-off, and the cards through the app.

### Demo guides (P6)

Give Robin a guide and it runs the demo live: each step's talking point on a card, the element to point at inked, then the step done on screen, waiting for "next" where the guide says so. Drop a guide file on Robin's mark, run `robin-guide run demo-guide.md` from a terminal or another agent, or say "Robin, run this demo". Say "next", "back", "skip", "pause", "retry" or "stop", or press Esc twice. Sends, deletes and payments inside a step still wait for your OK. Format and rules: [docs/GUIDES.md](docs/GUIDES.md), example: [docs/guide.example.md](docs/guide.example.md). Tested: parser, runner and voice routing in unit tests, and `robin-guide` against a real robind socket. Not yet tested: a full demo through the real app.
