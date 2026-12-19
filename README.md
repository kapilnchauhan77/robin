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

Say "Robin, where is the search box?", "Robin, show me the merge button", "Robin, point to Wi-Fi", "Robin, what's this?" or "Robin, how do I make a new note?". Robin captures the display your pointer is on, asks Claude, circles the answer on screen in crimson ink and shows a one or two sentence answer under the presence mark. The ink and text fade after 8 s. "Robin, clear" or Esc removes them sooner. Esc is only taken while ink is showing.

- **Permissions.** The first question asks for Screen Recording. Until it is granted, Robin says so and the menu has an "Allow Screen Recording" item. With Accessibility granted (menu item "Allow Accessibility"), marks snap to the exact button under them. Robin never asks for Accessibility by itself.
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
