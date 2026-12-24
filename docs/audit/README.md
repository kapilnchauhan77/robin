# Code audit, 23 Dec 2026

This page describes the release of that day (`c316763`). Later versions change several of the open drawing problems, OP-1 to OP-14.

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
| Last review of the drawing | 11 | 9 | 0 | 0 | 2 |
| Reviews and check of the last drawing change | 14 | 0 | 0 | 14 | 0 |

**Robin is released with 14 known problems, all in how drawing hears speech** (OP-1 to OP-14 in [ISSUES.md](ISSUES.md)). None is high. The ones a person is most likely to meet:

- **OP-7.** A long pause inside an order can be misheard. "Remove the", 2 s of silence, "cache" was recognised as "remove them", and the wrong shape was deleted.
- **OP-3.** "Robin, save the order to the database" is taken for a command, and Robin asks to hear it again.
- **OP-4.** "Robin, connect Payments to", a pause, "Orders" arrives in two halves.
- **OP-1.** "Robin, thanks, also add a cache" is lost when Robin is just about to end the drawing.

Saying an order without a pause avoids OP-2, OP-4 and OP-7. "Robin, undo that" reverts a wrong change.

What else is not fully fixed:

- **PERF-1**, measured and left as it is. The speech recogniser gets audio while the room is quiet. In five quiet minutes Robin used 1.6% of one core and the recogniser 1.9%. Holding the audio back could save at most that, and could cut off the start of quiet speech.
- **PERF-3**, partly fixed. An app switch costs about 3 ms for the pattern scan, down from 35 ms (debug build, 8,000 rows). It still writes to the database twice, at about 4 ms each.
- **SRV-2**, partly fixed. "When a meeting starts" and "when the build fails" rules do not fire, because nothing reports those events yet. The example file no longer offers them, and Robin shows a card with the number of lines it cannot follow.
- **MDL-9**, partly fixed. After a usage-limit or sign-in pause Codex restarts by itself only when Claude is not there to take over.

## Benchmarks

`scripts/bench.py` runs `robind` alone, in its own empty home folder, with no model and no microphone. Both builds ran five times in turn on the same Mac (10 cores), and the table shows the median of the five. "Before" is the build of 21 Dec, "after" is the released code, `1732480`. The Mac was busy with other work (load average 15 to 24), so the times are higher than on a quiet Mac. Compare the two columns, not the absolute numbers.

| Measure | Before | After |
|---|---|---|
| Command to action, p50 | 1.11 ms | 1.23 ms |
| Command to action, p95 | 4.0 ms | 3.3 ms |
| CPU for one partial transcript | 73.8 µs | 71.4 µs |
| CPU for one pointer or key event | 19.0 µs | 4.5 µs |
| Log written in the run | 985 KB | 68 KB |
| Memory after the run | 8.2 MB | 8.5 MB |
| Start | 23 ms | 16 ms |

On a quieter Mac (load average 6 to 8) the build at `ff2da43` acted on a command in 0.26 ms (p50), the same as before.

`robind` was never the slow part. What a person waits for is the recogniser, the pause that ends a sentence and the model.

## Drawing, measured

These numbers come from the released code.

| Check | Result |
|---|---|
| `diagram-eval`, whole talks drawn by Codex `gpt-6.1-terra` | 13 of 15 right, the same two failed before the last change |
| `diagram-requests`, single orders and ends | 38 of 39 right. An indirect goodbye did not end the drawing |
| Three recorded talks played through the app's file input | every word reached the drawing (294 of 294), 2.3 to 3.2 s from speech to the board (p50) |
| A new recorded talk with a pause inside an order and a thank-you at the end | every word sent (55 of 55), pointed when asked, ended when thanked. The paused order was misheard (OP-7) |

Colour, size, position and line style cannot be changed by voice. Robin leaves the board as it is and does not say so.

## Checked, simulated and not checked

- **Checked in the running app:** the microphone starts, a killed `robind` is back after 2 s, a crashed app reopens after 22 s, and Open at login is on after its menu item is used. Force Quit is final on purpose.
- **Checked by automatic tests:** the functions, the socket between the app and `robind`, start, stop and restart.
- **Simulated:** speech from recordings, with real models. A `robind` whose main loop is stuck ends itself after 15 s, which is covered by tests only. A `robind` paused from outside is not noticed.
- **Not checked:** a live meeting with several speakers, the spoken code tour, an actual login after a restart of the Mac, and any other Mac. The app is signed with a local certificate, so it is not ready to hand to other people.
