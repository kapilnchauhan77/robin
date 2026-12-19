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
- **Quit pause trap** (`scripts/make-quit-traps.py`: wav of "Robin, quit Calculator", a pause, "and then come eat with us"): no quit at 300 and 450 ms pauses, quit at 600 ms.
- **Trap test** (44 s). Robin did nothing for "close calculator" in the follow-up window, "Robin, quit Calculator and then come eat with us" and "Robin said open Chess". "Robin." then "Open Chess." as separate utterances opened Chess, and no longer waits 2.4 s for the final.

What made it fast: the app asks the speech analyzer to finalise after 250 ms (open), 350 ms (other text) or 550 ms (quit) of quiet instead of waiting for its own 1.5 s endpoint, the model is preloaded before the first command, the debounce on an exact partial is 100 ms, and the vocabulary now includes phrases like "Robin, quit" so "quit" is heard more often. See `docs/PROTOCOL.md` for the rules.

Not yet tested: the live microphone (permission prompt, device changes, real voices, room noise).
