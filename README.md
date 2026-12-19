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

Say "Robin, start a diagram" (or "Robin, draw this" / "Robin, diagram this"). Robin opens a board in your default browser and the menu bar mark shows "Drawing…". From then on, just talk: what you say about the system goes, as text, to one warm `claude -p` session on your Claude subscription (Haiku), which answers with small graph edits. The board lays them out (ELK, left to right or top to bottom, whichever fits the window) and draws them with Excalidraw. Corrections and renames change the shapes already drawn. Small talk draws nothing. Commands with the wake word ("Robin, open Calculator") still work and are not sent to the model. Say "Robin, stop drawing", or stay quiet for 10 minutes, to end it.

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
- **Quit pause trap** (`scripts/make-quit-traps.py`: wav of "Robin, quit Calculator", a pause, "and then come eat with us"): no quit at 300 and 450 ms pauses, quit at 600 ms.
- **Trap test** (44 s). Robin did nothing for "close calculator" in the follow-up window, "Robin, quit Calculator and then come eat with us" and "Robin said open Chess". "Robin." then "Open Chess." as separate utterances opened Chess, and no longer waits 2.4 s for the final.

What made it fast: the app asks the speech analyzer to finalise after 250 ms (open), 350 ms (other text) or 550 ms (quit) of quiet instead of waiting for its own 1.5 s endpoint, the model is preloaded before the first command, the debounce on an exact partial is 100 ms, and the vocabulary now includes phrases like "Robin, quit" so "quit" is heard more often. See `docs/PROTOCOL.md` for the rules.

Not yet tested: the live microphone (permission prompt, device changes, real voices, room noise).
