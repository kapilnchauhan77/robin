# Function inventory

Every function found by the audit of 22 Dec 2026, read at commit `00cbbac`, before the fixes. Issue ids are explained in [ISSUES.md](ISSUES.md). "ok" means no issue was found, "-" means no bottleneck.

Some functions added after the audit (settings window, sign-in, streaming answers) are listed at the end, under "Added after the audit". Those rows were written by hand on 24 Dec 2026, were not audited and are not in the section counts.

## agents (107 functions)


### `crates/robind/src/agents.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `as_str` | Agent id string for audit and logs | - | ok |
| `name` | Agent display name on cards | - | ok |
| `parse` | Agent from its id string | - | ok |
| `as_str` | Session state as shown in the list | - | ok |
| `rank` | Sort order of a state, waiting first | - | ok |
| `folder` | Folder name of a session | - | ok |
| `folder_name` | Last path component, or the whole path | - | ok |
| `as_str` | Event kind string for audit | - | ok |
| `parse` | Validate an agent_event frame's id, folder and kind | - | ok |
| `state` | Derive session state from metadata and last hook event | - | ok |
| `doc_ask` | Parse a voice question that names a document | - | ok |
| `is_status` | Match the agent status phrases | - | ok |
| `tell` | Parse a voice message to an agent: target and text | - | AGT-2 |
| `ask` | Parse ask ChatGPT, ask Claude or research requests | - | ok |
| `resolve` | Pick the best sessions for a spoken target | O(n^2) over at most 30 sessions | AGT-1 |
| `folder_words` | Split a folder name into lowercase words | - | ok |
| `project_roots` | Existing root folders searched for projects | blocking stat, 8 paths (off loop) | ok |
| `list_folders` | List folders two levels under the roots, at most 3000 | blocking read_dir on up to hundreds of folders (off loop) | ok |
| `key_words` | Words of a question that can name a project | - | ok |
| `best_project` | Best project folder for a question | O(folders x words), at most 3000 folders (off loop) | ok |
| `slug` | Folder name from a question's first four key words | - | ok |
| `short_path` | Path with the home folder as a tilde | - | ok |
| `claude_cwd` | Find cwd as text in a transcript's first 64 lines | blocking read, at most 1 MB per file (off loop) | ok |
| `mtime_ms` | File modification time in epoch ms | blocking stat | ok |
| `discover` | List recent Claude and Codex sessions from metadata | blocking: up to 200 transcript stats plus header reads (off loop) | AGT-1,AGT-9 |
| `codex_meta` | Read id and folder from a rollout's first line | blocking read, at most 1 MB per file (off loop) | ok |
| `claude_pid` | Pid of a Claude session from its session file | blocking read of every session file (off loop) | AGT-3 |
| `host_app` | Walk parent processes to the hosting app bundle | up to 12 ps spawns via ps_parent (off loop) | AGT-12 |
| `audit` | Build an agents audit record | - | ok |
| `summary` | Flatten and shorten a reply for a card | - | ok |
| `quote` | Shortened text in curly quotes | - | ok |
| `claude_result` | Parse Claude's JSON result and denied-step count | - | AGT-7 |
| `card_of` | Build the card for a result | - | ok |
| `new` | Create the state machine for a home folder | - | ok |
| `set_history` | Store history facts for the next request | - | ok |
| `set_eval` | Turn eval mode on or off | - | ok |
| `owns` | Whether the card on screen has this id | - | ok |
| `showing` | Whether an unasked agents card is up | - | AGT-5 |
| `id` | Next card or job id | - | ok |
| `set_card` | Put up a card and requeue the covered one | - | ok |
| `requeue` | Requeue a covered waiting or unretried result card | - | ok |
| `counts` | Count sessions by state for audit | - | ok |
| `answer_path` | Path where an answer is saved | - | ok |
| `on_event` | Handle a hook event: drop, hold, queue or show | O(jobs + pending) | AGT-4,AGT-6 |
| `pump` | Show the next held result, summary or event card | - | AGT-5,AGT-6,AGT-13,AGT-16 |
| `tick` | Timer step that shows held cards | - | ok |
| `next_deadline` | When the loop should tick again | 2 s wake-ups while anything is held, quiet hours included | AGT-17 |
| `on_hook` | Start a voice request, scanning or using the cache | triggers an off-loop scan | ok |
| `research` | Scan, then hand a started heavy question to ChatGPT | triggers an off-loop scan | ok |
| `doc_ask` | Find the named document and run or ask which | blocking read_dir on the loop, at most 200 entries | ok |
| `doc_run` | Start a read-only Codex run on one document | model call via Codex process | ok |
| `cancelled` | Forget a job that was cancelled | - | ok |
| `offer` | Offer a failed Hands task to ChatGPT | triggers an off-loop scan | ok |
| `on_scanned` | Turn a listing into status, confirm, pick or hand-off card | - | AGT-10 |
| `new_folder` | New project folder path for a question | - | ok |
| `confirm` | Show the Send card for a message to a session | - | AGT-8 |
| `status_text` | Text of the status list card, at most 8 rows | sorts at most 30 sessions | ok |
| `on_choice` | Act on the user's answer to an agents card | - | AGT-3 |
| `busy_jobs` | Refuse a run when the limits are reached | - | ok |
| `send_message` | Start the CLI run that resumes a session with a message | model call via Claude or Codex process, up to 10 min | AGT-14,AGT-15,AGT-18 |
| `hand_off` | Start a read-only hand-off run as a job | model call via Claude or Codex process, up to 10 min | AGT-1,AGT-15,AGT-18 |
| `on_job_done` | Record a finished run and queue its result card | blocking file write on the loop for redacted document answers | ok |
| `replaced` | Requeue or drop a card another module covered | - | ok |
| `who` | Model name shown for a question | - | ok |
| `drop` | Kill the run's process group on drop | - | ok |
| `auth_error` | Card text for a Codex sign-in error code | - | ok |
| `read_events` | Read and check up to 4 hook frames per connection | 2 s timeout per frame | ok |
| `handoff_codex_home` | Create Robin's private Codex home with empty config | small blocking writes on the loop | ok |
| `run` | Run a job without progress reports | agent process spawn | ok |
| `run_counting` | Run the agent CLI, collect and save the answer | agent process spawn, up to the job timeout; small sync file I/O | AGT-7 |
| `ago` | Age of an activity as short text | - | ok |

### `crates/robind/src/agent_hooks.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `default_socket` | Path of the agents socket | - | ok |
| `id_ok` | Check a session id's characters and length | - | ok |
| `event` | Build a validated agent_event value | - | ok |
| `from_claude` | Map a Claude hook payload to an event | - | ok |
| `from_codex` | Map a Codex notify payload to an event | - | ok |
| `send` | Send one frame to robind and ignore failures | blocking connect; 100 ms write timeout (hook process) | ok |
| `sh_quote` | Single-quote a string for sh | - | ok |
| `claude_command` | Hook command written into settings.json | - | ok |
| `is_ours_cmd` | Whether a command is Robin's Claude hook | - | ok |
| `is_ours_group` | Whether a hook group holds only Robin's command | - | ok |
| `offset` | Byte offset of a slice in its text | - | ok |
| `members` | Object members with their byte spans | parses the object | ok |
| `elements` | Array elements with their byte spans | parses the array | ok |
| `line_indent` | Leading whitespace of the line at a position | - | ok |
| `nl` | The file's line ending | - | ok |
| `pretty` | Pretty JSON with the file's indent and line endings | - | ok |
| `append` | Insert an item at the end of an object or array | - | ok |
| `remove` | Remove an element or member with its comma | - | ok |
| `key_start` | Start of the key before a value | - | ok |
| `remove_member` | Remove one object member by index | - | ok |
| `claude_uninstall` | settings.json text without Robin's hook groups | reparses the file for each removed group | ok |
| `claude_install` | settings.json text with Robin's hook groups added | reparses the file for each event | ok |
| `object_span` | Span of the top-level JSON object | - | ok |
| `root_notify` | Locate the root notify list in config.toml | parses the whole TOML file | ok |
| `toml_str` | Encode a TOML basic string | - | ok |
| `is_ours_notify` | Whether notify is Robin's own | - | ok |
| `notify_strings` | Strings of the root notify, for verification | parses the whole TOML file | ok |
| `codex_uninstall` | config.toml without Robin's notify, the user's restored | parses the TOML twice | ok |
| `codex_install` | config.toml with Robin's notify, chaining the user's | parses the TOML several times | ok |
| `codex_chains` | Whether the installed notify chains the user's | parses the whole TOML file | ok |
| `hook_path_ok` | Allow installing only from a permanent app location | - | ok |
| `write_file` | Back up a file, then replace it atomically | fsync (installer process) | AGT-11 |
| `chained` | Program and arguments after --then | - | ok |
| `diff` | Unified diff of two texts | O(n x m) time and memory in lines (installer process) | ok |

### `crates/robind/src/bin/robin-hook.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `main` | Entry point: relay a hook event, chain notify, or install | blocking stdin read, at most 1 MB | ok |
| `install` | Install or uninstall hooks in both config files | blocking file I/O (installer process) | AGT-11 |

## app (284 functions)


### `native/macos/Robin/Sources/AXSnapshot.swift`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `replace` | Replaces the element store with a new snapshot's ids | lock only | ok |
| `entry` | Looks up a stored element entry by id | lock only | ok |
| `element` | Reads one AX attribute as a UI element | sync AX IPC | ok |
| `string` | Reads one AX attribute as text | sync AX IPC | ok |
| `frame` | Reads an element's position and size | 2 sync AX IPC calls | ok |
| `isSecure` | Says whether an element is a password field | sync AX IPC | ok |
| `rank` | Ranks roles so useful controls survive the element cap | - | ok |
| `fetch` | Reads 13 attributes of one node in one request | 1 sync AX IPC per node | ok |
| `childText` | Builds a label from a node's child texts | AX IPC on up to 5 children, depth 2 | ok |
| `prepare` | Turns on accessibility in Electron and Chromium apps | AX IPC; lists Frameworks folder once per pid | ok |
| `window` | Picks the focused, main or first window of an app | 1 to 3 sync AX IPC calls | ok |
| `start` | Starts the tree walk on a detached task | AX IPC off the main thread | ok |
| `walk` | Walks the front window into up to 200 elements | 150 ms budget, 3000 nodes, depth 14 | ok |
| `visit` | Visits one node and recurses into its children | AX IPC per node, within walk budget | ok |

### `native/macos/Robin/Sources/Actions.swift`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `init` | Stores the daemon link used for replies | - | ok |
| `handle` | Dispatches open_app and open_url messages from robind | - | ok |
| `openApp` | Opens or activates an app by path and replies | async LaunchServices launch | ok |
| `openURL` | Opens an https URL in the default browser | LaunchServices call on main | ok |
| `reply` | Sends the action result with its finish time | - | ok |
| `init` | Observes app activation to report the front app | - | ok |
| `report` | Sends the front app's name and bundle id | - | ok |
| `now` | Spawns a shell that reopens Robin after it quits | spawns /bin/sh, then open | ok |

### `native/macos/Robin/Sources/App.swift`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `main` | Process entry: parses flags and starts the accessory app | - | ok |
| `applicationDidFinishLaunching` | Wires daemon, ears, overlay, voice, menu and permissions together | starts robind and the mic pipeline | APP-8 |
| `applicationWillTerminate` | Stops robind before the app exits | blocks main up to about 6 s | ok |
| `route` | Routes each robind message to overlay, hands, voice or presence | runs on main | ok |
| `buildMenu` | Builds the menu bar item and its menu | - | ok |
| `togglePause` | Toggles listening from the menu | - | ok |
| `toggleAmbient` | Toggles ambient help, saves it and tells robind | - | ok |
| `openAudit` | Opens the audit file from the menu | - | ok |
| `quitApp` | Terminates the app | - | ok |
| `restartApp` | Schedules a relaunch and terminates the app | spawns /bin/sh | ok |
| `menuWillOpen` | Refreshes permission rows when the menu opens | - | ok |
| `openScreenSettings` | Opens the Screen Recording settings page | - | ok |
| `askAccessibility` | Shows the system Accessibility prompt | - | ok |

### `native/macos/Robin/Sources/Daemon.swift`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `start` | Starts robind and the socket connect thread | 1 long-lived thread | ok |
| `spawnDaemon` | Launches the bundled robind with its socket arguments | process spawn | ok |
| `daemonExited` | Restarts robind after an exit, at most three times | pause of 0.2 to 4 s between tries | ok |
| `lockHolders` | Finds processes holding robind's lock file | spawns lsof when no pid is written | ok |
| `isRobind` | Checks that a pid's executable is named robind | - | ok |
| `stopOtherDaemons` | Terminates, then kills, robind processes on this socket | polls up to 6 s, blocking caller | ok |
| `shutdown` | Marks quitting, closes the socket and stops robind | blocks up to about 6 s | ok |
| `connectOnce` | Opens one Unix socket connection to robind | blocking connect on its thread | ok |
| `connectLoop` | Reconnects forever, reading until each connection drops | dedicated thread, sleeps between tries | ok |
| `readExact` | Reads exactly n bytes from the socket | blocking read on its thread | ok |
| `readLoop` | Reads framed JSON and delivers it on main | blocking read; JSON parse per frame | ok |
| `setSpeaking` | Marks transcripts as heard while Robin speaks, plus tail | - | ok |
| `voiceInRoom` | Says whether audio arriving now can hold Robin's voice | - | ok |
| `send` | Queues a framed JSON message for robind | serial queue, drops at 512 pending | ok |

### `native/macos/Robin/Sources/Ears.swift`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `feed` | Tracks loud and quiet frames to find speech end | runs per 20 ms audio frame | APP-1 |
| `words` | Splits text into lower-case words | O(n) per result | ok |
| `afterWake` | Drops the wake word from the start of words | - | ok |
| `isQuitShaped` | Says whether text looks like a quit command | O(n) per result | ok |
| `isQuestionShaped` | Says whether text looks like a question | O(n) per result | ok |
| `isCommandShaped` | Says whether text looks like an open command | O(n) per result | ok |
| `startsWithWake` | Says whether text begins with the wake word | text scan | ok |
| `isWakeOnly` | Says whether text is only the wake word | O(n) per result | ok |
| `init` | Stores daemon and optional test audio file | - | ok |
| `start` | Starts the listening task | - | ok |
| `setPaused` | Pauses or resumes the mic engine | engine start on micQueue | APP-13,APP-15 |
| `run` | Asks for the mic, prepares recogniser, starts audio | may download the speech model | APP-10 |
| `isInstalled` | Checks whether a locale's speech model is installed | - | ok |
| `speechLocale` | Picks the English variant for the user's region | awaits supported locale list | ok |
| `prepareAnalyzer` | Prepares the regional recogniser, falling back to en-US | may download twice | APP-10 |
| `prepareAnalyzer` | Installs model, starts analyzer and its result reader | model download and load; vocabulary read | APP-10 |
| `keepAudio` | Starts keeping audio for a recogniser that is loading | at most 15 s in memory | ok |
| `openAudio` | Opens the mic or test file as soon as the audio format is known | - | ok |
| `release` | Hands the kept audio to the started recogniser | - | ok |
| `took` | Notes how much audio the recogniser has taken | runs per audio piece | ok |
| `caughtUp` | Ends the time in which nothing is finalised or closed | - | ok |
| `scheduleAnalyzerRestart` | Restarts a failed analyzer with a minimum gap | up to 10 s delay, model reload | ok |
| `join` | Joins two pieces of recognised text | - | ok |
| `parts` | Words of a result with their time in the audio | - | ok |
| `endEarlier` | Separates orders with quiet between them in kept audio | text scan per result | ok |
| `sendEnded` | Sends those orders as finals, in order | under lock | ok |
| `finalizeMs` | Chooses the quiet time needed before closing | text scans per frame while quiet | ok |
| `handle` | Folds a recogniser result into the open utterance | under lock; O(n) text work | APP-1 |
| `sendPartial` | Sends changed utterance text as a partial | resends the full text each time | APP-1 |
| `close` | Ends the utterance with all its text | under lock | APP-15 |
| `sendFinal` | Sends the final text and opens the next utterance | under lock | ok |
| `speechEndChanged` | Sends speech-end time and forces the recogniser to finalise | runs per mic buffer; async finalise | APP-1 |
| `yield` | Feeds a converted buffer to the analyzer, or keeps it while that loads, without Robin's own voice | - | ok |
| `feedFile` | Plays a test audio file into the pipeline | reads the whole file into memory | ok |
| `convert` | Converts a mic buffer to the analyzer format | resampling per buffer | ok |
| `startMic` | Creates the audio engine and watches device changes | on micQueue | APP-4 |
| `scheduleMicRebuild` | Tears down and rebuilds the engine after device change | engine rebuild on micQueue | APP-14 |
| `rebuildConverter` | Rebuilds the sample converter after analyzer restart | - | ok |
| `installTapAndStart` | Installs the mic tap and starts the engine | engine start; retries every 2 s | APP-14 |
| `retryMic` | Retries mic setup after two seconds | 2 s delay | APP-13 |

### `native/macos/Robin/Sources/Hands.swift`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `parse` | Parses a key combo like cmd+shift+s into key codes | - | APP-9 |
| `init` | Stores store, actions and daemon links | - | ok |
| `handle` | Runs one act message and sends its result | one task per act | ok |
| `perform` | Performs one action kind and returns its outcome | sync AX IPC on main actor | APP-6,APP-11 |
| `entry` | Resolves an element id against the current snapshot | - | ok |
| `focus` | Gives an element keyboard focus | sync AX IPC on main actor | ok |
| `axMessage` | Maps an AX error to a plain message | - | APP-6 |
| `guardSecureFocus` | Refuses typing into a password field | AX IPC, 0.25 s timeout | APP-6 |
| `center` | Reads an element's current centre point | 2 sync AX IPC calls | ok |
| `setValue` | Sets a field's text, typing it as fallback | AX IPC; 60 ms sleep in fallback | APP-2,APP-9 |
| `mark` | Tags a posted event as Robin's own | - | ok |
| `postKey` | Posts a key down and up event | - | APP-9 |
| `typeText` | Types text as unicode key events in chunks | 5 ms per 16 characters | APP-2 |
| `flush` | Posts the pending chunk of characters | - | ok |
| `mouse` | Posts one mouse event at a point | - | ok |
| `click` | Clicks a point after checking the element there | AX hit test and parent walk | APP-6 |
| `scroll` | Posts wheel events at the target | - | ok |
| `appPath` | Finds an installed app's path by name | LaunchServices and folder checks | ok |

### `native/macos/Robin/Sources/Notifications.swift`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `init` | Stores the daemon link | - | ok |
| `start` | Starts the two-second poll timer | wakes every 2 s | ok |
| `poll` | Reads banners off main unless a read is running | AX IPC on a utility queue | ok |
| `deliver` | Sends banners not seen in ten minutes | O(n) prune of seen map | APP-16 |
| `read` | Reads Notification Center windows into banners | 100 ms AX budget | ok |
| `walk` | Walks a window's tree collecting banners | 600 nodes, depth 12 | ok |
| `children` | Reads an element's children | sync AX IPC | ok |
| `isBanner` | Says whether an element is a banner | 2 AX IPC calls | ok |
| `texts` | Collects static texts inside a banner | AX IPC per node | ok |
| `banner` | Builds app, title and body from texts | - | ok |

