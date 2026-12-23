# Code audit, 22 Dec 2026

Every function in Robin was read once, with its purpose, its bottleneck and its issues written down. Then the issues were fixed, and the fixes were reviewed again after they were merged.

- [FUNCTIONS.md](FUNCTIONS.md): 1,824 functions, with a bottleneck and issue ids for each. It describes the code before the fixes.
- [ISSUES.md](ISSUES.md): every issue and its state.

## Result

| Round | Issues | Fixed | Partly fixed | Left as is | Rejected on checking |
|---|---|---|---|---|---|
| Function by function | 251 | 241 | 3 | 1 | 6 |
| Review of the merged fixes | 38 | 38 | 0 | 0 | 0 |
| Drawing and pointing | 23 | 20 | 0 | 0 | 3 |
| Final release review | 15 | 15 | 0 | 0 | 0 |
| Last review of the drawing | 11 | 0 | 0 | 9 | 2 |

**Robin is not production ready yet.** The last review found nine open problems in how drawing hears speech. In four of them (LR-1, LR-5, LR-6 and LR-9) words a person said never reach the board:

- **LR-5.** "Robin, we're missing a cache. Then a worker sends the mail." is refused, and Robin asks to hear it again.
- **LR-6.** "Robin, thanks, the warehouse then sends it. The courier scans it." loses the first sentence with no message.
- **LR-9.** "Robin, highlight the payment gateway so it calls the ledger" loses the words after "so". The same happens after "for".
- **LR-1.** When the model asks to end the drawing and Robin refuses, the rest of the sentence being spoken is lost.

What else is not fully fixed:

- **PERF-1**, measured and left as it is. The speech recogniser gets audio while the room is quiet. In five quiet minutes Robin used 1.6% of one core and the recogniser 1.9%. Holding the audio back could save at most that, and could cut off the start of quiet speech.
- **PERF-3**, partly fixed. An app switch costs about 3 ms for the pattern scan, down from 35 ms (debug build, 8,000 rows). It still writes to the database twice, at about 4 ms each.
- **SRV-2**, partly fixed. "When a meeting starts" and "when the build fails" rules do not fire, because nothing reports those events yet. The example file no longer offers them, and Robin shows a card with the number of lines it cannot follow.
- **MDL-9**, partly fixed. After a usage-limit or sign-in pause Codex restarts by itself only when Claude is not there to take over.

## Benchmarks

`scripts/bench.py` runs `robind` alone, in its own empty home folder, with no model and no microphone. Both builds ran five times in turn on the same Mac (10 cores, load average 6 to 8). The table shows the median of the five. "Before" is the build of 21 Dec, "after" is `ff2da43`.

| Measure | Before | After |
|---|---|---|
| Command to action, p50 | 0.26 ms | 0.26 ms |
| Command to action, p95 | 0.64 ms | 0.67 ms |
| CPU for one partial transcript | 22.6 µs | 31.0 µs |
| CPU for one pointer or key event | 5.5 µs | 2.0 µs |
| Log written in the run | 983 KB | 65 KB |
| Memory after the run | 9.0 MB | 9.4 MB |
| Idle CPU | 0.05% or less | 0.05% or less |
| Start with a full disk | does not start | starts, and acts in 2.9 ms |

A partial transcript costs about 8 µs more than before. It cost 17.9 µs in this audit's build before the last drawing changes, so the extra time came with them. Nobody can notice it, and it is left as it is.

`robind` was never the slow part. What a person waits for is the recogniser, the pause that ends a sentence and the model.

## Drawing, measured

These numbers come from the build at `ff2da43`.

| Check | Result |
|---|---|
| 200 sentences written before the fix and kept from its author, scored by the rules alone | 157 of 193 right, 114 before the last round. 7 are ambiguous and not scored |
| 76 sentences the rules leave to the model, Codex `gpt-6.1-terra` | 76 of 76 right, first word after 1.5 s (p50) and 2.3 s (p95) |
| The same 76, Claude Haiku as the fallback | 73 of 76 right, first word after 0.8 s (p50) |
| Three recorded talks played through the app's file input | every turn drew, every pointing order was followed, 1.4 to 2.2 s from speech to the board (p50) |

Colour, size, position and line style cannot be changed by voice. Robin leaves the board as it is and does not say so.

## Checked, simulated and not checked

- **Checked by automatic tests:** the functions, the socket between the app and `robind`, start, stop and restart.
- **Simulated:** speech from recordings, with real models. No meeting with several speakers was used.
- **Not checked yet in the running app:** a live meeting with a microphone, recovery after `robind` freezes or crashes, opening at login, and the spoken code tour.
