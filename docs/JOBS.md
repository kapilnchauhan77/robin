# Jobs

Work that takes minutes runs as a background job: Robin says it started one, gives an ETA, answers "how's the job going?", says when it is late, and goes on with the result when it is done. Code: `crates/robind/src/jobs.rs` (a pure state machine), wired in `main.rs`, routed in `engine.rs`.

## 1. What is a job

| Job | Kind | Started by |
|---|---|---|
| Reading a repository for an explain tour (TEACH.md section 9) | `codemap` | "Robin, explain your code / this project / the <name> code" when no map is cached for that commit |
| "Robin, ask ChatGPT …", "Robin, research …" | `research` | the hand-off card (AGENTS.md 4) |
| "Robin, ask Claude …" | `handoff` | the hand-off card |
| A task or question the planner says is not for the screen | `research` or `codemap` | the planner's answer, at once (section 4) |
| "Robin, tell the robin agent to …" | `message` | Send on the confirmation card (AGENTS.md 4) |
| Reading a document for a tour (TEACH.md section 9) | `docmap` | "Robin, explain the RCM guide" when no map is cached for that document |
| "Robin, what does the RCM guide say about …", "Robin, according to the handover guide, …" | `docask` | the question (section 4) |

GUI tasks stay with Hands. At most 2 jobs run at once, at most one code map per repository and one map per document. Lessons and Hands tasks go on while a job runs.

## 2. Start, ETA and updates

- On start, speech and a click-only card (15 s, `keys: false`): "This needs a deeper look, so I've started a job: <label>. About <N> min." (a message: "I've started a job: …") with **Cancel job** / **OK**. Cancel job works as "Robin, cancel the job" (section 3). In the app a choice card replaces any other and clears the ink, so the start card has the button only when nothing is on screen: no lesson, task or demo runs, and no choice card, answer card or ink robind sent is still up. Otherwise it is a plain card ending "Say "Robin, cancel the job" to stop it." When Look's short answer led to the job, that plain card repeats the answer above its own text, as it takes the answer card's place. Speech never says "Robin", in any case or shape: inside a joined word, a path or a file name, or with digits ("reading the robin code" is spoken "reading my code", "robin-daemon" "my daemon", "~/code/robin/Sources" "~/code/my/Sources", "robin.app" "my.app"; "robind" stays).
- ETA: the median duration of the last 10 finished jobs of the same kind and size (a code map's size bucket: under 100, 100 to 499, 500 to 1999, 2000 or more tracked files; a document's: under 300, 300 to 999, 1000 or more lines). With no history: a code map 90 s plus 15 s per 100 files (at most 10 min), a document map 60 s plus 10 s per 100 lines (at most 5 min), a question on a document 40 s plus 3 s per 100 lines (at most 2 min), research 3 min, a hand-off or a message 2 min. Durations only are kept in `~/Library/Application Support/Robin/jobs.json` (mode 0600, written whole then renamed): kind, size bucket, milliseconds.
- Half way through the ETA, if it still runs: "Still working on <label>: about N min left." Past the ETA: "<label>: taking longer than expected, now about N min." The new ETA is the time so far plus half the old ETA, at least 3 min, so this card comes at most every 3 minutes, for as long as the job runs (a code map stops at 15 min, other jobs at their own time limit). Asked between two updates while past the ETA, the status says "running N min, past my estimate" instead of a time left. Neither card shows while a lesson, a task or a demo runs.
- While a lesson or tour runs, its voice owns the speech: job news is on cards only (start, late, done, status).
- Progress: a code map counts Codex's `--json` events (one line each). The status card shows the count; nothing of the events is kept.

## 3. Voice

Wake word needed.

- "Robin, how's the job going?", "job status", "is the job done", "how much longer": a card and speech listing each job with time so far, time left and steps. "Robin, status", "what are you working on", "what are you doing" count only while a job runs, and so do "how long will it take" and "are you done".
- "Robin, cancel the job" (also "stop the job", "kill the job", and "stop the research" while a job runs): a click-only card "Cancel the job: <label>?" (**Cancel job** / **Keep**, `keys: false`), or when 2 run a card that lists them with one button each (**Job 1** / **Job 2**). The card goes when its jobs end. Picking a job that ended meanwhile says "That job already finished." Cancel kills the run's whole process group and says "Cancelled the job: <label>." "Robin, stop" clears the screen and leaves the job running: a card says "A job is still running. Say "Robin, cancel the job" to stop it."