### `native/macos/Robin/Sources/Overlay.swift`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `rgb` | Converts a hex number to a colour | - | ok |
| `panelSharing` | Chooses window sharing so panels stay out of screenshots | - | ok |
| `makePanel` | Builds a transparent non-activating panel | - | ok |
| `enable` | Registers the global Esc hot key | - | APP-12 |
| `disable` | Unregisters the Esc hot key | - | ok |
| `init` | Links Esc, card visibility and display changes | - | APP-12 |
| `panel` | Gets or creates the ink panel for a display | window creation once per display | ok |
| `newRequest` | Bumps the request generation, making older ink stale | - | ok |
| `syncEsc` | Turns the Esc key on or off with visibility | - | APP-12 |
| `show` | Snaps marks, draws them and starts the fade timer | AX snap runs off main | ok |
| `showCard` | Shows the answer card and avoids marks | - | ok |
| `clear` | Removes ink and the card | - | ok |
| `removeInk` | Fades and removes ink layers | - | ok |
| `stroke` | Adds one animated stroke layer | - | ok |
| `draw` | Draws one mark: circle, box, arrow, underline or label | - | ok |
| `label` | Draws a label next to its mark | text measurement | ok |
| `init` | Builds the answer card's glass and draggable text | - | APP-17 |
| `top` | Finds the screen and top edge for the card | - | APP-7 |
| `size` | Measures card width and height for the text | text measurement | ok |
| `place` | Places the card clear of marks | O(marks) | ok |
| `relayout` | Repeats layout when marks change | - | ok |
| `layout` | Sets text style, measures and places the card | text measurement | ok |
| `show` | Shows text with a time limit | - | ok |
| `hide` | Fades the card out | - | ok |
| `init` | Builds a choice button view | - | ok |
| `init` | Unused coder initialiser | - | ok |
| `acceptsFirstMouse` | Lets the first click reach the button | - | ok |
| `mouseEntered` | Highlights the button on hover | - | ok |
| `mouseExited` | Removes the hover highlight | - | ok |
| `mouseDown` | Shows the pressed state | - | ok |
| `mouseUp` | Runs the action when released inside | - | ok |
| `draw` | Restyles the button for its state | - | ok |
| `width` | Measures a button's width for its title | text measurement | ok |
| `init` | Links the choice card to daemon and placement | - | ok |
| `show` | Shows a question with buttons, timer and keys | creates up to 7 panels | ok |
| `inputField` | Builds the typed-answer field panel | - | ok |
| `submitTyped` | Sends the typed answer and closes the card | - | ok |
| `buttonPanel` | Builds a panel holding one button | - | ok |
| `placeButtons` | Lays out buttons and field under the text | - | ok |
| `takeDown` | Removes buttons, keys and card | - | ok |
| `pick` | Answers with the chosen option | - | ok |
| `answer` | Answers yes or no, with an optional reason | - | ok |
| `dismiss` | Closes a card robind already resolved | - | ok |
| `installKeys` | Watches Return and Esc globally while a card is up | sees every key press while shown | APP-3 |
| `removeKeys` | Removes the key monitors | - | ok |
| `key` | Turns Return into yes and Esc into no | - | APP-3 |
| `acceptsFirstMouse` | Lets a drag start on the first click | - | ok |
| `mouseDown` | Remembers where the mouse went down | - | ok |
| `mouseDragged` | Starts dragging the card text to another app | renders the label to an image | ok |
| `draggingSession` | Allows copy as the drag operation | - | ok |
| `draggingSession` | Tells the card that a drag ended | - | APP-17 |
| `write` | Writes a test PNG of screenshot, ink and card | image render; test mode only | ok |

### `native/macos/Robin/Sources/Presence.swift`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `hex` | Converts a hex number to a colour | - | ok |
| `init` | Builds the presence panel, dot, spinner and label | - | ok |
| `setUpDrops` | Installs drop handling and the global drag monitor | - | ok |
| `mouse` | Tracks global mouse events to arm drops | pasteboard IPC per drag event on main | APP-18 |
| `armDrops` | Accepts drops and shows the drop hint | - | ok |
| `poll` | Checks every half second whether the drag ended | 0.5 s timer during a drag | ok |
| `disarmDrops` | Stops accepting drops and restores the mark | - | ok |
| `dropPayload` | Reads file paths or text from a drag | pasteboard read on main | ok |
| `accept` | Sends dropped items to robind and confirms | - | ok |
| `setTranscript` | Shows live words when they are for Robin | O(n) text scan | ok |
| `fromDaemon` | Applies a state sent by robind | - | ok |
| `showHeard` | Shows heard words briefly while drawing | - | ok |
| `carriesWake` | Says whether text addresses Robin by name | O(n) text scan | ok |
| `starts` | Checks one sentence for the wake word | O(n) | ok |
| `transcriptTail` | Returns the last 47 characters of the transcript | - | ok |
| `setAmbient` | Keeps a dim dot visible when idle | - | ok |
| `apply` | Applies state, colour, label and animations | layout per presence or transcript message | ok |
| `frame` | Computes the mark's place on its screen | - | APP-7 |
| `show` | Shows or resizes the mark | - | APP-7 |
| `hide` | Fades the mark out | - | ok |
| `draggingEntered` | Accepts a drag that holds usable content | pasteboard read | ok |
| `draggingExited` | Ends the drag hover | - | ok |
| `performDragOperation` | Hands the dropped content on | pasteboard read | ok |

### `native/macos/Robin/Sources/Screen.swift`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `toAppKit` | Converts a Quartz rectangle to AppKit coordinates | - | ok |
| `toQuartz` | Converts an AppKit rectangle to Quartz coordinates | - | ok |
| `displayID` | Returns a screen's display id | - | ok |
| `init` | Stores the daemon link and test image | - | ok |
| `requestIfNeeded` | Asks once for Screen Recording permission | - | ok |
| `otherWindows` | Lists other apps' windows on screen | window list IPC, O(windows) | ok |
| `screenHolding` | Finds the display holding the front window | O(windows x displays) | ok |
| `area` | Returns a rectangle's area | - | ok |
| `capture` | Captures the display and accessibility snapshot for a request | ScreenCaptureKit query and capture; AX walk | ok |
| `fail` | Reports a failed capture to robind | - | ok |
| `send` | Awaits the snapshot and passes the image on | waits for AX walk | ok |
| `encodeAndSend` | Encodes the image off main and sends it | JPEG and base64, about 1 MB frame | ok |
| `jpeg` | Encodes a JPEG under the size limit | up to 3 encodes, off main | ok |
| `frame` | Reads an element's frame | 2 sync AX IPC calls | ok |
| `role` | Reads an element's role | sync AX IPC | ok |
| `parent` | Reads an element's parent | sync AX IPC | ok |
| `choose` | Picks the element frame that fits a mark | O(candidates) | ok |
| `snap` | Snaps model marks to accessibility elements | AX IPC per mark, off main | APP-6 |

### `native/macos/Robin/Sources/Skills.swift`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `run` | Dispatches a named skill and logs its duration | depends on the skill | ok |
| `startBrowserBridge` | Opens the browser bridge socket | - | ok |
| `mailCompose` | Creates a visible Mail draft from checked arguments | AppleScript blocks main | APP-5 |
| `mailSendDraft` | Sends a draft Robin composed in this run | AppleScript blocks main | APP-5 |
| `mailUnread` | Lists unread mail sender, subject and date | AppleScript blocks main up to 25 s | APP-5 |
| `withCalendar` | Gets calendar access, then runs the work | first call waits for the prompt | ok |
| `eventDict` | Converts an event to a plain dictionary | - | ok |
| `calendarToday` | Lists today's calendar events | sync EventKit query on main | ok |
| `calendarCreate` | Saves a new calendar event | sync EventKit save on main | ok |
| `finderReveal` | Shows a file in Finder | - | ok |
| `finderFind` | Finds files by name with Spotlight | spawns mdfind, 10 s limit | ok |
| `finderNewFolder` | Creates a folder inside an allowed parent | file I/O on main | ok |
| `finderTrash` | Moves files to the Trash after path checks | file I/O on main | ok |
| `browser` | Validates browser arguments and calls the extension | waits for the browser reply | ok |
| `string` | Validates a text argument by length and lines | - | ok |
| `int` | Validates an integer argument in a range | - | ok |
| `optionalTab` | Validates an optional tab id | - | ok |
| `httpsURL` | Accepts only https URLs with a host | - | ok |
| `emails` | Validates a list of up to 20 addresses | - | ok |
| `isEmail` | Checks the shape of one address | - | ok |
| `absolutePath` | Validates an absolute path argument | - | ok |
| `folderName` | Validates a new folder's name | - | ok |
| `trashRefusal` | Gives the reason a path cannot be trashed | resolves symlinks | ok |
| `norm` | Normalises a path for comparison | - | ok |
| `parseMdfind` | Parses mdfind output into paths | O(output), 2 MB cap | ok |
| `iso` | Formats a date as ISO 8601 | new formatter per call | ok |
| `date` | Parses an ISO 8601 date | new formatter per call | ok |
| `fcc` | Converts four characters to an event code | - | ok |
| `run` | Runs a fixed AppleScript handler with parameters | synchronous on main, up to 120 s | APP-5 |
| `run` | Runs a child process with limits | process spawn, 10 s limit | ok |
| `set` | Sets the resume flag once under a lock | - | ok |
| `start` | Creates the browser socket and its accept thread | 1 long-lived thread | ok |
| `acceptLoop` | Accepts native host connections | blocking accept on its thread | ok |
| `readLoop` | Reads newline-delimited replies from one host | 1 blocking thread per host | ok |
| `handle` | Matches a reply line to its request | JSON parse | ok |
| `resolve` | Finishes a pending request with its result | - | ok |
| `fail` | Finishes a pending request with an error | - | ok |
| `request` | Sends a browser request, waiting for a host | up to 3 s wait for connection | ok |
| `attempt` | Tries to write a request to the host | retry timer until connected | ok |
| `writeAll` | Writes all bytes to a socket | blocking write | ok |

### `native/macos/Robin/Sources/UserInput.swift`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `init` | Stores the daemon link | - | ok |
| `start` | Installs the global input monitor | sees every pointer and key event | ok |
| `report` | Sends an input kind, throttled per kind | at most 10 messages a second per kind | ok |
| `handle` | Classifies one event, skipping Robin's own | runs on main per input event | ok |

### `native/macos/Robin/Sources/Util.swift`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `nowMs` | Returns epoch time in milliseconds | - | ok |
| `log` | Writes a timestamped line to stderr | sync write, formatter per line | ok |
| `redirectStderr` | Sends stderr to the size-limited log file | file I/O at launch | ok |
| `wordCount` | Counts words in text | O(n) | ok |
| `parse` | Parses command-line flags | - | ok |
| `supportDir` | Returns and creates Robin's support folder | file I/O | ok |
| `socketPath` | Returns the robind socket path | - | ok |

### `native/macos/Robin/Sources/Vocabulary.swift`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `words` | Collects app and command words for the recogniser | folder scans at recogniser start | ok |
| `historyNames` | Reads known names from the history graph | reads and parses graph.json | ok |
| `context` | Builds the recogniser's context strings | folder scans and graph.json read | ok |

### `native/macos/Robin/Sources/Voice.swift`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `init` | Sets up the synthesizer and callbacks | - | ok |
| `bestVoice` | Picks the best installed English voice | scans installed voices | ok |
| `speak` | Queues a text to be spoken | - | ok |
| `stop` | Stops speech and clears the queue | - | ok |
| `reply` | Tells robind that a text finished or failed | - | ok |
| `started` | Marks speaking when an utterance starts | - | ok |
| `ended` | Handles the end of an utterance | - | ok |
| `speechSynthesizer` | Delegate: utterance started | - | ok |
| `speechSynthesizer` | Delegate: utterance finished | - | ok |
| `speechSynthesizer` | Delegate: utterance cancelled | - | ok |
| `init` | Stores the end callback on the delegate | - | ok |

### `extensions/chrome/background.js`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `connect` | Connects to the native host and reconnects on drop | timer-based reconnect | ok |
| `onRequest` | Dispatches one browser request | tab and script calls | ok |
| `reply` | Posts the result to the native host | - | ok |
| `targetTab` | Finds the requested or active tab | chrome.tabs query | ok |
| `cutBytes` | Cuts text to a byte limit | O(n) encode | ok |
| `inPage` | Runs read, click or fill inside the page | O(DOM nodes) for text matches | ok |
| `visible` | Says whether an element is visible | forces layout | ok |
| `norm` | Normalises text for matching | O(n) | ok |
| `label` | Builds an element's visible label | O(n) text | ok |
| `secretField` | Says whether a field holds a secret | - | ok |

### `crates/robind/src/bin/robin-native-host.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `read_frame` | Reads one length-prefixed Chrome message | blocking stdin read | ok |
| `write_frame` | Writes one length-prefixed Chrome message | blocking stdout write | ok |
| `frame_to_line` | Turns a Chrome message into one JSON line | JSON parse | ok |
| `line_to_frame` | Turns an app line into a Chrome message | JSON parse | ok |
| `socket_path` | Returns the browser socket path | - | ok |
| `app_link` | Keeps a connection to the app open | 1 s reconnect poll while app is absent | ok |
| `read_app_lines` | Forwards app lines to Chrome | blocking read thread | ok |
| `read_line_bounded` | Reads one line up to a limit | O(line) buffered read | ok |
| `main` | Runs the stdin loop and the app link | 2 blocking threads | ok |

## diagram (197 functions)


### `crates/robind/src/diagram/mod.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `debug_text` | reads the test-only flag that allows text prints | - | ok |
| `now_ms` | current wall clock in milliseconds | - | ok |
| `from_env` | finds the CLI, model, board files and folders | stats a few paths once at start | ok |
| `resting_label` | clones the shared resting label for the mark | - | ok |
| `board_labels` | clones the labels on the board for the engine | clones up to 80 strings per transcript | ok |
| `spawn` | starts the controller task and returns its handle | - | ok |
| `norm_words` | splits text into lower-case words without punctuation | - | ok |
| `is_filler` | true for short talk made only of filler words | - | ok |
| `ends_open` | true when text ends on a joining word | - | ok |
| `ends_sentence` | true when text ends a sentence | - | ok |
| `new` | makes an empty talk tracker | - | ok |
| `buf_words` | counts words waiting in the buffer | - | ok |
| `flush` | turns buffered talk into one piece, dropping fillers | - | ok |
| `close_cur` | moves the open utterance into the buffer | - | ok |
| `talking` | true while the speaker is still talking | - | ok |
| `on_transcript` | collects talk and flushes before words said to Robin | - | DGM-4 |
| `reset` | closes everything heard when the app reconnects | - | ok |
| `drain` | returns all heard talk when drawing stops | - | ok |
| `on_voice` | notes that the speaker started again | - | ok |
| `request` | returns earlier talk followed by the request | - | ok |
| `quiet_needed` | picks how long to wait after speech ends | - | ok |
| `deadline` | next time the tracker must be checked | - | ok |
| `tick` | flushes talk after enough quiet | - | ok |
| `is_slow` | true when a session's first tokens became slow | - | ok |
| `wants_new_session` | decides whether to swap to the warmed session | - | ok |
| `should_prewarm` | decides when to warm a replacement session | - | ok |
| `seed_message` | builds the first message of a replacement session | serialises the full graph into the prompt | ok |
| `turn_message` | builds one turn from talk, requests and notes | serialises the graph when it changed elsewhere | ok |
| `ms` | formats a time difference for the log | - | ok |
| `record` | builds a turn's audit record with counts and timings | - | ok |
| `new` | makes the state of a new drawing or lesson | - | ok |
| `mark` | schedules a debounced board save | - | ok |
| `write` | queues a save job for the saver thread | clones the graph JSON per save | ok |
| `save_doc` | merges the graph into the scene and writes it | parses the whole scene, on the saver thread | DGM-15 |
| `write_private` | writes a private temporary file and renames it | blocking file write, on the saver thread | ok |
| `new_board_file` | picks an unused dated board file name | a few path checks per start | ok |
| `stamp` | formats local date and time for the file name | - | ok |
| `run` | controller loop over commands, sessions, board and timers | - | ok |
| `send` | sends a message to the app through the daemon | - | ok |
| `presence` | sends a mark state and label | - | ok |
| `audit` | sends an audit record | - | ok |
| `deadline` | earliest time the controller must wake | - | ok |
| `spawn_session` | starts and initialises a Codex or Claude session | process spawn and model warm-up turns | DGM-5 |
| `topic_request` | turns a start topic into a request | - | ok |
| `start` | starts a drawing or reopens its page | blocking folder calls, process spawn | DGM-3,DGM-17 |
| `resting_label` | chooses the label the mark rests on | - | ok |
| `set_resting` | stores the resting label for the daemon | - | ok |
| `turn_label` | shows what the last turn drew | - | ok |
| `on_request` | queues a request and shows it is working | model call through send_next | ok |
| `open_board` | opens the page in the default browser | process spawn, waited on a task | ok |
| `on_opened` | reports when the browser could not be opened | - | DGM-10 |
| `fail_start` | undoes a failed start and shows why | - | ok |
| `ask_stop` | drains remaining talk and starts the finish period | one last model call, 5 s limit | DGM-16 |
| `finish_stop_if_done` | ends the drawing once nothing is left | - | ok |
| `reset` | flushes heard talk when the app reconnects | - | ok |
| `clear_board` | empties the graph and tells the model | - | DGM-4 |
| `stop` | ends sessions, saves the board, shows the result | - | DGM-15,DGM-16 |
| `push_graph` | sends the graph and labels to page and daemon | serialises the full graph for every op | ok |
| `on_transcript` | passes heard words to the tracker | - | ok |
| `enqueue` | queues pieces and tries to send a turn | - | ok |
| `enqueue_pieces` | adds pieces to the queue and recent talk | - | ok |
| `send_next` | sends queued pieces as one turn | model call | ok |
| `on_session` | handles init, deltas, results and exits of sessions | model warm-up when it prepares a replacement | DGM-5 |
| `session_failed` | replaces a failed session and retries its turn | process spawn and model warm-up | ok |
| `lesson_ops` | applies a lesson's ops, opening its board first | - | ok |
| `lesson_msg` | shows a lesson callout or code panel | - | ok |
| `apply_lesson_ops` | applies parsed ops to the lesson graph | - | ok |
| `start_lesson` | opens the board page for a lesson | opens a browser page | ok |
| `end_lesson` | closes the lesson board without saving | - | DGM-16 |
| `on_line` | parses one op line and applies it | one graph broadcast per changed op | DGM-4 |
| `on_board` | handles painted, scene, edit and editor events | - | ok |
| `flush_turns` | writes audit records of drawn or expired turns | - | ok |
| `tick` | runs saves, timeouts, labels and the page check | - | DGM-10 |

