# P0 spike: talk, and a diagram grows

Throwaway code that tests Robin's riskiest assumption: conversation in, a diagram drawn live in Excalidraw, fast enough to keep up.

Pipeline: audio at real-time pace (a WAV file or the mic) → energy endpointer (500 ms of quiet ends an utterance) → Hex on-device speech-to-text → one long-lived streaming Claude Code session on your subscription (Haiku, low effort) → JSON diagram ops, handled line by line as they stream → Excalidraw clipboard JSON → a real ⌘V in a headless test browser.

```bash
npm install
node src/main.ts path/to/conversation.wav   # or no argument for the live mic
```

Needs `hex`, `ffmpeg` and the `claude` CLI signed in. The headless browser has its own clipboard, so your clipboard is never touched. `ROBIN_SHOW=1` shows the browser but then uses your real clipboard.

## Results (19 Dec 2026, M-series Mac)

Input: a 97 s two-voice conversation made with macOS `say`, 18 utterances, 3 of them off-topic. This is synthetic speech, not people talking live.

| Stage | p50 | p95 |
|---|---|---|
| Speech end → transcript (includes the 500 ms end-of-speech wait) | 0.74 s | 0.81 s |
| Speech end → first model token | 1.65 s | 1.94 s |
| Speech end → shape on the canvas | 1.98 s | 2.07 s |
| One paste into Excalidraw | ~55 ms | |

All 3 off-topic utterances (coffee, a football game) were skipped. The other 15 produced a 13-box diagram with notes and arrows. The earlier prototype took 30 to 140 s for one shape.

Not yet tested: the live microphone path, real people talking over each other, and the native-app paste into a browser the user owns.
