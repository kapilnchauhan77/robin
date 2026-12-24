# Audit issues

Every issue of the audit of 22 Dec 2026, with its state after the fixes.

| Id | Severity | Function | Issue | State |
|---|---|---|---|---|
| APP-2 | critical | `typeText` | A line break in typed text presses Return and can send a chat message without the user's OK | fixed |
| HND-1 | critical | `send` | The window title never reaches Hands, so every title-based approval rule is dead | fixed |
| HND-2 | critical | `judge` | Return in a chat box, a newline in typed text and Mail's send shortcut run without an OK | fixed |
| AGT-1 | high | `hand_off` | A Claude hand-off becomes the newest session in the folder, so the next message goes to it instead of the user's session | fixed |
| APP-1 | high | `EnergyTracker.feed` | Steady background sound above the fixed threshold stops utterances from ever closing | fixed |
| APP-3 | high | `ChoiceCard.key` | A Return typed in any other app approves a send, pay or delete card | fixed |
| APP-4 | high | `startMic` | A real audio device change within 1.5 s of mic start is ignored and Robin stays deaf | fixed |
| APP-5 | high | `AppleScriptCall.run` | Mail skills block the main thread and can outlast robind's 10 s wait, so a draft can be created twice | fixed |
| DGM-1 | high | `findMoves` | Clicking or panning while Robin draws pins every shape Robin itself moved | fixed |
| DGM-2 | high | `same_thing` | Different parts are merged when they differ only by a generic word | fixed |
| DGM-3 | high | `page_count` | A closed board tab still counts as open, so "start a diagram" does not reopen it | fixed |
| ENG-1 | high | `is_room_talk` | Questions starting with did, was, were, had, can't or isn't are ignored as talk about Robin | fixed |
| ENG-2 | high | `heard` | A named request made during or within 1.5 s after a spoken answer is dropped with no feedback | fixed |
| ENG-3 | high | `loose` | Everyday app names such as Chrome, Word, Excel, Teams, Settings, Zoom and Finder do not open | fixed |
| ENG-5 | high | `parse` | "Open X and do Y", and any open/start/quick phrase that is not an app, ends in "No app called ..." | fixed |
| HIS-1 | high | `scrub` | Forget never removes the person from held.json | fixed |
| HIS-2 | high | `forget` | Forget by first name leaves the contact's chat records | fixed |
| HIS-4 | high | `find` | Ambiguous first names answer "I don't know anything" | fixed |
| HND-10 | high | `tick` | Skills that take over 10 s are recorded as failed and may be repeated | rejected on checking |
| HND-12 | high | `on_action` | Repeated scrolls or presses end the task as a loop although the screen changed | fixed |
| HND-14 | high | `key` | Return typed in any app approves a pending send or delete | fixed |
| HND-3 | high | `approve` | An approved action runs without checking that the same app is still in front | fixed |
| HND-5 | high | `judge` | Clicks on static text, unlabelled buttons or unknown points run without an OK | fixed |
| HND-6 | high | `words_risky` | The list of consequential words misses common destructive and sending labels | fixed |
| HND-8 | high | `describe` | Approval cards for tools and skills do not say what will happen | fixed |
| HND-9 | high | `src_of` | The origin of typed text and URLs is whatever the model says it is | fixed |
| OPS-1 | high | `Conn::start` | Connectors that use npx, node, uvx or any Homebrew tool do not start when Robin is opened from Finder | fixed |
| OPS-2 | high | `launcher` | The Codex app-server's own children survive when Robin recycles or stops it | fixed |
| OPS-3 | high | `Ctl::stop` | "Diagram saved" is shown even when the board file could not be written | fixed |
| SGT-1 | high | `on_screen` | An ignored app that is visible but not in front is still sent to the model | fixed |
| SRV-1 | high | `line_matches` | The user's Never rules, including both shipped examples, do not match the actions they describe | fixed |
| SRV-2 | high | `meetings_due` | "When a meeting starts" and "when the build fails" rules never fire | partly fixed |
| SRV-3 | high | `Conn::start` | Connectors started with npx, uvx or node fail when Robin is opened from Finder or at login | fixed |
| TCH-1 | high | `all_solid` | Saying skip on one concept makes the lesson impossible to finish | fixed |
| TCH-2 | high | `start` | All code lessons share one progress record, so a new file starts with another file's concepts | fixed |
| UX-1 | high | `Engine::on_transcript (jobs and forget-contact hooks)` | Saying yes to a cancel-job or forget card approves a hidden task action instead | fixed |
| UX-2 | high | `route, case "card"` | A plain card is drawn over a pending approval and hides what will be approved | fixed |
| UX-3 | high | `Ears.run` | Denying the microphone leaves Robin silently dead with no way back shown | fixed |
| UX-4 | high | `Ears.run / prepareAnalyzer` | A failed speech model setup at launch is never retried | fixed |
| UX-5 | high | `AppIndex::loose` | "Robin, open Chrome" says "No app called Chrome" when Google Chrome is installed | fixed |
| UX-6 | high | `CAN_DO / Engine::close_utt` | There is no help: nothing tells the user what Robin can do | fixed |
| AGT-10 | medium | `on_scanned` | The hand-off approval card does not say that personal history facts will be sent with the question | fixed |
| AGT-11 | medium | `install` | Installing over a settings file that cannot be read replaces it and saves an empty backup | fixed |
| AGT-12 | medium | `host_app` | Open on a waiting card does nothing for a session in tmux or another detached host | fixed |
| AGT-13 | medium | `pump` | A batch of finished sessions produces a long run of back-to-back cards | fixed |
| AGT-14 | medium | `send_message` | A message sent to an agent cannot be stopped or checked for up to 10 minutes | fixed |
| AGT-2 | medium | `tell` | Any tell/ask/message/send sentence containing "agent" or "session" is taken as a message to a coding agent | fixed |
| AGT-3 | medium | `claude_pid` | One unreadable session file makes a live Claude session look exited, and a typed reply then writes to it without a fork | fixed |
| AGT-4 | medium | `on_event` | While Robin runs a hand-off or a forked message, the user's own agents in that folder are silenced | fixed |
| AGT-5 | medium | `showing` | Unasked cards cover the Send, hand-off and result cards, and agent cards cover other cards the user asked for | fixed |
| AGT-6 | medium | `on_event` | A dropped "finished" event leaves a stale "waiting for you" card queued for up to an hour | fixed |
| AGT-7 | medium | `run_counting` | A failed agent run with any output is reported as a successful reply | fixed |
| AGT-8 | medium | `confirm` | A Codex session that is still open or mid-turn is resumed as a second writer without a warning | fixed |
| AGT-9 | medium | `discover` | Recent Claude sessions disappear when a project folder has over 200 transcripts | fixed |
| APP-10 | medium | `run` | If the speech model cannot be prepared at launch, Robin never tries again | fixed |
| APP-11 | medium | `perform` | The Swift app has no unit tests for typing, key mapping, speech end or approval keys | fixed |
| APP-6 | medium | `axMessage` | A press that took effect can be reported as failed and then repeated | fixed |
| APP-7 | medium | `show` | With Ambient help on, the mark and cards stay on the old display, even after it is unplugged | fixed |
| APP-8 | medium | `applicationDidFinishLaunching` | After robind restarts, the old Working mark, card and ink stay on screen | fixed |
| APP-9 | medium | `KeyParser.parse` | Shortcuts use US key positions, so cmd+a becomes Cmd+Q on a French layout | fixed |
| DGM-10 | medium | `tick` | The fallback "Open the board" label cuts off the address the user needs | fixed |
| DGM-11 | medium | `apply_inner` | A box deleted by hand cannot be asked for again | fixed |
| DGM-12 | medium | `pinNodes` | New shapes are laid out on top of shapes the user moved | fixed |
| DGM-4 | medium | `clear_board` | Old shapes come back after "Robin, clear the board" | fixed |
| DGM-5 | medium | `spawn_codex` | A Codex limit ends drawing with "Claude limit reached" and never falls back to Claude | fixed |
| DGM-6 | medium | `topic` | Natural start phrases draw a diagram about "mode" or do nothing | fixed |
| DGM-7 | medium | `draw` | Nothing is drawn or saved while the board tab is hidden | fixed |
| DGM-8 | medium | `scheduleSave` | A pasted image over about 4 MB makes the board disconnect and stop saving | fixed |
| DGM-9 | medium | `draw` | The user's own drawings go behind Robin's shapes on every redraw | fixed |
| ENG-4 | medium | `speaking_control` | "Robin, stop" said while Robin speaks does not stop a running Hands task | fixed |
| ENG-6 | medium | `partial_ready` | A short pause after "open Notes" runs it early and silently loses the rest of the sentence | fixed |
| ENG-8 | medium | `on_transcript` | After a bare "Robin.", everything said in the next 8 s counts as addressed to Robin, even after the command ran | fixed |
| HIS-10 | medium | `git_part` | A failing git or one unreadable contact database counts as deletion | fixed |
| HIS-11 | medium | `run_json` | A hung hex command blocks history refresh until it is killed | fixed |
| HIS-3 | medium | `record` | A forgotten person is recorded again at the next glance | fixed |
| HIS-5 | medium | `open` | Names from the notes graph never load into contacts | fixed |
| HIS-6 | medium | `last_talked` | History card can show another person's last-talked date | fixed |
| HIS-7 | medium | `apply_forgotten` | Forgetting one person removes others sharing a one-word alias | fixed |
| HIS-8 | medium | `Incoming::Choice (forget card)` | "Forgot X" is shown even when forgetting failed | fixed |
| HIS-9 | medium | `acquire` | Each failed Codex start leaks an app-server process | fixed |
| HND-11 | medium | `unknown_outcome` | A connector call that times out is reported to the planner as a plain failure | fixed |
| HND-13 | medium | `plan` | Skill and tool results are lost when the plan that received them has to be redone | fixed |
| HND-16 | medium | `reply` | "Stop it", "stop that", "forget it" and "abort" do not cancel a pending approval | fixed |
| HND-4 | medium | `check` | A click that names a container is judged by the container, not the button under the point | fixed |
| HND-7 | medium | `is_search_field` | "Email address" and "Shipping address" fields count as search fields | fixed |
| MAIN-1 | medium | `run` | "Forgot X" is shown even when removing the name from disk failed | fixed |
| MAIN-3 | medium | `run` | A Keychain prompt at startup leaves Robin connected but deaf, with no timeout | fixed |
| MDL-1 | medium | `explain_prepare (codemap::ident, codemap::fresh)` | A commit during a code map job discards the finished map and silently starts another full job | fixed |
| MDL-2 | medium | `Thread::turn` | The Codex usage limit has no backoff, so each question fails on Codex before a cold Claude start | fixed |
| MDL-3 | medium | `Thread::turn (brain.rs Session::turn)` | A stalled Codex turn never falls back to Claude | fixed |
| MDL-4 | medium | `Pool::fill (ClaudeBackend::open)` | A hung Claude warm-up blocks pool refills and keeps its process | fixed |
| OPS-10 | medium | `Conn::stop` | Stopping a connector started through npx or a shell wrapper leaves the real server running | fixed |
| OPS-11 | medium | `Remote::open / save` | Lost phone-task state lets the same phone request run twice | fixed |
| OPS-12 | medium | `Audit::open` | audit.jsonl grows forever, and robin.log is unbounded while the app stays open | fixed |
| OPS-13 | medium | `run (memory start-up)` | Memory can be off for good with only a log line | fixed |
| OPS-14 | medium | `Build and run` | A new user cannot get Robin working from the README | fixed |
| OPS-15 | medium | `app start-up` | The always-on app does not start at login and offers no setting for it | fixed |
| OPS-4 | medium | `ClaudeProc::spawn` | A script-based claude CLI fails under Finder launch, breaking Hands and the Codex fallback | fixed |
| OPS-5 | medium | `Brain::for_hands` | Hands does not fall back to Codex when claude is signed out or at its usage limit | fixed |
| OPS-6 | medium | `on_model_done error card` | Rate limit, expired sign-in and no network all show "I couldn't work that out. Try again." | fixed |
| OPS-7 | medium | `Ears.run` | If the speech model cannot be prepared at launch, Robin stays deaf until it is restarted | fixed |
| OPS-8 | medium | `run, Incoming::Choice (forget card)` | "Forgot X." is shown even when deleting the person failed | fixed |
| OPS-9 | medium | `run, Ev::Tools` | One connector that fails its first listing stays missing until robind restarts | fixed |
| PERF-1 | medium | `installTapAndStart (tap block)` | The speech recogniser is fed silence all day | open |
| PERF-2 | medium | `run (Incoming::UserInput)` | Every pointer, scroll and key report writes a log line to a log that rotates only at launch | fixed |
| PERF-4 | medium | `run_security` | A Keychain prompt at startup leaves Robin connected but deaf, with no time limit | fixed |
| RCH-1 | medium | `on_audit` | The phone is never told that its task is waiting for an OK, an answer, or a paused Mac | fixed |
| RCH-2 | medium | `main` | robin-phone gives up after 60 s while the Mac may still run the task, and never prints the task id, so a retry can run it twice | fixed |
| SGT-10 | medium | `finish` | The highlight box stays and captures Esc after the monitor card is gone | fixed |
| SGT-2 | medium | `keep_glance` | Typing in a long text field looks like being stuck | fixed |
| SGT-3 | medium | `conversation_question` | Room talk starting with "no", "actually" or "more" triggers a screenshot after an answer | fixed |
| SGT-4 | medium | `is_dismissal` | A request after "thanks" or "never mind" is silently dropped | fixed |
| SGT-5 | medium | `answer_content` | A query derived from untrusted text can steer an unapproved tool call that has me.md in context | fixed |
| SGT-6 | medium | `answer_content` | The ambient answer job knows only UTC time | fixed |
| SGT-7 | medium | `on_detect_done` | A failed or unshown answer blocks its topic for hours | fixed |
| SGT-8 | medium | `ask` | "Robin, what next?" gives no sign of work for up to 35 seconds | fixed |
| SGT-9 | medium | `context` | The new front app's name is paired with the previous app's window text | fixed |
| SRV-10 | medium | `Offers::on_choice` | Accepting a suggestion that is still on screen ends the user's running task | fixed |
| SRV-11 | medium | `Notify::may_show` | Summary cards show while the user is away, expire after 30 s and are not shown again | fixed |
| SRV-12 | medium | `Notify::tick` | While the user is idle or away, almost every notification costs its own model turn | fixed |
| SRV-13 | medium | `is_ask` | Ordinary questions that start like "what's new" are answered with the notification summary | fixed |
| SRV-14 | medium | `act_goal` | An unrelated "text Mum" or "draft an email" within 60 s of a summary is tied to the notification | fixed |
| SRV-15 | medium | `Notify::answer` | When sorting failed, Robin still says "Nothing needs you" and "none urgent" | fixed |
| SRV-16 | medium | `Notify::ask` | "What did I miss?" gives no sign of being heard while the model decides, for up to 90 s | fixed |
| SRV-18 | medium | `parse` | Dropping a guide with a mistake shows no error, and "run the demo" then runs the older guide | fixed |
| SRV-19 | medium | `Guides::on_hook` | "Next" during a paused or waiting demo ends the task the user just asked for | fixed |
| SRV-26 | medium | `planner_view` | Every planning step sends the full input schema of every connector tool | fixed |
| SRV-4 | medium | `Hub::list_tools` | One connector that fails its first start stays missing until robind restarts, with no notice | fixed |
| SRV-5 | medium | `suggest_ignoring_quiet` | Accepting "Take it over?" runs the steps once and then silences the offer, so nothing is taken over | fixed |
| SRV-6 | medium | `describe_step` | Learned patterns with task actions produce impossible goals such as "do a press step; do a type step" | fixed |
| SRV-8 | medium | `records_app_switch` | An "I open Zoom" rule fires on every switch to Zoom, and two dismissals silence it for a week | fixed |
| SRV-9 | medium | `Offers::on_trigger` | A clock rule that comes due while Robin is busy or shows a card is lost for the day | fixed |
| TCH-10 | medium | `begin` | Large code tours are cut off by the 80-turn limit before the end | fixed |
| TCH-11 | medium | `apply` | The plain explanation after failed tries is removed when the follow-up checks the same idea | fixed |
| TCH-12 | medium | `explain_target` | "Explain the code to me" starts a topic tour about the words "the code" | fixed |
| TCH-13 | medium | `review_text` | The review card suggests a phrase that does not start a quiz for "how to" topics | fixed |
| TCH-15 | medium | `parse_turn` | Multiple choice answers are cut to 20 characters and can merge or disappear | fixed |
| TCH-16 | medium | `read_window` | Document tours lose everything after 300 characters of a paragraph | fixed |
| TCH-17 | medium | `on_choice` | After another card replaces the question, the lesson waits forever with nothing on screen | fixed |
| TCH-22 | medium | `on_disconnect` | After the app reconnects, ordinary speech can start a lesson | fixed |
| TCH-3 | medium | `end` | The closing feedback or summary is wiped the moment a lesson or tour ends | fixed |
| TCH-4 | medium | `nav` | "Repeat" while Robin is thinking drops the running answer or skips a part | fixed |
| TCH-5 | medium | `nav` | Navigating while a topic tour's map is being made ends the tour with "0 of 0 parts solid" | fixed |
| TCH-6 | medium | `install_map` | Concept names from an earlier map crowd out a new tour's parts | fixed |
| TCH-7 | medium | `tour_explained` | A topic tour answered perfectly ends with "0 of N parts solid" | fixed |
| TCH-8 | medium | `tour_judge` | Asking the tour a question is recorded as a failed answer | fixed |
| UX-10 | medium | `speaking_control` | "Robin, stop" while speech plays stops only the voice, and a running task carries on | fixed |
| UX-11 | medium | `daemon.onConnect` | After robind restarts mid-task, the spinner and old card stay and the lost task is never mentioned | fixed |
| UX-12 | medium | `choice handling for forget_card` | "Forgot X." is shown even when nothing could be deleted | fixed |
| UX-13 | medium | `Engine::close_utt / open routing` | Everyday "open" and "start" requests are taken as app names and end in "No app called..." | fixed |
| UX-14 | medium | `task_goal (TASK_VERBS)` | Common action requests are answered as screen questions and never done | fixed |
| UX-15 | medium | `reply` | Natural approvals and refusals are ignored without a hint | fixed |
| UX-16 | medium | `hook (STATUS, CANCEL)` | Plain ways to stop or check a job are missed, so it keeps running | fixed |
| UX-17 | medium | `conversation_question (NUDGES)` | Room talk starting with "no", "not" or "more" just after an answer sends a new screenshot to the model | fixed |
| UX-7 | medium | `Notify::answer` | A failed notification check is reported as "Nothing needs you... none urgent" | fixed |
| UX-8 | medium | `Out::Notify handling` | "What did I miss?" gives no sign of work while the model decides, for up to 90 seconds | fixed |
| UX-9 | medium | `speaking_control` | Commands said by name while Robin speaks are dropped without any feedback | fixed |
| AGT-15 | low | `send_message` | Messages, questions and history facts are visible in the process list | fixed |
| AGT-16 | low | `pump` | A lost card or answer blocks agent cards and other unasked cards | fixed |
| AGT-17 | low | `next_deadline` | One held event wakes the daemon every 2 seconds all night | fixed |
| AGT-18 | low | `send_message` | A message starting with "- -" is still read as a command-line option | fixed |
| APP-12 | low | `EscKey.enable` | Esc is taken by the ink or card hot key and does not count towards stopping a task or lesson | fixed |
| APP-13 | low | `retryMic` | Pausing during a mic retry can leave Robin deaf after resume | fixed |
| APP-14 | low | `scheduleMicRebuild` | A device change while paused turns the microphone back on | fixed |
| APP-15 | low | `setPaused` | Words spoken just before a pause are acted on when listening resumes | fixed |
| APP-16 | low | `deliver` | An alert that stays on screen is reported as new every 10 minutes | fixed |
| APP-17 | low | `Card.init` | Dragging text out of an approval card hides the text but leaves the buttons active | fixed |
| APP-18 | low | `mouse` | Every global mouse drag event queries the drag pasteboard on the main thread | fixed |
| DGM-13 | low | `apply_inner` | A node hidden as the title stays undrawable after the title changes | fixed |
| DGM-14 | low | `findEdits` | Deleting an arrow or editing an arrow label or the title by hand is undone | fixed |
| DGM-15 | low | `stop` | "Diagram saved" is shown even when the file could not be written | fixed |
| DGM-16 | low | `ask_stop` | "Stop drawing" in a paused lesson leaves the mark on "Finishing…" | fixed |
| DGM-17 | low | `start` | The boards folder path is written to the log | fixed |
| DGM-18 | low | `broadcast` | A page dropped for being behind stays "Connected" and never updates | fixed |
| DGM-19 | low | `start` | The accept loop spins at full CPU when accept keeps failing | fixed |
| DGM-20 | low | `withLocalEdits` | A long hand-typed label is never confirmed and overrides later changes | fixed |
| DGM-21 | low | `App` | A cancelled pointer stops the board from redrawing until the next click | fixed |
| DGM-22 | low | `spawn_codex` | Drawing ops are lost when Codex sends two messages in one turn | fixed |
| ENG-7 | low | `answer_spoken` | With voice on, a spoken answer reopens the follow-up window past the three-answer limit | fixed |
| HIS-12 | low | `cleanup` | E-mail properties are not matched with e-mail aliases or the user's addresses | fixed |
| HIS-13 | low | `git_authors` | Authors with "bot" inside their name are dropped | fixed |
| HIS-14 | low | `date` | Last-talked dates and day counts use UTC | fixed |
| HIS-15 | low | `mentioned` | Possessive names add no history facts | fixed |
| HIS-16 | low | `do_POST` | Empty or malformed model answers are cached and replayed on retry | fixed |
| HIS-17 | low | `Ev::HistoryDone` | Refresh card hides why notes were not read | fixed |
| HIS-18 | low | `run_security` | Keychain lookup at start has no timeout | fixed |
| HND-15 | low | `entry` | The stale-snapshot check never fires | fixed |
| HND-17 | low | `spawn_jobs` | A model turn keeps running after its task is stopped or replaced | fixed |
| HND-18 | low | `sh` | One stuck setup or check command hangs the whole eval run | fixed |
| HND-19 | low | `tick` | A paused task ends after the pause limit without telling the user | fixed |
| MAIN-10 | low | `spawn_jobs` | Model turns keep running after the task is stopped or the guess is dropped | fixed |
| MAIN-2 | low | `flush` | A suggestion replaced by a lesson or forget card counts as a user dismissal | fixed |
| MAIN-4 | low | `run` | Shutdown can wait 30 s or more on a connector call, before agent jobs are stopped | fixed |
| MAIN-5 | low | `run` | robind never exits if the app dies before its first connection | fixed |
| MAIN-6 | low | `run` | Accept loops spin at full CPU on a persistent accept error | fixed |
| MAIN-7 | low | `prompt` | Dropped file names enter the task prompt unescaped and are not marked as data | fixed |
| MAIN-8 | low | `run` | A dropped demo guide also becomes the subject of the next unrelated request | rejected on checking |
| MAIN-9 | low | `write` | audit.jsonl has no size limit, and robin.log is trimmed only at launch | fixed |
| MDL-10 | low | `import` | A failed timeline read makes the import write duplicate rows | fixed |
| MDL-5 | low | `Conversation::alive (ClaudeProc, Pool::take)` | A dead warm Claude process is handed out as ready | fixed |
| MDL-6 | low | `redact (tok, secret_token)` | An AWS key id or short API token written after `=` is not redacted | fixed |
| MDL-7 | low | `Jobs::on_hook` | With two jobs the cancel buttons can show identical text | fixed |
| MDL-8 | low | `Jobs::finish (on_choice)` | The cancel card stays after its job ends, and clicking it does nothing | fixed |
| MDL-9 | low | `Codex::died` | After a crash the app-server restart gives up after two attempts | partly fixed |
| OPS-16 | low | `Pool::fill` | A warm-up that never answers blocks refilling and keeps its process | fixed |
| OPS-17 | low | `Ears.retryMic / setPaused` | Pausing during a microphone switch can leave Robin deaf after resume | fixed |
| OPS-18 | low | `link_auth` | A split Codex sign-in silently switches Robin to Claude for good | fixed |
| OPS-19 | low | `read_forgotten / add_forgotten` | A damaged forgotten.json brings forgotten people back | fixed |
| OPS-20 | low | `run (socket accept loops)` | Accept loops spin at full CPU when the process runs out of file descriptors | fixed |
| OPS-21 | low | `run` | robin.log contains file paths with the user's account name | fixed |
| OPS-22 | low | `build.sh` | A failed update removes the working app, and board dependencies go stale | fixed |
| OPS-23 | low | `version keys` | The version never identifies a build | fixed |
| OPS-24 | low | `repository` | No CI runs the tests, the Swift build or a dependency check | rejected on checking |
| PERF-3 | low | `Offers::on_trigger` | Each app switch does two database commits and a week-long history scan on the event loop | partly fixed |
| PERF-5 | low | `spawn_jobs (Tier::Strong)` | The first strong-model step of a task always starts cold and launches two sessions | fixed |
| PERF-6 | low | `Pool::fill` | A stuck model warm-up blocks the pool from refilling and keeps its process | fixed |
| PERF-7 | low | `run (sleep arm, pid check)` | Several fixed timers wake the Mac continuously while Robin is idle | rejected on checking |
| PERF-8 | low | `Audit::write` | The audit file has no size limit | rejected on checking |
| RCH-3 | low | `save` | reach-tasks.json keeps every phone task forever and is fully rewritten on the event loop at every step | fixed |
| RCH-4 | low | `run_link` | A goal too large for one frame makes the phone reconnect in a loop with no error | fixed |
| RCH-5 | low | `run_forever` | An unreachable relay is never reported by robind or robin-phone | fixed |
| RCH-6 | low | `dial` | A relay name whose first address is black-holed never connects, although a later address works | fixed |
| RCH-7 | low | `bind` | A phone task silently ends a task already running on the Mac, and nothing on the Mac says the new one came from the phone | rejected on checking |
| SGT-11 | low | `on_hook` | The old answer stays on screen while a new question runs | fixed |
| SGT-12 | low | `error_text` | A permanent "Error" label hides a new error in the same window | fixed |
| SGT-13 | low | `ask` | The old card keeps dead buttons after "Robin, what next?" | fixed |
| SGT-14 | low | `tick` | A slow answer shows an error card beside a correct mark | fixed |
| SGT-15 | low | `on_hook` | A cleared or replaced question's model turn keeps running | fixed |
| SGT-16 | low | `set_on` | Turning ambient help off does not stop a need check in flight | fixed |
| SRV-17 | low | `Notify::try_show` | A held summary shows the newest batch's headline over an older batch's items | fixed |
| SRV-20 | low | `Guides::on_hook` | Skipping a running demo step shows "Stopped." over the next step's talking point | fixed |
| SRV-21 | low | `parse_quiet` | Quiet hours and When lines that Robin cannot read are dropped or changed with no notice | fixed |
| SRV-22 | low | `Conn::request` | Writing a request to an MCP server has no timeout, and a stuck server is never restarted | fixed |
| SRV-23 | low | `Conn::stop` | Stopping an npx or shell-wrapped server kills only the wrapper | fixed |
| SRV-24 | low | `Hub::shutdown` | Quitting while a connector call is running stalls and ends in SIGKILL | fixed |
| SRV-25 | low | `detect_patterns` | Every app switch reads and rescans a week of timeline on the event loop | fixed |
| SRV-7 | low | `Rules::parse` | The documented `## Allowed` section does nothing | fixed |
| TCH-14 | low | `apply` | Robin promises a review reminder that never comes | fixed |
| TCH-18 | low | `on_choice` | An answer typed on a card left up after skip is thrown away | fixed |
| TCH-19 | low | `open_command` | Opening a file in VS Code, Cursor or Windsurf is unlikely to jump to the line | fixed |
| TCH-20 | low | `tick` | The interview time limit drops the answer being spoken and counts paused time | fixed |
| TCH-21 | low | `job` | Correction notes to the model are lost when an answer arrives in two parts | fixed |
| TCH-23 | low | `content` | Screen and file text can close the fence that marks it as untrusted | fixed |
| TCH-24 | low | `tour_show` | Open in editor is refused or opens the wrong line after cited lines were shown | fixed |
| TCH-25 | low | `on_hook` | "Robin, start a lesson" during a lesson does nothing and says nothing | fixed |
| TCH-9 | low | `tour_show` | The question card can appear while Robin is still explaining | fixed |
| UX-18 | low | `Hands::tick` | A paused task ends without a word | fixed |
| UX-19 | low | `agents_outs, GOut::OpenSession and GOut::OpenFile` | Clicking Open on an agent card can do nothing and say nothing | fixed |
| UX-20 | low | `Engine::on_action_result / fail_pending` | Failures show internal words such as "timeout" and "not running" | fixed |
| UX-21 | low | `Daemon.stuckText` | The stuck-helper message is cut before its last letter | fixed |
| UX-22 | low | `history refresh result` | A failed history update points the user to a terminal command | fixed |