### `crates/robind/src/diagram/graph.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `parse` | maps a shape name to a kind | - | ok |
| `parse_line` | parses one model output line into an op | JSON parse per line | ok |
| `s` | reads a string field from an op | - | ok |
| `parse_op` | validates a JSON op | - | ok |
| `clean_id` | normalises an id and limits its length | - | ok |
| `clean_label` | cleans a label and limits its length | - | ok |
| `title` | makes a readable label from an id | - | ok |
| `label_words` | splits a label into normalised comparable words | allocates per call, per node compared | ok |
| `same_thing` | decides whether two labels name one thing | builds word sets per comparison | DGM-2 |
| `names_title` | true when a label names the whole subject | - | ok |
| `resolve` | maps a model id to the drawn id | - | DGM-13 |
| `node_mut` | finds a node by id | O(n), 80 nodes at most | ok |
| `clear` | empties the graph and raises its revision | - | ok |
| `has_node` | true when a node id is drawn | O(n), 80 nodes at most | ok |
| `ensure_group` | adds a group if it is missing | - | ok |
| `apply` | applies an op and raises the revision | - | ok |
| `apply_inner` | changes nodes, edges, groups, highlight or title | O(n) label comparison per new node | DGM-2,DGM-11,DGM-13 |
| `user_edit` | applies a change the user made by hand | - | DGM-11 |
| `release_waiting` | adds edges whose ends now both exist | - | ok |
| `to_json` | serialises the graph for the board | O(graph) per call | ok |
| `to_model_json` | serialises the graph without positions | O(graph) per call | ok |

### `crates/robind/src/diagram/board.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `parse_open` | validates an open-in-editor message | - | ok |
| `parse_edit` | validates a page edit message | - | ok |
| `random_token` | makes a random board token | reads system randomness | ok |
| `token_eq` | compares tokens in constant time | - | ok |
| `find_assets` | finds the built board files | stats a few paths once | ok |
| `parse_head` | parses the HTTP request head | - | ok |
| `route` | checks host, origin and token, picks a response | - | ok |
| `content_type` | maps a file extension to a content type | - | ok |
| `csp` | builds the page's content security policy | - | ok |
| `start` | binds a loopback port and accepts connections | - | DGM-19 |
| `reset` | makes a new token and closes old pages | - | ok |
| `broadcast` | sends a message to every page | clones the message per page | DGM-18 |
| `broadcast_sticky` | sends a lesson message and keeps the latest | - | DGM-18 |
| `clear_sticky` | closes the code panel and callout everywhere | - | ok |
| `page_count` | counts registered pages | - | DGM-3 |
| `serve` | reads the request head and answers it | 10 s limit on the head | ok |
| `socket` | runs one page's WebSocket in both directions | parses scenes off the async thread | DGM-3,DGM-8,DGM-18 |
| `read_inside` | reads an asset that stays inside the folder | async file read per request | ok |
| `respond` | writes an HTTP response | - | ok |

### `crates/robind/src/diagram/session.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `check` | checks the session uses the user's subscription | - | ok |
| `label` | label for an error only the user can fix | - | DGM-5 |
| `of` | classifies a CLI error as sign-in or limit | - | ok |
| `parse_event` | turns a stream-json line into an event | JSON parse per line | ok |
| `push` | splits streamed text into complete lines | - | ok |
| `finish` | returns the last unfinished line | - | ok |
| `user_message` | wraps text as a stream-json user message | - | ok |
| `find_claude` | finds the Claude CLI | stats a few paths once | ok |
| `spawn` | starts the Claude CLI with no tools | process spawn | ok |
| `spawn_codex` | runs a Codex thread as a drawing session | model calls | DGM-5,DGM-22 |
| `is_codex` | true when the session runs on Codex | - | ok |
| `initialize` | asks the CLI which account it uses | small stdin write | ok |
| `send` | sends a user message to the session | stdin write | ok |
| `kill` | ends the session's process or task | - | ok |

### `crates/robind/src/diagram/trigger.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `strip_fillers` | drops polite words around a command | - | ok |
| `topic` | extracts what to draw from a start command | - | DGM-6 |
| `parse` | recognises start and stop drawing commands | - | DGM-6 |
| `is_exit` | recognises ways out of drawing mode | - | ok |
| `is_board_clear` | recognises clear-the-board commands | - | ok |

### `crates/robind/src/bin/diagram-eval.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `has_label` | eval: true when the graph has a label | - | ok |
| `ids_matching` | eval: finds ids whose label matches | - | ok |
| `check` | eval: checks a graph against expectations | - | ok |
| `main` | eval: runs scripted talk through the model | model call per turn, dev tool | ok |

### `board/src/layout.js`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `textWidth` | estimates text width from character count | - | ok |
| `wrapLabel` | wraps a label into short lines | - | ok |
| `nodeBox` | sizes a node for its label and kind | - | ok |
| `loopEdges` | finds edges that go backwards | depth-first walk of all edges | ok |
| `layout` | lays out nodes, groups and edges with ELK | ELK on the page's main thread | ok |
| `fit` | enlarges member boxes to a shared size | - | ok |
| `labelW` | width an edge label needs | - | ok |
| `blockOf` | finds the block a node belongs to | - | ok |
| `block` | builds one ELK group or node block | - | ok |
| `walk` | converts ELK positions to absolute ones | - | ok |
| `collect` | gathers routed edges from the ELK result | - | ok |
| `side` | chooses the port side of an edge | - | ok |
| `hasNext` | true when a node has a forward edge | - | ok |
| `hasPrev` | true when a node has an incoming edge | - | ok |
| `keyOf` | gives the group key of a node | - | ok |
| `members` | lists the nodes of a block | O(n) filter per block | ok |
| `next` | follows a chain forward | - | ok |
| `last` | finds the last node of a chain | - | ok |
| `first` | finds the first node of a chain | - | ok |
| `port` | creates a fixed ELK port | - | ok |
| `placeLabels` | places edge labels clear of shapes | O(labels x shapes) per layout | ok |
| `hits` | true when a label box covers something | O(n) scan | ok |
| `overlap` | true when two boxes overlap | - | ok |
| `len` | length of a routed line | - | ok |
| `phases` | lays groups out as ordered phases | extra ELK layouts | ok |
| `fan` | spreads several edges on one side | - | ok |
| `block` | builds one phase block | - | ok |
| `packBlocks` | packs separate parts to use the space | - | ok |
| `pack` | places blocks into rows of a width | - | ok |
| `lane` | lays a chain out in one lane | - | ok |
| `stepRows` | cuts a long process into rows | - | ok |
| `portOf` | gives the point where an edge meets a box | - | ok |
| `channel` | routes edges between two rows | - | ok |
| `chY` | gives a channel line's height | - | ok |
| `dedupe` | removes repeated points from a line | - | ok |
| `fitBounds` | moves the drawing to the origin and measures | - | ok |
| `across` | routes an edge that crosses rows | - | ok |
| `edgePoints` | turns ELK sections into points | - | ok |
| `pinNodes` | puts user-moved nodes back where placed | - | DGM-12 |
| `elbow` | draws a one-bend arrow between two boxes | - | ok |
| `layoutToFit` | chooses the direction that fits the window | up to 4 ELK layouts per drawn revision | ok |
| `zoom` | zoom at which a layout fits | - | ok |
| `run` | runs one layout mode | one ELK layout | ok |

### `board/src/code.js`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `clip` | limits text length | - | ok |
| `normalizeCallout` | validates a callout message | - | ok |
| `normalizeCode` | validates a code panel message | - | ok |
| `at` | limits a line number to the code | - | ok |
| `words` | makes a keyword set | - | ok |
| `langOf` | picks a language from the file extension | - | ok |
| `closeAt` | finds the end of a string or comment | - | ok |
| `highlight` | splits code lines into coloured tokens | slices the rest of the line per token | ok |
| `push` | adds a token, joining equal neighbours | - | ok |

### `board/src/scene.js`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `isRobin` | true for shapes Robin drew | - | ok |
| `rnd` | random number for a shape seed | - | ok |
| `safe` | makes an id safe for element ids | - | ok |
| `base` | builds a base Excalidraw element | - | ok |
| `text` | builds a text element | - | ok |
| `buildElements` | turns graph and layout into Excalidraw elements | rebuilds every element per revision | ok |
| `lerp` | interpolates between two numbers | - | ok |
| `tween` | interpolates shapes between old and new places | rebuilds all elements every frame for 280 ms | ok |
| `bounds` | bounding box of elements | O(n) | ok |

## engine (103 functions)


### `crates/robind/src/engine.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `title_case` | Capitalises each word of an unknown target for the error label | - | ok |
| `sent` | Records each outgoing speech text by id, keeping the newest 32 | O(32) shift | ok |
| `done` | Returns and removes the text of a speech that ended | - | ok |
| `word_pairs` | Splits text into adjacent normalised word pairs for echo comparison | allocates per word | ok |
| `is_restart` | Recognises the exact phrases that restart Robin | - | ok |
| `asks_nothing` | True when the words after the wake word are only fillers | - | ok |
| `strip_lead` | Strips polite and filler words from the start of a command | - | ok |
| `has_words` | Whole-word phrase containment test | two allocations per call | ok |
| `board_intent` | Decides whether a request while drawing is about the board | O(labels) scan while drawing | ok |
| `unhighlight` | Recognises requests to take a highlight off the board | - | ok |
| `names_label_word` | True when any meaningful word of a board label is spoken | O(label words) scan while drawing | ok |
| `talk_request` | Finds a drawing order in speech not addressed to Robin | O(labels) scan | ok |
| `diagram_talk` | Detects drawing orders outside drawing mode so Hands skips them | - | ok |
| `presence` | Queues a presence message, truncates its label, clears the idle timer | - | ok |
| `actions_in` | Counts outgoing app actions in an output list | - | ok |
| `audit_finished` | Turns finished actions into audit records with timings | - | ok |
| `new` | Builds an engine with empty state around an app index | - | ok |
| `set_hands` | Copies in the running task's mode | - | ok |
| `set_last_task_end` | Copies in when the last task ended | - | ok |
| `set_front_app` | Records whether the front app is a chat app | - | ok |
| `task_recent` | Whether a task runs or ended recently enough for a correction | - | ok |
| `set_guide` | Copies in the demo guide's mode | - | ok |
| `set_known_names` | Stores remembered people and chat names | - | ok |
| `set_history_names` | Stores names from the history graph | - | ok |
| `set_teach` | Copies in the lesson's mode | - | ok |
| `set_tour` | Records whether an explain tour runs | - | ok |
| `set_jobs` | Records whether a background job runs | - | ok |
| `set_project_names` | Stores normalised project folder names | - | ok |
| `set_notify_follow` | Records whether a notification summary can be followed up | - | ok |
| `set_look_busy` | Tracks a running question and opens the conversation after an answer | - | ENG-7 |
| `set_drawing` | Copies in whether diagram mode is on | - | ok |
| `set_board_labels` | Stores normalised board labels | O(labels) per transcript | ok |
| `acted_on` | Whether the engine already acted on this utterance | - | ok |
| `addressed` | Whether the utterance was said to Robin | - | ok |
| `app_count` | Number of indexed apps | - | ok |
| `close_utt` | Closes an utterance, audits ignored ones, shows listening or error feedback | - | ok |
| `flush_finished` | Writes audit records for finished actions that are ready | - | ok |
| `on_transcript` | Routes each partial or final transcript to one command, task or question | grammar resolved up to several times; app rescan on a miss | ENG-2,ENG-5,ENG-6,ENG-8 |
| `on_injected` | Eval only: runs text as one final utterance | - | ok |
| `dispatch` | Turns the resolved command into an app action | quit may spawn plutil synchronously to read a bundle id | ok |
| `send_action` | Checks risk, sends the action and tracks it as pending | - | ok |
| `on_action_result` | Completes a pending action and shows done or error | - | ok |
| `partial_ready` | Whether an exact open command may run before the final text | - | ENG-6 |
| `tick` | Runs due partials, idle changes, audit flushes and action timeouts | O(pending) scan | ok |
| `fail_pending` | Fails one pending action with audit and error presence | - | ok |
| `drain` | Fails all pending actions and flushes audit records | - | ok |
| `spoke` | Keeps the word pairs and end time of the last speech | - | ok |
| `answer_spoken` | Restarts the follow-up window when a spoken answer ends | - | ENG-7 |
| `remember_echo` | Remembers an utterance id as Robin's voice, newest 16 | - | ok |
| `spoke_before` | Whether the speaker finished over 300 ms after Robin's speech | - | ok |
| `heard` | Separates Robin's own voice from the user's words | runs twice per unflagged transcript | ENG-2 |
| `after_echo` | Drops the leading echo and returns three or more remaining words | O(words x speech pairs) | ok |
| `is_echo` | Tests whether text mostly repeats speech from the last 3 seconds | O(words x speech pairs) | ok |
| `on_disconnect` | Fails pending actions and resets utterance state when the app disconnects | - | ok |
| `on_shutdown` | Fails pending actions at shutdown | - | ok |
| `next_deadline` | Earliest time tick must run | O(pending) scan | ok |
| `voice_cmd` | Recognises spoken-answer mute and unmute phrases | - | ok |
| `speaking_control` | Maps wake-word controls said while Robin speaks to speech or lesson actions | - | ENG-4 |

### `crates/robind/src/attention.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `wake_with_comma` | Whether the name is followed by a comma in first or last sentence | - | ok |
| `is_robin` | Accepts the two spellings of the name | - | ok |
| `strip_wake` | Removes a leading wake word from normalised text | - | ok |
| `strip_wake_raw` | Normalises text, then removes a leading wake word | - | ok |
| `is_room_talk` | Decides from the next word that speech is about Robin | - | ENG-1 |
| `split_wake` | Splits text before the wake sentence from the command, excluding room talk | - | ENG-1 |
| `tells_about_robin` | True when the wake-position name starts talk about Robin | - | ENG-1 |
| `split_any` | Finds the wake word in the first or last sentence | normalises several slices per transcript | ok |
| `trailing_wake` | Finds a command addressed by a name at the end or restarted | - | ok |
| `is_correction` | Recognises a correction that points at a target | - | ok |
| `find_wake` | Returns the words after a valid wake word | - | ENG-1 |
| `touch` | Opens the 8 second follow-up window | - | ok |
| `converse` | Opens the 20 second conversation window | - | ok |
| `is_open` | Whether either follow-up window is open | - | ok |
| `end_talk` | Ends the conversation window | - | ok |
| `is_talking` | Whether the conversation window is open | - | ok |

### `crates/robind/src/grammar.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `kind` | Audit and risk name of a resolved command | - | ok |
| `is_exact` | Whether the target matched exactly | - | ok |
| `target` | Display name of the resolved target | - | ok |
| `label` | Short "Open X" or "Quit X" presence label | - | ok |
| `parse` | Parses open and quit commands into candidate targets | - | ENG-5 |
| `names_conversation` | Whether a target names a chat, message or person reference | - | ok |
| `entry_resolved` | Builds an open or quit result for an app entry | - | ok |
| `try_target` | Resolves one target through exact, spacing, alias, site, prefix and fuzzy matching | O(apps) scans with allocation per entry | ENG-3 |
| `distance` | Edit distance with transpositions | O(len a x len b) allocation per app | ok |
| `near_miss` | Finds one clear fuzzy app or site match for open | edit distance against every app and site on a miss | ok |
| `resolve` | Resolves targets, rescanning apps once after a miss | blocking directory scan at most every 60 s | ENG-3 |

### `crates/robind/src/apps.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `normalize` | Lowercases, removes punctuation and collapses spaces | allocates; called many times per transcript | ok |
| `new` | Builds an app entry from its bundle path | - | ENG-3 |
| `default_roots` | Lists the folders searched for apps | - | ENG-3 |
| `apps_in` | Collects .app bundles directly inside a folder | blocking directory read | ok |
| `from_entries` | Builds a fixed index for tests | - | ok |
| `scan` | Builds an index and scans the folders | blocking directory reads at start | ok |
| `len` | Number of entries | - | ok |
| `entries` | Returns the entries | - | ok |
| `is_empty` | Whether the index is empty | - | ok |
| `rescan` | Rebuilds entries from disk, one per normalised name | blocking directory reads on the event loop; O(n^2) dedupe | ok |
| `maybe_rescan` | Rescans after a miss, at most once a minute | blocking directory reads on the event loop | ok |
| `exact` | Finds an app by exact normalised name | O(apps) | ok |
| `loose` | Finds the single app whose name starts with the target words | O(apps), allocates per entry | ENG-3 |
| `bundle_id` | Returns an app's bundle id, cached after the first read | blocking file read, may spawn plutil | ok |
| `parse_xml_bundle_id` | Extracts the bundle id from an XML plist | - | ok |
| `read_bundle_id` | Reads a bundle id from Info.plist, using plutil for binary plists | blocking plutil spawn, no timeout, once per app per scan | ok |

### `crates/robind/src/sites.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `lookup` | Finds a known site by exact name | fixed 13 entry scan | ok |
| `alias` | Finds a known site by a recogniser mishearing | fixed scan | ok |

## hands (104 functions)


