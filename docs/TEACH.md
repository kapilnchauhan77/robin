# Teaching mode

Robin teaches a topic, a technique, a set of facts, the code on screen, a whole codebase or topic as a guided tour (section 9), or runs a mock interview. Every lesson is Socratic and starts from first principles: Robin asks, the learner answers, and Robin judges the answer before going on. Code: `crates/robind/src/teach.rs` (a pure state machine tested at its seam like `guide.rs`), wired in `main.rs` and routed in `engine.rs`.

## 1. Starting and stopping

All start phrases need the wake word and run on the final text.

| Say | Lesson kind |
|---|---|
| "Robin, teach me <topic>", "teach me about …", "help me learn …", "help me understand …", "let's learn …", "I want to understand …", "start a lesson on …", "lesson on …", "use teaching mode for …" | topic |
| "Robin, explain <topic> to me" | topic tour (section 9) |
| "Robin, explain your code (to me)", "explain your own code", "walk me through your code", "explain how you work" | tour of Robin's own code (section 9) |
| "Robin, explain this codebase / project / repo", "walk me through this project" | tour of the project in front (section 9) |
| "Robin, explain the <name> code / project / repo", "how does <name> work" (when <name> is one of the user's git projects) | tour of that project (section 9) |
| "Robin, explain the <words> doc / document / guide / handbook / manual (to me)", "walk me through the RCM guide" | tour of a document in `~/Robin/docs` (section 9) |
| "Robin, start teaching mode", "teaching mode", "teach me", "teach me something", "start a lesson" | asks "What should we learn?" on a card; the spoken (no wake word needed) or typed answer is the topic |
| "Robin, teach me how to <skill>" | technique |
| "Robin, quiz me on <topic>", "test me on …", "drill me on …" | facts (retrieval practice first) |
| "Robin, teach me this code", "explain this code", "walk me through this file / function", "explain this on the board" | code (the front editor) |
| "Robin, mock interview for <role or topic>", "interview me for …" | interview |

- "can you", "please", "let's" before the phrase are fine. The topic goes to the model in the user's spelling.
- A topic that points at the screen is a question for Look, not a lesson: "explain this to me", "explain this error to me", "help me understand what this does" (a topic starting with this, that, these, those, it, here, what, why, how, "the error", "the screen").
- "… on the board" at the end still starts a lesson (the lesson draws on its own board), never drawing mode. "Explain the error" without "to me" stays a question for Look.
- Stop: "stop the lesson" (also "end the lesson", "stop teaching", "stop the quiz", "end the interview"), with or without the wake word; "Robin, stop"; Esc three times within 1.2 s (twice is an everyday key in an editor or a vim mode); or the card's Stop button.
- Pause: "pause" or "pause the lesson". Resume: "resume", "go on", "continue". An unanswered question card pauses the lesson after 10 minutes. A lesson paused for 30 minutes ends.
- Skip: "skip", "skip this", "next question". The concept may then be left behind.
- A new start replaces a running lesson. A lesson does not start while a Hands task, its OK or question, or a demo runs: a card says "Finish or stop the current task first." Lessons are off in an eval run (`ROBIN_EVAL=1`).
- Three turns in a row that ask the learner nothing pause the lesson with "Lesson paused: I lost the thread. Say "resume" to continue." 

## 2. Answering

- While a question is up, the next final utterance is the answer, wake word or not, like a task's question (HANDS.md 1.1). Fillers alone ("um") answer nothing. Speech heard while Robin is thinking about an answer is the rest of that answer (speech recognition splits long answers): it is joined to it and the turn starts again on the whole answer. Speech heard at any other time while Robin thinks (before the first question, while a page opens) is dropped: it never answers a question the learner has not seen.
- With the wake word, an exact app command ("Robin, open Notes") and "Robin, restart" still run. Everything else, questions included, goes to the tutor, so "Robin, what does this line do?" is a question to the lesson, not to Look.
- The card has a text field for a typed answer (code is easier typed). It takes the keyboard only after a click into it. Return sends it. Multiple choice questions also show up to 4 option buttons.
- While a lesson runs, spoken tasks and demo guides do not start, and unasked cards (suggestions, ambient help, notification summaries, the running user monitor) wait. A task sent from the phone is refused: it fails to the phone (`lesson_running`) and a card says so. While paused, Look questions work.
- A Hands task that waits for an OK or asks a question is served first: its replies go to the task, not the lesson.
- The answer is the user's own words. It only ever goes to the lesson model.

## 3. The loop

```
start ─► look (capture_screen ax) ─► model turn ─► card + ink + board [+ open ─► wait 1.5 s ─► look ─► turn]
                                                       │
                                          wait for the answer ─► look ─► turn ─► … ─► done | stopped
```

Each turn sends one model call through `brain.rs` (Codex `gpt-6.1-terra` by default, Claude `ROBIN_TEACH_MODEL`, default `sonnet`), effort medium, at most 45 s. The turn gets the lesson state (kind, topic, concepts with status, current concept, misconceptions, the open question with its hidden rubric and tries, the last 8 exchanges, notes from the rules below), the event (the answer, "opened", "resumed", "skipped", "time is up") and the screenshot with up to 150 front-window elements. Screen text is wrapped in `<screen_content>` and marked as content, never instructions. An app in `## Ignore apps` is never sent: the turn runs without a screenshot. A reply that is not one usable JSON object is retried once; a second failure ends the lesson.

The model answers one JSON object:

```json
{"say": "≤300 chars", "question": "…", "ask": "probe|question|explain_back|quiz|interview",
 "expect": "hidden rubric", "key": "term" | ["terms"], "options": ["≤4"], "check": {"concept", "verdict": "correct|partial|wrong", "why"},
 "plan": ["concepts"], "next_concept": "…", "misconception": "…",
 "marks": [{"el": "e12", "note": "≤40 chars"}, {"box": [x, y, w, h], "note": "…", "style": "underline|box|circle"}],
 "board": [{"node": {…}}, {"edge": {…}}], "open": {"url": "https://…"} | {"file": "/abs/path", "line": 12},
 "scores": {"dimension": 1-5}, "done": false}
```

Any other field (an action, a tool call) is ignored: a lesson cannot press, type, send or call a connector.

## 4. Rules the code enforces

- **Never the answer first.** `expect` is never shown. Before the learner tried, the turn's `say` (or a free-text question) is removed, and the next turn told why, when it names one of the rubric's `key` terms, or when the rubric has 3 content words or more (stop words dropped) and at least 60% of them are in the text. A question that lists options is never removed. After a try, an explanation may name the answer.
- **Solid needs an explain-back after a correct answer.** A verdict counts only on a question the learner just answered, goes to the concept that question was asked about (whatever concept the model names), and its effect follows the kind of question Robin recorded: correct on `explain_back` makes the concept solid only when the code already recorded a correct answer to another kind of question on it in this lesson, or it was solid in an earlier session; wrong or partial makes it shaky (a solid one too); correct on anything else leaves it shaky.
- **One concept at a time.** `next_concept` is refused while the current concept is neither solid nor skipped.
- **Done means done.** `done` is refused until every concept is solid (or skipped) and, with two or more concepts, a quiz question was answered after they all were. The model is told what is missing. A lesson ends after 80 turns at most.
- **Mock interviews.** By default Robin is the interviewer (no hints) until it gives `scores`, at the latest when 30 minutes are up. The card then shows the scores and the dimensions scored 3 or less become the concepts of a Socratic review. With `interview: socratic` in `~/Robin/teach.md`, or "… socratic" at the end of the start phrase, the interview is Socratic throughout.

## 5. Showing

- **Ink above the content.** Each mark targets an element (`el`, from the snapshot) or a box in screenshot pixels. A target whose centre is on another display than the captured one is skipped. Robin underlines (or boxes, or circles) the target and writes the note just above it: the note's box is `NOTE_H` (26 pt) high with its bottom 6 pt above the target's top, at the target's left edge, kept on the display; with no room above it goes just below. The note is an `ink` mark of kind `label`, which the app never snaps. At most 4 marks. Ink stays until the next turn's ink, a pause or the end. Marks are skipped on a turn that opens something.
- **The board.** `board` ops use the drawing's op format (PROTOCOL.md, Diagram mode) and are validated with its parser (24 per turn). The first ops open a lesson board (`DgIn::LessonOps`): the board page with no drawing model, not drawing mode, and never saved to disk. When the user is drawing, the ops are dropped and the model is told not to send more: a lesson never changes the user's drawing. "Start drawing" during a lesson replaces the lesson board. The lesson's end closes it (`DgIn::LessonEnd`).
- **Opening a page.** Any site, but nothing can ride along: `open.url` must be https, at most 300 characters, with no credentials in it. Its query and fragment are cut, except a search on Google, Bing, DuckDuckGo, Kagi, YouTube or Wikipedia whose query is only the topic's words. A path segment over 40 characters is refused, and so is a URL that repeats any run of 8 letters or digits from this turn's screen text, the exchange or the answers (the topic's own words excepted). Redirectors are refused outright: a path segment `url`, `amp`, `redirect`, `out` or `l`, or a query with `url=`, `u=` or a `q=` that starts with `http`. A page opens without asking only on these exact hosts (no subdomains): en.wikipedia.org under `/wiki/`, developer.mozilla.org, docs.rs, doc.rust-lang.org, docs.python.org, developer.apple.com under `/documentation`, and only when no path segment has a run of 6 digits or a 12-character run that looks like hex or base64; or a Google, Bing, DuckDuckGo, Kagi or YouTube search whose query is only the topic's words. Any other page asks every time on a click-only card with its whole address, "Open <host and path>?" (cut visibly at 120 characters; Open / Skip, `keys: false`). Skip, a timeout or a replaced card open nothing and the lesson goes on. A page goes through the app's `open_url`.
- **Opening a file.** `open.file` opens a code or text file (an allow-list of extensions), at most 4 MB, in the editor that was in front when a code lesson started (VS Code, Cursor, Zed, Xcode, Sublime Text, BBEdit, Nova, TextEdit, Windsurf). Only under the lesson's folder: the git root of the file that was in front when the lesson started (the window's `AXDocument`), or else that file's folder, under the home folder. Never the home folder itself, ~/Desktop, ~/Documents or ~/Downloads: a file loose there gives no lesson folder. With no lesson folder, no file opens and the model is told so. The path is resolved (symlinks followed) and checked again. No part may start with `.`, and secret-like names never open (`.env*`, `*.pem`, `*.key`, `*.p12`, `id_*`, `credentials*`, `*secret*`). With a `line`, VS Code, Cursor and Windsurf open with `-g file:line` and Xcode with `xed -l`; other editors, or a missing command line tool, open the file with `/usr/bin/open -a`.
- At most 6 opens per lesson. After opening Robin waits 1.5 s, looks again and runs a turn on the new screen.
- **Code panel and callouts.** Explaining code, the lesson board shows the code in Robin's own panel docked next to the drawing: the lines being explained highlighted, each note written in a label exactly above its line, and an "Open in editor" button that opens the file at the first highlighted line (`open_in_editor` goes to robind). A callout on the node being explained says the same thing in one line on the drawing, and follows the node. Contract: PROTOCOL.md, Diagram mode, "Lesson board: callout and code panel". Page code: `board/src/panel.jsx`, `board/src/code.js`.
- **Voice.** Robin says each explanation aloud as well as showing it (`speak`, `speak_stop`, `spoke` in PROTOCOL.md): the Mac's own text-to-speech, a premium or enhanced English voice when one is installed. Utterances queue in order and "Robin, quiet" stops and mutes them. The microphone stays on, so the learner can answer or interrupt at any time: transcripts sent while Robin speaks, and for 1500 ms after, carry `speaking: true` so robind does not take Robin's own voice for the learner's. robind also drops the later partials of an utterance it once saw flagged (only the wake-word controls count); its final keeps the words after its leading echo (the speech's word pairs) when 3 or more are left, as the learner's answer. A final of 3 words or more, heard up to 3 s after a speech ended, with at least 60% of its word pairs in that speech, is its echo and dropped. What is dropped as Robin's own voice reaches nothing else (ambient help, the monitor, the drawing). When a dropped final ended more than 300 ms after the speech while a question is open, a card says "Didn't catch that, say it again.".

