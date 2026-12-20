# Robin

An always-on desktop sidekick. Robin listens in the background, answers when you call it, works on your screen and in your connected services, and offers help when it sees a reason to.

Status: design. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the architecture and roadmap.

## Build and run (P1)

```bash
export PATH=$HOME/.cargo/bin:$PATH
scripts/build.sh                      # builds robind (Rust) and Robin.app (Swift), ad-hoc signed
open build/Robin.app                  # menu bar bird; say "Robin, open Calculator"
```

`Robin --audio-file <wav>` feeds a recording at real-time pace instead of the microphone. `scripts/exit-test-report.py` summarises the audit log at `~/Library/Application Support/Robin/audit.jsonl`, which holds actions and timings, never what was said.

## Diagrams while you talk (P0)

Say "Robin, start a diagram" (or "Robin, start a diagram of our onboarding flow", "Robin, draw this"). Robin opens a board in your default browser and the menu bar mark shows "Drawing… (say “stop drawing” to end)". From then on, just talk about anything: a process, a trip plan, an org chart, an architecture, a list of ideas. Robin collects each stretch of talk until a natural pause and sends it, as text, to one warm `claude -p` session on your Claude subscription (Haiku), which answers with small graph edits and picks the title. You can also tell it what to draw: "Robin, add a box called Payments", "Robin, connect Payments to Orders", "Robin, rename Orders to Checkout", "Robin, highlight the database" (red outline, yellow fill; "Robin, remove the highlight" clears it). The mark shows the words it heard and then "Drew 3 shapes" or "Nothing to draw yet". The board lays them out (ELK: left to right, top to bottom, or, for a long process, left to right in rows that wrap like lines of text, whichever fits the window best) and draws them with Excalidraw. See [docs/p0-long-process.png](docs/p0-long-process.png): a 12-step process with labelled arrows at 98% zoom instead of one row at 44% ([before](docs/p0-long-process-before.png)). A process split into phases wraps the same way: each phase wraps on its own and the phases follow one another in rows, in process order, with side notes such as a database next to the step that uses them. See [docs/p0-grouped-process.png](docs/p0-grouped-process.png): 12 steps in three phases at 105% instead of 51% ([before](docs/p0-grouped-process-before.png)). Loops, skips, branches and a database shared by several steps keep that layout: their arrows run in the gaps between rows and round the side. See [docs/p0-phased-loop.png](docs/p0-phased-loop.png): three phases with four loops and a skip at 97% (one row was 45%). Corrections and renames change the shapes already drawn. Greetings, fillers and talk about the meeting draw nothing. Commands with the wake word ("Robin, open Calculator") still work and are not sent to the model. While drawing, an order that starts with a drawing verb ("draw a circle", "let's add a box for Payments") counts as a request even without "Robin". Say "stop drawing" or "get out of drawing mode" (with or without "Robin"), or stay quiet for 10 minutes, to end it.