### `crates/robind/src/hands.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `by_voice` | True when a hook was started by a spoken utterance | - | ok |
| `allows` | Whether a task's trust level lets this action run without an OK | - | ok |
| `strip_leads` | Strips polite lead-in words from a command | - | ok |
| `task_goal` | Decides if an utterance is a Hands task and returns its goal | - | ok |
| `raw_goal` | Returns the goal in the user's original wording | - | ok |
| `reply` | Maps a spoken reply to yes, no, stop or continue by mode | - | HND-16 |
| `answer_text` | Cleans an utterance into an answer, dropping fillers and the wake word | - | ok |
| `kind` | Names the action kind for audit and prompts | - | ok |
| `el` | Returns the element id an action targets | - | ok |
| `text` | Returns the text or URL an action carries | - | ok |
| `s` | Reads a string field from action JSON | - | ok |
| `n` | Reads a number field from action JSON | - | ok |
| `text_arg` | Reads and length-limits a text argument | - | ok |
| `parse_action` | Parses the model's action JSON into a typed Action | - | ok |
| `first_object` | Finds the first JSON object inside the model's reply | retries a parse at each "{" | ok |
| `parse_answer` | Parses the reply into act, ask, done, fail or heavy | - | ok |
| `to_global` | Converts image pixels to global screen points | - | ok |
| `to_pixels` | Converts global screen points to image pixels | - | ok |
| `contains` | Tests whether a point lies in a rectangle | - | ok |
| `center` | Returns the centre of a rectangle | - | ok |
| `repeats` | Counts how often the same action was proposed on this task | - | HND-12 |
| `nav_keys` | Names navigation keys that may repeat without counting as a loop | - | HND-12 |
| `as_str` | Names a mode as a string | - | ok |
| `unknown_outcome` | Recognises an error meaning the action may have happened | - | HND-10,HND-11 |
| `send` | Wraps a message to the app as an output | - | ok |
| `cut` | Shortens text to a character limit | - | ok |
| `presence` | Builds a presence message with state and label | - | ok |
| `doing` | Builds the status label for the current action | - | ok |
| `window_title` | Returns the window title from the screen or the AXWindow element | - | HND-1 |
| `is_control` | Tells a pressable control from a container or static text | - | ok |
| `target` | Finds the element an action targets, by id or point | scan of up to 200 elements | ok |
| `element` | Looks up an element by id | scan of up to 200 elements | ok |
| `focused` | Returns the focused element | scan of up to 200 elements | ok |
| `element_at` | Returns the smallest element under a point | scan of up to 200 elements | ok |
| `running` | True while a task exists and has not ended | - | ok |
| `plan_content` | Builds the planner prompt: goal, history, tools, elements, screenshot | screenshot plus up to 200 formatted elements per step | ok |
| `describe` | Writes the approval card text for an action | - | HND-8 |
| `rule_words` | Builds the words rules.md is matched against | - | ok |
| `status_label` | Turns an action into a short on-screen status | - | ok |
| `new` | Creates an idle Hands state | - | ok |
| `last_ended_at` | Returns when the last task ended | - | ok |
| `set_people` | Sets the matching people for the next plan | - | ok |
| `set_history` | Sets the history facts for the next task | - | ok |
| `set_tools` | Sets the connector tools the planner may use | - | ok |
| `set_context` | Sets rules.md and the user's own notes | - | ok |
| `set_front_app` | Records the front app and stops on an ignored one | - | ok |
| `set_subject` | Sets dropped or notification content for the next task | - | ok |
| `next_task_id` | Makes the next task id | - | ok |
| `ignored` | Checks whether an app is on the ignore list | - | ok |
| `take_jobs` | Hands pending model jobs to the daemon | - | ok |
| `mode` | Reports the current mode | - | ok |
| `owns_screen` | Tells whether a screen capture id belongs to Hands | - | ok |
| `next_deadline` | Returns the next time tick must run | - | ok |
| `look` | Asks the app for a screenshot and element list | screen capture plus AX walk of up to 150 ms | ok |
| `plan` | Queues a model job for the next step | one model call with a screenshot per step; often the slowest part | HND-13 |
| `take_gave_up` | Takes a goal the planner gave up on | - | ok |
| `take_heavy` | Takes a goal the planner called heavy | - | ok |
| `set_no_heavy` | Turns off the heavy offer for the next task | - | ok |
| `end` | Ends the task, clears its cards, audits it and shows the result | - | HND-17 |
| `on_hook` | Handles start, stop, approve, deny, answer and continue | - | ok |
| `approve` | Runs the pending action after the user's OK | - | HND-3 |
| `answer` | Records the user's answer and looks again | - | ok |
| `on_choice` | Handles a yes or no click on a card | - | ok |
| `on_pick` | Handles a picked option on a question card | - | ok |
| `ask` | Shows a question card and waits | - | ok |
| `on_screen` | Checks the new screen and starts planning | clones the screen, including its base64 image | ok |
| `bad_answer` | Retries once after an unusable model answer, then fails | a second model call | HND-13 |
| `on_model_done` | Applies the model's answer to the task | - | ok |
| `check` | Resolves the target, then applies safety, trust and rules | element scans and rules match | HND-4,HND-5,HND-9 |
| `on_action` | Stops loops, then refuses, asks or runs an action | - | HND-12 |
| `execute` | Sends the approved action to the app or connector | - | HND-3 |
| `on_act_result` | Records an action's result and schedules the next look | - | HND-10 |
| `after_act` | Sets the settle wait before the next look | fixed settle wait per step | ok |
| `on_user_input` | Pauses a running task when the user moves or types | - | HND-3,HND-13 |
| `tick` | Ends overdue looks, plans, actions, approvals and pauses | 10 s action limit is shorter than some skills | HND-10,HND-19 |
| `on_disconnect` | Ends the task when the app disconnects | - | ok |

### `crates/robind/src/safety.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `risk_of` | Gives the risk class of a skill or tool | - | ok |
| `permit` | Combines a tool's risk with the source of its input | - | ok |
| `src_of` | Reads the model's claim of where text came from | - | HND-9 |
| `code` | Returns the audit code for a refusal or question | - | ok |
| `words_risky` | Finds consequential words in a control label | - | HND-6 |
| `confirm_label` | Recognises OK, Continue and similar confirm labels | - | ok |
| `consequential` | Decides if pressing an element needs an OK | - | HND-1,HND-5 |
| `press_class` | Classes a press for rules.md, such as send or delete | - | ok |
| `key_class` | Classes a key combination for rules.md | - | ok |
| `class_of` | Classes any action for rules.md | - | ok |
| `is_search_field` | Exempts search and address fields from the Return check | - | HND-7 |
| `is_secure` | Recognises password fields | - | ok |
| `risky_keys` | Lists shortcuts that need an OK | - | HND-2 |
| `is_return` | Recognises Return and Enter | - | ok |
| `judge` | Allows, asks about or refuses an action | - | HND-1,HND-2,HND-5,HND-9 |
| `skill_risk` | Gives each built-in skill its risk | - | ok |

### `crates/robind/src/hands_eval.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `default_timeout` | Default time limit of an eval task | - | ok |
| `load` | Reads and parses the eval task file | - | ok |
| `utterance` | Builds the test utterance message | - | ok |
| `task_end` | Finds the end record of a task in audit lines | - | ok |
| `passed` | Decides if an eval run passed | - | ok |
| `summarize` | Totals passes and timings | - | ok |
| `inject_frame` | Builds the frame that injects an utterance | - | ok |

### `crates/robind/src/bin/hands-eval.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `now_ms` | Current time in milliseconds | - | ok |
| `sh` | Runs a setup, check or cleanup shell command | blocking child process with no timeout | HND-18 |
| `wait_task_end` | Waits for the task's end record in the audit file | polls the audit file every 200 ms | ok |
| `run_one` | Runs one eval task: setup, inject, wait, check, clean up | up to the task timeout, plus shell commands | HND-18 |
| `main` | Parses arguments, runs the tasks and prints a summary | runs tasks one at a time | ok |

## history (189 functions)


### `crates/robind/src/history_build.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `salt` | Cache-key suffix from OA commit, schema hash, conversion version and model | - | ok |
| `for_home` | Derives output, cache, config and OA paths from the home folder | - | ok |
| `read_config` | Parses ~/Robin/history.md key-value settings with git name and e-mail defaults | - | ok |
| `lock` | Takes the non-blocking single-run flock, or None when held | - | ok |
| `sha` | SHA-256 hex of zero-separated string parts | - | ok |
| `unwrap_links` | Replaces wikilinks with their shown text, keeping line positions | - | ok |
| `scan_vault` | Walks the vault, returning note texts and unreadable paths | Blocking read of every note each run (CLI process) | ok |
| `line_of` | Line number of a character offset in a text | O(n) scan per provenance item | ok |
| `provs` | Converts OA provenance entries to labelled source, line and evidence | - | ok |
| `oa_part` | Converts one OA property graph into a cached part with prefixed ids | - | ok |
| `read_json` | Reads and parses a JSON file, None on any failure | Blocking file read | ok |
| `incremental` | Reuses cached results, extracts changed texts, drops deleted, keeps unreadable ones | Model calls through extract; one fsync per new note | ok |
| `combine` | Joins all parts into one graph and assigns short ids | O(entities + relations), several clones | HIS-12 |
| `structured` | Builds an entity from an offline source with one provenance entry | - | ok |
| `props` | JSON object to a property map | - | ok |
| `strip_userinfo` | Removes credentials from a remote URL | - | ok |
| `git_authors` | Builds one Person and commit relation per author e-mail in a repo | - | HIS-12,HIS-13 |
| `git` | Runs git in a folder and returns stdout on success | Process spawn, no timeout | ok |
| `git_part` | Collects structure and authors of every repo directly under the root | Four git spawns per repo, full log each | HIS-10 |
| `open_copy` | Copies a SQLite file and its log privately, then opens the copy | Blocking copy of the whole database | ok |
| `calendar_part` | Reads non-holiday calendar items as Event and Place entities with local dates | Full-table read of a copied database | ok |
| `contacts_part` | Reads contact cards from AddressBook copies as people and organisations | One database copy per source, one e-mail query per card | HIS-10 |
| `str_of` | First non-blank string among several JSON keys | - | ok |
| `hex_meetings` | Turns the Hex meeting list into Meeting and attendee entities | - | ok |
| `hex_texts` | Fetches text of each listed meeting and collects failed ids | One hex process per meeting, sequential | ok |
| `find_hex` | Finds the hex binary on PATH or in Homebrew folders | - | ok |
| `run_json` | Runs a command and parses its stdout as JSON | Process spawn that waits with no timeout | HIS-11 |
| `find_python` | Finds python3 on PATH, else the system one | - | ok |
| `track` | Registers or clears a child process group for signal cleanup | - | ok |
| `on_signal` | Signal handler: kills tracked process groups and exits | - | ok |
| `kill_children_on_signal` | Installs the handler for SIGTERM, SIGINT and SIGHUP | - | ok |
| `spawn` | Starts a child in its own tracked process group | Process spawn | ok |
| `drop` | Kills the child's process group, reaps it and untracks it | Blocking wait after SIGKILL | ok |
| `prune_unused` | Deletes shim cache answers not used since the run started | - | ok |
| `run_oa` | Runs OA over notes through the shim and collects per-note results | Spawns shim, Codex and OA; polls up to 2 hours | ok |
| `source` | Stores a source's good result or falls back to its last | - | ok |
| `degree` | Counts relations per entity id | O(relations) | ok |
| `mermaid` | Draws the 40 best-connected nodes as Mermaid text | - | ok |
| `fmt_types` | Formats per-type counts, largest first | - | ok |
| `summary` | Renders SUMMARY.md from run status and graph | - | ok |
| `iso` | Local ISO time with offset for unix seconds | - | ok |
| `next_run` | Next 03:30 local time after a given moment | - | ok |
| `of` | Maps a refresh result to its exit status | - | ok |
| `from_code` | Maps a child exit code to a refresh outcome | - | ok |
| `refresh` | Full run: reads sources, combines, cleans, filters forgotten, writes outputs | Minutes of model calls; blocking I/O in own process | HIS-1,HIS-17 |
| `read_status` | Reads the last run's status.json | Blocking small file read | ok |
| `eta_min` | Estimates refresh minutes from the last run's length | - | ok |
| `write_agent` | Creates the private history folder and writes the launchd plist | - | ok |
| `plist` | Renders the launchd agent plist with escaped paths | - | ok |

### `crates/robind/src/history.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `short` | Short citation: file name and optional line | - | ok |
| `keys` | Normalised name and aliases of an entity | - | ok |
| `link_keys` | Normalised keys allowed to join entities: full names, multi-word aliases, addresses | - | ok |
| `sources` | Distinct sources that state an entity | - | ok |
| `default_dir` | Path of ~/Robin/history | - | ok |
| `private_dir` | Creates a folder and forces mode 0700 | - | ok |
| `write_private` | Writes a 0600 file through a synced temporary file and rename | sync_all (full disk flush) per call | ok |
| `read_forgotten` | Reads forgotten names, empty when missing or broken | - | ok |
| `add_forgotten` | Adds one normalised name to forgotten.json | One read and one fsync per name | ok |
| `rank` | Position of a type in the merge order | - | ok |
| `dedupe_relations` | Merges duplicate relations, adds commit counts, drops self-loops | - | ok |
| `apply_merges` | Folds merged entities into the kept one and redirects relations | O(aliases squared) per merged entity | ok |
| `link` | Union-find join of entities that share a key | - | ok |
| `find` | Union-find root lookup with path halving | - | ok |
| `owns_email` | Whether an address is listed or contains every word of the user's name | - | ok |
| `counts` | Entity, relation and per-type counts as JSON | - | ok |
| `cleanup` | Joins user aliases, merges cross-type names, drops lonely topics | - | HIS-12 |
| `forget_keys` | Normalised names, aliases and e-mail used to forget an entity | - | HIS-7 |
| `apply_forgotten` | Removes forgotten entities, matching first-name-only people and their relations | O(entities x forgotten names) | HIS-7 |
| `names_any` | Whether a held item names a forgotten key as whole words | - | HIS-1 |
| `verb` | Words a relation type, with commit count and dates | - | ok |
| `one_line` | Sanitises graph text to one bounded line without angle brackets | - | ok |
| `ask` | Routes a history question when it names something known, with fuzzy matching | Scans all known names per named utterance | HIS-4 |
| `squash` | Lower-case letters and digits only | - | ok |
| `near` | Whether two strings are within one edit | - | ok |
| `is_refresh` | Recognises the refresh-my-history command | - | ok |
| `start` | Creates the store only for a recording run | - | ok |
| `empty` | Blank history state for a folder | - | ok |
| `open` | Reads and installs the graph synchronously | Blocking read; not used on the daemon loop | ok |
| `path` | Path of graph.json | - | ok |
| `read` | Reads and parses graph and forgotten list for a worker thread | Full parse, off the main loop | ok |
| `install` | Installs a loaded graph without forgotten names and reindexes | O(entities x forgotten) on the main loop | ok |
| `load_failed` | Clears the loading flag after a failed read | - | ok |
| `reindex` | Rebuilds the name index and degree map | O(entities + relations) on the main loop | ok |
| `changed` | Checks graph.json's mtime once a minute and claims a load | One metadata call a minute | ok |
| `len` | Number of entities | - | ok |
| `dir` | The history folder | - | ok |
| `is_empty` | Whether the graph has no entities | - | ok |
| `relations` | Number of relations | - | ok |
| `names` | Sorted names of known people, organisations and projects | Sorts all names after each load | ok |
| `best` | Picks the highest-ranked, best-connected candidate | - | ok |
| `find` | Resolves a spoken name to an entity by key, squashed name or first name | Scans the whole index when there is no exact key | HIS-4 |
| `name_of` | Name of the entity at an index | - | ok |
| `facts` | Lists sourced one-line facts from properties and relations | Rebuilds an id map and scans relations per call | ok |
| `card` | Builds the voice card text and fact count | - | HIS-4,HIS-6 |
| `mentioned` | Finds known entities named in a request | Substring test per index key | HIS-15 |
| `context` | Builds the user_history prompt block of at most five facts | Rebuilds an id map per named entity | HIS-15 |
| `forget` | Forgets an entity in forgotten.json, memory and disk files | Main loop: one fsync per name plus graph rewrite | HIS-7,HIS-8 |
| `scrub` | Rewrites on-disk graph files without forgotten names | Main loop: graph parse, serialise and up to four fsyncs | HIS-1 |
| `resolve` | Name and fact count the forget card shows | Scans all relations | HIS-4 |
| `forget_card` | Builds the forget card from contact and graph matches | - | HIS-2 |

### `crates/robind/src/contacts.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `as_str` | Conversation kind as text | - | ok |
| `parse` | Conversation kind from text | - | ok |
| `entity` | Graph entity type for a conversation kind | - | ok |
| `plain` | Accepts only short plain names, rejecting previews and app views | - | ok |
| `from_screen` | Extracts the open conversation's name from a chat app screen | Scans screen elements | ok |
| `day` | UTC day number of a unix time | - | HIS-14 |
| `key` | Row key: normalised name and app | - | ok |
| `date` | Civil date of unix seconds in UTC | - | HIS-14 |
| `id` | Prefixed hash id | - | ok |
| `fnv48` | 48-bit FNV-1a hash | - | ok |
| `private_dir` | Creates a folder and forces mode 0700 | - | ok |
| `open_private` | Opens a 0600 file for append or rewrite | - | ok |
| `default_dir` | Path of ~/Robin/history | - | ok |
| `start` | Opens the store only for a recording run | - | ok |
| `open` | Loads interactions, last-seen times and graph person names | Blocking full reads at daemon start | HIS-5 |
| `apply` | Updates a conversation row and reports a new day | - | HIS-3 |
| `record` | Records a sighting, appends the day's first, flushes | Main-loop append; flush at most once a minute | HIS-3 |
| `flush` | Rewrites contacts.json when dirty and due | Main-loop serialise and fsync, at most once a minute | ok |
| `graph` | Builds the property-graph view of all rows | O(rows) | HIS-14 |
| `names` | Sorted remembered names for the engine | - | HIS-5 |
| `len` | Number of remembered rows | - | ok |
| `is_empty` | Whether nothing is remembered | - | ok |
| `lookup` | Planner lines for remembered names matching a goal's words | O(rows x words) | HIS-5,HIS-14 |
| `last_talked` | Sentence saying when and where the user last talked with a name | O(rows) | HIS-6,HIS-14 |
| `find` | Exact-name match for the forget card with where it was seen | O(rows) | HIS-2 |
| `forget` | Removes one exact name from memory, both contact files and graph use | Main loop: rewrites files with three fsyncs | HIS-2,HIS-8 |
| `forget_cmd` | Parses a forget-name command | - | ok |

### `crates/robind/src/memory.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `default_db_path` | Path of the encrypted memory database | - | ok |
| `key` | Trait method: returns the database key | - | ok |
| `key_for` | Default provider: ignores whether the database exists | - | ok |
| `key` | Returns the fixed test key | - | ok |
| `run_security` | Runs /usr/bin/security with optional stdin | Process spawn that blocks with no timeout | HIS-18 |
| `default` | Default Keychain service, account and runner | - | ok |
| `lookup_or_create` | Reads the Keychain key, creating it only for a new database | Up to two security process spawns at start | HIS-18 |
| `key` | Key lookup that assumes no database | - | ok |
| `key_for` | Key lookup that respects an existing database | - | ok |
| `as_str` | Suggestion outcome as text | - | ok |
| `parse` | Suggestion outcome from text | - | ok |
| `review_schedule` | Next status, stage and due time for a lesson concept | - | ok |
| `open` | Opens and keys the SQLCipher database, creates schema, sets 0600 | Key derivation and Keychain call at start | HIS-18 |
| `record_event` | Inserts one timeline row | One committed SQLite write on the main loop | ok |
| `record_events` | Inserts many timeline rows in one transaction | - | ok |
| `timeline_since` | Timeline rows since a time, oldest first | Indexed read of a week of rows | ok |
| `prune` | Deletes timeline rows older than seven days | - | ok |
| `add_fact` | Inserts a stated fact | - | ok |
| `list_facts` | Lists all stated facts | - | ok |
| `delete_fact` | Deletes a fact by id | - | ok |
| `add_suggestion` | Records that a suggestion card was shown | - | ok |
| `set_outcome` | Stores a suggestion's outcome | - | ok |
| `suggestions_since` | Suggestions since a time, oldest first | Unindexed scan of a small table | ok |
| `lesson_record` | Upserts a lesson verdict with its next review | - | ok |
| `lesson_concepts` | Concepts and review state of a topic | - | ok |
| `lessons_due` | Concepts due for review, oldest first | - | ok |
| `lesson_forget` | Deletes all progress on a topic | - | ok |
| `counts` | Row counts of three tables | Three full counts | ok |
| `detail_hash` | Stable FNV-1a hash of a target | - | ok |

