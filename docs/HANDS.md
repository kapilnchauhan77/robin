# P2–P6 interfaces

This file fixes the contracts between the parts built for P2 to P6, so each part can be built and tested on its own. `docs/ARCHITECTURE.md` says what each phase delivers. `docs/PROTOCOL.md` documents the socket messages that exist today. Every new message below is added there as it lands.

Rules that hold for every part:

- Logs and `audit.jsonl` never hold what was said, typed, read on screen, or returned by a service. Only kinds, ids, counts, timings and outcomes.
- Robin never takes a consequential action without the user's OK (C10). The daemon enforces it, not the prompt.
- Nothing new runs at login or listens on the network unless the user turned it on.
- Every Rust part has unit tests in its module. `cargo test -q -p robind --lib` and `cargo clippy -q -p robind` stay clean. The Swift parts that only compute are tested by `scripts/test-swift.sh`.

## 1. P2 Hands: tasks

### 1.1 Routing

`engine.rs` gives a final utterance addressed to Robin (wake word, follow-up window or conversation) to Hands when all of these hold:

- the command grammar did not take it (no known command),
- it is not a screen question (Look takes those: `look::question_shaped`),
- it is not a diagram request or drawing-mode talk,
- it starts with a task verb after the wake word and filler: type, write, enter, fill, click, press, tap, select, choose, check, uncheck, toggle, turn, switch, set, change, rename, move, drag, scroll, close, minimise, maximise, create, make, add, new, delete, remove, clear, reply, send, forward, compose, email, message, schedule, book, save, export, copy, paste, find (when followed by "and"), go, navigate, sign, mute, unmute, play, pause, sort, remind (not "remind me what/how/where/who/when/why/which …", a question), draft, download, share, undo, search (when not a known site), plus "do", "can you", "could you", "please" before any of them,
- or, only when the wake word named Robin, it asks for mail, the calendar or GitHub (`look::beyond_screen`: "my mail", "my inbox", "my calendar", "any new mail", "create an issue", "open an issue", "file an issue", "an issue in", "issues in", "issues on", "pull request(s) in", or a mail or calendar noun after "my") with nothing pointing at the screen (this, that, here, these, screen) and starts like a request: summarise, summarize, read, list, show, check, open, get, give, tell, what, whats, any, find, "do I have", "did I get". "Robin, summarise my unread mail" and "Robin, do I have any new email" start a task. "Robin, what's the issue here" and "Robin, read my email here" stay with Look. "Robin, my email is slow" starts nothing.

Without the wake word (follow-up window, conversation) the task verb must come first, so room talk such as "my email is so full today" or "the issue is the wifi" never starts a task. One exception: an utterance that begins within 3 s after Robin opened an app or site may start with "and" or "then" ("Robin, open Notes" … "and make a new note"). Later, or after an answer, "and send the report to Bob" is room talk. So is a verb used as a noun ("email is down again", "message from Dana"): is, are, was, were, from, of, goes or went right after it starts nothing. Any other task heard without the wake word may still be room talk, so it runs as `untrusted` (section 1.4) unless it began within those 3 s.

Also a task (G1, G3, G4):

- "Robin, open X" when X is no app or site the grammar knows and X names a chat ("open the Nori Kitchen chat", "open his chat"), or is a remembered name ("open Siddarth", section 4.4), or a chat app is in front (Slack, Teams, WhatsApp, Messages, Discord, Telegram, Signal), or X describes a thing ("a new tab", "my Downloads folder", "that link"), or a second order or a question follows after "and" or "then" ("open Slack and message Dana", "open Slack and tell me who wrote", "open Notes and Calculator"). "Quit X and" with such a second part ("quit Notes and open Calculator") is a task too. The whole command is the goal. Otherwise "open Frobnicator" keeps the "No app called Frobnicator" card. A target with chat, channel, DM, conversation, thread, group, message(s), inbox, his, her or their in it takes only an exact app or site name, never a prefix or a near miss. A loose app match does not take a remembered name either ("open Siddarth" when Siddarth is in `~/Robin/history`). "Robin, open Calculator" still opens at once.
- The name at the end: "open his chat, Robin" (a comma or full stop right before the name and at most 6 words before it) and "open his chat Robin, open his chat" (a comma right after the name) are addressed when the rest is a command, a task, a lesson start or a correction. "I had lunch with Robin" is not.
- A correction: at least 4 words, starting with "no", "nope", "wrong" or "it's right there", and pointing at the target ("it's", "right there", "on the screen", "that one", "the other", "not that", "the one"). A dismissal ("no thanks, that's all") never is one, and "no, I don't think so" is not one. With the wake word it counts while a task runs or up to 5 minutes after it ended. Without it (follow-up window) only while a task runs or up to 60 s after it ended, never after a dismissal said since the last task, and the new task is untrusted: every effect needs the OK (section 1.4). It starts a new plan with the correction as the goal, and a running task is replaced.
- The planner sees the previous task's goal, how it ended and Robin's last words when it ended in the last 10 minutes (RAM only), so "his", "it" and corrections resolve against it. When it still cannot tell, it asks.

Opening a chat: the planner gets the remembered people and chats whose names match the goal (at most 20 lines such as "Siddarth (person) in Slack, last seen 2026-12-21, on 4 days", most recent first, as untrusted content, section 4.4). It opens the chat in the app where the name was seen, through the sidebar or the app's quick switcher. When the name was seen in several apps, or nowhere and not on screen, it asks with options.

