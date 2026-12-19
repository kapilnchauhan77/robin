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
| `screen` | `id` (from `capture_screen`), `image_b64` (base64 JPEG, at most 1280 px wide), `media_type`, `width`, `height` (image pixels), `display` `{x,y,w,h}` (the captured display in global points, top-left origin), `scale` (pixels per point), `pointer` `{x,y}` (global points), `front_app` (string), `t_captured` (float); or `error` (`denied`, `capture_failed`, ...) instead of the image | the display the pointer is on, without Robin's own windows |
| `ink_shown` | `id`, `t_shown` (float), `snapped` (int) | the overlay drew the marks of `ink{id}`. `snapped` = marks moved onto a real UI element through Accessibility |

## Daemon → app

| type | fields | meaning |
|---|---|---|
| `presence` | `state`: `idle` / `listening` / `heard` / `acting` / `done` / `error`, `label` (string or null, at most 40 chars) | what the presence mark shows |
| `action` | `id` (string), `kind`, plus kind fields | do something on the Mac |
| `capture_screen` | `id` | capture the display under the pointer and answer with `screen` |
| `ink` | `id`, `marks` (list), `ttl_ms` | draw the marks on top of the screen. Each mark: `kind` (`circle` / `box` / `arrow` / `underline` / `label`), `x`, `y`, `w`, `h` (global points, top-left origin, the element's box), `text` (optional, at most 40 chars). A new `ink` replaces the old one |
| `card` | `text`, `ttl_ms`, `error` (bool) | show the text on dark glass under the presence mark, at most 3 lines |
| `clear_ink` | | remove the ink and the card |

Action kinds in v1:

| kind | fields | app does |
|---|---|---|
| `open_app` | `path` (absolute path of the .app) | `NSWorkspace.openApplication(at:)`, activate it, report when running |
| `quit_app` | `bundle_id` | ask the running app to quit (normal quit, so it can ask to save) |
| `open_url` | `url` (https only) | open in the default browser |

## Daemon rules (v1)

- **Attention.** An utterance is for Robin when "Robin" (or "Robyn", a spelling the recogniser produces for the name), "hey Robin" or "OK Robin" (case and punctuation ignored, inside one sentence) comes at the start of the utterance or at the start of its last sentence. Nothing else counts: "Okay. Robin said open Music. Later." is ignored. An utterance that is only the wake word ("Robin.", "Hey Robin") opens the follow-up window. The follow-up window also opens after an utterance that was for Robin and ran a command, and lasts 8 s. In the window an utterance needs no wake word, but only low-risk actions (`open_app`, `open_url`) run, and only on the final text. A medium-risk action (`quit_app`) always needs the wake word in its own utterance. Everything else is ignored: it is counted, never stored. Transcript messages with an utterance id lower than the highest seen are dropped.
- **Commands (T0 grammar, no model).** `open|launch|start <app or site>`, `quit|close <app>`. App names match installed apps in `/Applications`, `/Applications/*/`, `/System/Applications`, `/System/Applications/Utilities`, `~/Applications`, without case or punctuation. Sites come from a fixed list (Excalidraw, Canva, Miro, tldraw, Linear, YouTube, Gmail and more). A site wins over a loose app match.
- **Near-miss names.** Only for `open`, never for `quit`. When the target matches no app or site exactly, a short alias table of known mishearings (e.g. "excalidra", "excalibur" → Excalidraw) is tried, then a fuzzy match against site names and installed app names: Damerau-Levenshtein distance at most 2 and at most 25% of the longer name, for targets of at least 5 characters, and only when exactly one candidate is best with the runner-up at least 2 edits worse. A near-miss is not an exact match, so it runs on the final text only, never on a partial. The label shows the resolved name ("Open Excalidraw").
- **Feedback labels.** An utterance that is only the wake word sends `listening` with label "Listening…" and holds it for the 8 s follow-up window, then `idle`. An utterance for Robin whose final text is a command verb with an unknown target sends `error` with `No app called <Target>` (title-cased, at most 40 chars), then `idle` after 2.5 s. One whose final text is not a command sends `error` "I can only open and quit apps for now", then `idle` after 2.5 s. Follow-up-window utterances without the wake word and utterances without the wake word stay silent (`idle` at most).
- **Fast finals (app side).** The recogniser closes an utterance only after about 1.5 s of quiet. When the app's own energy tracker has seen quiet after speech for 250 ms (text shaped "Robin <open|launch|start> <target>"), 550 ms (text shaped "Robin <quit|close> <target>"), 350 ms (any other text) or 1000 ms (only a wake word, since the command usually follows a short pause), it asks the analyzer to finalise, so `final: true` arrives about 50 ms later. A pause longer than that inside one sentence splits it into two utterances. Quit waits longest because it can lose unsaved state: "Robin, quit Calculator", a pause of 300 or 450 ms, "and then come eat with us" stays one sentence and runs nothing (a 600 ms pause does not, and quits). Quit therefore finishes about 0.6 s after speech ends.
- **Verb and name mishearings.** `quick` and `quiz` count as `quit` (still needs the wake word and an exact app name, final only). App names match without regard to spacing ("text edit" is TextEdit). A short table maps recogniser words to installed apps ("chase" to Chess, "note" to Notes) and counts as a near-miss: final only.
- **When to act.** On the final text: any resolved command. On a partial text, only when all hold: the target is an exact app or site name (not a prefix match), the kind is `open_app` or `open_url`, the message that set the command text, or a later one, carried a non-null `t_speech_end` (the speaker paused after the words), and 100 ms passed since the last text change. So the app must send a transcript message when `t_speech_end` becomes known, even if the text did not change. `quit_app` and prefix matches run only on final. A fragment glued onto the last word ("calculatorcul") that resolves to nothing keeps the earlier command and its clock, unless the text is final. Each utterance runs at most one command.
- **Safety.** Each action kind has a risk class (`open_app`, `open_url`: low; `quit_app`: medium). In v1 low and medium run without asking (medium only with the wake word, see Attention). Anything higher is refused until approvals exist.
- **Audit.** Every action is appended to `~/Library/Application Support/Robin/audit.jsonl`: `{t, kind, target, ok, error, ms: {speech_end_to_heard, speech_end_to_dispatch, speech_end_to_done}}`. `speech_end_*` uses the first `t_speech_end` received after the command text was last set, and is null when none arrived before the record was written. Records of finished actions wait for the utterance to end (at most 2 s), and are flushed when the app disconnects or the daemon stops (unfinished actions: error `disconnected` / `shutdown`). An action with no result after 30 s is recorded as a `timeout`. Ignored utterances are counted (`{t, kind:"ignored", words:n}`). The text of what was said is never written anywhere.
- **Single instance.** `robind` holds an exclusive lock on `robind.lock` next to the socket. A second daemon in the same directory exits with status 2 and leaves the socket alone.

## Look: questions about the screen

- **Grammar.** With the wake word only: "where is / where's / where do I …", "show me …", "point to / at / out …", "what's this / what is that / what am I looking at", "how do I / how can I …", "find the / find my …", "help me find …", "highlight …", "circle …". "Robin, clear" (or "never mind", "hide that") removes the ink.
- **Flow.** A pause after a whole question (a transcript with `t_speech_end`) sends `capture_screen` at once. When the wording has held for 300 ms the model is asked on that screenshot. The final text decides: the same wording keeps that answer, a new wording asks again on the same screenshot, and a final that asks nothing drops it silently. Nothing is drawn before the final text. The presence mark shows "Looking…", then the marks (`ink`), then the answer (`card`). Ink and card fade after 8 s, on "Robin, clear", or on Esc while they are visible.
- **Model.** `claude -p` in stream-json mode on the user's Claude subscription. Every API-key variable is removed from its environment and the session must report `apiKeySource: "none"`. No CLAUDE.md or project context is loaded. Each question gets a fresh process, started and warmed ahead of time (`ROBIN_LOOK_SPARES`, default 2, about 150 MB each). `ROBIN_LOOK_MODEL` picks the model (default `haiku`). The answer is JSON `{"marks":[…],"say":"…"}` in image pixels. robind validates each mark, clamps it to the image, keeps at most 4, and maps it to screen points (`display.x + x * display.w / width`). The marks go out as soon as their array is complete, before `say` finishes.
- **Snapping.** With Accessibility granted, the app moves each mark onto the smallest control under its centre (`AXUIElementCopyElementAtPosition`, then up to 4 parents) when that element's size is close to the model's box. Without it the model's box is used. Robin never asks for Accessibility on its own: the menu has an item for it.
- **Errors** show as a short card: no Screen Recording ("I can't see the screen — allow Screen Recording in the Robin menu."), no model, no answer, timeouts (screen 5 s, model 20 s).
- **Privacy.** The screenshot is sent to the model for that one question only, in one model process that ends after the answer. robind keeps it in memory until the answer and never writes it to disk or logs it. The app never writes it to disk. The audit records `{t, kind:"look", ok, error, model, marks, snapped, speculative, attempts, ms:{speech_end_to_capture, speech_end_to_model_first_token, speech_end_to_model_done, speech_end_to_ink}}`, never the question, the answer or the image. The overlay and card windows are excluded from every screen capture (`sharingType = .none`), including Robin's own.