### `crates/robind/src/bin/robin-history.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `home` | Home folder from the environment | - | ok |
| `git_config` | Reads one global git setting | Process spawn | ok |
| `plist_path` | Path of the launchd plist | - | ok |
| `domain` | launchd GUI domain of the current user | - | ok |
| `on_battery` | Whether the Mac runs on battery | pmset process spawn | ok |
| `refresh` | Runs a refresh, prints counts and returns its exit code | Whole refresh run | ok |
| `config` | Loads settings with git identity defaults | Two git spawns | ok |
| `install` | Writes and bootstraps the launchd agent, or prints it | launchctl spawns | ok |
| `uninstall` | Unloads the launchd agent and deletes its plist | launchctl spawn | ok |
| `status` | Prints last run, source states and next run | launchctl spawn | ok |
| `main` | Dispatches subcommands | - | ok |

### `tools/history/shim.py`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `log` | Prints a content-free message to stderr | - | ok |
| `__init__` | Starts codex app-server, initialises it and checks sign-in | Process spawn; up to 60 s of blocking calls | HIS-9 |
| `alive` | Whether the app-server still runs | - | ok |
| `send` | Writes one JSON-RPC line under a lock | - | ok |
| `fire` | Sends a request without waiting for its answer | - | ok |
| `call` | Sends a request and waits for its answer | Blocks up to 30 s | ok |
| `reader` | Dispatches server messages, refuses server requests, signals shutdown | - | ok |
| `turn` | Runs one model turn and returns its text | Model call, up to 240 s | ok |
| `close` | Closes and terminates the app-server | - | ok |
| `__init__` | Creates an empty connection pool | - | ok |
| `acquire` | Returns the shared connection, starting or recycling it | Holds the pool lock while Codex starts | HIS-9 |
| `release` | Releases a connection and closes a retired idle one | - | ok |
| `prompt_from` | Builds system and user text from a chat request | - | ok |
| `strip_fence` | Removes a surrounding code fence | - | ok |
| `log_message` | Silences the HTTP server's request log | - | ok |
| `reply` | Sends a JSON HTTP response | - | ok |
| `authed` | Constant-time bearer token check | - | ok |
| `do_GET` | Serves the model list and stats | - | ok |
| `do_POST` | Answers a completion from cache or a Codex turn | Model call; prompt-keyed cache file | HIS-16 |
| `main` | Starts the loopback server and writes its port | - | ok |

### `tools/history/spotcheck.py`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `notes_prov` | Provenance entries that cite vault notes | - | ok |
| `line_of` | Text of the vault line a fact cites | Rereads the note per fact | ok |

## main (71 functions)


### `crates/robind/src/main.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `pid_gone` | Checks whether a process id no longer exists | - | ok |
| `now_ms` | Wall clock in epoch milliseconds | - | ok |
| `busy` | True while a task, question, demo or lesson runs | - | ok |
| `cards_up` | Lists which unasked cards are on screen | - | ok |
| `held_back` | True when an unasked card must wait | - | ok |
| `history_poll` | Reloads the history graph on a thread when it changed | file stat at most once a minute, thread per reload | ok |
| `history_context` | Adds known history facts to a model prompt and audits the count | name scan over the graph per request | ok |
| `hands_busy` | True while a Hands task or approval is up | - | ok |
| `ambient` | Runs one ambient help step with the current gate | - | ok |
| `monitor` | Runs one user monitor step with the current gate | copies recent talk | ok |
| `monitor_outs` | Turns monitor output into messages, model jobs and tasks | model calls | ok |
| `monitor_job` | Runs one model turn for the monitor off the loop | model call, 30 s limit | ok |
| `notify_gate` | Builds the gate for notification summaries | - | ok |
| `jobs_outs` | Applies job output: kills, tours, hand-offs, cards | folder scan on the loop if the list is empty | ok |
| `prior` | Reads earlier lesson concepts from memory | SQLite read on the loop | ok |
| `explain` | Starts a tour or finds its code or document | teach.md read on the loop, folder scan off it | ok |
| `explain_front` | Finds the project in the front window | folder scan off the loop | ok |
| `explain_prepare` | Looks up a cached map, else the recent one | git and file reads off the loop | ok |
| `explain_found` | Starts the tour, a map job or a picker card | small file and SQLite reads | ok |
| `codemap_job` | Runs Codex to map code, then verifies and caches the map | Codex process, up to 15 min | ok |
| `notify_outs` | Applies notification output: cards, decisions, tasks | model call, 90 s limit | ok |
| `agents_gate` | Builds the gate for agent cards | - | ok |
| `agents_outs` | Applies agent output: scans, runs, opens, cards | process spawns and folder scans off the loop | ok |
| `ambient_outs` | Applies ambient output: checks, answers, cancels | model calls | ok |
| `voice_off_path` | Path of the old `voice_off` mute marker file. Removed since: `speak_answers` in settings.json replaces the marker, and the app moves it there on the first start | - | ok |
| `speech_muted` | Decides whether answer or job speech is dropped | - | ok |
| `home_dir` | The user's home folder | - | ok |
| `ps_parent` | Parent pid and executable of a process | ps spawn without a timeout, off the loop | ok |
| `run_agent_job` | Runs one agent CLI job | CLI process | ok |
| `run_agent_job_counting` | Prepares PATH and Codex home, runs the agent, counts output lines | CLI process, small file writes on the loop | ok |
| `project_folders` | Lists project folders and whether each is a git repository | directory scan, up to 3000 folders | ok |
| `folder_name` | Last path component for display | - | ok |
| `explain_found` | Finds a repository's cached map or its job size | git and file walk on the blocking pool | ok |
| `doc_found` | Finds a document's cached map or its line count | file read on the blocking pool | ok |
| `agents_conn` | Reads hook events from one agents socket connection | - | ok |
| `teach_model` | Claude model name for lessons | - | ok |
| `interview_socratic_setting` | Reads the interview style from teach.md | small file read | ok |
| `monitor_model` | Claude model name for the monitor | - | ok |
| `ambient_model` | Model name from an environment variable or the default | - | ok |
| `ambient_detect` | One small-model turn deciding whether help is needed | model call, 30 s limit | ok |
| `ambient_answer` | Answer job with allowed read-only connector tools | model and tool calls, 90 s limit | ok |
| `dropped_guide` | Parses a dropped file as a demo guide | file read up to 64 KB on the loop | ok |
| `guide_conn` | Serves robin-guide requests on the guide socket | - | ok |
| `kill` | Aborts a client's reader and writer tasks | - | ok |
| `parse_args` | Reads --socket and --audit | - | ok |
| `ensure_dir` | Creates a folder, optionally private | - | ok |
| `main` | Runs the daemon on a LocalSet, exits 1 on error | runtime drop waits for blocking tasks | MAIN-4 |
| `run` | Startup, event loop and shutdown of the daemon | app scan, Keychain call and SQLite on the loop | MAIN-1,MAIN-2,MAIN-3,MAIN-4,MAIN-5,MAIN-6,MAIN-8,MAIN-9 |
| `spawn_jobs` | Starts Hands and Look model turns off the loop | model calls, never aborted early | MAIN-10 |
| `teach_outs` | Applies lesson output: jobs, board, files, progress | model call, SQLite write on the loop | ok |
| `flush` | Carries out every queued output item | audit, SQLite and stat on the loop | MAIN-2 |
| `stamp_backend` | Adds backend and model to model-backed records | - | ok |
| `stamp` | Sets backend and model fields on a record | - | ok |
| `look_kind` | Content-free log line for screen messages | - | ok |

### `crates/robind/src/ipc.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `encode_frame` | Builds a length-prefixed frame, refusing over 1 MiB | - | ok |
| `read_frame` | Reads one frame, None at end of stream | - | ok |
| `write_frame` | Writes and flushes one frame | - | ok |

### `crates/robind/src/audit.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `open` | Opens the audit file for private append | - | MAIN-9 |
| `write` | Appends one JSON line to the audit file | blocking write on the loop, file never trimmed | MAIN-9 |
| `r1` | Rounds to one decimal | - | ok |
| `diff` | Rounded difference of two optional times | - | ok |
| `ignored` | Record for an utterance that did nothing | - | ok |
| `action` | Record for an action with its timings | - | ok |

### `crates/robind/src/dropped.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `from_msg` | Validates and caps a dropped subject | - | ok |
| `kind` | Subject kind for logs | - | ok |
| `count` | File or character count for logs | - | ok |
| `prompt` | Text telling the model about the subject | - | MAIN-7 |
| `put` | Stores a drop, replacing the older one | - | ok |
| `take` | Hands out a fresh subject once | - | ok |
| `tick` | Forgets an expired subject | - | ok |
| `next_deadline` | When the waiting subject expires | - | ok |

## models (212 functions)


### `crates/robind/src/codemap.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `component` | Finds a map component by id | - | ok |
| `dropped` | Totals the items dropped while verifying a map | - | ok |
| `cut` | Flattens whitespace and control characters and truncates to n characters | - | ok |
| `text` | Reads a JSON string field, redacted and cut | - | ok |
| `tok` | Tells whether a character can be part of a token | - | MDL-6 |
| `secret_token` | Recognises API tokens by prefix and length | - | MDL-6 |
| `redact` | Replaces PEM blocks, API tokens and key values with [secret] | linear scan of the text | MDL-6 |
| `redact_value` | Redacts every string inside a JSON value | - | ok |
| `num` | Reads a clamped unsigned number field | - | ok |
| `arr` | Reads an array field, or an empty one | - | ok |
| `first_object` | Finds the first parseable JSON object in a model answer | retries the parse at every brace, off the loop | ok |
| `repo_file` | Resolves a repo-relative path and refuses anything outside the repo | blocking canonicalize and stat, off the loop | ok |
| `lines_of` | Reads a file's lines, lossily | blocking read, off the loop | ok |
| `snap` | Moves a cited line to its symbol within three lines | - | ok |
| `unique_id` | Makes a board-safe component id that is not used yet | - | ok |
| `build` | Builds a verified map from the model's JSON | reads every cited file, off the loop | ok |
| `verify` | Checks a code map answer against the repository | reads every cited file, off the loop | ok |
| `topic_map` | Builds a concept map that has no files | - | ok |
| `prompt` | Writes the Codex prompt for a repository map | - | ok |
| `codex_args` | Builds the read-only `codex exec` arguments | - | ok |
| `hex` | Formats bytes as hexadecimal | - | ok |
| `cache_dir` | Gives the map cache folder | - | ok |
| `cache_path` | Gives the cache file for a root and commit | - | ok |
| `save` | Saves a map atomically with mode 0600 | small blocking write | ok |
| `load` | Loads a cached map and verifies it again | blocking reads, off the loop | ok |
| `docs_dir` | Gives the documents folder of a project | - | ok |
| `doc_files` | Lists the documents that can be explained | blocking folder scan, at most 200 entries | ok |
| `doc_title` | Turns a document file name into a spoken title | - | ok |
| `doc_match` | Matches spoken words to documents | - | ok |
| `doc_prompt` | Writes the prompt for a document map | - | ok |
| `doc_json` | Reshapes a document section map into code-map JSON | - | ok |
| `verify_doc` | Checks a document map against the document | - | ok |
| `doc_cache_object` | Gives the redacted JSON stored for a document map | - | ok |
| `load_doc` | Loads a cached document map and verifies it again | blocking read, off the loop | ok |
| `doc_cache_path` | Names the document cache file from name and content hash | - | ok |
| `ask_prompt` | Writes the prompt for a question on a document | - | ok |
| `cited_lines` | Reads the cited line range at the end of an answer | - | ok |
| `git` | Runs a git command and returns its output | process spawn without a timeout, off the loop | ok |
| `head` | Gives the current commit of a repository | one git process | ok |
| `count_files` | Counts the tracked files of a repository | one git ls-files process | ok |
| `git_root` | Finds the git root above a folder | - | ok |
| `robin_repo` | Finds Robin's own repository | a few stats on the event loop | ok |
| `candidates` | Finds git projects whose folder name matches the words | linear in the listed folders | ok |
| `front_root` | Finds the project of the front window | - | ok |
| `named_in` | Finds a project named in a goal's words | linear in up to 3000 folders, on the event loop | ok |
| `broad_folder` | Tells whether a folder is too broad to map | walks up to about 2000 files, off the loop | ok |
| `put` | Keeps a finished map in memory with its identity | - | ok |
| `take` | Takes a recent map out of memory | - | ok |
| `forget` | Drops a recent map from memory | - | ok |
| `ident` | Identifies the content a map was made for | full tree walk outside git, off the loop | MDL-1 |
| `fresh` | Compares a map's identity with the current one | - | MDL-1 |
| `drop` | Removes the raw Codex answer when a job ends | - | ok |
| `sweep_raw` | Removes raw answers left by an earlier run | small folder scan at startup | ok |

### `crates/robind/src/jobs.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `as_str` | Names a job kind | - | ok |
| `parse` | Parses a job kind | - | ok |
| `read_only` | Tells whether a job kind only reads | - | ok |
| `hook` | Recognises spoken status and cancel phrases | - | ok |
| `as_str` | Names a job state | - | ok |
| `progress` | Estimates job progress from elapsed time and steps | - | ok |
| `size_bucket` | Buckets a repository by file count | - | ok |
| `default_eta_ms` | Gives the default time estimate for a job | - | ok |
| `minutes` | Formats a duration as minutes | - | ok |
| `left_text` | Formats the time left for a card | - | ok |
| `clock` | Formats the clock time a job should end | - | ok |
| `speech_text` | Rewrites Robin's name out of text to be spoken | - | ok |
| `inner_robin` | Handles Robin's name in the middle of a sentence | - | ok |
| `first_person` | Turns third-person text about Robin into first person | - | ok |
| `history_path` | Gives the job history file path | - | ok |
| `sent` | Tracks which job cards and speech are on screen | - | ok |
| `answered` | Clears a card the user answered | - | ok |
| `free` | Tells whether nothing blocks a job card now | - | ok |
| `new` | Creates the job list and loads past durations | small file read at startup | ok |
| `set_eval` | Turns evaluation mode on or off | - | ok |
| `set_voice` | Turns job speech on or off | - | ok |
| `set_screen_free` | Records whether the screen is free for a card | - | ok |
| `set_lesson` | Records whether a lesson is running | - | ok |
| `owns` | Tells whether a card id belongs to jobs | - | ok |
| `running` | Counts the running jobs | - | ok |
| `room` | Tells whether another job may start | - | ok |
| `get` | Finds a running job by id | - | ok |
| `eta` | Estimates a job's duration from the history median | - | ok |
| `refuse` | Shows the card that refuses a job | - | ok |
| `speak` | Queues a spoken line unless it is muted | - | ok |
| `start` | Starts tracking a job and announces it | - | ok |
| `progress` | Records a job's progress steps | - | ok |
| `finish` | Ends a job, saves its duration and announces the result | small blocking history write | MDL-8 |
| `tick` | Shows the half-way and running-late cards | - | ok |
| `next_deadline` | Gives the time of the next job card | - | ok |
| `status_text` | Writes the status sentence for running jobs | - | ok |
| `on_hook` | Answers a status phrase or shows the cancel card | - | MDL-7 |
| `heavy` | Tells whether a request needs a heavy job | - | ok |
| `offer` | Offers to run a heavy job | - | ok |
| `on_choice` | Handles clicks on the offer and cancel cards | - | MDL-8 |
| `ids` | Lists the ids of running jobs | - | ok |
| `save` | Saves the job history atomically | small blocking write on the loop | ok |
| `capital` | Capitalises the first letter | - | ok |
| `parse_history` | Parses the job history file | - | ok |

### `crates/robind/src/codex.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `find_codex` | Finds the Codex CLI | a few stats at startup | ok |
| `robin_home` | Prepares Robin's private Codex home | - | ok |
| `config_toml` | Writes the private Codex configuration text | - | ok |
| `lock_down` | Restricts the private Codex home to the user | recursive chmod at startup | ok |
| `write_private` | Writes a file with mode 0600 | - | ok |
| `user_auth` | Gives the user's Codex sign-in file path | - | ok |
| `link_auth` | Links the user's sign-in and detects a split copy | - | ok |
| `launcher` | Builds the function that starts the app-server | process spawn | ok |
| `send` | Sends one JSON-RPC line to the app-server | - | ok |
| `pending` | Locks the table of requests awaiting an answer | - | ok |
| `is_alive` | Tells whether the app-server connection is alive | - | ok |
| `request` | Sends a request and returns its reply channel | - | ok |
| `call` | Sends a request and waits for its answer | waits at most 5 s | ok |
| `fire` | Sends a request and ignores the answer | - | ok |
| `wait` | Waits for a reply with a time limit | waits at most 5 s | ok |
| `thread_of` | Reads the thread id of a message | - | ok |
| `read_loop` | Routes app-server messages and refuses its requests to act | - | ok |
| `new` | Creates the shared Codex client | - | ok |
| `with_backoff` | Creates a Codex client with a given restart pause | - | ok |
| `model` | Gives the configured Codex model | - | ok |
| `effort_for` | Maps an effort level to one Codex accepts | - | ok |
| `st` | Locks the client state | - | ok |
| `launches` | Counts how often the app-server was started | - | ok |
| `is_up` | Tells whether the app-server is running now | - | ok |
| `warm` | Starts the app-server ahead of the first question | process spawn | ok |
| `backoff` | Computes the growing restart pause | - | ok |
| `conn` | Gives the live connection or starts a new one | start waits up to 4 s, also after 25 conversations | MDL-9 |
| `start` | Starts and initialises the app-server | process spawn | ok |
| `died` | Schedules the restart after the app-server dies | - | MDL-9 |
| `turn_ok` | Resets the failure count after a good turn | - | ok |
| `auth_failed` | Pauses Codex for five minutes after a sign-in failure | - | ok |
| `thread` | Opens a conversation thread | waits at most about 6 s | ok |
| `open_thread` | Opens a thread on a given connection | - | ok |
| `input` | Converts content blocks to app-server input | - | ok |
| `error_code` | Maps a failed turn to an error code | - | MDL-2 |
| `drop` | Interrupts an unfinished turn when it is dropped | - | ok |
| `id` | Gives the thread id | - | ok |
| `alive` | Tells whether the thread's app-server still runs | - | ok |
| `turn` | Runs one streamed turn on a Codex thread | model call without its own time limit | MDL-2,MDL-3 |
| `drop` | Unsubscribes the thread when it is dropped | - | ok |
| `new` | Test fake: creates a scripted app-server | - | ok |
| `methods` | Test fake: lists the methods it received | - | ok |
| `launch` | Test fake: gives a launcher for the fake server | - | ok |
| `serve` | Test fake: answers requests as scripted | - | ok |

