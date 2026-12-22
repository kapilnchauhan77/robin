# Code audit, 22 Dec 2026

Every function in Robin was read once, with its purpose, its bottleneck and its issues written down. Then the issues were fixed, and the fixes were reviewed again after they were merged.

- [FUNCTIONS.md](FUNCTIONS.md): 1,824 functions, with a bottleneck and issue ids for each. It describes the code before the fixes.
- [ISSUES.md](ISSUES.md): every issue and its state.

## Result

| Round | Issues | Fixed | Partly fixed | Open | Rejected on checking |
|---|---|---|---|---|---|
| Function by function | 251 | 241 | 3 | 1 | 6 |
| Review of the merged fixes | 38 | 38 | 0 | 0 | 0 |
| Drawing and pointing | @DRAW@ |
| Final release review | 15 | 15 | 0 | 0 | 0 |

What is not fully fixed:

- **PERF-1**, open. The speech recogniser gets audio while the room is quiet. @PERF1@
- **PERF-3**, partly fixed. An app switch costs about 3 ms for the pattern scan, down from 35 ms (debug build, 8,000 rows). It still writes to the database twice, at about 4 ms each.
- **SRV-2**, partly fixed. "When a meeting starts" and "when the build fails" rules do not fire, because nothing reports those events yet. The example file no longer offers them, and Robin shows a card with the number of lines it cannot follow.
- **MDL-9**, partly fixed. After a usage-limit or sign-in pause Codex restarts by itself only when Claude is not there to take over.

## Benchmarks

`scripts/bench.py` runs `robind` alone, in its own empty home folder, with no model and no microphone. Both builds ran three times in turn on the same Mac (10 cores, load average about 6). The table shows the median of the three.

| Measure | Before | After |
|---|---|---|
| Command to action, p50 | 0.28 ms | 0.24 ms |
| Command to action, p95 | 0.99 ms | 0.67 ms |
| CPU for one partial transcript | 22.6 µs | 17.9 µs |
| CPU for one pointer or key event | 5.0 µs | 2.0 µs |
| Log written in the run | 983 KB | 64 KB |
| Memory after the run | 9.0 MB | 9.1 MB |
| Idle CPU | 0.05% or less | 0.00% |
| Start with a full disk | does not start | starts, and acts in 3.9 ms |

`robind` was never the slow part. What a person waits for is the recogniser, the pause that ends a sentence and the model.

@LIVE@