## Review of the merged fixes

Found when all fixes ran together.

| Id | Severity | File | Issue | State |
|---|---|---|---|---|
| CARD-1 | high | `crates/robind/src/jobs.rs` | The unasked "code map is ready" card replaces a card that waits for an answer, and ends that task | fixed |
| REPAIR-1 | high | `crates/robind/src/hands.rs` | said_host() treats any single word the user said as a full site address when it equals the host with its dots removed | fixed |
| SAFE-1 | high | `crates/robind/src/hands.rs` | An approved Press runs on whatever is selected now | fixed |
| SAFE-2 | high | `crates/robind/src/safety.rs` | A plain Delete, Backspace or Forward Delete key never asks | fixed |
| SAFE-3 | high | `crates/robind/src/safety.rs` | Many buttons that post, pay, book or close an account are not on the word list, so they are pressed without an OK. HANDS.md and the approval promise cover sending, paying, posting and deleting | fixed |
| CARD-2 | medium | `crates/robind/src/main.rs` | held_back() and agents_gate.card_up know only the six unasked cards | fixed |
| CARD-3 | medium | `crates/robind/src/main.rs` | Pick cards put names on buttons that hold 20 characters and never list the full names in the card text, so different choices can show identical buttons | fixed |
| CARD-4 | medium | `crates/robind/src/jobs.rs` | When a Look answer carries `heavy` with a read-only kind, jobs.heavy starts the job at once and ignores `here` (Look's short answer) | fixed |
| LOGIC-1 | medium | `scripts/test-swift.sh` | The Swift test command does not link after the merge | fixed |
| LOGIC-2 | medium | `crates/robind/src/guide.rs` | The stop words of a demo guide disagree with those of Hands, lessons, jobs and Look | fixed |
| LOGIC-3 | medium | `crates/robind/src/engine.rs` | The same list mismatch exists while drawing and in lessons | fixed |
| PRIV-1 | medium | `crates/robind/src/history.rs` | Forget leaves the person's full name, and facts about them, in graph.json and in model prompts when they appear in another entity's text | fixed |
| REPAIR-2 | medium | `crates/robind/src/mcp.rs` | moves_money() matches only the whole words pay, purchase, buy, payment(s) and transfer | fixed |
| REPAIR-3 | medium | `crates/robind/src/notify.rs` | replies() notices another recipient only when "to X" directly follows the verb | fixed |
| SAFE-4 | medium | `crates/robind/src/safety.rs` | OK, Yes, Confirm, Continue and similar buttons are judged only against the window title | fixed |
| SAFE-5 | medium | `crates/robind/src/engine.rs` | A spoken "yes", "ok" or "sure" approves a card even if the user began saying it before the card appeared | fixed |
| SAFE-6 | medium | `native/macos/Robin/Sources/Overlay.swift` | The Yes button on a choice card accepts a click from the moment it appears | fixed |
| VOICE-1 | medium | `crates/robind/src/engine.rs` | Room talk that starts with "and" or "then" plus a common verb starts a Hands task without the wake word | fixed |
| VOICE-2 | medium | `crates/robind/src/main.rs` | `Brains::busy()` covers a task, Look, a demo and a lesson, but not drawing mode | fixed |
| CARD-5 | low | `native/macos/Robin/Sources/App.swift` | After a robind restart the app says "I restarted | fixed |
| CARD-6 | low | `native/macos/Robin/Sources/Presence.swift` | accept() overwrites whatever the mark shows with "Got it" and then forces `idle` after 1.8 s | fixed |
| CARD-7 | low | `native/macos/Robin/Sources/UserInput.swift` | Esc reaches robind only through a global event monitor or through the ink hot key | fixed |
| CARD-8 | low | `docs/PROTOCOL.md` | The contract contradicts itself and the app | fixed |
| LOGIC-4 | low | `tools/history/shim.py` | The history shim starts Codex with CODEX_HOME and cwd set to ~/Library/Caches/Robin/codex, but robin-history never creates that folder, its config.toml or the auth.json link | fixed |
| LOGIC-5 | low | `crates/robind/src/diagram/session.rs` | Drawing has its own find_claude and PATH that disagree with brain.rs | fixed |
| LOOP-1 | low | `crates/robind/src/relaunch.rs` | After an app crash the old robind waits up to 30 s for the crash report, then runs `open -g` without checking whether the user has already reopened Robin | fixed |
| LOOP-2 | low | `crates/robind/src/main.rs` | When the app dies before robind sees its first connection, `app_gone` is set from the initial `alone_since`, which is start + 55 s and not the time of the crash | fixed |
| LOOP-3 | low | `crates/robind/src/main.rs` | The alone-timeout exit always sets `app_gone`, even when the app's pid is known and still alive | fixed |
| LOOP-4 | low | `docs/PROTOCOL.md` | The process-life text does not match the code | fixed |
| PRIV-2 | low | `crates/robind/src/contacts.rs` | After Forget, a person that the graph just dropped can still be sent to the Hands planner | fixed |
| PRIV-3 | low | `crates/robind/src/history_build.rs` | strip_userinfo cuts a remote URL at the first '@'. When the password or token itself contains an unescaped '@', the rest of it stays in the URL and is stored as the project's remote_url in graph.json (and then graph.prev.json) | fixed |
| SAFE-7 | low | `crates/robind/src/safety.rs` | The word match also fires on harmless labels, so ordinary navigation asks for an OK. Frequent cards for nothing teach people to say yes without reading | fixed |
| VOICE-3 | low | `crates/robind/src/engine.rs` | The new "open X and ..." handling covers only open plus a task verb | fixed |
| VOICE-4 | low | `crates/robind/src/engine.rs` | Plain ways to ask for quiet are not in `voice_cmd`, so outside a tour and when Robin is not speaking they fall through to Look, which captures the screen and asks the model | fixed |
| VOICE-5 | low | `crates/robind/src/teach.rs` | Robin calls the feature a tour, but the stop list knows only lesson, teaching, quiz and interview | fixed |
| VOICE-6 | low | `crates/robind/src/engine.rs` | "Quit" does not accept loose app names, and says "No app called ..." | fixed |
| VOICE-7 | low | `crates/robind/src/engine.rs` | While a lesson is paused, tasks and the help card are both gated on teach Idle, and nothing says that a paused lesson is the reason | fixed |
| VOICE-8 | low | `crates/robind/src/engine.rs` | Explicit stop phrases that have nothing to stop are not handled anywhere and fall through to Look, which captures the screen and calls the model | fixed |

## Drawing and pointing

From a meeting where Robin drew one shape in 104 seconds and could not point.

| Id | Severity | File | Issue | State |
|---|---|---|---|---|
| DB1 | high | `crates/robind/src/engine.rs` | Pointing waits for the final transcript, so it does nothing while the utterance stays open | fixed |
| DR1 | high | `crates/robind/src/engine.rs` | An order to Robin inside one long utterance is lost: it needs a final, and the wake word must be in the first or last sentence | fixed |
| DR3 | high | `crates/robind/src/diagram/trigger.rs` | "Robin, start a diagram" followed directly by the explanation starts nothing | fixed |
| DT1 | high | `crates/robind/src/diagram/mod.rs` | An utterance that opens with "Robin, ..." (or follows a bare "Robin.") draws nothing while it stays open, and all its words are lost if no final comes | fixed |
| DT2 | high | `crates/robind/src/diagram/mod.rs` | "Robin, highlight the gateway" said in the middle of an open utterance is never obeyed and goes to the model as talk | fixed |
| DB2 | medium | `board/src/main.jsx` | On a large drawing, "point at X" leaves an off-screen shape off screen | fixed |
| DB3 | medium | `crates/robind/src/engine.rs` | "Point at the login page" goes to Look although "Login Page" is a shape on the board | fixed |
| DB4 | medium | `crates/robind/src/diagram/mod.rs` | An older model highlight that is still running overwrites a newer local pointing order | fixed |
| DB5 | medium | `crates/robind/src/diagram/point.rs` | Everyday words that match a label pull the ring to the wrong shape during talk | fixed |
| DB6 | medium | `crates/robind/src/diagram/point.rs` | A partial label match is treated as clear when the user named a group or used an ordinal | fixed |
| DR2 | medium | `crates/robind/src/diagram/trigger.rs` | "Let's finish the diagram" said to the room now ends the drawing | fixed |
| DR4 | medium | `crates/robind/src/engine.rs` | Shapes named "... Page", "... Screen", "... Menu" or "... Button" cannot be pointed at | fixed |
| DR5 | medium | `crates/robind/src/engine.rs` | "Robin, show me the gateway" and "find the gateway" go to Look, not the board | fixed |
| DR7 | medium | `crates/robind/src/diagram/trigger.rs` | "Robin, draw a box around the login button" or "draw attention to ..." opens a browser board | fixed |
| DT3 | medium | `crates/robind/src/diagram/mod.rs` | New words are silently dropped when the recogniser shortens already taken text by more than 4 words | fixed |
| DT4 | medium | `crates/robind/src/diagram/mod.rs` | Words taken from a partial are sent again when the final leaves them out and the next utterance repeats them | fixed |
| DB7 | low | `board/src/main.jsx` | A pointing order can move the view while the user is dragging a shape or editing text | fixed |
| DB8 | low | `crates/robind/src/diagram/mod.rs` | No automated test covers the daemon side of pointing | rejected on checking |
| DR6 | low | `crates/robind/src/engine.rs` | One shared word with any label takes a "where is ..." screen question away from Look | rejected on checking |
| DR8 | low | `crates/robind/src/engine.rs` | "Now point at the database" right after "Robin, point at the gateway" does nothing | fixed |
| DR9 | low | `crates/robind/src/diagram/trigger.rs` | Talk about a colleague named Robin ("Robin started the board") now starts a drawing | rejected on checking |
| DT5 | low | `crates/robind/src/diagram/mod.rs` | After a socket reconnect in the middle of an utterance, the whole utterance is sent to the model again | fixed |
| DT6 | low | `crates/robind/src/diagram/mod.rs` | The audit's heard_words equals sent_words even when talk was lost, so it cannot show the loss it was added to detect | fixed |

## Final release review

The last round, on the merged release.

| Id | Severity | File | Issue | State |
|---|---|---|---|---|
| FB-1 | high | `crates/robind/src/hands.rs` | Common ways to say stop do not stop a running task or refuse one that waits for an OK. bare() removes "please" only at the end and no lead-in words, so "please stop" is not a stop | fixed |
| FA-1 | medium | `crates/robind/src/hands.rs` | An approved click by screen point still runs after the user scrolls | fixed |
| FA-2 | medium | `crates/robind/src/safety.rs` | SAFE-4 is only partly solved | fixed |
| FB-2 | medium | `crates/robind/src/guide.rs` | When a demo is paused because the user asked for a task of their own, "Robin, stop", "Robin, stop the task" and "Robin, stop everything" end the demo and leave the task running or its approval card open | fixed |
| FB-4 | medium | `crates/robind/src/engine.rs` | For 8 s after a command and 20 s after an answer, any final text whose first word is a task verb starts a Hands task with Trust::User and no wake word | fixed |
| FC-1 | medium | `crates/robind/src/history.rs` | PRIV-1 is only partly fixed | fixed |
| FA-3 | low | `crates/robind/src/safety.rs` | The new risk words comment, book and merge also match ordinary links and window titles, so harmless steps now need an OK. HARMLESS_LABELS compares the whole label, so a count or a title around the word defeats it | fixed |
| FA-4 | low | `crates/robind/src/notify.rs` | REPAIR-3 introduced a regression | fixed |
| FA-5 | low | `crates/robind/src/hands.rs` | SAFE-1 leaves browser.click and browser.fill with a tab id outside the new look | fixed |
| FB-3 | low | `crates/robind/src/engine.rs` | The stop, pause and repeat phrases added by name do not work while Robin speaks | fixed |
| FB-5 | low | `crates/robind/src/engine.rs` | The paused-lesson repair (VOICE-7) covers tasks and help only | fixed |
| FB-6 | low | `crates/robind/src/engine.rs` | stops_drawing takes exact strings only, without the "please" handling that tasks, lessons and quiet have | fixed |
| FB-7 | low | `crates/robind/src/engine.rs` | The list of things that can be stopped by name when they do not run (VOICE-8) leaves out the demo, guide, interview and job variants of "the ..." that other stop lists accept | fixed |
| FC-2 | low | `crates/robind/src/history_build.rs` | history_build::tests::one_run_at_a_time is flaky | fixed |
| FC-3 | low | `crates/robind/tests/reach_handover.rs` | task_started_on_the_phone_finishes_once_across_a_mac_reconnect is flaky, and the test is at fault | fixed |

## Last review of the drawing

Reviewed on `ff2da43`, after three fix rounds. Fixed after that, each with a test.

| Id | Severity | File | Issue | State |
|---|---|---|---|---|
| LR-1 | high | `crates/robind/src/diagram/mod.rs` | When a model end is refused, the rest of the utterance being spoken is dropped | fixed |
| LR-5 | high | `crates/robind/src/engine.rs` | A statement addressed to Robin in the middle of talk is refused and its words never reach the drawing | fixed |
| LR-6 | high | `crates/robind/src/engine.rs` | "Robin, thanks, <statement>" followed by more talk loses the statement with no card | fixed |
| LR-9 | high | `crates/robind/src/diagram/split.rs` | Talk after "so" or "for" in a pointing order is thrown away (new since f806244) | fixed |
| LR-10 | low | `crates/robind/src/diagram/split.rs` | The tests accept the "so"/"for" loss, and the random-talk test cannot see any loss after an order | rejected on checking |
| LR-11 | low | `crates/robind/src/diagram/split.rs` | "Make a diagram for the team" titles the drawing "the team", and the loosened Starts check would not notice | fixed |
| LR-2 | low | `crates/robind/src/diagram/mod.rs` | An order said after an ending phrase is lost when both go to the model in one turn | fixed |
| LR-3 | low | `crates/robind/src/diagram/mod.rs` | The drawing ends although the user is already saying "Robin, wait, ..." | fixed |
| LR-4 | low | `crates/robind/src/diagram/phrase.rs` | A spoken end the model understood is refused because of an unrelated "don't", "not", "aren't" or "before" | fixed |
| LR-7 | low | `crates/robind/src/diagram/split.rs` | An order after a comma in long talk is sent to the model twice, so "undo that" can undo two changes | fixed |
| LR-8 | low | `crates/robind/src/attention.rs` | A "?" that arrives only in the final makes the rest of a "Robin is ..." sentence disappear | rejected on checking |

## Open in the release

"The release" is `c316763` of 23 Dec 2026. Later versions change several of these.

Found in the reviews of the last drawing change and in the check of the release build. Released with these open: each needs unusual timing or wording.

| Id | Severity | File | Issue | State |
|---|---|---|---|---|
| OP-1 | medium | `crates/robind/src/look.rs` | While an end is waiting for the model, "Robin, thanks, also add a cache" no longer keeps the drawing open, so the order is lost | open |
| OP-2 | medium | `crates/robind/src/diagram/mod.rs` | "..., Robin, undo that", a pause, "because it was wrong" sends the order twice, so two changes can be undone | open |
| OP-3 | medium | `crates/robind/src/engine.rs` | A sentence of explanation that starts like a command, "Robin, save the order to the database", gets the "say it again" card and is not drawn when talk follows it | open |
| OP-4 | medium | `crates/robind/src/diagram/mod.rs` | "Robin, connect Payments to", a pause, "Orders" arrives in two halves. Link, draw, put and "we need a" do the same | open |
| OP-5 | medium | `crates/robind/src/engine.rs` | A command in the middle of talk with a small word in front, or outside the known list, goes to the drawing with no card: "just open Slack", "close Slack" | open |
| OP-6 | medium | `crates/robind/src/look.rs` | Polite closings such as "great, thanks", "bye" and "many thanks" still hold back an end that is waiting, so the drawing stays on | open |
| OP-7 | medium | `native/macos/Robin/Sources` | A pause of 2 s inside "remove the ... cache" was recognised as "remove them", and the model deleted the shape talked about last. Found with recorded speech. "Robin, undo that" is the way back | open |
| OP-8 | low | `crates/robind/src/diagram/split.rs` | A name without a comma, a full stop the recogniser adds at a pause, or a second order in one breath can cut an order in two | open |
| OP-9 | low | `crates/robind/src/engine.rs` | An app command that names a shape on the board goes to the drawing, and after a bare "Robin." commands go there with no card | open |
| OP-10 | low | `crates/robind/src/engine.rs` | "Yes, add a cache" while a task waits for an answer is dropped with a card | open |
| OP-11 | low | `crates/robind/src/diagram/mod.rs` | An end can be accepted while an order that contains "over", "end" or "off" is being spoken, and "we are done, but before we go, add a cache" can count as an end | open |
| OP-12 | low | `crates/robind/src/diagram/mod.rs` | When the final text differs from what was heard while speaking, an order can be sent twice | open |
| OP-13 | low | `crates/robind/src/diagram/split.rs` | A reason that names someone, "point at the cache for Dana", goes to the drawing as talk | open |
| OP-14 | low | `crates/robind/src/engine.rs` | No test covers clearing the screen marks when a dismissal is cut out of talk | open |