### `crates/robind/src/brain.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `find_claude` | Finds the Claude CLI | a few stats at startup | ok |
| `name` | Trait: names the backend | - | ok |
| `model` | Trait: maps a role to the backend's model | - | ok |
| `open` | Trait: opens a conversation | - | ok |
| `turn` | Trait: runs one turn | - | ok |
| `alive` | Trait default: reports every conversation as alive | - | MDL-5 |
| `name` | Names the Claude backend | - | ok |
| `model` | Keeps the Claude model name as given | - | ok |
| `open` | Starts a Claude process and optionally warms it | process spawn and warm-up call, no time limit | MDL-4 |
| `name` | Names the Codex backend | - | ok |
| `model` | Gives the Codex model | - | ok |
| `open` | Opens a Codex thread as a conversation | waits at most about 6 s | ok |
| `turn` | Runs one turn on a Codex thread | model call | MDL-3 |
| `alive` | Tells whether the Codex conversation still runs | - | ok |
| `codex_selected` | Reads whether Codex is the selected backend | - | ok |
| `hands_on_claude` | Reads whether Hands stays on Claude | - | ok |
| `fallback_note` | Logs once that answers moved to Claude | - | ok |
| `new` | Creates a brain with an optional primary and Claude | - | ok |
| `claude_only` | Creates a brain that uses only Claude | - | ok |
| `from_env` | Creates the brain from the environment settings | - | ok |
| `for_hands` | Gives the brain used by Hands | - | ok |
| `install` | Installs the process-wide brain | - | ok |
| `current` | Gives the installed brain | - | ok |
| `available` | Tells whether any backend can answer | - | ok |
| `codex` | Gives the Codex client when there is one | - | ok |
| `active` | Names the backend and model in use | - | ok |
| `primary_failed` | Records and logs a failure of the primary backend | - | MDL-2 |
| `primary_ok` | Clears the primary backend's failure note | - | ok |
| `open` | Opens a session on the primary backend, else on Claude | may wait for the app-server or a Claude start | ok |
| `open` | Opens a cold session for a role | may wait for a process start | ok |
| `backend` | Names the backend that serves this session | - | ok |
| `alive` | Tells whether the session can still answer | - | MDL-5 |
| `turn` | Runs a turn, asking Claude once if the first fails | model call without its own time limit | MDL-3 |
| `spawn` | Starts one `claude -p` process with a cleaned environment | process spawn | ok |
| `turn` | Sends a message and reads the streamed answer | model call without its own time limit | MDL-4,MDL-5 |
| `turn` | Adapts the Claude process to the conversation trait | - | ok |
| `new` | Creates a warm pool with the default options | - | ok |
| `with_options` | Creates a warm pool with chosen spares and effort | - | ok |
| `with_brain` | Creates a warm pool on a given brain | - | ok |
| `wake` | Wakes the pool and refills it | starts model processes | ok |
| `sleep_if_idle` | Stops the spare sessions after a long idle time | - | MDL-4 |
| `idle_deadline` | Gives the time the pool should go to sleep | - | ok |
| `ready_or_warming` | Counts sessions that are ready or warming | - | ok |
| `model` | Gives the pool's model name | - | ok |
| `active` | Names the backend and model the pool uses | - | ok |
| `available` | Tells whether the pool can answer | - | ok |
| `fill` | Warms spare sessions in the background | process spawns and warm-up model calls | MDL-4 |
| `take` | Takes a warm session or opens a fresh one | a cold open waits for a process start | MDL-5 |

### `crates/robind/src/usage.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `apple_to_unix` | Converts Apple time to Unix time | - | ok |
| `default_knowledge_db` | Gives the path of the system usage database | - | ok |
| `read_usage` | Copies the usage database and reads the copy | copies the whole database, CLI only | ok |
| `read_usage_copy` | Reads app usage rows from the copy | - | ok |
| `bundle_names` | Maps bundle ids to app names | one plutil process per app, CLI only | ok |
| `plist_name` | Reads an app's name from its Info.plist | process spawn, CLI only | ok |
| `app_name` | Gives an app's display name from its bundle id | - | ok |
| `switches` | Turns usage rows into app switches | - | ok |
| `switch_rows` | Builds the two timeline rows for one switch | - | ok |
| `new_rows` | Leaves out rows that memory already has | - | ok |
| `civil_date` | Converts a Unix day to a calendar date | - | ok |
| `proxy_accepted` | Tells whether the user did a suggested step soon after | - | ok |
| `backtest` | Replays the history to score suggestions day by day | days times rows, CLI only | ok |
| `totals` | Adds up the backtest days | - | ok |
| `summary` | Formats the backtest totals | - | ok |
| `prune_would_drop` | Counts rows the daily prune would delete | - | ok |
| `count_by_kind` | Counts timeline rows by kind | - | ok |

### `crates/robind/src/bin/robin-usage.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `die` | Prints an error and exits | - | ok |
| `opt` | Reads a command line option's value | - | ok |
| `now` | Gives the current Unix time | - | ok |
| `main` | Parses the arguments and runs import or backtest | - | ok |
| `import` | Imports app usage into the memory timeline | reads the whole timeline, CLI only | MDL-10 |
| `run_backtest` | Runs the backtest and prints a table | CLI only | ok |

## reach (109 functions)


### `crates/robind/src/reach.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `fmt` | Formats a ReachError as its variant name | - | ok |
| `from` | Maps any io::Error to ReachError::Io | - | ok |
| `as_str` | Names a role as mac or phone | - | ok |
| `random` | Fills N random bytes from the system | getrandom syscall | ok |
| `to_hex` | Encodes bytes as lowercase hex | - | ok |
| `from_hex` | Decodes fixed-length hex, None when malformed | - | ok |
| `hkdf32` | Derives a 32-byte key with HKDF-SHA256 | - | ok |
| `cipher` | Builds a ChaCha20-Poly1305 cipher from a key | - | ok |
| `nonce` | Turns a 64-bit counter into a 12-byte nonce | - | ok |
| `to_qr` | Builds the pairing URL with the relay percent-encoded | - | ok |
| `parse` | Parses the pairing URL into an offer | - | ok |
| `percent_encode` | Percent-encodes everything but unreserved characters | - | ok |
| `percent_decode` | Decodes percent escapes, None when malformed | - | ok |
| `pair_keys` | Derives root and confirm keys from DH and token | - | ok |
| `new` | Creates the Mac's one-time key, room and token | - | ok |
| `offer` | Returns the pairing offer | - | ok |
| `is_used` | Tells whether the offer was consumed | - | ok |
| `accept` | Verifies the phone's Pair frame, returns peer, link and Ack | X25519 once | ok |
| `start` | Creates the phone key and the proven Pair frame | X25519 once | ok |
| `finish` | Checks the Mac's Ack and yields the paired peer | - | ok |
| `to_json` | Serialises the paired peer including its root key | - | ok |
| `from_json` | Loads a paired peer from JSON | - | ok |
| `hello` | Creates the phone's Hello with a fresh nonce | - | ok |
| `link` | Derives directional session keys from root and nonces | - | ok |
| `answer_hello` | Mac answers a Hello with nonce and key proof | HKDF and one seal per Hello | ok |
| `finish_hello` | Phone verifies the Ack and opens the link | - | ok |
| `seal` | Encrypts one message under the next counter | - | ok |
| `open` | Decrypts a frame and rejects replayed counters | - | ok |
| `seal_msg` | Serialises and seals an application message | - | ok |
| `open_msg` | Opens and parses an application message | - | ok |
| `start` | Registers a new task or recognises a known one | map never pruned | RCH-3 |
| `interrupt_running` | Fails tasks left running by a stopped daemon | O(n) tasks, start only | ok |
| `last_step` | Returns a Mac task's completed step count | - | ok |
| `state` | Returns a Mac task's state | - | ok |
| `step_done` | Appends a numbered step and builds its message | - | ok |
| `finish` | Marks a running task done | - | ok |
| `fail` | Marks a running task failed with a reason | - | ok |
| `on_resume` | Replays missed steps and the outcome | O(steps), at most about 15 | ok |
| `to_json` | Serialises every phone task record | O(all tasks ever) per call | RCH-3 |
| `from_json` | Loads phone task records from JSON | - | ok |
| `goal_hash` | Hashes a goal so its text is not kept | - | ok |
| `begin` | Phone starts tracking a task | - | ok |
| `last_step` | Returns the last step the phone saw | - | ok |
| `outcome` | Returns how the phone's task ended | - | ok |
| `on_link` | Lists Start or Resume messages for a new link | - | ok |
| `on_msg` | Applies a Mac message, drops duplicates, requests gaps | - | ok |
| `write_frame` | Writes one length-prefixed frame of at most 64 KiB | - | RCH-4 |
| `read_frame` | Reads one length-prefixed frame with a size cap | allocates up to 64 KiB | ok |
| `join_frame` | Builds the relay join frame | - | ok |
| `parse_join` | Parses the relay join frame | - | ok |
| `parse_wire` | Parses a relay frame into data or notice | O(n) shift per data frame | ok |

### `crates/robind/src/reach/relay.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `default` | Supplies the default relay limits | - | ok |
| `accept_paced` | Accepts a connection, pausing after each error | 100 ms wait per failed accept | ok |
| `drop` | Releases one counted connection for an IP | - | ok |
| `slot` | Returns the mutable slot for a role | - | ok |
| `other` | Returns the opposite role's slot | - | ok |
| `new` | Creates a relay with default limits | - | ok |
| `with_limits` | Creates a relay with given limits | - | ok |
| `join_allowed` | Rate-limits joins per room over a window | O(rooms) prune above 8192 rooms | ok |
| `room_count` | Counts open rooms | - | ok |
| `serve` | Accepts plain TCP peers and spawns handlers | - | ok |
| `serve_tls` | Accepts capped TLS peers and spawns handlers | TLS handshake, 5 s limit | ok |
| `handle` | Joins a peer to its room and forwards frames | O(rooms) scan when opening a room | RCH-4 |

### `crates/robind/src/reach/transport.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `parse` | Parses a relay address with scheme and pin | - | ok |
| `dial` | Connects to the relay over TCP or TLS | DNS, connect and handshake share 5 s | RCH-6 |
| `provider` | Returns the ring crypto provider | - | ok |
| `client_builder` | Starts a rustls client configuration | - | ok |
| `tls_error` | Classifies a handshake failure as pin, TLS or IO | - | ok |
| `keepalive` | Sets TCP keepalive and the Linux user timeout | - | ok |
| `fingerprint` | Hashes a certificate to its hex fingerprint | - | ok |
| `server_config` | Loads the relay certificate and key | blocking file reads at start | ok |
| `key_warning` | Warns when the TLS key is group or world readable | - | ok |
| `generate_cert` | Writes a new self-signed certificate and key | key generation, blocking writes, CLI only | ok |
| `verify_server_cert` | Accepts only the certificate with the pinned hash | - | ok |
| `verify_tls12_signature` | Verifies the TLS 1.2 handshake signature | - | ok |
| `verify_tls13_signature` | Verifies the TLS 1.3 handshake signature | - | ok |
| `supported_verify_schemes` | Lists the supported signature schemes | - | ok |

### `crates/robind/src/reach/endpoint.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `connect` | Dials the relay and joins a room | network dial, 5 s limit | ok |
| `run_connection` | Runs one connection without reporting link state | network | ok |
| `run_connection_inner` | Runs one connection and reports whether it linked | network | ok |
| `put` | Writes a frame with a dead-connection deadline | - | ok |
| `run_link` | Links peers, carries messages, pings, detects dead connections | ping every 10 s | RCH-4 |
| `next_backoff` | Computes the next reconnect wait | - | ok |
| `run_forever` | Reconnects to the relay with backoff forever | redial at most every 5 s | RCH-4,RCH-5 |
| `mac_pair` | Waits for the phone and completes Mac pairing | network, bounded by limit | ok |
| `phone_pair` | Pairs the phone with the Mac through the relay | network, bounded by limit | ok |

### `crates/robind/src/remote.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `default_pairing_path` | Returns the path of reach.json | - | ok |
| `load_pairing` | Reads and validates the pairing file | blocking read at start | ok |
| `pairing_hint` | Gives a hint for a pairing load code | - | ok |
| `open` | Loads saved phone tasks and fails interrupted ones | blocking read and write at start | ok |
| `save` | Rewrites the phone task file atomically | blocking whole-file write on event loop | RCH-3 |
| `on_msg` | Handles a phone Start or Resume | blocking save per new task | ok |
| `bind` | Ties a phone task to its Hands task | blocking save when replacing | RCH-7 |
| `refuse` | Fails a phone task that may not run | blocking save | ok |
| `on_audit` | Turns Hands audit records into phone messages | blocking save per step | RCH-1,RCH-3 |

### `crates/robind/src/bin/robin-phone.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `die` | Prints an error and exits 2 | - | ok |
| `state_path` | Finds the phone state file path | - | ok |
| `random_task_id` | Makes a random task id | - | ok |
| `write_state` | Writes the phone keys file with mode 0600 | blocking write, CLI only | ok |
| `opt` | Reads an optional flag value | - | ok |
| `say` | Prints and flushes one output line | - | ok |
| `main` | Phone stand-in: pairs, or runs and follows a task | gives up after 60 s by default | RCH-2,RCH-5 |

### `crates/robind/src/bin/robin-relay.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `check_bind` | Refuses a plain bind beyond loopback | - | ok |
| `die` | Prints an error and exits with a code | - | ok |
| `main` | Parses relay options and serves TCP or TLS | - | ok |

### `crates/robind/src/bin/robin-pair.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `die` | Prints an error and exits 2 | - | ok |
| `flag` | Reads a flag value or exits | - | ok |
| `write_pairing` | Writes reach.json privately and renames it | blocking write with fsync, CLI only | ok |
| `main` | Shows the pairing code, pairs, saves the file | waits up to 300 s | ok |

## services (181 functions)


### `crates/robind/src/notify.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `audit_app` | Maps an app name to its audit bucket | - | ok |
| `app_name` | Names an unknown app for the model | - | ok |
| `parse` | Parses a priority word | - | ok |
| `as_str` | Priority as its wire word | - | ok |
| `needs_user` | True for now and today priorities | - | ok |
| `decide` | Trait method: asks the decision engine for priorities | model call | ok |
| `from_env` | Reads the notification model from the environment | - | ok |
| `decide` | Runs one model turn in a fresh session | model call, may spawn a process; caller limits it to 90 s | SRV-12 |
| `decide_input` | Builds the model input from me.md and notifications | - | ok |
| `cut` | Collapses whitespace and cuts text to n characters | - | ok |
| `parse_summary` | Strictly parses the model's JSON decision | O(items x ids), at most 20 | ok |
| `is_ask` | Recognises "what did I miss" phrases | - | SRV-13 |
| `act_goal` | Recognises "do it" and reply phrases after a summary | - | SRV-14 |
| `default` | Default constructor | - | ok |
| `audit` | Builds a notify audit record | - | ok |
| `new` | Creates empty notification state | - | ok |
| `len` | Number of buffered notifications | - | ok |
| `is_empty` | True when no notification is buffered | - | ok |
| `owns` | Tells whether a card id is this module's | - | ok |
| `showing` | Tells whether a summary card is up | - | ok |
| `follow_open` | Tells whether "do it" still counts | - | ok |
| `on_user_input` | Records the last user input time | - | ok |
| `next_deadline` | Earliest time tick has work | - | ok |
| `prune` | Drops old entries and stale queue or follow ids | O(200 x queued) per tick | ok |
| `on_note` | Filters, dedupes and buffers a banner, then ticks | - | ok |
| `start_job` | Collects up to 20 notes and requests a decision | starts one model call | SRV-12 |
| `tick` | Expires the card, starts batches, shows queued summary | starts model calls | SRV-12 |
| `set_recheck` | Schedules the next look at a held card | - | ok |
| `may_show` | Checks busy, quiet, card and rate gates | - | SRV-11 |
| `item` | Finds a decided entry by id | O(200) scan | ok |
| `ranked` | Orders items needing the user by priority and age | - | ok |
| `lines` | Formats up to three card lines | - | ok |
| `mark_told` | Marks entries as shown | - | ok |
| `try_show` | Shows the queued summary card when allowed | - | SRV-11,SRV-17 |
| `on_decided` | Applies a decision, audits it, answers or shows a card | - | SRV-15 |
| `ask` | Handles "what did I miss", deciding new items first | waits on a model call up to 90 s | SRV-16 |
| `answer` | Builds the on-demand answer card and its audit record | - | SRV-15 |
| `act` | Turns "do it" into a Hands task with untrusted content | - | SRV-14 |
| `task_hook` | Builds the untrusted Hands start hook | - | ok |
| `on_choice` | Records the answer to a summary card | - | ok |
| `replaced` | Ends the summary when another card replaces it | - | ok |
| `finish` | Takes the card down and audits the outcome | - | SRV-11 |

### `crates/robind/src/guide.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `bad` | Converts a message to an error string | - | ok |
| `field` | Trims and validates one guide field | - | ok |
| `finish` | Validates guide header, adds app and url steps | - | ok |
| `step` | Validates and builds one step | - | ok |
| `parse_json` | Parses a JSON guide | - | ok |
| `numbered` | Splits a numbered step line | - | ok |
| `key_line` | Splits a say, highlight or wait line | - | ok |
| `parse_md` | Parses a Markdown guide | - | ok |
| `parse` | Checks size and picks the JSON or Markdown parser | - | SRV-18 |
| `looks_like_guide` | Tells whether a dropped file is a guide | - | SRV-18 |
| `is_run` | Recognises "run this demo" phrases | - | ok |
| `reply` | Maps a spoken reply to a guide control | - | SRV-19 |
| `default` | Default constructor | - | ok |
| `card` | Adds a plain card with a length-based time | - | ok |
| `presence` | Adds a presence message with a short label | - | ok |
| `reason` | Plain words for a failed step's reason | - | ok |
| `new` | Creates empty guide state | - | ok |
| `set_eval` | Turns eval mode on and drops a queued card | - | ok |
| `mode` | Runner mode for the engine | - | ok |
| `active` | Tells whether a guide runs | - | ok |
| `latest_title` | Title of the latest guide | - | ok |
| `showing` | Tells whether the Run card is up | - | ok |
| `owns` | Tells whether a card id is the Run card | - | ok |
| `owns_screen` | Tells whether a screen is the highlight glance | - | ok |
| `next_deadline` | Earliest time tick or the queue has work | - | ok |
| `expire_offer` | Forgets a Run card the app never answered | - | ok |
| `load` | Stores a guide as latest and queues its card | - | ok |
| `show_queued` | Shows the queued Run card once Robin is idle | - | ok |
| `from_socket` | Answers a robin-guide request, loading the guide | - | ok |
| `on_choice` | Handles Run or Not now on the card | - | ok |
| `hold` | Delays the Run card while a result card shows | - | ok |
| `replaced` | Forgets the Run card when another replaces it | - | ok |
| `on_hook` | Runs guide controls: run, next, back, skip, pause, stop | - | SRV-19,SRV-20 |
| `begin` | Shows a step's talking point and highlight, or finishes | - | SRV-19,SRV-20 |
| `act` | Starts the Hands task for the step | starts a Hands task with model calls | SRV-19 |
| `on_screen` | Inks the element that best matches the highlight | O(elements) | ok |
| `on_audit` | Moves the guide on when its task ends | - | ok |
| `on_user_input` | Stops the demo on Esc twice between steps | - | ok |
| `tick` | Runs dwell, glance and waiting timeouts | - | ok |
| `pause_for_user` | Pauses the demo for the user's own task | - | ok |
| `step_audit` | Audits the end of one step | - | ok |
| `end` | Ends the run and audits its totals | - | ok |
| `out_audit` | Builds a guide audit record | - | ok |