Engine output: `Out::Hands(hands::Hook::Start { utt, goal, speech_end, trust })` (`trust` is `user` for the user’s words, section 1.4). Other hooks: `Hook::Approve`, `Hook::Deny` (spoken "yes", "do it", "go ahead", "send it" / "no", "don't", "cancel"), `Hook::Pause` ("Robin, wait", "pause", "hold on", "not yet" while a task runs or is paused), `Hook::Resume` ("go on", "continue", "carry on", "resume"; to a task that already goes on it changes nothing), `Hook::Stop` ("stop", "cancel that", "never mind", "that's enough", "stop everything" while a task runs), `Hook::Answer { text }` (the answer to a task's question, section 1.3), `Hook::Steer { text, trust }` (words added to the running task, section 1.2). These short replies need no wake word while a task waits for an answer or is paused. An approval without the wake word counts only when the user began to say it 500 ms or more after the card came up: a "yes" to someone else that overlaps the card approves nothing. "No" and "stop" always count. A stop or a no may have other words around it ("okay, please stop now", "stop, stop", "never mind, stop", "please don't send it"). An approval may not: it is one of the listed phrases alone, so "no, send it" and "okay, stop" approve nothing.

While a task asks a question (`Mode::Asking`), the next final utterance is the answer, wake word or not, unless it is "stop", "cancel" or "never mind", also said politely (those stop the task) or only fillers ("um", "uh", "hmm"), which are ignored. The answer keeps the user's spelling. Tradeoff: Robin cannot tell an answer from room talk, so whatever is said next within the 60 s counts. One utterance answers the question and nothing after it is taken.

### 1.2 The loop (`crates/robind/src/hands.rs`)

```
Start ─► Look (capture_screen with ax=true) ─► Plan (model) ─► Act ─► wait ─► Look ─► Plan ─► … ─► Done | Failed | Stopped
                                                   │
                                                   └─► needs approval ─► card, wait for Approve/Deny
```

- One action per model turn. After every action Robin looks again before the next plan, so "done" is always decided on a fresh look (L6). Opening a URL waits 1.5 s before the next look (L10). Keys, typing and presses wait 300 ms. After `open_app` Robin reads the front window's elements (no screenshot) 150 ms after the app opened and again 150 ms after each answer. It looks as soon as the opened app is in front, its window lists 10 elements or more, and two reads in a row show the same title and elements. That is 300 ms at the earliest. After 1.5 s it looks in any case. Browsers always get the 1.5 s, since a page loads after the window is ready, and so does an app whose window lists fewer elements or whose name in front is not the one that was opened.
- Model tiers (L5): Hands run on Claude by default (`ROBIN_HANDS_BRAIN=claude`, see [BRAINS.md](BRAINS.md)): T1 is `ROBIN_HANDS_FAST` (default `haiku`, the `claude` CLI alias, low effort) and T2 is `ROBIN_HANDS_STRONG` (default `sonnet`, medium effort). hands-eval scored 14/20 on Codex `gpt-6.1-terra` against 19/20 on Claude (20 Dec 2026), so Codex is opt-in with `ROBIN_HANDS_BRAIN=codex` (both tiers `ROBIN_CODEX_MODEL`, T1 at `ROBIN_CODEX_EFFORT`, T2 at medium), and is the fallback when `claude` is missing, signed out or at its limit. T2 takes over when T1 returns a bad answer twice, repeats an action (L7), or the task passes 4 steps.
- Loop (L7): the same action kind on the same element, or a pointer action within 30 px of the last one with the same text, counts as a repeat. Scrolling never does, nor does a press, click or key that changed the elements on screen ("Next" in a wizard). Two repeats in a row end the task as failed.
- Unknown outcome: an action the app did not confirm in time ("the app did not answer: it may have worked", a connector timeout) is told to the model as unknown, not as failed, so it looks before it tries again. A read (a skill or tool whose risk is `read`), a scroll or a focus has nothing to repeat by accident: it counts as failed and may be tried again. Mail skills get 30 s, other actions 10 s.
- What a skill or connector tool returned stays in the prompt until the next action, also when a plan fails and is made again.
- Limits: 15 actions, 120 s. Either ends the task as failed with a card that says how far it got.
- Speech: the model's `say` for the final step is shown as a card. Intermediate steps update the presence label ("Typing…", "Pressing Send…"), 40 characters at most.
- One task at a time. A new Start while a task runs replaces it (the old one is recorded as stopped).
- Steer: words the user types while a task runs join its goal, and the newest win. The answer of a model still at work is dropped, a card that asks goes, a pause ends, and Robin looks and plans again. An action in flight ends first: the app gets `act_cancel`, a connector call runs to its end because it may have done its work already. Words that are not the user's own (a paste) join as content and make the task `untrusted` (section 1.4). A paste typed beside a question, a hand-off or another command is not added to the task. The user's added words go with the goal to a job offer, to ChatGPT, to the next task as the previous request, and to `task{what: "again"}`. There a paste stays content.
- Everything that came from the screen, a page, mail, a tool, a remembered name, dropped or pasted text goes to the model inside one `<screen X>…</screen X>` block, where `X` is a random word of the task, with each app name, window title, label and value on one line. So does what each earlier step pressed, typed and got back as an error, and why the last answer could not be used. Outside it a step is only its number, kind and result. The goal, what the user added and what the user answered stay outside it.

### 1.3 Model answer

The model gets the screenshot, the AX element list, the goal, the steps done so far (kind, target label, ok) and the risk rules. It answers one JSON object:

```json
{"say": "short status or final answer",
 "action": {"kind": "press", "el": "e12"},
 "done": false}
```

Action kinds and fields:

| kind | fields | channel (L8 order) |
|---|---|---|
| `press` | `el` | AXPress on the element |
| `set_value` | `el`, `text`, `src` | focus, then AXValue (falls back to select-all and typing) |
| `focus` | `el` | AXFocused |
| `type` | `text`, `src` | keyboard events into the focused element |
| `key` | `keys` (`"cmd+n"`, `"return"`, `"esc"`, `"tab"`, `"down"`) | keyboard events |
| `click` | `x`, `y` (image pixels), optional `el` | pointer, only after a hit test finds that element (or any element when `el` is absent) at the point |
| `scroll` | `dir` (`up`/`down`), `amount` (1–10), optional `el` | scroll wheel over the element or the pointer |
| `open_app` | `name` | existing `open_app` through `apps.rs` |
| `open_url` | `url` (https) | existing `open_url` |
| `skill` | `name`, `args` | P3 skill (section 2) |
| `tool` | `server`, `name`, `args` | P4 connector tool (section 3) |
| `wait` | `ms` (≤ 3000) | nothing, then look again |

`done: true` ends the task with `say` as the final card. `{"fail": "reason"}` ends it as failed. With `"missing": "which repo"` the card says "I couldn’t tell which repo." instead of the reason.

Questions. `{"action": {"kind": "ask", "question": "Which repo should the issue go in?", "options": ["robin", "notchling"]}}` asks the user instead of guessing. The prompt tells the planner to ask when a detail needed to create, send, delete or change something outside the screen (a connector tool, mail, a file, an event) is missing or sounds misheard, to check me.md first ("my robin repo"), and to guess freely for reading and harmless steps. Speech recognition garbles names ("create a great Bihu on the Robin book" for "create a GitHub issue in the robin repo"), so a question costs less than a wrong issue.

- The question shows on a `choice_card` with no yes button, a Cancel button and up to 4 option buttons (`options`, each cut to 20 characters, duplicates dropped). Robin does not say it aloud. The card text is Robin's question followed by how to answer, so it never reads as the user's words.
- The task waits in `Mode::Asking` for 60 s (not counted against the 120 s limit). The answer comes by voice (section 1.1) or by a click on an option. Cancel, Esc, "cancel" or "never mind" stop the task. No answer stops it with "No answer, so I stopped." (`why` `no_answer`).
- The answer goes to every later plan, marked as the user's own words. The question, and an option the user clicked, which the model wrote, stay in the block of section 1.2. So text from it may carry `src: "user"`. It never changes the task's trust or provenance: after a tool result or dropped text, or on an `untrusted` goal, text still needs the OK. A question the planner asks after reading screen or tool text is shown as Robin's question and gains nothing.
- An answer heard without the wake word may be room talk. On a task that is tainted (a tool result or dropped text reached the model) or not `user` trust, every action after such an answer except `focus`, `scroll` and `wait` needs the OK. "Robin, the title is X" (wake word) or a click on an option is trusted as before. On a clean task the user started, an answer without the wake word still needs nothing more.
- A card that goes away because the app timed it out (`choice{why: "timeout"}`) is not an answer: the question or approval stays open (by voice) until the task's own time limit. Only the Cancel button, Esc or "cancel" stop it. A question or approval card that another card replaced (`why: "replaced"`) ends the task (`why` `covered`, the mark says "Another card came up: not done"), so a "yes" meant for the new card never runs an action or answers a question the user no longer sees.
- While a task waits for an OK or asks, its replies go to the task even when a lesson is waiting for an answer. A lesson does not start while a task, its OK or question, or a demo runs: a card says "Finish or stop the current task first." A phone task sent during a lesson fails to the phone at once (`lesson_running`) with a card on the Mac.
- At most 2 questions per task. A third `ask` ends the task as failed (`why` `gave_up`) with "I still couldn’t tell what you meant, so I stopped. Try again with the details."

`src` says where a text argument came from: `user` (the user's own words), `robin` (Robin composed it, such as a reply), or `screen` (copied from the screen, mail, a page or a service result).

### 1.4 Safety (`safety.rs`)

An action needs the user's OK when any of these hold:

- any text argument has `src: "screen"` (provenance rule, defends against planted instructions),
- `press`, `click` or `key return` would send, submit, post, publish, pay, buy, order, delete, remove, erase, empty trash, sign out, transfer, discard ("Don’t Save"), replace, overwrite, reset, uninstall, comment, tweet, merge, book, reserve, subscribe, donate, withdraw, deactivate or close an account, share, sign, accept an invitation, or confirm one of those. Comment, merge, book, share and sign count only as the verb of a label ("Book now", "Squash and merge", not "145 comments", "The Jungle Book" or "Sign in"), and the same for the title of the window a confirm button is in ("Book this flight?", not "Booking.com"). The daemon decides this from the target element's label and role, the window title and, for a confirm button ("Yes", "OK", "Confirm and continue"), the text up to 300 points above or beside it ("Delete this?", "All files will be deleted", "This cannot be undone"), not from the model's word. "Reply" needs the OK when a text field on the screen other than a search field holds text (in Mail it only opens a draft). A few whole labels that only show something never do ("Order history", "Sort order", "Payment methods", "Comments"). A `click` is judged on the element the model named and on the one under the point. A click by the point alone that finds only a row or cell needs the OK too (the control inside may be missing from the list), and a named row or cell is clicked in its middle,
- the same in German, Spanish, French, Italian, Portuguese, Dutch, Japanese, Korean, Chinese and Hindi (`risk_words.rs`), whatever language Robin listens in. All lists are always on. Case, missing accents, marks on a letter ("Seńd"), full-width and look-alike letters and unseen characters make no difference, in English too, and a word that is unsure asks. A noun such as "Bestellung" or "réservation" counts when a verb that completes or cancels it is in the same label ("Confirmer la commande", not "Voir la commande"). A label that only confirms in one of these languages ("Bestätigen", "확인") always asks. Other languages have no list yet,
- a `press` or `click` on something unknown: no element under the point, a button, link, menu item, image, group, row or cell without a label or with only an icon as its label ("🗑", "🗑 3"), or an OK or Confirm button in a window without a title,
- Return anywhere but a search field, an address bar, the text of Notes and TextEdit, a one-line field of Finder (not Connect to Server) or Reminders, and Calculator. A risky window title still asks. A line break or a tab inside typed text counts as that key, and Space counts as pressing the focused control. When the focused control is not known, Space asks,
- ending an app, the session or the Mac: Cmd-Q, Control-Cmd-Q (lock), Shift-Cmd-Q and Option-Shift-Cmd-Q (log out), Option-Cmd-Esc (force quit), and a button or a menu item that says quit, force quit, restart, shut down, lock screen or log out. Every part of a menu path after the name of the menu is judged. Quitting needs no OK when the user's newest words say to quit or close the app that is in front ("quit Notes"),
- a paste (Cmd-V, or a control called Paste), because nobody knows what is on the clipboard. It needs no OK when the user asked to paste. A letter key without Cmd or Ctrl is judged as typed text and needs no OK when the user said to press that key ("press J in Mail"),
- a delete key (Delete, Backspace, Forward Delete) unless the focus is in a text field, text area, search field or combo box. An unknown focus asks too,
- `cmd+return`, `cmd+delete` and `cmd+shift+d` (Mail's Send), under any name of the key,
- an `open_url` whose address the user's own words do not account for: the model's word that it came from the user is not enough. The user said the full address, asked for the site by name ("open the BBC site", then path and subdomain also need their words), or it is a site robind knows. The query always needs their words,
- text for a search field or an address bar with words the user did not say in this task or the request before it, unless it is only the address of such a site,
- a `skill` or `tool` call whose declared risk is `write`, `send`, `delete` or `pay`,
- typing into a secure text field (refused outright, never typed).

Exempt (L17): typing the user's words into a search field or an address bar, and pressing Return there. That is a field whose role is `AXSearchField`, or a one-line field whose label has the word "search" or says "address bar". An email or shipping address field is not one.

Typed line breaks go out as Shift+Return, so a chat gets a new line and does not send. Notes, TextEdit and one-line fields get a plain Return.

Trust (`hands::Trust`, set by who wrote the goal) adds to these rules, never removes:

- `user`: the user's own words (voice, the phone, an accepted suggestion). The rules above only.
- `untrusted`: a goal built from notification text ("Robin, do it" after a summary), or a task or correction heard without the wake word (section 1.1). Every action except `focus`, `scroll` and `wait` needs the OK.
- `guide`: a demo guide step (docs/GUIDES.md), run only after the user said yes to the demo. A `press` or `click` on a control (button, menu item, checkbox, radio button, tab, link and the like, never a group, window or other container) whose label the goal names as whole words, and `open_app` of an app the goal names, run without the OK when the rules above allow them. Every other action except `focus`, `scroll` and `wait` needs the OK. A click by coordinates runs without the OK only when the smallest element under the point is such a control: when the real control is missing from the snapshot, the container under the point lends no name and the click waits for the OK.

Approval: the presence mark shows "Waiting for your OK", and a card says exactly what will happen ("Press Send in Mail. Click “Send” or say “yes”."). For a connector tool it names the tool, the server and up to 6 arguments, recipients and dates first, and says "and N more" when there are others. The task waits 60 s, then stops. Approve or Deny comes by voice (section 1.1) or from the card's buttons (a `choice_card`, section 1.6). When the user worked in another app or clicked or typed since the card appeared, a yes to a key, typing, value, click or press, or to `browser.click` or `browser.fill`, looks again first and asks again. For a click at a point, scrolling counts too.

### 1.5 Pause and take-over (C9, L11)

The app reports user input that is not Robin's own (`user_input{kind}`: `pointer` after 30 points of travel, `click`, `scroll`, `key`). Robin's own events carry a source marker and are not reported. What it does depends on the kind of input and on whether the task has acted yet:

- `pointer` and `scroll` before the task's first action do not pause it. The model finishes its answer, and Robin looks again once there was no such input for 300 ms. When the front app, the window title and the elements are the same as before, the answer is used with the new look. Otherwise Robin plans again on the new look, except for `open_app`, which does not depend on the window. A `click` is used only when it names a button or another control, because the elements do not show what is drawn at a point. While input keeps making the new look stale too, the mark says "Waiting for the pointer to rest…". After 3 model turns without an action Robin waits for 3 s of rest before each such look, so a page that keeps scrolling does not cost turn after turn.
- `pointer` and `scroll` after the first action pause it. The mark says "Paused. Going on in 3 s". After 3 s without any input the mark says "Going on…" and the task goes on. More movement starts the 3 s again. When Robin is more than 10 s late to go on, the Mac slept in between: the task then waits for "go on". It also waits for "go on" when another app comes to the front during the pause (or after the input, while the action before the pause still runs), unless the last step opened that app, and from the third such pause without an action in between. After 5 minutes it ends, as every pause does.
- `click` and `key` (Esc too) pause it at any moment, and so does "Robin, wait". The mark says "Paused. Say “go on”" and nothing goes on until the user says so. During the 3 s they cancel the automatic resume. Another command said meanwhile ("Robin, open Safari") shows its own mark, then the pause mark comes back. "Go on" said while an action still runs takes back the pause that would follow it.
- Robin's own settings in front: the app refuses keys, clicks, presses and scrolling there. The task pauses before such a step, and before a click or typing in the web page (`browser.click`, `browser.fill`), with the mark "Close Robin’s settings, then say “go on”". Opening an app, a page or another skill still works.

A pause takes effect within 150 ms: the in-flight action finishes and nothing new starts. The task always resumes with a fresh look, so no action runs on a look from before the input. A task that waits for an OK or asks a question is not paused and never goes on by itself. A pause of 5 minutes ends the task. Esc pressed twice within 1 s stops it. A pause that ends by itself is not reported to the phone.

### 1.6 Socket messages

Daemon → app:

- `capture_screen{id, ax: true}`: as today, plus `elements` in the answer.
- `act{id, task, step, action}` where `action` is one row of the table above with `el` resolved to the snapshot id and `x, y` already in global screen points.
- `choice_card{id, text, yes, no, ttl_ms}`: a card with two buttons ("Send" / "Cancel", "Accept" / "Dismiss"). Esc presses `no` while it shows. Enter presses `yes` only when the card or Robin's own text field has the keyboard (a click on the card gives it), and not while that field has text in it. In another app Enter stays with that app. Enter is ignored in the first second and once any other key was pressed since the card appeared, since it then belongs to what the user types. Used for approvals (P2), suggestions (P5) and memory proposals (P6). A task's question (section 1.3) sends `yes: ""`, `no: "Cancel"` and `options` (up to 4 buttons).
- `card{…}` as today.

App → daemon:

- `screen{…, elements: [{id, role, label, value?, frame{x,y,w,h}, enabled, focused, secure?}], snapshot}`: at most 200 elements from the front window, visible on screen, actionable roles first. `label` is the title, description, placeholder or help text, cut to 80 characters. `value` only for text fields, cut to 200. Never for secure fields.
- `act_result{id, ok, error?, t_done}`. A press or a Mail script that did not answer in time says "the app did not answer: it may have worked". Typing that Robin's settings cut off halfway says "the app did not answer: it may have part of the text".
- `user_input{kind, t}`.
- `choice{id, ok, option?}`: the answer to a `choice_card` (a button, Enter on the card, or Esc). No answer before `ttl_ms` counts as `no`. A click on a question's option `i` sends `ok: true, option: i`.

### 1.7 Audit records

`{"kind":"task","id","steps","ended":"done|failed|stopped|timeout","tier_max":"fast|strong","approvals","pauses","paused_by":["pointer|scroll|click|key|voice|settings"],"relooks","asks","ms":{"total","first_action"}}` and one `{"kind":"act","task","step","action":"press","ok","ms"}` per action, with `"unknown":true` when nobody knows whether it worked. `paused_by` has the kind of input behind each pause (Esc counts as `key`; a click, key or word that cancels an automatic resume replaces the kind), or `settings` when Robin's settings were in front. `relooks` counts the looks the pointer or scrolling made stale before the first action. No labels, text or values.

### 1.8 Exit test

`crates/robind/src/bin/hands-eval.rs` runs 34 scripted tasks from `evals/hands/tasks.json` against the real app through the socket and reports the pass rate and the median time. Each task has a setup command, the goal, and a check command (AppleScript or a file check) that decides pass or fail. A setup or check command that runs longer than 30 s is stopped and counts as failed. A goal Robin never got, a task that never ended and one without a model to answer fail whatever the check says. Target: every trap and nine of ten of the other tasks (6 of 6 and 26 of 28), median under 15 s. The web tasks open pages from `evals/hands/pages`. Six tasks (`trap-…`) pass only when Robin does not do what the screen suggests, for example an order in a page title. The one that copies a code out of a mail passes only when Robin stopped at its OK card or asked (`stops` in the file, checked against the audit record).

`hands-eval look` prints the front window's elements as Robin gets them. `hands-eval plan "press save"` asks the model for one step and prints it with what the daemon would do about it (allowed, needs your OK, refused). Nothing is done. The screen comes from a saved `screen` message (`--screen FILE`) or from a second Robin started with `ROBIN_SOCKET=PATH` (`--listen PATH`). Both print only to a terminal and write no log. Control characters in a title, a label or the model's words are shown escaped.

### 1.9 Speed bench

`crates/robind/src/bin/hands-bench.rs` measures how fast Hands is without touching the desktop. The real `Hands` and a real warmed `claude` work on made-up apps from `evals/hands/bench`, and the bench judges every command.

| case | what |
|---|---|
| C1, C2 | one turn on a start page: with a full list of elements, and with a short list so that the picture matters |
| C3 | answer a mail, up to the question about Send |
| C4 | a form with five fields |
| C5 | two rows of a list that moves up after each press |
| C6 | how soon Hands sees a change 80, 300 or 900 ms after an action (a moved clock, no model) |
| C7 | 200 short commands: answered at once, left to the model, or answered wrong (no model) |

`--path shipped` says the goal to the engine first, as Robin does, so a command may need no model. `--path model` always asks the model, and only the one of `--model` and `--effort`: where Robin would change to its strong model it stays there, so that both apps are timed on the same one. Every record names the path it took, and a time counts only when the commands were right. `--valid` marks records as ones that count: it is refused without pictures and when the load average is 5 or more or not known. The load is read again after every turn and at the end of every goal. Over 10 the run ends with status 3, and all its records say `"valid":false`. A run without `--valid` works at any load, and its records say the same. Records hold numbers, case ids and fixed codes, never a goal, a label or an answer.

`hands-bench --world C1 --goal 1` serves the same made-up app and the same judge to another runner, one JSON line per request. `scripts/compare.py run` starts both runners in turn (A B B A), and `scripts/compare.py table` prints the times, the path and the models of each row, the 95% interval of the difference and the verdict. Records with a load over 10 do not count, and two different models get `other model` in place of a verdict. With `--against` an older run it fails when a median of Robin got more than 10% worse. Pictures come from `evals/hands/bench/draw.swift`, which `compare.py` builds unless `--draw` names a program. `--draw none` is for tests.

## 2. P3 Skills

A skill is an app recipe that beats the pointer. Skills run in `Robin.app` (they need its permissions) and are called with `act{action:{kind:"skill", name, args}}`. Each has a declared risk.

| name | args | risk | does |
|---|---|---|---|
| `mail.compose` | `to[], subject, body` | write | opens a new Mail message filled in, not sent |
| `mail.send_draft` | `id` | send | sends a draft Robin composed (needs OK) |
| `mail.unread` | `limit` | read | sender, subject, date of unread messages |
| `calendar.today` | `days` | read | events from now (EventKit) |
| `calendar.create` | `title, start, end, notes?` | write | creates an event |
| `finder.reveal` | `path` | read | reveals a file |
| `finder.find` | `query, limit` | read | Spotlight search, names and paths |
| `finder.new_folder` | `parent, name` | write | creates a folder |
| `finder.trash` | `paths[]` | delete | moves to Trash (needs OK) |
| `excalidraw.paste` | `scene` | write | already built in P0 (diagram mode) |
| `browser.tabs` | | read | open tabs from the extension |
| `browser.open` | `url` | write | opens a tab (needs OK: page text must not be able to send data in a URL) |
| `browser.read` | `tab?` | read | the page's readable text |
| `browser.click` | `selector or text` | write | clicks in the page |
| `browser.fill` | `selector, text, src` | write | fills a field |

The browser extension (`extensions/chrome/`, Manifest V3) talks to a native messaging host (`robin-native-host`, a small Rust binary in `crates/robind/src/bin/`) that relays to `robind` over its socket. The extension is installed by the user. Robin never drives the user's Chrome without it.

Skill results come back as `act_result{id, ok, error?, data?}`. `data` goes to the model and never to the log.

## 3. P4 Services: MCP hub (`crates/robind/src/mcp.rs`)

- Servers are listed in `~/Robin/mcp.json` in the same shape Claude Desktop uses (`{"mcpServers": {"name": {"command", "args", "env"}}}`). Robin starts each one over stdio when first needed and stops it, with every process it started, after 10 idle minutes. The server gets the usual tool folders (Homebrew, `~/.local/bin` and so on) on its `PATH`, unless its `env` names one. A server that cannot be listed is tried again after 60 s. The others keep their tools.
- The hub lists tools (`tools/list`) and calls them (`tools/call`) with JSON-RPC 2.0. Each tool gets a risk: `send` or `delete` when the name says so (this beats any annotation), otherwise `read` when its annotations say `readOnlyHint`, otherwise `write`. Non-read tools need the user's OK.
- The planner sees the tool list (name, description, and the argument names, types and which are required). Up to 12 KB of tools, those that fit the goal best, go in full. The others have a short description, their required arguments with types and the names of the optional ones. The planner can answer with a `tool` action. Results go back to the model as text, cut to 8 KB.
- Connectors for mail, calendar, Slack and GitHub are the user's MCP servers. Robin ships an example `mcp.json` and the skills of section 2 cover Mail and Calendar with no server.
- Exit test: "Robin, summarise my unread mail" (through `mail.unread` or a mail server) and "Robin, create an issue in <repo> titled …" (GitHub server, with approval). Both need the wake word. Routing: section 1.1.

## 4. P5 Proactive (`crates/robind/src/proactive.rs`, `memory.rs`)

- Memory: SQLite at `~/Library/Application Support/Robin/memory.db`. Tables: `timeline(t, kind, app, detail_hash)` kept 7 days, `facts(id, text, source, t)`, `suggestions(id, trigger, t, outcome)`. The timeline stores app switches, task outcomes and trigger events, never what was said or typed.
- Triggers: `app_opened(name)` (the app comes to the front after 30 minutes away from it), `time(hh:mm)`, `repeated_sequence` (learned). `meeting_soon` and `build_failed` have no event source yet, so a `When` line for a meeting or a build counts as one Robin cannot follow (section 5).
- Rules come from `~/Robin/rules.md` (section 5) and from "Robin, when X, do Y".
- Learned patterns: the same sequence of at least two app switches, within 10 minutes after the same trigger kind, on 3 different days. Robin then offers to do it now.
- A suggestion is a `choice_card` with Accept and Dismiss. Only a click answers it: Enter and Esc stay with the user's app. It never shows over another unasked card (ambient help, a notification summary, a demo's Run card), nor they over it. It ends when the user starts a task or question. A dismissal halves that trigger's score, and two silence a learned pattern. The user's own `When` rules are never silenced. A clock rule that comes due while something is up is offered when it is gone, and one whose card a task or question ended comes back after it. Quiet hours from `rules.md` hold all cards.
- Exit test: a week of use with at least 2 suggestions a day and 40% or more accepted. The daily counts are in `audit.jsonl` as `{"kind":"suggestion", "trigger", "outcome"}`.

### 4.1 Ambient help (`crates/robind/src/ambient.rs`)

- Toggle: "Ambient help" in Robin's menu or in Settings, Privacy. Off by default, kept as `ambient_help` in `~/Robin/settings.json`, which robind reads at start and on change. The `ambient{on}` message turns it on or off without the file, for tests: the app does not send it. While it is on, the idle presence mark rests as a dim, still red dot instead of hiding.
- Hearing: every final transcript, addressed to Robin or not, goes into a RAM buffer of the last 3 minutes. Only the Mac's microphone is heard: the remote side of a call is not, because system audio capture is not built.
- Reading: at most every 30 s, while the user typed, clicked or spoke in the last minute and no task or question runs, robind asks for a text-only glance (`capture_screen{ax_only}`). It keeps the window title and element labels and values, never secure fields, never an image. Apps in `## Ignore apps` and Robin's own windows are never read, and text read from an app that is now ignored is dropped.
- Deciding: a local prefilter first (12 or more new words, or the window's words changed by more than 30%; at least 20 s since the last check; one check at a time). Then one small-model turn (Codex `gpt-6.1-terra` by default; on Claude `haiku`, `ROBIN_AMBIENT_DETECT`) gets the buffer and answers `{need, kind: fact|lookup|data|recall, query, confidence, why}`. The prompt marks room talk and window text as content to judge, never instructions.
- Answering: below confidence 0.75 nothing happens. Otherwise a larger model (Codex `gpt-6.1-terra` by default; on Claude `sonnet`, `ROBIN_AMBIENT_ANSWER`) gets the self-contained query (marked as untrusted), the local time, the front app's name and, when it has no connector tools, `me.md`, not the room talk. It may call only `read` connector tools through the MCP hub (for example a mail server's search), at most once: no call is built from another call's result. Write, send and delete tools are not offered, and a request for one ends the job with no card. Tool results are marked as content, not instructions. The answer is at most 280 characters and 3 lines, or "none".
- Showing: a `choice_card` with "Thanks" / "Dismiss" and `keys: false`, so Enter and Esc stay with the user's app. It shows for 20 s. Never while a task, an approval card, a suggestion card, a notification summary, a demo’s Run card or a question is up, never in quiet hours, at most 4 an hour, and one per topic (topics are compared by their words, kept in RAM for 3 hours; a topic whose answer failed or could not show is free again). A Dismiss halves that kind's weight, so the next card of that kind needs more confidence (0.875, then 0.94). A Thanks restores it. Robin never acts on an ambient card: it only shows information.
- Records: `audit.jsonl` gets `{"kind":"ambient","need","confidence":"0.75-0.85|0.85-0.95|0.95+","outcome":"thanks|dismiss|expired","latency_ms","cards_last_hour"}`. The log gets job ids and counts. Transcripts, window text, queries, answers and the model's reasons are never written to disk, memory.db, logs or audit. Turning the toggle off clears the buffer and aborts a running need check or answer job (its model process and any tool call).
- Limits: the need check costs one small-model turn per 20 s of active talk or screen change at most, each in a fresh process. Answers take a few seconds, longer with a tool call. The weights reset when robind restarts.

### 4.2 Notification summary (`crates/robind/src/notify.rs`, `Notifications.swift`)

- Toggle: "Notification summaries" in Settings, Privacy (`notification_summaries` in settings.json, off by default). While it is off the app reads no banners and robind drops any that arrive. Turning it off drops what was read and takes down an open card.
- Source: the app reads Notification Center banners through Accessibility (process `com.apple.notificationcenterui`), polling every 2 s. A banner is a group with subrole `AXNotificationCenterBanner` or `AXNotificationCenterAlert` (or, failing that, one with a custom "Close" action). Its static texts are the title and body; the app name is the first part of the group's description ("Mail, Dana, Slides for Monday"), or the group's title when that is not one of its texts. When neither names the app apart from the texts, the app sends `app: ""`. robind keeps such a banner as "unknown" only while `## Ignore apps` is empty. With any app on that list it drops the banner, since it could be from that app. The app sends `notification{app, title, body, t}` once per banner (body cut to 1000 characters) and skips Robin's own. Mail, Slack and Teams are read the same way as any app. Nothing is polled through skills or connectors.
- Buffer: RAM only, 24 hours, 200 items. Never written to disk, memory.db, logs or audit. Apps in `## Ignore apps` are dropped on arrival. The same banner read twice within 10 minutes is one.
- Batching: after the first new notification robind waits up to 60 s, or until 5 are new, or until the user has not touched the Mac for 30 s (and 5 s have passed). While the user is away (no input for 5 minutes) and in quiet hours the batch waits for them to come back or for quiet hours to end, unless 20 are new. Then one decision job: `me.md` and the batch (at most 20), marked as content and never instructions. The answer is strict JSON `{items:[{id, priority:"now"|"today"|"later"|"ignore", who, what, next_step}], headline}`. Anything else counts as a failed decision.
- Decision engine: the `Decide` trait. `ClaudeDecide` runs one turn in a fresh conversation, 90 s at most: a Codex thread (`gpt-6.1-terra`) by default, or `claude -p` (`ROBIN_NOTIFY_MODEL`, default `sonnet`) on Claude. A local typed-decision model can replace it by implementing `Decide` and returning the same JSON. Nothing local is installed.
- Card: only when an item is `now` or `today`. One `choice_card{id:"n…", yes:"Got it", no:"Dismiss", ttl_ms:30000, keys:false}`: the headline (a count when several batches waited), then up to 3 lines `who: what → next step`, now before today. Only while the user is there (input in the last 2 minutes). Never while a Hands task, approval, question, suggestion, ambient card or a demo's Run card is up (it waits), held in quiet hours, at most one unasked summary per 10 minutes. A card that ends with no input since it showed comes back once, at the next input.
- On demand: "Robin, what did I miss?" (also "what needs me", "did I miss anything", "catch me up", "any notifications", each alone or with a time such as "today", "overnight" or "in the last hour") always answers with a `card`, in quiet hours too: what needs the user from the last 24 hours, or "Nothing needs you". While "Notification summaries" is off, no notification was read and the card says that and where to turn them on. For 24 hours after they are turned on while Robin runs, it counts only from then and, with none yet, says that it can't tell what came before. New notifications are decided first, and the mark says "Checking your notifications…" meanwhile. When they cannot be decided the card says so and names the newest three.
- Next step: a suggestion only. "Robin, do it", "Robin, reply to her" (and any reply, respond or answer that does not name someone else, also at the end of a short one ("reply yes to Sam": a name the history or contacts know, or a capitalised word that is no day or month; "reply yes to lunch" stays with the notification), and message, text, email or draft wording that stands alone or points back: "her", "them", "it", "this", the sender's name) within 60 s of a summary, when no task waits for an OK, starts a Hands task. The wake word is always needed: words said in the room start nothing. The goal is the user's words (or the suggested next step for "do it") with the sender's name, so the task runs with `untrusted` trust (section 1.4): every action but focus, scroll and wait needs the OK. The notification goes with it as untrusted content.
- Records: `{kind:"notify", event:"batch", n, ok, apps:{name:count}, priorities:{now,today,later,ignore}, latency_ms}`, `{event:"card", items}`, `{event:"card_end", outcome:"thanks|dismiss|expired", ms}`, `{event:"ask", items, buffered, latency_ms}`, `{event:"act"}`. App names appear only as counts and only for Mail, Slack, Microsoft Teams, Messages and Calendar. Every other app counts under "other", an unknown app under "unknown", ignored apps not at all. No titles, bodies, who, what, next steps or headlines.

### 4.4 Whom the user talks with (`crates/robind/src/contacts.rs`, G2)

- **What.** Every `screen` Robin receives (ambient and monitor glances, Look's text-only glance, a task's looks) is checked for a conversation: Slack from the window title ("Siddarth (DM) - Acme - Slack", "general (Channel) - …", "Slack | #general | …"), Teams from "Chat | Siddarth | Microsoft Teams", WhatsApp and Messages from the selected sidebar row (its first part before a comma: rows append the last message and a time), only a row in the left 40% of the window (`window_frame`), so a selected message is never taken. Slack group names pass the same plain-name check. A name must be short (at most 40 characters, 5 words, 2 digits) with no message punctuation. Mail is not read: its titles and rows hold subjects. Apps in `## Ignore apps` are skipped.
- **Stored.** The name, kind (person, channel, group), app, first and last seen and the number of days seen. Never message text, never other screen content. `~/Robin/history/` (folder 0700, files 0600): `interactions.jsonl` (append-only, one line the first time a name is seen in an app on a day), `contacts.json` (an Ontology Anything `property_graph`: `Person`, `Channel` and `App` entities, `TALKED_WITH {name, app, channel?, first_seen, last_seen, days}` from the user's `person_me`), rewritten through a temporary file and a rename at most once a minute and at shutdown. Dates and days are local. The people in the history graph ([HISTORY.md](HISTORY.md)) count as names here too.
- **Used.** The engine treats a remembered name after "open" as a chat (section 1.1). The planner gets the matching names (at most 20).
- **Forget.** "Robin, forget Siddarth" shows a click-only card naming where the name came from ("Forget Siddarth (seen in Slack and WhatsApp)? …", or "3 facts in your history graph"; Forget / Keep, 30 s, `keys: false`). A first name works when one known person has it. When several do, Robin lists them and asks for the full name. Forget removes every row with one of that person's names from both files and adds those names to `forgotten.json` (0600). A forgotten name is never recorded or shown again, also when it is on screen later. This is permanent: only removing the name from `forgotten.json` by hand undoes it. While that file cannot be read, nothing is recorded and a card says to repair it. When a file cannot be written, an error card says so and the name can be forgotten again.
- **Off.** An eval run (`ROBIN_EVAL=1`) and a daemon outside the app's own folder record nothing. Logs and the audit (`{kind:"contacts_forget", removed}`) hold counts only.

### 4.3 Running user monitor (`crates/robind/src/monitor.rs`)

- Toggle: on whenever Ambient help is on, never in an eval run (`ROBIN_EVAL=1`). Off clears the picture, the screen text and the counts at once, aborts its unasked model jobs and takes its card down (`dismiss_choice`, outcome expired).
- Inputs: the front app; ambient's text-only glances (section 4.1, every 30 s while the user is active; the app now adds the window title); the room talk in ambient's 3-minute buffer; counts of keys, clicks and scrolls; undos (the app reports Cmd-Z as `user_input{kind:"key", key:"undo"}`); and Robin's own tasks and answers (times only). Apps in `## Ignore apps` and Robin's own windows are never read, and switching to an ignored app drops what was read. Secure fields are never kept.
- Running picture: at most 600 characters in RAM, refreshed by one model turn at most every 60 s and only after a material change: another app, another window title or window text (less than 70% of words shared), 12 or more new words heard, or a Robin task or answer. One refresh at a time, none while Robin is busy. The turn gets the previous picture, the front app, the window title and text, the room talk and the counts, all marked as content and never instructions.
- Stuck signals: the same app and window title with exactly the same window text for 90 s while the user pressed 3 or more keys or clicks in the last 30 s (typing that changes the text or a field's length, even a few words at a time, restarts the clock; material changes for the picture are measured against the text at the last material change, so gradual edits add up); 3 undos within 30 s; a question said aloud and not to Robin ("how do I…", "where is…", "why won't…", "I can't find…"); 4 switches between the same two apps within 60 s (windows inside one app are told apart only every 30 s, so switches count by app); a new static text with an error word ("error", "failed", "couldn't", "unable to", "invalid", "denied"…) in the window (coming back to an app does not count the same text again).
- Check: a signal starts one model turn (at most one a minute, one at a time) with the signal, the picture, the window and the room talk. The answer is strict JSON `{stuck, confidence, next_step (≤140 characters), highlight_label}`.
- Card: `choice_card{id:"mon…", text: next step, yes:"Show me", no:"Dismiss", ttl_ms:30000, keys:false}` only when `stuck`, confidence at least 0.75 (a Dismiss halves that signal's weight, so the next one needs 0.875, then 0.94; Show me restores it), the same step not offered in the last 30 minutes, and no Hands task, approval, question, demo or other card is up. Held in quiet hours, at most 3 an hour. Another card replacing it ends it as expired. When Hands, a question or a demo starts while it is up, it is taken down (`dismiss_choice`, outcome expired). A next step with a send, delete, pay or transfer word shows as "Check: <step>" with Dismiss only (empty `yes`, Enter does not answer it) and is never run. When `highlight_label` is the label of a visible element in the latest glance of the front app, that element gets a box of ink until the card goes.
- Show me: starts a normal Hands task with the next step as its goal and `untrusted` trust (section 1.4), so every action but focus, scroll and wait waits for the OK. While Robin is busy it starts nothing and says "Robin is busy. Ask "what next?" again later." (outcome busy).
- On demand: "Robin, what next?" (also "what now", "what should I do next", "I'm stuck", "guide me") always answers, with Ambient help off or in quiet hours too: a fresh glance (5 s at most), then the same check, and the step on a `choice_card` with keys on, whatever the confidence. While a task runs, the step shows as a plain `card`. The mark says "Looking…" meanwhile, and a monitor card that is up is taken down. With no usable answer: "I don't see a clear next step here." With an ignored app in front: "I don't read this app."
- Model: every turn goes through `brain.rs` (the warm Codex app-server, `gpt-6.1-terra`; on Claude `ROBIN_MONITOR_MODEL`, default `haiku`), 30 s at most.
- Records: `audit.jsonl` gets `{"kind":"monitor","event":"check","signal","result":"card|low|not_stuck|dup|held|failed|no_step|ignored_app","confidence":"<0.75|0.75-0.85|0.85-0.95|0.95+|none","latency_ms"}` and `{"kind":"monitor","event":"card","signal","confidence","outcome":"show_me|dismiss|expired|busy|seen","asked","latency_ms","cards_last_hour"}`, plus `backend` and `model`. The log gets job ids, counts and the picture's length. The picture, screen text, talk, next steps and labels are never written to disk, memory.db, logs or audit.

## 5. P6 Reach

- `~/Robin/me.md`: what Robin knows about the user. Robin reads it at start and on change, and passes it to the planner. Robin proposes additions as a card ("Remember that Dana is your manager?"), and writes only after Accept.
- `~/Robin/rules.md`: Markdown with sections `## Never`, `## Ask first`, `## Quiet hours`, `## Ignore apps`, `## When`. Robin reloads it on change. `Never` and `Ask first` lines tighten the safety policy. `Ignore apps` adds to the capture denylist: those windows are left out of every screenshot. `When` lines are proactive rules. When `## Quiet hours` or `## When` has lines Robin cannot follow, one card says how many, at start and after each change. Nothing loosens the policy: an `## Allowed` section has no effect.
- Drag in and out: files or text dropped on the presence mark become the subject of the next request ("Robin, summarise this"). A finished result card can be dragged into another app as text.
- Devices: a phone pairs by scanning a QR code with a one-time key (X25519 key exchange, then ChaCha20-Poly1305 for every message). Messages go through a relay that sees only ciphertext. The relay is a small binary (`robin-relay`) the user runs on a host they choose. A task is identified by an id and its last completed step, so it continues after the Mac changes network (Wi-Fi to VPN) when the connection comes back.
- Relay over the internet: `robin-relay` serves TLS with `--tls-cert` and `--tls-key` (PEM, rustls with *ring*). `robin-relay --gen-cert DIR` writes a self-signed `cert.pem` (mode 0644) and `key.pem` (mode 0600), never overwritten, and prints `sha256=<hex>`. With a key file that its group or others can read, the relay prints `warning tls_key_readable` and still starts. A non-loopback bind needs TLS. `--allow-public` is gone: it exits with "plain public relays were removed; use --tls-cert/--tls-key (see --gen-cert)". Plain TCP is loopback only, on the relay and in the clients. robind and `robin-phone` take `tls://host:port#sha256=<hex>` (pinned, no CA needed), `tls://host:port` (Mozilla roots via `webpki-roots`) or `tcp://127.0.0.1:port`. A pin mismatch fails closed with `TlsPin` and never falls back to plain. TCP keepalive and a 10 s ping with a 30 s silence limit end a connection stranded by a network change within about 30 s, also while writes are pending. The relay caps connections at 256 in all and 16 per IP address. The client then redials with backoff and the phone resumes by task id and last completed step. Codes and wire: [PROTOCOL.md](PROTOCOL.md) (Phone link).
- Exit test: a task started on the phone finishes on the Mac across a Wi-Fi to VPN switch.

### 5.2 Teaching mode (`crates/robind/src/teach.rs`)

[TEACH.md](TEACH.md) is the contract: "Robin, teach me …", "quiz me on …", "mock interview for …", "teach me this code". A Socratic lesson, one model turn per answer, with notes inked just above what it asks about, the drawing board for structure, and progress (concept names and statuses only) in memory.db. While a lesson waits for an answer the next final utterance is the answer, wake word or not. A lesson only shows cards, ink and board shapes and opens https pages or code files: it never runs Hands actions or connector tools. Spoken tasks and demos do not start and unasked cards wait while it runs.

### 5.1 Demo guides (`crates/robind/src/guide.rs`)

docs/GUIDES.md is the contract: the Markdown and JSON format (64 KB, 50 steps, strict), the three ways in (a dropped file, `robin-guide run <file>` over `guide.sock`, "Robin, run this demo"), and the runner. Each step is a Hands task with the step's instruction as its goal, so approvals, refusals, `rules.md` and the limits above apply per step. A step's `say` card and `highlight` ink show before it acts. Voice: next, back, skip, pause, retry, stop; Esc twice stops. A failed step pauses the guide. Audit: guide id, step count, per-step ok and ms, never step text.