- The board is served by `robind` on `127.0.0.1` with a new random token in the URL each time. You can edit, export and copy it like any Excalidraw scene, but Robin's next change redraws its own shapes.
- Each board is saved as `~/Robin/boards/<date-time>.excalidraw` (opens in excalidraw.com or the Excalidraw app).
- Robin refuses to draw unless the `claude` CLI is signed in to a subscription (`apiKeySource: none`). It never uses an API key.
- The audit log records word counts and timings per turn, never text. Protocol details: [docs/PROTOCOL.md](docs/PROTOCOL.md#diagram-mode-p0).
- Test without the mic: `node board/test/p0-run.mjs --wav board/test/talk.wav --shot out.png` runs a separate `robind` and `Robin.app` on a recording (`board/test/make-talk.sh` makes it) with the board in a headless test browser, and prints the timings.

![P0 board](docs/p0-board.png)

Measured 19 Dec 2026 on `board/test/talk.wav` (a 3.5 minute two-voice `say` conversation, 29 utterances) through the real `Robin.app` and `robind`, with P1's faster recogniser, into the board in a headless browser. Speech end to the first new shape drawn, per utterance, over three runs: p50 1.23 s, 1.69 s and 1.36 s; p95 3.0 s, 2.9 s and 3.0 s. That still misses the 1.2 s / 2 s target. The final text arrives about 0.41 s after speech end. The rest is the model's first token: p50 0.63 to 0.83 s, with a tail of 1.6 to 2.4 s from the Claude service. Off-topic talk draws nothing. The whole system becomes the title, not a box. Near-duplicate labels fold into the shape already there. Loops draw as short back arrows. No arrow crosses a box. Fonts are bundled, so the board makes no requests to other hosts. If you move, rename or delete one of Robin's shapes, your change stays and the model is told about it. Report and audit log of the third run: [docs/evidence/](docs/evidence/). Not yet tried on a live mic or in your own browser.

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

Say "Robin, where is the search box?", "Robin, show me the merge button", "Robin, point to Wi-Fi", "Robin, what's this?" or "Robin, how do I make a new note?". Robin captures the display your pointer is on, asks Claude, circles the answer on screen in crimson ink and shows a one or two sentence answer under the presence mark. It also reads: "Robin, read the last message", "Robin, summarize this email", "Robin, who messaged me?" (up to four sentences, with the part it read boxed). Anything else said to Robin that is not a command goes to Look too. Right after Robin acted (8 s), a pointing question or "read the…", "summarize…" works without "Robin", and after it answers you are in a conversation for 20 s: ask the next question without "Robin". The ink fades after 8 s and the text after 8 to 40 s, by its length. "Robin, clear" or Esc removes them sooner. Esc is only taken while ink is showing.

- **Permissions.** Robin asks for Screen Recording once at launch. macOS applies the grant only after a restart: say "Robin, restart" or use "Restart Robin" in the menu. Until then a question shows a card saying so, never an answer about the wallpaper. With Accessibility granted (menu item "Allow Accessibility"), marks snap to the exact button under them. Robin never asks for Accessibility by itself.
- **Model.** Claude Code (`claude -p`) on your Claude subscription, never an API key. Default `haiku`. `ROBIN_LOOK_MODEL=sonnet` changes it. Two warmed processes wait for questions (`ROBIN_LOOK_SPARES`, about 150 MB each).
- **Privacy.** The screenshot goes to the model for that one question only and is never written to disk or logged. The audit log records timings and the number of marks. Robin's own overlay is never in any screenshot. See [docs/PROTOCOL.md](docs/PROTOCOL.md).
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

Say "Robin, make a new note that says milk", "Robin, type hello from Robin", "Robin, turn on dark mode" or "Robin, rename draft.txt to final.txt". Robin looks at the front window (screenshot and accessibility elements), asks Claude for one action, does it, looks again, and repeats until the model sees the goal reached on a fresh look. Haiku plans first and Sonnet takes over after the fourth action, after two unusable answers or when Haiku repeats itself (`ROBIN_HANDS_FAST`, `ROBIN_HANDS_STRONG`). Anything that sends, posts, pays, buys or deletes, and any text copied from the screen, waits for your OK on a card: say "yes" or "no", or press Enter or Esc. Password fields are never typed into. Touching the mouse or keyboard pauses the task ("go on" resumes), Esc twice or "Robin, stop" ends it. A task stops after 15 actions or 120 s. The audit log records step counts, outcomes and timings, never the goal or what was typed or read. Rules and messages: [docs/HANDS.md](docs/HANDS.md), [docs/PROTOCOL.md](docs/PROTOCOL.md#hands-tasks-p2).

What works: the daemon's task loop, approval rules, routing and messages, covered by unit tests with a scripted app and model. Not done yet: the app side (`act`, `choice_card`, `user_input`, elements in `screen`) is being built separately, and the exit test (`hands-eval --run`, 20 tasks in TextEdit, Notes, Calculator, Finder, System Settings, Safari and Reminders) has not been run against a live desktop.