### `crates/robind/src/proactive.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `as_str` | Trigger kind as its wire word | - | ok |
| `pattern_key` | Groups occurrences of the same trigger | - | ok |
| `timeline_row` | Builds the timeline row for a trigger | - | ok |
| `matches` | Compares a rule trigger with a fired one | - | SRV-2 |
| `parse_trigger` | Parses the trigger half of a When rule | - | SRV-21 |
| `parse_clock_with_suffix` | Parses a clock token with separate am or pm | - | ok |
| `local_day` | Local day number of a timestamp | - | ok |
| `local_minutes` | Local minutes since midnight | - | ok |
| `local_offset_secs` | Local UTC offset through localtime_r | - | ok |
| `in_quiet_hours` | Tells whether now is inside quiet hours | - | ok |
| `meetings_due` | Finds calendar events starting within two minutes | - | SRV-2 |
| `due_time_triggers` | Finds clock rules due since the last check | reparses all When rules every 30 s | ok |
| `step_label` | Labels a timeline row as a pattern step | - | SRV-6 |
| `detect_patterns` | Finds action sequences repeated on three days | sorts and scans the whole week, on the event loop | SRV-25 |
| `score` | Folds outcomes into an offer's score | O(history) | SRV-8 |
| `describe_trigger` | Trigger key in plain words | - | ok |
| `describe_step` | Step label in plain words | - | SRV-6 |
| `offer_id` | Short hash that names an offer | - | ok |
| `suggest` | Suggestions for a trigger outside quiet hours | runs detect_patterns | SRV-25 |
| `len` | Number of held triggers | - | ok |
| `is_empty` | True when no trigger is held | - | ok |
| `hold` | Keeps a trigger until quiet hours end, at most 16 | - | ok |
| `release` | Ranks held triggers' offers after quiet hours | runs detect_patterns per held trigger, up to 16 times | SRV-25 |
| `suggest_ignoring_quiet` | Builds rule and learned offers, filters by score and cool-down | pattern detection over the week on each call | SRV-5,SRV-25 |
| `audit_record` | Audit record for a finished suggestion | - | ok |

### `crates/robind/src/offers.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `records_app_switch` | Decides whether an app switch counts | - | SRV-8 |
| `secs` | Milliseconds to whole seconds | - | ok |
| `besides` | Tells whether another unasked card is up | - | ok |
| `default` | Default constructor | - | ok |
| `new` | Creates empty offer state | - | ok |
| `tz` | UTC offset, or the test override | - | ok |
| `owns` | Tells whether a card id is a suggestion | - | ok |
| `showing` | Tells whether a suggestion card is up | - | ok |
| `next_deadline` | Earliest card expiry or 30 s timer | - | ok |
| `on_trigger` | Records a trigger and offers the best suggestion | SQLite write and two week-long reads on the event loop | SRV-9,SRV-25 |
| `show` | Stores and shows a suggestion card | SQLite write | ok |
| `held` | Number of triggers held in quiet hours | - | ok |
| `finish` | Stores the outcome and starts an accepted action | SQLite write | SRV-10 |
| `on_choice` | Maps the card's answer to an outcome | - | SRV-10 |
| `replaced` | Expires the suggestion when an approval replaces it | SQLite write | ok |
| `tick` | Expires cards, runs clock rules, releases held triggers | SQLite reads while triggers are held; daily prune | SRV-9 |

### `crates/robind/src/rules.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `default_rules_path` | Path of rules.md | - | ok |
| `default_me_path` | Path of me.md | - | ok |
| `home` | Home directory from the environment | - | ok |
| `raw_words` | Splits text into lower-case words | - | ok |
| `words` | Splits text into stemmed words | - | ok |
| `stem` | Stems a word and merges verb synonyms | - | ok |
| `keywords` | Stemmed words of a rule without stop words | - | ok |
| `line_matches` | Matches a rule when all its keywords appear | - | SRV-1 |
| `parse` | Parses rules.md into sections | - | SRV-7,SRV-21 |
| `tightens` | Tightest rule verdict on an action description | stems every rule per action, small | SRV-1 |
| `ignores_app` | Tells whether an app is on the ignore list | - | ok |
| `is_quiet` | Tells whether a minute is in quiet hours | - | ok |
| `in_window` | Tests a time window that may wrap midnight | - | ok |
| `strip_bullet` | Removes a bullet or list number | - | ok |
| `parse_quiet` | Parses a quiet-hours range | - | SRV-21 |
| `parse_clock` | Parses a 12- or 24-hour clock time | - | ok |
| `parse_when` | Splits a When line into trigger and action | - | SRV-21 |
| `parse` | Trims me.md and caps it at 16 KB | - | ok |
| `open` | Loads a watched file once | blocking file read at start | ok |
| `get` | Current parsed value | - | ok |
| `poll_now` | Rereads the file when mtime or size changed | blocking stat, and read on change | ok |
| `spawn_poller` | Polls the file at an interval | one stat every 2 s per file | ok |
| `watch_rules` | Watches rules.md | - | ok |
| `watch_me` | Watches me.md | - | ok |

### `crates/robind/src/mcp.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `default_config_path` | Path of mcp.json | - | ok |
| `parse` | Parses the server list | - | ok |
| `load` | Reads and parses mcp.json | blocking file read at start | ok |
| `as_str` | Tool risk as its wire word | - | ok |
| `classify` | Derives a tool's risk from name and annotations | - | ok |
| `fmt` | Formats an MCP error for model and user | - | ok |
| `truncate_bytes` | Cuts text on a character boundary | - | ok |
| `start` | Spawns a server and runs the handshake | process spawn, up to 30 s | SRV-3 |
| `alive` | Tells whether the server process still runs | - | ok |
| `send` | Writes one JSON-RPC line | awaits the pipe with no timeout | SRV-22 |
| `notify` | Sends a JSON-RPC notification | awaits the pipe with no timeout | SRV-22 |
| `request` | Sends a request and waits for its response | up to 30 s for the answer | SRV-22 |
| `stop` | Kills the server process | waits for process exit | SRV-23 |
| `new` | Builds a hub with default limits | - | ok |
| `with_timings` | Builds a hub with given limits | - | ok |
| `from_file` | Builds a hub from mcp.json | blocking file read | ok |
| `server_names` | Names of configured servers | - | ok |
| `ensure` | Starts or restarts a server when needed | process spawn | ok |
| `with_conn` | Runs a request holding the server's lock | holds the lock up to about 60 s | ok |
| `list_server_tools` | Lists one server's tools with risks | up to 20 pages, 30 s each | ok |
| `list_tools` | Lists tools of all servers one after another | sequential starts, 30 s or more per hung server | SRV-4 |
| `call` | Calls a tool and returns text, 8 KB at most | up to 60 s with a start | ok |
| `reap_idle` | Stops servers idle for ten minutes | - | SRV-23 |
| `spawn_reaper` | Reaps idle servers on a timer | one pass per minute | ok |
| `running` | Names servers with a live process | - | ok |
| `start_counts` | Start counts per server | waits for each lock | ok |
| `shutdown` | Stops every server | waits for a busy server's lock | SRV-24 |
| `planner_view` | Trimmed tool list for the planner | full schemas are sent on every planning turn | SRV-26 |

### `crates/robind/src/bin/robin-guide.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `sock` | Path of the guide socket | - | ok |
| `run` | Sends a guide file and reads the answer | blocking I/O with a 10 s read limit, own process | ok |
| `main` | Prints the result or the error | - | ok |

## sight (156 functions)


### `crates/robind/src/look.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `ax_denied` | True when the app reported Accessibility denied | - | ok |
| `yes` | Serde default that returns true | - | ok |
| `strip_filler` | Removes leading fillers such as please and can you | - | ok |
| `starts_with_words` | Prefix match on whole words | - | ok |
| `question` | Returns the question when the wording asks about the screen | - | ok |
| `follow_question` | Screen question allowed without the wake word in the follow-up window | - | ok |
| `beyond_screen` | Detects mail, calendar or GitHub requests meant for Hands | - | ok |
| `conversation_question` | Accepts a question or nudge without the wake word in conversation | - | SGT-3 |
| `question_shaped` | Tells whether words look like a question or request | - | ok |
| `pointing_question` | Allows only pointing questions while drawing | - | ok |
| `is_dismissal` | Detects thanks, stop and never mind | - | SGT-4 |
| `is_clear` | Detects clear-the-screen phrases | - | ok |
| `hook` | Turns an addressed transcript into Clear or Ask | - | ok |
| `card_ttl` | Card time from text length, 8 to 40 s | - | ok |
| `user_content` | Builds the image and question message | copies the base64 image | ok |
| `matching_end` | Finds the end of a JSON value | O(n) scan | ok |
| `early_marks` | Extracts a complete marks array from a partial answer | rescans the whole partial per stream chunk | ok |
| `num` | Reads a finite number field | - | ok |
| `parse_marks` | Validates and clamps the model's marks | - | ok |
| `named_element` | Picks the element an unmarked answer names | O(elements x sentences), up to 200 elements | ok |
| `parse_answer` | Parses the model's JSON into say, marks and heavy | - | ok |
| `heavy_of` | Reads the job request from an answer | - | ok |
| `to_points` | Maps image pixels to screen points | - | ok |
| `b64` | Base64 encoder for tools and tests | - | ok |
| `wallpaper_only` | Detects a capture that saw only the desktop | - | ok |
| `plausible_b64` | Checks the shape of base64 data | scans the whole image string on the event loop | ok |
| `img` | Returns the image size and display | - | ok |
| `send` | Pushes a message to the app | - | ok |
| `presence` | Pushes a presence state | - | ok |
| `new` | Creates the Look state machine | - | ok |
| `set_context` | Stores the rules and me.md | - | ok |
| `set_front_app` | Stores the front app name | - | ok |
| `set_subject` | Stores the dropped item for the next question | - | ok |
| `set_history` | Stores history facts for the next question | - | ok |
| `ignored` | Tells whether an app is on the ignore list | - | ok |
| `take_jobs` | Hands queued model jobs to the main loop | - | ok |
| `idx` | Finds a request by id | - | ok |
| `is_live` | Tells whether a request attempt still runs | - | ok |
| `new_req` | Starts a request and asks for screenshot and glance | screen capture plus AX walk | ok |
| `maybe_ask` | Queues the model job once confirmed with a screen | model call, image copy | ok |
| `on_hook` | Starts, confirms, drops or clears questions | - | SGT-1,SGT-11,SGT-15 |
| `on_screen` | Accepts the screenshot or glance, or records why not | clones the image | SGT-1 |
| `current` | Finds the request index for this attempt | - | ok |
| `on_first_token` | Records the first token time | - | ok |
| `on_marks` | Sends early marks as ink | - | ok |
| `on_model_done` | Turns the final answer or error into output | - | ok |
| `on_ink_shown` | Records the ink time and closes the request | - | ok |
| `record` | Builds the content-free audit record | - | ok |
| `deliver` | Sends ink, speech, card or error | - | ok |
| `tick` | Handles idle presence and request timeouts | - | SGT-14 |
| `next_deadline` | Returns the earliest timer | - | ok |
| `take_heavy` | Takes the pending job offer once | - | ok |
| `take_answered` | Takes the answered flag once | - | ok |
| `busy` | Tells whether a confirmed question runs | - | ok |
| `on_disconnect` | Ends requests as disconnected | - | ok |

### `crates/robind/src/monitor.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `as_str` | Names the signal for logs | - | ok |
| `describe` | Describes the signal for the model | - | ok |
| `log_line` | Content-free log line for a model job | - | ok |
| `front_ignored` | Tells whether the front app is ignored | - | ok |
| `ignored_app` | Tells whether rules ignore an app | - | ok |
| `new` | Creates the monitor | - | ok |
| `is_on` | Tells whether the monitor is on | - | ok |
| `summary_chars` | Length of the running picture | - | ok |
| `has_glance` | Tells whether a glance is held | - | ok |
| `set_on` | Toggles, clears state and cancels unasked jobs | - | ok |
| `on_transcript` | Counts words and raises the question signal | - | ok |
| `on_user_input` | Counts inputs and raises the undo signal | - | ok |
| `on_front_app` | Tracks app switches and raises the switching signal | - | ok |
| `on_robin_event` | Records times of Robin's tasks and answers | - | ok |
| `owns_screen` | Tells whether a glance answers the monitor | - | ok |
| `on_screen` | Keeps the glance and continues an asked check | - | ok |
| `keep_glance` | Stores the glance and detects changes and errors | word-set diff of up to 4000 characters | SGT-2,SGT-12 |
| `raise` | Queues a stuck signal once | - | ok |
| `next_deadline` | Returns the earliest timer | - | ok |
| `tick` | Handles expiry, refresh, linger and one check | every 5 s while on | SGT-2 |
| `expire` | Drops old inputs, undos, switches and topics | - | ok |
| `refresh` | Starts a refresh of the running picture | model call, at most one per 60 s | ok |
| `on_refresh_done` | Stores the cleaned picture | - | ok |
| `may_show` | Tells whether an unasked card may show now | - | ok |
| `threshold` | Confidence a signal needs after earlier dismissals | - | ok |
| `start_check` | Starts one stuck check | model call, 60 s gap when unasked | ok |
| `ask` | Handles what next with a fresh glance | AX walk, then a model call | SGT-8,SGT-13 |
| `start_asked` | Starts the asked check after the glance | model call | ok |
| `on_check_done` | Turns the verdict into a card or record | - | ok |
| `show` | Shows the step card and highlight ink | - | SGT-10 |
| `mark_for` | Returns a box for the labelled element | - | ok |
| `owns` | Tells whether a card is the monitor's | - | ok |
| `showing` | Tells whether a monitor card is up | - | ok |
| `on_choice` | Handles Show me and Dismiss | - | SGT-10 |
| `replaced` | Ends the card when another replaced it | - | ok |
| `retract` | Takes the card down in the app | - | SGT-10 |
| `on_busy` | Retracts the card when Robin becomes busy | - | ok |
| `finish` | Ends the card, updates its weight and audits | - | SGT-10 |
| `task_hook` | Builds the untrusted Hands start for a step | - | ok |
| `context` | Adds front app, window text and talk to prompts | - | SGT-9 |
| `refresh_content` | Builds the picture refresh prompt | - | ok |
| `check_content` | Builds the stuck check prompt | - | ok |
| `is_risky` | Detects a step that must not run by itself | - | ok |
| `check_record` | Builds the content-free check audit record | - | ok |
| `confidence_bucket` | Rounds confidence to a bucket for logs | - | ok |
| `alternations` | Expands phrase patterns with alternatives | - | ok |
| `is_ask` | Detects what next and similar requests | - | ok |
| `is_room_question` | Detects a stuck question said in the room | - | ok |
| `error_text` | Returns the first text with an error word | - | SGT-12 |
| `clean_summary` | Trims the model's picture to size | - | ok |
| `parse_verdict` | Parses and validates the check's JSON | - | ok |

### `crates/robind/src/ambient.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `as_str` | Names the need kind | - | ok |
| `parse` | Parses the need kind | - | ok |
| `front_ignored` | Tells whether the front app is ignored | - | ok |
| `ignored_app` | Tells whether rules ignore an app | - | ok |
| `default` | Creates the default state | - | ok |
| `new` | Creates the ambient helper | - | ok |
| `is_on` | Tells whether ambient help is on | - | ok |
| `set_on` | Toggles, clears buffers and cancels the answer job | - | SGT-16 |
| `set_tools` | Keeps only the read-only connector tools | - | ok |
| `buffered_words` | Counts buffered words for logs | - | ok |
| `recent_talk` | Returns the tail of the room talk | joins the whole buffer on each monitor step | ok |
| `has_screen_text` | Tells whether window text is held | - | ok |
| `on_transcript` | Buffers final talk and counts new words | - | ok |
| `on_user_input` | Records the last input time | - | ok |
| `on_front_app` | Marks a front app change | - | ok |
| `owns_screen` | Tells whether a glance answers ambient | - | ok |
| `on_screen` | Keeps window text and marks a change | word-set diff | SGT-9 |
| `next_deadline` | Returns the earliest timer | - | ok |
| `tick` | Handles expiry, glances and the need check | every 5 s, AX walk every 30 s | ok |
| `expire` | Drops talk, text, topics and cards past their age | - | ok |
| `may_show` | Tells whether a card may show now | - | ok |
| `check` | Prefilters locally, then starts the need check | model call, 20 s gap | ok |
| `detect_content` | Builds the need check prompt | - | SGT-9 |
| `on_detect_done` | Starts the answer job for a confident need | model call, perhaps one tool call | SGT-7 |
| `threshold` | Confidence a kind needs after earlier dismissals | - | ok |
| `on_answer_done` | Shows a useful answer as a card | - | SGT-7 |
| `owns` | Tells whether a card is ambient's | - | ok |
| `showing` | Tells whether an ambient card is up | - | ok |
| `on_choice` | Handles Thanks and Dismiss | - | ok |
| `replaced` | Ends the card when another replaced it | - | ok |
| `finish` | Ends the card, updates its weight and audits | - | ok |
| `audit_record` | Builds the content-free audit record | - | ok |
| `confidence_bucket` | Rounds confidence to a bucket for logs | - | ok |
| `read_tools` | Filters tools down to read-only ones | - | ok |
| `may_call` | Tells whether a tool may be called unasked | - | ok |
| `tool_allowed` | Checks a requested tool against the offered list | - | ok |
| `answer_content` | Builds the answer job's first message | - | SGT-5,SGT-6 |
| `tools_note` | Lists the read-only tools for the model | - | ok |
| `tool_result_text` | Wraps a tool result as untrusted text | - | ok |
| `parse_step` | Parses a tool call or final answer | - | ok |
| `clean_answer` | Trims the answer and drops empty ones | - | ok |
| `parse_need` | Parses the need check's JSON | - | ok |
| `json_object` | Extracts the JSON object from model text | - | ok |
| `topic_hash` | Hashes a topic's words | - | ok |
| `screen_text` | Joins title, labels and values without secure fields | - | ok |
| `differs` | True when word sets share under 70 percent | - | ok |
| `cut_chars` | Cuts to the first n characters | - | ok |
| `tail_chars` | Keeps the last n characters | - | ok |
| `utc_stamp` | Formats the time in UTC | - | SGT-6 |

