# P0 spike: talk, and a diagram grows

**Superseded.** P0 now runs inside Robin: see `crates/robind/src/diagram/` (daemon side), `board/` (the board page) and the P0 section of the top-level README. This folder is kept as the record of the spike.

Throwaway code that tests Robin's riskiest assumption: conversation in, a diagram drawn live in Excalidraw, fast enough to keep up.

Pipeline: audio at real-time pace (a WAV file or the mic) → energy endpointer (500 ms of quiet ends an utterance) → Hex on-device speech-to-text → one long-lived streaming Claude Code session on your subscription (Haiku, low effort) → JSON diagram ops, handled line by line as they stream → Excalidraw clipboard JSON → a real ⌘V in a headless test browser.

```bash
npm install
node src/main.ts path/to/conversation.wav   # or no argument for the live mic
```

Needs `hex`, `ffmpeg` and the `claude` CLI signed in. The headless browser has its own clipboard, so your clipboard is never touched. `ROBIN_SHOW=1` shows the browser but then uses your real clipboard.

## Results (19 Dec 2026, Apple silicon Mac)

Input: a 97 s two-voice conversation made with macOS `say`: 18 utterances, 3 of them off-topic (coffee, a football game). This is synthetic speech, not people talking live. Every number below is printed by `src/main.ts`. Percentiles are nearest-rank. Speech end is taken from the audio frame where speaking stopped. "Drawn" is stamped after Excalidraw renders the paste.

Two runs of the same file, after the review fixes:

| Stage | Run A p50 / p95 | Run B p50 / p95 |
|---|---|---|
| Speech end → transcript (includes the 500 ms end-of-speech wait), n=18 | 0.75 / 0.81 s | 0.75 / 0.84 s |
| Speech end → first model token, n=18 | 1.35 / 1.41 s | 1.67 / 2.21 s |
| Speech end → drawn on the canvas, n=15 | 1.52 / 1.61 s | 1.88 / 2.45 s |
| One paste into Excalidraw | | 0.05 / 0.07 s (n=34) |

Both runs skipped all 3 off-topic utterances and none of the on-topic ones. There were no failed turns, unparsable lines, rejected ops or dropped utterances. Run B drew 40 shapes (boxes, notes and arrows): [result.png](result.png). For comparison, the earlier prototype took 30 to 140 s to draw one shape.

The run refuses to start unless the `claude` CLI reports `apiKeySource: none`, which means it is on the subscription.

## Limits

- Model time varies from run to run by about 0.3 to 0.8 s at p95.
- The one session keeps the whole conversation, so turns will slow down as a talk gets longer. 97 s does not show this.
- Some arrows still cross boxes. Layout is the model's choice on a fixed grid.
- Not yet tested: the live microphone, people talking over each other, drawing in a browser the user owns.
