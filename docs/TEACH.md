# Teaching mode

Robin teaches a topic, a technique, a set of facts, the code on screen, or runs a mock interview. Every lesson is Socratic and starts from first principles: Robin asks, the learner answers, and Robin judges the answer before going on. Code: `crates/robind/src/teach.rs` (a pure state machine tested at its seam like `guide.rs`), wired in `main.rs` and routed in `engine.rs`.

## 1. Starting and stopping

All start phrases need the wake word and run on the final text.

| Say | Lesson kind |
|---|---|
| "Robin, teach me <topic>", "teach me about …", "help me learn …", "help me understand …" | topic |
| "Robin, teach me how to <skill>" | technique |
| "Robin, quiz me on <topic>", "test me on …", "drill me on …" | facts (retrieval practice first) |
| "Robin, teach me this code", "explain this code", "walk me through this file / function" | code (the front editor) |
| "Robin, mock interview for <role or topic>", "interview me for …" | interview |

- "can you", "please", "let's" before the phrase are fine. The topic goes to the model in the user's spelling.
- Stop: "stop the lesson" (also "end the lesson", "stop teaching", "stop the quiz", "end the interview"), with or without the wake word; "Robin, stop"; Esc twice; or the card's Stop button.
- Pause: "pause" or "pause the lesson". Resume: "resume", "go on", "continue". An unanswered question card pauses the lesson after 10 minutes. A lesson paused for 30 minutes ends.
- Skip: "skip", "skip this", "next question". The concept may then be left behind.
- A new start replaces a running lesson. Lessons are off in an eval run (`ROBIN_EVAL=1`).

## 2. Answering

- While a question is up, the next final utterance is the answer, wake word or not, like a task's question (HANDS.md 1.1). Fillers alone ("um") answer nothing. Speech said while Robin is still thinking is kept as the answer to the question that comes next.
- With the wake word, an exact app command ("Robin, open Notes") and "Robin, restart" still run. Everything else, questions included, goes to the tutor, so "Robin, what does this line do?" is a question to the lesson, not to Look.
- The card has a text field for a typed answer (code is easier typed). It takes the keyboard only after a click into it. Return sends it. Multiple choice questions also show up to 4 option buttons.
- While a lesson runs, spoken tasks and demo guides do not start, and unasked cards (suggestions, ambient help, notification summaries, the running user monitor) wait. A task sent from the phone still runs. While paused, Look questions work.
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
 "expect": "hidden rubric", "options": ["≤4"], "check": {"concept", "verdict": "correct|partial|wrong", "why"},
 "plan": ["concepts"], "next_concept": "…", "misconception": "…",
 "marks": [{"el": "e12", "note": "≤40 chars"}, {"box": [x, y, w, h], "note": "…", "style": "underline|box|circle"}],
 "board": [{"node": {…}}, {"edge": {…}}], "open": {"url": "https://…"} | {"file": "/abs/path", "line": 12},
 "scores": {"dimension": 1-5}, "done": false}
```

Any other field (an action, a tool call) is ignored: a lesson cannot press, type, send or call a connector.

## 4. Rules the code enforces

- **Never the answer first.** `expect` is never shown. When the turn's `say` (or a free-text question) contains the rubric of a question the learner has not tried yet (all its words in order, or a single word of 4 letters or more), it is removed and the next turn is told why. After a try, an explanation may name it.
- **Solid needs an explain-back.** A verdict counts only on a question the learner just answered, and its effect follows the kind of question Robin recorded: correct on `explain_back` makes the concept solid; wrong or partial makes it shaky (a solid one too); correct on anything else leaves it shaky.
- **One concept at a time.** `next_concept` is refused while the current concept is neither solid nor skipped.
- **Done means done.** `done` is refused until every concept is solid (or skipped) and, with two or more concepts, a quiz question was answered after they all were. The model is told what is missing. A lesson ends after 80 turns at most.
- **Mock interviews.** By default Robin is the interviewer (no hints) until it gives `scores`, at the latest when 30 minutes are up. The card then shows the scores and the dimensions scored 3 or less become the concepts of a Socratic review. With `interview: socratic` in `~/Robin/teach.md`, or "… socratic" at the end of the start phrase, the interview is Socratic throughout.

## 5. Showing

- **Ink above the content.** Each mark targets an element (`el`, from the snapshot) or a box in screenshot pixels. Robin underlines (or boxes, or circles) the target and writes the note just above it: the note's box is `NOTE_H` (26 pt) high with its bottom 6 pt above the target's top, at the target's left edge, kept on the display; with no room above it goes just below. The note is an `ink` mark of kind `label`, which the app never snaps. At most 4 marks. Ink stays until the next turn's ink, a pause or the end. Marks are skipped on a turn that opens something.
- **The board.** `board` ops use the drawing's op format (PROTOCOL.md, Diagram mode) and are validated with its parser (24 per turn). The first ops start the drawing if it is not on, then go to it as `DgIn::Ops`, applied as they are, with no drawing model turn. While the lesson waits or thinks, what is said is not talk for the drawing.
- **Opening.** `open.url` must be https, at most 300 characters, with no credentials in it, and goes through the app's `open_url`. `open.file` opens a code or text file (an allow-list of extensions) under the home folder, with no `..`, at most 4 MB, in the editor that was in front when a code lesson started (VS Code, Cursor, Zed, Xcode, Sublime Text, BBEdit, Nova, TextEdit, Windsurf), with `/usr/bin/open -a`. The line is not jumped to. At most 6 opens per lesson. After opening Robin waits 1.5 s, looks again and runs a turn on the new screen.

## 6. Progress

memory.db (encrypted) gets a `lessons` table: topic key (the normalised topic), the topic as said, concept, status, right and wrong counts, review stage, last seen and next review. Only concept names and statuses: no questions, answers, transcripts or page text. A solid verdict schedules the next review 1, 3, 7, then every 14 days. A wrong or partial one makes it due now and starts the steps again. A new lesson on the same topic starts with what is known: due concepts first, solid ones only quizzed.

- "Robin, what should I review?" (also "what's due for review", "what should I study") shows the due concepts on a card, in quiet hours too.
- "Robin, forget my progress on <topic>" asks on a card ("Forget" / "Keep") and deletes that topic's rows only after Forget.

## 7. Records

`audit.jsonl` gets `{kind:"teach", event:"start", lesson, lesson_kind, socratic, prior}`, `{event:"turn", lesson, turn, ok, attempt, latency_ms}`, `{event:"shown", lesson, turn, marks, board_ops, stripped, question}`, `{event:"check", lesson, verdict, ask, solid}`, `{event:"pause"}` and `{event:"end", lesson, lesson_kind, why, turns, concepts, solid, verdicts:{correct, partial, wrong}, stripped, opens, ms}`, plus `backend` and `model`. `why`: `done`, `user`, `esc`, `model`, `limit`, `paused_too_long`, `replaced`, `disconnected`. The log has lesson and job ids, kinds and counts. The topic, questions, answers, rubric, notes, screen text and scores are never written to the log or audit.

## 8. Limits and what is not built

- Robin does not speak; the lesson is on cards.
- Code lessons read what the screen and the accessibility tree show (text values up to 200 characters per element). Opening a file does not scroll to the line.
- The board starts a normal drawing session, which opens the board page in the browser and stays on after the lesson (say "stop drawing" or it stops after 10 idle minutes).
- No menu item for lessons: the card's Stop button and voice cover it.
