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

Recorded speech (macOS `say`), fed at real-time pace through the real app and daemon.

- **Exit test** (78 s: 5 × open Calculator, 5 × quit, 3 room-talk lines, two of them inside the follow-up window). Two runs. Every command ran, and every room-talk line was ignored.
  - Speech end → Calculator running: p50 263 ms and 326 ms, p95 1.43 s and 1.54 s.
  - Quits wait for the final text by design, about 1.1 s.
- **Trap test** (44 s). Robin did nothing for:
  - "close calculator" spoken in the follow-up window
  - "Robin, quit Calculator and then come eat with us"
  - "Robin said open Chess"

  "Robin." followed by "Open Chess." as a separate utterance opened Chess.

Not yet tested: the live microphone (permission prompt, device changes, real voices). A rebuild with the ad-hoc signature resets the microphone permission.
