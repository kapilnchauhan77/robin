# Robin.app ⇄ robind protocol (v1)

`robind` listens on a Unix socket at `~/Library/Application Support/Robin/robind.sock` (directory mode 0700, socket mode 0600). `Robin.app` starts `robind` from its own bundle (`Contents/MacOS/robind`) and connects. There is one connection at a time. A new connection replaces the old one.

## Framing

Each message is a 4-byte big-endian unsigned length followed by that many bytes of UTF-8 JSON (one object). Maximum 1 MiB. Every object has a `"type"` string. Unknown types are ignored, and unknown fields too.

Times are `t…` fields: Unix epoch milliseconds as a float (sub-millisecond precision). Both processes run on the same Mac, so their clocks agree.

## App → daemon

| type | fields | meaning |
|---|---|---|
| `hello` | `version` (string), `pid` (int) | first message on connect |
| `transcript` | `utterance` (int, increasing), `text` (string), `final` (bool), `t_speech_end` (float or null), `t_heard` (float) | the latest words of one utterance so far. Sent on every change. `final` = the recogniser closed the utterance. `t_speech_end` = when the speaker last went quiet, computed from audio frames. It is non-null only while the speaker has been quiet for at least 100 ms at `t_heard`, and null while speaking. `t_heard` = when this text came out of the recogniser |
| `front_app` | `name`, `bundle_id` (string or null) | the frontmost app changed |
| `action_result` | `id` (string), `ok` (bool), `error` (string or null), `t_done` (float) | an action finished. For `open_app`: the app is running |

## Daemon → app

| type | fields | meaning |
|---|---|---|
| `presence` | `state`: `idle` / `listening` / `heard` / `acting` / `done` / `error` / `drawing`, `label` (string or null, at most 40 chars) | what the presence mark shows. `drawing`: diagram mode is on (calm blue mark, no pulse, label "Drawing…") |
| `action` | `id` (string), `kind`, plus kind fields | do something on the Mac |

Action kinds in v1:

| kind | fields | app does |
|---|---|---|
| `open_app` | `path` (absolute path of the .app) | `NSWorkspace.openApplication(at:)`, activate it, report when running |
| `quit_app` | `bundle_id` | ask the running app to quit (normal quit, so it can ask to save) |
| `open_url` | `url` (https, or http to `127.0.0.1` for Robin's board) | open in the default browser |

## Daemon rules (v1)

- **Attention.** An utterance is for Robin when "Robin", "hey Robin" or "OK Robin" (case and punctuation ignored, inside one sentence) comes at the start of the utterance or at the start of its last sentence. Nothing else counts: "Okay. Robin said open Music. Later." is ignored. An utterance that is only the wake word ("Robin.", "Hey Robin") opens the follow-up window. The follow-up window also opens after an utterance that was for Robin and ran a command, and lasts 8 s. In the window an utterance needs no wake word, but only low-risk actions (`open_app`, `open_url`) run, and only on the final text. A medium-risk action (`quit_app`) always needs the wake word in its own utterance. Everything else is ignored: it is counted, never stored. Transcript messages with an utterance id lower than the highest seen are dropped.
- **Commands (T0 grammar, no model).** `open|launch|start <app or site>`, `quit|close <app>`. App names match installed apps in `/Applications`, `/Applications/*/`, `/System/Applications`, `/System/Applications/Utilities`, `~/Applications`, without case or punctuation. Sites come from a fixed list (Excalidraw, Canva, Miro, tldraw, Linear, YouTube, Gmail and more). A site wins over a loose app match.
- **When to act.** On the final text: any resolved command. On a partial text, only when all hold: the target is an exact app or site name (not a prefix match), the kind is `open_app` or `open_url`, the message that set the command text, or a later one, carried a non-null `t_speech_end` (the speaker paused after the words), and 200 ms passed since the last text change. So the app must send a transcript message when `t_speech_end` becomes known, even if the text did not change. `quit_app` and prefix matches run only on final. A fragment glued onto the last word ("calculatorcul") that resolves to nothing keeps the earlier command and its clock, unless the text is final. Each utterance runs at most one command.
- **Safety.** Each action kind has a risk class (`open_app`, `open_url`: low; `quit_app`: medium). In v1 low and medium run without asking (medium only with the wake word, see Attention). Anything higher is refused until approvals exist.
- **Audit.** Every action is appended to `~/Library/Application Support/Robin/audit.jsonl`: `{t, kind, target, ok, error, ms: {speech_end_to_heard, speech_end_to_dispatch, speech_end_to_done}}`. `speech_end_*` uses the first `t_speech_end` received after the command text was last set, and is null when none arrived before the record was written. Records of finished actions wait for the utterance to end (at most 2 s), and are flushed when the app disconnects or the daemon stops (unfinished actions: error `disconnected` / `shutdown`). An action with no result after 30 s is recorded as a `timeout`. Ignored utterances are counted (`{t, kind:"ignored", words:n}`). The text of what was said is never written anywhere.
- **Single instance.** `robind` holds an exclusive lock on `robind.lock` next to the socket. A second daemon in the same directory exits with status 2 and leaves the socket alone.

## Diagram mode (P0)

- **Start and stop.** "Robin, start a diagram" (also "draw this", "diagram this", "start drawing", "make a diagram") turns it on. "Robin, stop drawing" (also "stop the diagram", "end the diagram", "finish the diagram") or 10 minutes without speech turns it off. Each needs the wake word in its own utterance and runs on the final text. Off by default.
- **While on.** The mark stays visible as `drawing` / "Drawing…" (an `idle` from the engine is sent as `drawing`). Every utterance without the wake word goes, as text, to the drawing model. Utterances with the wake word, and any utterance the engine ran a command for, do not. Normal commands keep working. Each utterance may send one early piece: the partial text at the first pause, if it has at least 5 words (`t_speech_end` set, text unchanged 100 ms, quiet 250 ms). Its last words may be cut off. When the utterance ends, the whole sentence goes again as `Complete: …` if it says more than the early piece. A short utterance waits for its final text, or 1.5 s of quiet without one. Fillers ("yeah", "okay") are not sent.
- **Model.** One warm `claude -p` process (Haiku, low effort, stream-json in and out, no tools, no CLAUDE.md files, `ANTHROPIC_API_KEY`-style variables removed). Drawing stops unless the CLI reports `apiKeySource: "none"` (the user's subscription). One turn at a time: what is heard during a turn goes in the next one. After 12 turns, or when replies slow down, a fresh session seeded with the graph and the last 4 things said takes over between turns (it is warmed from turn 10). A session that dies or hangs (20 s) is replaced and its turn retried. Three failures in a row stop drawing.
- **Ops** (JSON lines from the model, applied the moment each line is complete): `{"node":{"id","label","kind","group"}}` adds or updates a node (kind: `box` / `actor` / `store` / `decision` / `note`), `{"del":"id"}`, `{"edge":{"from","to","label"}}`, `{"unedge":{"from","to"}}`, `{"group":{"id","label"}}`, `{"skip":true}`. No coordinates. Limits: 80 nodes, 160 edges, 16 groups, ids 40 chars, labels 48 chars.
- **Board.** `robind` serves the board page on `127.0.0.1`, random free port, from `Robin.app/Contents/Resources/board`. Every HTTP and WebSocket request must start with `/<token>/` (32 random hex characters, new for each drawing) and carry `Host: 127.0.0.1:<port>`. The WebSocket also needs `Origin: http://127.0.0.1:<port>`. A new drawing closes the old pages (close code 4001). The page's CSP allows only this server. The board opens in the default browser through `open_url`. `ROBIN_BOARD_NO_OPEN=1` prints the URL to stderr instead (tests).
- **Board WebSocket** (JSON text frames). Daemon → page: `{"type":"graph","rev":n,"graph":{nodes,edges,groups}}` after every change (also on connect), `{"type":"status","text"}`. Page → daemon: `{"type":"drawn","rev":n,"t":epoch_ms}` when revision `n` is painted, `{"type":"scene","data":"<.excalidraw JSON>"}` after changes (Robin's or the user's, debounced 0.8 s). The page lays the graph out with ELK (layered, orthogonal edges, groups as clusters, model order kept) and draws it with Excalidraw. Robin's elements have ids starting `rb-` and change in place. Elements the user adds are kept.
- **Saving.** `~/Robin/boards/<yyyy-mm-dd-hhmmss>.excalidraw` (mode 0600), written 1 s after a change and when drawing stops: the page's scene plus `"robin":{"graph":…}`. Edits made on the page after "stop drawing" are still saved until the next drawing starts. `ROBIN_BOARDS_DIR` overrides the folder.
- **Audit.** `{kind:"diagram_start"}`, `{kind:"diagram_end", reason, turns, skipped, sessions, nodes, edges, groups, ms_total}`, `{kind:"diagram_error", error}`, and per turn `{kind:"diagram_turn", session, turn, pieces, words, ops, changed, skipped, bad_lines, error, ms:{speech_end_to_sent, speech_end_to_first_token, speech_end_to_first_op, speech_end_to_drawn, sent_to_first_token}}`. `speech_end` is that of the first piece in the turn. No text is written.