## 4. When it is done

- A code map starts its tour at once, unless the user started a lesson, a task, a demo or a drawing meanwhile: then an unasked card "The code map of <name> is ready. Start now?" (**Start** / **Later**). That card waits until no lesson, task or demo runs and nothing robind sent is on screen, so it never takes the place of an approval or a question. While it waits, a newer map takes an older one's place. A document map the same, with "The map of <name> is ready. Start now?". A newer ready card takes the place of an older one (dismissed). The map just made is kept for its tour, per repository or document, with the commit or document content it was made for (outside git: the number of files and the newest change, taken when the job started): the tour uses it when that still holds. If the code changed meanwhile, the map is checked against the files again and used if it passes. If it does not pass, or a document changed, a card says "The code changed while I read it. Ask again for a new map." (or "The document changed ...") and no job starts on its own. Later, an expired card or a replaced one lets it go.
- A hand-off's answer or a session's reply shows on the agents card as before (AGENTS.md 4).
- Questions on a document. "Robin, what does the RCM guide say about claim denials?" or "Robin, according to the handover guide, how do I close the month?" (wake word; the name ends with doc, document, guide, handbook or manual; also during a lesson). The document is found as for a document tour (TEACH.md section 9): a card asks when several fit and says so when none does. Codex answers from that file only: `codex exec --sandbox read-only --skip-git-repo-check -o <answer file> -` in `~/Robin/docs` with Robin's own Codex home, the prompt on standard input naming only that file and asking for a last line `Lines: <first>-<last>`. The answer is saved in `~/Robin/answers` (0600) and shown like a hand-off's: "ChatGPT on <document> answered: …" (at most 400 characters) with **Open full answer** and **Dismiss**; it waits while a lesson or a task runs, as hand-off answers do. While an explain tour runs, the lines it rests on show at once in the board's code panel (only when they are inside the file), and Open in editor opens the document at the line.
- A failed job says so on a card and aloud: "The job <label> did not work: <reason>."
- Heavy requests. The Hands planner may answer `{"heavy":{"why","kind"}}` instead of an action, and Look may add `"heavy"` next to its short answer. For a task the user asked for, a job of a kind that only reads (`codemap`, `research`, `handoff`, `docmap`, `docask`; the planner cannot name `message`) starts at once, and its start card and speech say so with a Cancel button (section 2): research goes to ChatGPT read-only in the best matching project (or a new folder) without the hand-off card; codemap starts an explain tour of the project the request names (1 to 3 of its words that are a project folder's name), else of the project in front. A lone common word ("work", "api", "notes") that is a folder name counts only when framed as a name ("the work code", "the api project", "how does api work", "work's code"); otherwise a card asks: that project or **The one in front** (paths longer than a button are listed as A to D, and the buttons show the letters). A kind that could write would instead be offered on a click-only card "This needs a deeper look (<why>). Start a background job?" with **Start job** / **Do it here** / **Cancel** (Do it here: the task runs again and is not offered a job a second time; for Look the short answer shows again). A goal Robin read (a notification, a suggestion) never starts a job.
- Room. A job that jobs.rs refuses (2 already run, or that map is already being made) never starts its run: the card says so. This holds for messages, hand-offs, research the user started and questions on a document too.
- Secrets. Map text (every field), cached document maps and answers on a document have secret shapes replaced by "[secret]" before they are shown, spoken, cached or saved: PEM blocks, tokens starting `sk-`, `ghp_` (and the other GitHub prefixes), `xoxb-` (and the other Slack `xox?-`), `AKIA` plus 16 capitals or digits, and hex or base64 values of 32 characters or more after `key=`, `token=`, `secret=` or `password=`. A token is also found after `=` or `/` inside a longer word. Shapes only: a secret written another way passes. The code panel shows the user's own file lines as they are.
- Answer files. A map job's Codex answer file (`*.raw` in the code map folder) is removed when the job ends, fails or is cancelled, and any left by a stopped daemon at startup.

## 5. Records

`audit.jsonl`: `{kind:"jobs", event, job, job_kind, ...}`. Events: `start` (`eta_ms`, `running`), `done` and `failed` (`ms`, `eta_ms`, `ok`, `steps`), `late` (`eta_ms`, `late`: how many times), `status` (`running`), `cancelled`, `auto_start` (a heavy request started its job), `offer`. Ids and counts only: never a label, goal, question, path, document name or answer. A question on a document also writes `{kind:"agents", event:"doc_question", found}` (how many documents fit) and its `result` carries `doc: true`. Logs say `codemap <id> components=<n> kept_files=<n> dropped=<n>`. Eval runs (`ROBIN_EVAL=1`) start no jobs, speak nothing and write no job records.

## 6. The user's dot

A dot is the user's agent in ChatGPT. OpenAI offers no interface for it, only a link that fills the message box of the ChatGPT app. dot.rs keeps the requests, `DotLink.swift` opens the link.

- The message is the user's own words, then "Reply in this thread." and a reference like `[R-7K2Q]`. Nothing from the screen, the history, files or connectors goes with it.
- "Ask my dot to ..." opens the link at once. When Robin chose the dot, or a key was pressed in the last second, a card shows the whole message first: "This sounds like work for your dot." with **Open in ChatGPT** / **Do it here** / **Ask Codex** / **Cancel**. Every card about the dot is answered by click only, because the click moves the keyboard to ChatGPT, where the next Return sends.
- Robin never presses Return in ChatGPT. That key is the user's OK.
- After the link opened: "Is your text in your dot's message box?" with **It's there** / **Ask Codex** / **Copy text**. Robin cannot see whether it arrived: without a dot ChatGPT drops the text. "It's there" sets `dot_confirmed` in settings.json, and from then on the card only says to press Return.
- The app says nothing within 10 seconds, or it or robind stopped in between: "I'm not sure ChatGPT opened." with **Open ChatGPT** (no text) / **Copy text** / **Ask Codex**. No link opens a second time. robind writes `sending` before it asks the app, and the app notes the reference in `dot-opened.json` before it opens the link.
- The app opens the link only with the app `com.openai.codex` signed by OpenAI's team. Without it, or when macOS does not open the link, the message is copied and `https://chatgpt.com/dots` opens. The text is never in an address.
- The same words within 2 minutes show the open card and make no second draft.
- **Ask Codex** gives the same words to Codex on this Mac as a research job (section 2), read only. Its start card says "It can read and answer. It can't send or book anything." When it fails or cannot start: "Nothing has run. I kept your request." or "Codex gave no answer. I kept your request." with **Try again** / **Copy text**. `dot_channel: "off"` goes there straight away. `"email"` uses the link until sending mail is built.
- "How's it going?" with no job running, within an hour of a request, tells about the dot: "I put this in your dot's message box at 14:05. I can't see what happened after that." with **Open dot** / **Done** / **Ask Codex**.
- A card waits until no other card waits for its answer and no lesson runs. One that another card replaced comes back, twice at most.

Each request is a file `~/Robin/outbox/<reference>.json` (0600, folder 0700) with the words, the state and two times. The words are deleted when the link was opened and the user has confirmed the dot once, when Codex answered, and when the user ends the request. The file goes after 7 days. A request that cannot be written there is not sent.

`audit.jsonl`: `{kind:"dot", event, ref, state, channel, rule}`. Events: `state`, `drafted` (`ok`, `code`), `button` (`button`), `status`, `again`, `not_saved`. Never the words. Eval runs hand nothing over.

## 7. Not verified live

Unit tests cover the phrases, ETA defaults and median, the history file's mode and contents, the start card, its Cancel button and speech, the limits (also for document questions and started research), the half-way and late cards past 3 updates, the overdue status, no speech during a lesson, the ready card that waits while busy and its replacement, status, cancel, read-only heavy requests starting at once, the project named in a request, the secret filter, the answer file's removal and eval mode, and for documents the phrases, matching, the job's arguments, the answer card and the cited lines, on fixture files. One real code map ran on this repository (see the handover); no real document map or document question has run. Not yet run through the app: the speech, the cards and a real cancel.

The dot: tests cover the states, the cards, restarts and the link with a stand-in for macOS. No link has been opened in the real ChatGPT app, so it is not known that the text arrives there. engine.rs does not know "ask my dot to ..." yet: until it sends `dot::Hook::Ask`, no spoken or typed words reach this part.