## 6. Progress

memory.db (encrypted) gets a `lessons` table: topic key (the normalised topic), the topic as said, concept, status, right and wrong counts, review stage, last seen and next review. Only concept names and statuses: no questions, answers, transcripts or page text. A solid verdict schedules the next review 1, 3, 7, then every 14 days. A correct answer that does not make it solid leaves it shaky and due tomorrow. A wrong or partial one makes it due now and starts the steps again. Interview questions make no review items. A new lesson on the same topic starts with what is known: due concepts first, solid ones only quizzed.

- "Robin, what should I review?" (also "what's due for review", "what should I study") shows the due concepts on a card, in quiet hours too.
- "Robin, forget my progress on <topic>" asks on a click-only card ("Forget" / "Keep", `keys: false`) and deletes that topic's rows only after Forget.

## 7. Records

`audit.jsonl` gets `{kind:"teach", event:"start", lesson, lesson_kind, socratic, prior}`, `{event:"turn", lesson, turn, ok, attempt, latency_ms}`, `{event:"shown", lesson, turn, marks, board_ops, stripped, question}`, `{event:"check", lesson, verdict, ask, solid}`, `{event:"pause"}` and `{event:"end", lesson, lesson_kind, why, turns, concepts, solid, verdicts:{correct, partial, wrong}, stripped, opens, ms}`, plus `backend` and `model`. `why`: `done`, `user`, `esc`, `model`, `limit`, `paused_too_long`, `replaced`, `disconnected`. The log has lesson and job ids, kinds and counts. The topic, questions, answers, rubric, notes, screen text and scores are never written to the log or audit.