### `crates/robind/src/bin/look-eval.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `main` | Scores Look's model on fixed screenshots | model call per case, blocking file reads (developer tool) | ok |

## teach (111 functions)


### `crates/robind/src/teach.rs`

| Function | Purpose | Bottleneck | Issues |
|---|---|---|---|
| `as_str` | Lesson kind name for audit and prompts | - | ok |
| `as_str` | Tour navigation name for audit | - | ok |
| `as_str` | Verdict name for audit | - | ok |
| `parse` | Parses the model's verdict word, unknown gives None | - | ok |
| `as_str` | Concept status name for memory and prompts | - | ok |
| `parse` | Parses a stored concept status, unknown by default | - | ok |
| `parse` | Maps the model's ask word to a question kind | - | ok |
| `strip_lead` | Strips polite lead words before a phrase | - | ok |
| `topic_key` | Normalised topic, 80 characters, as the memory.db key | - | TCH-2 |
| `start` | Maps a normalised start phrase to a lesson or tour hook | String prefix scans per final utterance, negligible | TCH-2,TCH-12,TCH-13 |
| `explain_target` | Maps explain phrases to Robin, front project, named project or document | - | TCH-12 |
| `how_does` | Extracts the name from "how does X work" | - | ok |
| `tour_control` | Maps tour navigation words to a Nav hook | - | ok |
| `voice_off` | Reads voice: off from teach.md text | - | ok |
| `points_at_screen` | Tells whether a topic points at the screen instead | - | TCH-12,TCH-13 |
| `is_review` | Recognises "what should I review" phrases | - | ok |
| `forget` | Extracts the topic of "forget my progress on" | - | ok |
| `control` | Maps stop, pause, resume and skip while a lesson runs | - | ok |
| `interview_socratic` | Reads interview: socratic from teach.md text | - | ok |
| `note_above` | Places a note box above or below its target on screen | - | ok |
| `note_width` | Estimates a note's width from its text | - | ok |
| `cut` | Trims and cuts text to n characters with an ellipsis | - | ok |
| `text_field` | Reads a non-empty string field, cut to length | - | ok |
| `url_ok` | Checks a URL is https, short, without credentials | - | ok |
| `url_host` | Lower-case host of an https URL, without port | - | ok |
| `pct_decode` | Percent-decodes a string, invalid UTF-8 replaced | - | ok |
| `alnum_runs` | Splits text into lower-case alphanumeric runs | - | ok |
| `lesson_url` | Cleans or refuses a model URL that could carry copied text | Substring scan of the turn's screen text per 8-character window | ok |
| `allowlisted` | Tells whether a cleaned URL opens without a card | - | ok |
| `shown_url` | Host and path for the open card, cut at 120 | - | ok |
| `secret_name` | Tells whether a file name looks like a secret | - | ok |
| `plain_path` | Refuses paths with hidden or parent parts | - | ok |
| `code_ext` | Checks the extension against the code and text allow-list | - | ok |
| `code_root` | Finds the folder a code lesson may open files in | Blocking canonicalize and .git checks on the event loop, small | ok |
| `file_ok` | Resolves and validates a file a lesson may open | Blocking canonicalize on the event loop, small | ok |
| `open_command` | Builds the editor command for a file and line | Its command is a process spawn (main.rs) | TCH-19 |
| `json_object` | Extracts the outermost JSON object from model text | - | ok |
| `parse_turn` | Parses and bounds one model turn | JSON parse of one reply | TCH-15 |
| `words` | Normalised words of a text | - | ok |
| `content_words` | Unique words without stop words | - | ok |
| `leaks` | Tells whether text gives away the hidden rubric | - | TCH-11 |
| `describe` | Describes the turn's event for the model | - | ok |
| `check` | Applies a verdict to the asked concept and records progress | - | TCH-1,TCH-6 |
| `system` | Picks the lesson or tour system prompt | - | ok |
| `find` | Finds a concept by normalised name | Linear over at most 12 concepts | ok |
| `add` | Adds a concept unless known or the limit is reached | - | TCH-6 |
| `all_solid` | Tells whether every concept is solid, ignoring skips | - | TCH-1 |
| `can_finish` | Decides whether the lesson may finish | - | TCH-1 |
| `mode` | Maps the lesson step to the engine's mode | - | ok |
| `solid_count` | Counts solid concepts | - | ok |
| `default` | Default constructor | - | ok |
| `presence` | Pushes a presence update with a short label | - | ok |
| `card` | Pushes a plain card, time scaled to length | - | ok |
| `new` | Creates an idle teaching state | - | ok |
| `set_history` | Sets history facts for the next lesson | - | ok |
| `set_eval` | Turns lessons off in eval runs | - | ok |
| `mode` | Mode for the engine, topic question included | - | ok |
| `active` | Tells whether a lesson exists | - | ok |
| `owns` | Tells whether a card id belongs to teaching | - | ok |
| `owns_screen` | Tells whether a capture belongs to the current turn | - | ok |
| `topic_key` | The lesson's memory key | - | ok |
| `start` | Starts a lesson with prior concepts and its first look | Screen capture, then a model call | TCH-6 |
| `on_hook` | Dispatches a voice or board hook to the lesson | - | TCH-17,TCH-18,TCH-25 |
| `answer` | Takes the learner's answer or joins its late rest | Model call, a joined answer restarts the turn | TCH-21 |
| `pause` | Pauses, keeping the interrupted event | - | ok |
| `resume` | Resumes the interrupted event or a fresh turn | Model call | ok |
| `cancel_job` | Aborts the current model job | - | ok |
| `begin` | Starts a turn: capture, or model directly for tours | Full screenshot capture and one model call per turn | TCH-10 |
| `on_screen` | Accepts the turn's screenshot and starts the model | Root lookup touches disk on turn 1 | ok |
| `job` | Records geometry, builds content and issues the model job | Model call up to 45 s, screenshot content cloned | TCH-21 |
| `on_model_done` | Handles a model reply, one retry, then ends | Second model call on failure, up to 90 s in all | ok |
| `apply` | Applies a turn under the lesson rules and shows it | - | TCH-3,TCH-11,TCH-14,TCH-18 |
| `on_choice` | Handles clicks, typed answers, timeouts and replaced cards | - | TCH-17,TCH-18 |
| `on_user_input` | Stops the lesson on three quick Esc presses | - | ok |
| `tick` | Runs step timeouts and the interview clock | - | TCH-20 |
| `next_deadline` | Next time tick must run | - | ok |
| `on_disconnect` | Ends the lesson when the app disconnects | - | TCH-22 |
| `board_busy` | Notes that the board belongs to the user's drawing | - | ok |
| `end` | Ends the lesson, clears surfaces and audits counts | - | TCH-3 |
| `step_is_waiting` | Tells whether the lesson waits for an answer | - | ok |
| `score_lines` | Formats interview scores on one line | - | ok |
| `resolve_marks` | Turns model marks into on-display ink and notes | - | ok |
| `content` | Builds a lesson turn's prompt from state and screen | Up to 150 elements and a screenshot per turn, tokens | TCH-23 |
| `as_str` | Tour level name for audit and prompt | - | ok |
| `map` | The tour's map, if made | - | ok |
| `restore_panel` | Puts the tour's own code panel back after an overlay | - | ok |
| `comp` | The component at the current position | - | ok |
| `len` | Number of parts in teaching order | - | ok |
| `next_deeper` | Next part that has deeper items | - | ok |
| `lang_of` | Highlighting language from the file extension | - | ok |
| `read_window` | Reads up to 400 lines around a range | Blocking read of a file up to 4 MB on the loop | TCH-16 |
| `code_msg` | Builds the board's code panel message | - | ok |
| `valid_notes` | Keeps at most 4 notes on lines shown | - | ok |
| `tour_content` | Builds a tour turn's prompt for the part and step | Whole map summary and up to about 120 code lines per turn | ok |
| `touring` | Tells whether a tour runs | - | ok |
| `start_tour` | Starts a tour from a map or a topic | Model call, speech | TCH-6,TCH-9 |
| `install_map` | Adds the map's parts as concepts | - | TCH-6 |
| `speak` | Queues speech unless muted or in eval | - | ok |
| `tour_step` | Draws the current part or code, then asks the model | Blocking file read, model call | TCH-6 |
| `apply_tour` | Routes a tour model turn by its event | - | ok |
| `tour_explained` | Takes an explanation and its question, one recall retry | Extra model call when the question is only recall | TCH-7 |
| `tour_show` | Shows and speaks an explanation, then waits to ask | - | TCH-9,TCH-24 |
| `show_pending` | Shows the pending question card | - | ok |
| `on_spoke` | Shows the question when its speech has ended | - | ok |
| `tour_judge` | Applies a tour verdict: retry or move on | - | TCH-3,TCH-8 |
| `advance` | Moves to the next part, level or the end | - | TCH-3,TCH-5,TCH-7,TCH-14 |
| `nav` | Handles spoken tour navigation | Model call per move | TCH-4,TCH-5,TCH-9 |
| `show_lines` | Shows a document's lines over the tour's panel | Blocking file read, small | ok |
| `open_in_editor` | Opens the shown file in the learner's editor | Process spawn (main.rs) | TCH-24 |
| `forget_text` | Text after progress was forgotten | - | ok |
| `review_text` | Lists due concepts and suggests a quiz phrase | - | TCH-13 |

## Added after the audit

Written by hand on 24 Dec 2026 from the code. Not audited.

### `crates/robind/src/settings.rs`

| Function | Purpose |
|---|---|
| `name` | The backend name of an AI |
| `key` | One key of the file: its value, or the default when it is missing or refused |
| `parse` | Reads settings.json, with `ROBIN_BRAIN` over the file |
| `parse_env` | `parse` with the process environment |
| `without_file` | The settings without a file, for the eval tools |
| `format` | How `Live` reads settings.json |
| `path` | Where settings.json is: `ROBIN_SETTINGS`, the user's file, or none |
| `robin_file` | `~/Robin/<name>` in the app's own daemon |
| `connectors_format` | How `Live` reads mcp.json |
| `skipped_connectors` | Counts entries of mcp.json that have no command |
| `of_error` | (AiStatus) What a failed conversation's error code says about the AI |
| `usable` | Whether a question can go to the AI |
| `AiStates::new` | Both AIs and the one the next question goes to |
| `from` | (ServerState) Converts the hub's server state |
| `Connectors::new` | Connector state for the settings message |
| `RulesState::new` | Rules state for the settings message |
| `MeState::new` | me.md state for the settings message |
| `of_error` | (ActivityStatus) Why the activity database did not open |
| `cut` | Cuts a string to 200 characters |
| `fit` | Trims the state to its limits and to one socket frame |

### `crates/robind/src/sign_in.rs`

| Function | Purpose |
|---|---|
| `from` | Turns an account result into the AI's state |
| `program` | Finds the AI's program and its environment |
| `command` | Builds the command in its own process group |
| `group` | Kill handle for the child's process group |
| `check` | Asks the AI's program whether it is signed in |
| `check_within` | `check` with a time limit |
| `codex_account` | Reads `codex login status` output |
| `claude_account` | Reads `claude auth status --json` output |
| `done_code` | The `settings_done` code of a sign-in |
| `start` | Starts `codex login` or `claude auth login` |
| `cancel` | Ends a running sign-in |
| `stop` | Records why it ended and kills the group |
| `wait` | Waits for the sign-in, 5 minutes at most |

### `crates/robind/src/codex.rs`

| Function | Purpose |
|---|---|
| `account_env` | What `codex login` and `codex login status` get |
| `signed_in` | Ends the pause and starts a new app-server |
| `fault` | Why there is no running app-server, as a code |

### `crates/robind/src/brain.rs`

| Function | Purpose |
|---|---|
| `note` | Records or clears the last failure of an AI |
| `order` | The AIs a question can go to, in order |
| `fault` | Why the last request to an AI failed |
| `signed_in` | Forgets an AI's failure after a sign-in |
| `account_env` | What `claude auth login` and `claude auth status` get |

### `crates/robind/src/look.rs`

| Function | Purpose |
|---|---|
| `partial_say` | The answer text of a reply that is still streaming |
| `string_end` | Where a JSON string ends in partial text |
| `next` | (SayStream) Which pieces of a streaming answer go to the card |
| `clip_say` | Trims and cuts the answer as shown |
| `card` | The card that ends a request |
| `on_say` | Puts the answer so far on the card |
| `on_card_closed` | Ends a question whose growing text the user closed |

### `crates/robind/src/main.rs`

| Function | Purpose |
|---|---|
| `sign_in_end` | Waits for the running sign-in |
| `settings_done` | Builds the `settings_done` reply |
| `settings_audit` | Audit record of one settings window action |
| `apply_settings` | Puts changed keys of settings.json into effect |
| `set_ambient` | Turns ambient help and the monitor on or off |
| `drop_notifications` | Drops notifications when summaries are turned off |
| `set_remember` | Starts or stops remembering people |
| `reload_files` | Reads the files in ~/Robin now |
| `ai_states` | The state of both AIs |
| `check_account` | Starts an account check beside the loop |
| `check_accounts` | Checks both accounts when the window opens |
| `on_account` | Takes a check's answer and finishes a sign-in |
| `start_sign_in` | Starts a sign-in, one at a time |
| `on_sign_in_end` | Checks the account after the sign-in program ends |
| `close_settings` | Closes the window state and cancels a sign-in |
| `people_names` | The remembered names, for the window |
| `people_forget` | Forgets one name from the window |
| `people_clear` | Clears the remembered names |
| `activity_erase` | Erases the activity database's records |
| `settings_state` | Everything the settings window shows |
| `send_state` | Sends `settings_state` |
| `watch_tick` | Sends the state again when it changed |
| `watch_deadline` | When to look again, none with the window closed |
| `lessons_silent` | Whether teach.md says `voice: off` |

### `native/macos/Robin/Sources/SettingsModel.swift`

| Function | Purpose |
|---|---|
| `init(from:)` | Reads an unknown AI state as `unknown` |
| `confirms` | Whether robind uses the version with this `rev` |
| `decode` | Decodes `settings_state` |
| `state(of:)` | The state of one AI |
| `read(mail:)` | Reads the permissions without a prompt |
| `mailDenied` | Whether Mail automation was refused |
| `name, installed, gone` | Voice names for the voice menu |
| `names` | Names of installed and running apps |
| `standard, test, own` | The files in ~/Robin, or a test run's |
| `clock, counted` | Formats a time and a count |
| `of, connected, stillRuns` | The headline on Status |
| `contains` | Whether a time is in quiet hours |
| `reason, text, button` | The words and button for an AI state |
| `headlineMayChange, tell, setVisible, windowClosed, sendWatch` | Window visibility, VoiceOver and the watch on robind |
| `refresh, refreshForMenu, refreshSlow, clockTick` | Reads permissions, login item, voices, apps and the clock |
| `focusHeadlineButton` | Gives the headline button the keyboard |
| `onDisk` | Runs file work off the main thread |
| `setPaused, ears, heard, hearing` | Listening state from the app |
| `connected, disconnected, helperStopped` | Connection state |
| `request, answer, receive, take` | Requests to robind and their replies |
| `begin, onRetry, end, later, tryAgain, checkAgain` | The saving note beside a row |
| `confirmed, holds` | Whether robind has what was written |
| `value, isOn, problem, set` | Reads and changes one setting |
| `saveSettings, notSaved` | Writes settings.json, one write at a time |
| `pick, switchTo, finishSwitch, restartNow` | Switches the AI and restarts robind |
| `signIn` | Starts a sign-in, asking first before it replaces an API key |
| `show, perform` | What a button does |
| `openPrivacy, openSoundInput, openConnectors, showTeach, showMe, allowScreen` | Opens System Settings or a file |
| `rules, range, setQuiet, ignore, stopIgnoring, removeRule, isMissing` | Rules, quiet hours and ignored apps as shown |
| `changeDraft, addRule` | The rule being typed |
| `edit, saveRules, apply, notSavedText` | Writes rules.md |
| `readMe, openMe, show, editMe, saveMeNow, writeMe, keep, saveMe, notSavedMe, keepDraft, useFile, keepMine, saveBeforeQuit` | The me.md editor, with a draft when a save fails |
| `alerts, alertsOn, setAlerts` | Coding agent alert switches |
| `setOpenAtLogin` | Open at login |
| `showNames, loadNames` | The list of remembered names |
| `confirm, cancelSheet, remove` | The question sheets: forget, clear, erase |
| `value, problem` | (SettingsState) One key of the state |
| `has, holds` | Whether the rules list shows an edit |
| `file` | The file behind a row |
| `fixture` | A model that shows a file and does nothing |

### `native/macos/Robin/Sources/SettingsWindow.swift`

| Function | Purpose |
|---|---|
| `init, open, select` | Builds and opens the window on a tab |
| `windowDidChangeOcclusionState, windowDidBecomeKey, windowWillClose` | Tells the model when the window is visible |
| `toolbar methods, pickTab` | The three tabs |
| `installMenu, openFromMenu, quit, closeFromMenu, pickNumber, validateMenuItem` | Keys that work while the window has the keyboard |
| `parse, after, run, draw` | `--settings` fixture and screenshot mode |

### `native/macos/Robin/Sources/SettingsFile.swift`

| Function | Purpose |
|---|---|
| `rev` | First 16 hex digits of the SHA-256 |
| `text, read` | Reads a file and its `rev` |
| `set, save, write` | Changes one key and writes the file whole |
| `firstRun` | Writes the first settings.json |
| `missing, lastError, check` | File system helpers |

### `native/macos/Robin/Sources/RulesFile.swift`

| Function | Purpose |
|---|---|
| `add, remove, setQuiet` | Edits rules.md and keeps the other lines |
| `parse, find, withoutBullet, styled, value, checked, insert, trim, string, joined` | Line handling for those edits |

### `native/macos/Robin/Sources/AgentAlerts.swift`

| Function | Purpose |
|---|---|
| `status` | `robin-hook status --json` |
| `set` | `robin-hook install` or `uninstall` for one agent |
| `run` | Runs robin-hook, 10 s at most |

### `native/macos/Robin/Sources/SettingsGeneral.swift, SettingsPrivacy.swift, SettingsStatus.swift, SettingsRows.swift`

| Function | Purpose |
|---|---|
| `view builders` | The rows and controls of the three tabs |
| `fault, fileName` | (SettingsRows) A row's red text and file name |

### `native/macos/Robin/Sources/App.swift, Daemon.swift, Hands.swift`

| Function | Purpose |
|---|---|
| `buildSettings, applySettings, openAtLaunch, openSettings` | Connects the settings window to the app |
| `restartHelper, planStart` | Stops robind and starts it again |
| `refuseOwn, isOwn` | Keeps Robin from changing its own settings or answering its own cards |

### `native/macos/Robin/Sources/Overlay.swift`

| Function | Purpose |
|---|---|
| `more, close, end` | Which answer text may be on the card while it arrives |
| `showCard, growCard, newDaemon, show, grow, appear, hide` | Shows and grows the answer card |