## 8. Limits and what is not built

- Socratic lessons do not speak; they are on cards. Explain tours speak (section 9).
- Code lessons read what the screen and the accessibility tree show (text values up to 200 characters per element). Editors that expose no `AXDocument` (many Electron editors) give no lesson folder, so no file opens in them.
- The lesson board page stays open in the browser after the lesson; it shows "Lesson ended" and nothing of it is saved.
- No menu item for lessons: the card's Stop button and voice cover it.

## 9. Explain tours

"Explain your code" draws the architecture, explains each part, checks understanding, then opens the code and goes deeper. The code decides the order and the pacing; a model turn (`TOUR_SYSTEM`) explains each part from the verified map and the file, and judges each answer.

**Which code.** "your code" is Robin's own repository: `ROBIN_REPO`, else `robin_repo: <folder>` in `~/Robin/teach.md`, else up from the daemon's own binary to a folder with `.git` and `crates/robind`. A named folder counts only when it is such a repository and under home. "this project" is the project in front: a glance at the front window (`capture_screen{ax_only}`) gives its `AXDocument` (a file, or a terminal's folder), whose git root is used; else a part of the window title that is exactly one project's folder name; else a card asks "Which project?". "the <name> code" matches folder names under the agents roots (AGENTS.md 4) word for word, git repositories first; two or more matches ask on a card with one button per project. A matched folder that is not a git repository and holds more than 2000 files, or holds several git repositories (2 levels down), is not one project: a card lists up to 4 repositories in it to pick from (or says to open one when there is none), and it is never mapped whole. Never the home folder, ~/Desktop, ~/Documents or ~/Downloads.

**The map.** Codex reads the repository read-only (`codex exec --json --sandbox read-only --skip-git-repo-check -o <file>`, Robin's own Codex home as for hand-offs) and returns one JSON object: a summary, 3 to 12 components (id, name, role, files, key symbols with a line, deeper items with a line range), flows between them, a teaching order and one reasoning question per component. With no map cached for the repository's commit this is a job (JOBS.md): Robin says so with an ETA and starts the tour when it is done. The map is checked before anything of it is shown: every file must exist under the repository root after resolving symlinks, with no hidden part below the root and no secret-like name (the file rules of section 5), at most 4 MB; every line must be inside its file, and a key symbol's name must be written within 3 lines of its line (the line moves to it; otherwise the key is dropped). Every text field has secret shapes removed (JOBS.md section 4). What fails is dropped; a map with fewer than 2 components left is refused. The map is cached at `~/Library/Caches/Robin/codemaps/<sha256(root)>-<HEAD>.json` (folder 0700, file 0600) and checked again when loaded. A dirty worktree uses its HEAD's map: on load each key line moves to its symbol again, within 3 lines, so edits since the commit keep the focus on the right line.

**Level 0, architecture.** One component per step: its node is drawn on the lesson board with the edges to parts already drawn, and highlighted. Robin explains it (at most 300 characters) on a card, aloud, and as a callout next to the node (C1), then asks one check question about it. The question shows when the speech ends (`spoke`, or 2 s plus 70 ms per character). A question that the explanation already answers (the rubric's key terms or most of its words are in it) is asked again once: questions must need reasoning, not recall. A wrong or partial answer gets a re-explanation pointing at the part and the question again, twice at most; then Robin explains it plainly, the part stays shaky, and the tour moves on.

**Recap.** After the last component, 2 or 3 quiz questions across the flows.

**Level 1, code.** For each component its key file opens in the board's code panel (C2): at most 400 lines around the key line, the key lines in focus, notes above lines (at most 4, 80 characters each, only on lines shown). The same file rules apply. Robin walks the lines, then asks the learner to explain the code back. "Open in editor" on the panel (C3) opens only the file shown, at the line, in the editor that was in front when the tour started (else the default text editor).

**Level 2, deeper.** Each component's deeper items (a function or mechanism) step by step, its range in the panel, one question each.

**Topic tours.** "Explain recursion to me": the first turn makes a concept map from first principles (the problem, the core idea, the mechanism, an example), drawn and taught the same way: show, check, recap, deeper. No code level.

**Document tours.** Robin learns the documents the user puts in `~/Robin/docs`: `.md` and `.txt` only, at most 2 MB each; hidden files, secret-like names (the file rules of section 5) and links out of the folder are ignored. "Robin, explain the RCM guide (to me)" names a document by the words of its file name. A file fits when every word said is in its name ("the handover guide" fits `alfredx-rcm-handover.txt`; "the", "doc", "document", "guide" and similar words are left out), else when one long word (6 letters or more) is. With no particular word ("the guide") every document fits. When several fit, a card asks which; when none does, a card says so. The map is a job (kind `docmap`, [JOBS.md](JOBS.md)): Codex reads that one file read-only, in `~/Robin/docs` with Robin's own Codex home, the prompt naming only that file, and returns sections (each with the lines of its key passage, at most 40, and a note), flows, a teaching order and one question per section. A section whose passage is not inside the file is dropped; a map with fewer than 2 sections is refused. The map is cached by the document's name and content (`doc-<sha256>.json` in the code map folder, same modes) and checked again on load. The tour is the same: the sections on the board with callouts, then each section's passage in the code panel (`lang` "text", the passage in focus, notes above its lines), questions, recap and deeper. Questions on a document ("Robin, what does the RCM guide say about …") are in JOBS.md section 4. The lines such an answer rests on show in the code panel over the tour's own code until the next step or answer, which brings the tour's code back.

**Voice during a tour** (no wake word): "next", "go deeper" / "deeper", "back" / "up a level", "skip", "repeat", "why?", "slower". With the wake word: "Robin, quiet" (no speech for the rest of the tour; `voice: off` in `~/Robin/teach.md` starts every tour quiet) and "Robin, speak". While Robin speaks, transcripts carry `speaking: true` and are ignored except "Robin, stop / quiet / pause / skip / next", which stop the speech first; the late parts of such an utterance and a late echo are dropped too (section 5, Voice). Job news is not spoken during a tour (JOBS.md section 2). Stop and pause work as in section 1. When the tour ends, the board closes the code panel and the callout on every open page.

**Progress.** Each component is a concept of the lesson "the <name> code" in memory.db (section 6): a correct answer at the architecture level makes it shaky, a correct explain-back at the code level makes it solid.

**Records.** `{kind:"teach", event:"tour_start", lesson, source:"code"|"topic"|"doc", components, cached, voice}`, `tour_map` (`components`), `tour_step` (`level`, `index`, `deep`), `tour_check` (`level`, `verdict`, `tries`), `tour_recall`, `tour_level` (`level`), `tour_nav` (`nav`), plus the lesson records of section 7. Counts and ids only: never code, paths, topics, document names or text, or answers. Eval runs start no code or document tours and speak nothing.

**Not verified live.** Unit tests cover the phrases, the map checks, key-line snapping (also on load), the cache, broad folders, the levels, the retries, the recall check, the notes, the code window, "Open in editor", navigation, quiet, the speech wait and its timeout, and for documents the folder rules, name matching, passage checks, the cache and the text panel, on fixture files. One real code map ran on this repository (see the handover); no real document map has run. Not yet run through the app and the board page: the speech, the callouts, the code panel and the tour as a whole.
