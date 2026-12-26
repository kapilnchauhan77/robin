# Coding agents

Robin keeps track of the Claude Code and Codex sessions on this Mac. It tells you when one needs you or finishes, passes a message to one after your OK, and hands a question it cannot answer to ChatGPT (Codex) or Claude in a project folder. Code: `crates/robind/src/agents.rs` (a pure state machine tested at its seam), `crates/robind/src/agent_hooks.rs` (hook payloads and the installer), `crates/robind/src/bin/robin-hook.rs`, wired in `main.rs` and routed in `engine.rs`.

## 1. Seeing the sessions

Robin lists sessions active in the last 48 hours, newest first, at most 30. It reads metadata only, never a message:

| Agent | Source | What is read |
|---|---|---|
| Claude Code, running | `~/.claude/sessions/<pid>.json` | pid (checked alive), session id, folder, `busy`/`idle`, last update |
| Claude Code, recent | `~/.claude/projects/*/<id>.jsonl` | every file's mtime, and for the 200 newest the `"cwd":"…"` value found as text in the first 64 lines |
| Codex | `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`, the 3 newest day folders | mtime, and `payload.id` and `payload.cwd` of the first line |

A headless Claude run (`"entrypoint":"sdk-cli"`, Robin's own runs included) is not an open session: it is listed by its transcript only, as working while busy, and not at all when it saves none.

A listing is reused for 5 seconds by the list and by messages. A question always lists afresh. Each listing carries a request id: one that comes back after a newer request is dropped. Robin never opens Codex's history database. States: **waiting for you** (a "needs input" event with no activity after it), **working** (Claude says busy, or a Codex rollout written in the last 2 minutes), **done** (a "done" event, or a Claude process idle at its prompt), **idle** (anything else).

## 2. Hooks

`robin-hook` sends robind one `agent_event` per hook call: agent, session id, folder and kind. Never the message.

| Agent | Hook | Kind |
|---|---|---|
| Claude Code | `Notification` of type `permission_prompt` or `elicitation_dialog` (the hook group's `matcher` is `permission_prompt\|elicitation_dialog`, and `robin-hook` checks `notification_type` too). An idle reminder or a sign-in notice sends nothing. | `needs_input` |
| Claude Code | `Stop` (a turn finished) | `done` |
| Codex | `notify` `agent-turn-complete` | `done` |
| Codex | `notify` with `approval` or `input` in its type | `needs_input` |

Codex today only calls `notify` for `agent-turn-complete`, so from Codex Robin may only ever see "finished". The hook exits 0 at once (about 10 ms): no Robin, a slow Robin or a bad payload never holds up or fails the agent. It sends nothing when `ROBIN_AGENT_JOB` is set, so the runs Robin starts itself are never announced.

### Installing

```
robin-hook install --dry-run     # prints the exact diff for both files, writes nothing
robin-hook install               # backs each file up to <file>.robin-backup-<unix time> (0600), then writes it
robin-hook uninstall [--dry-run] # removes Robin's entries only
robin-hook install --only codex  # one file only, claude or codex (also with uninstall)
robin-hook status --json         # one line for the settings window, writes nothing
```

`status --json` prints `claude` and `codex` (`on`, `off`, or `unreadable` when the file cannot be read or parsed) and `can_install` (whether this copy is in `/Applications` or `~/Applications`, where the switches in Settings can turn the hook on; `robin-hook install` also runs from the `build/Robin.app` of this repo). With `--only` and without `--dry-run`, the exit code is 0 only when that file now is as asked: the hook is there after install, or gone after uninstall.

`--claude-settings PATH` and `--codex-config PATH` point it at other files. The hook path written is `robin-hook`'s own (in the app, `Robin.app/Contents/MacOS/robin-hook`). Install refuses to run from a translocated copy (a path with `/AppTranslocation/`, which macOS removes later) and from anywhere but `/Applications`, `~/Applications` or the repo's `build/Robin.app`. Robin never installs the hooks by itself. The user runs the command, or turns on "Claude Code" or "Codex" under "Coding agent alerts" in Settings, General, which runs `install --only` or `uninstall --only` without a dry run.

- `~/.claude/settings.json`: one hook group (`"async": true`, `"timeout": 5`, command `'<path>/robin-hook' claude`) is appended to `hooks.Notification` (with `"matcher": "permission_prompt|elicitation_dialog"`) and `hooks.Stop`, after the user's own groups. The file is edited as text: every other byte stays as it was, added lines use the file's own line ending (CRLF or LF), and uninstall gives back the exact original. Uninstall removes an event list that only Robin filled but keeps `hooks`, so a `"hooks": {}` the user had stays. A file that had no `hooks` at all keeps an empty `"hooks": {}` after uninstall.
- `~/.codex/config.toml`: the file is parsed with `toml_edit` to find the root `notify` (a `notify =` inside a multi-line string or under a table is not it). With none, the line `notify = ["<path>/robin-hook", "codex"]` is added at the top. With the user's own, Robin chains it: `notify = ["<path>/robin-hook", "codex", "--then", <theirs as written>]`. The hook sends its event and then runs their command in its place (`exec`) with the same arguments, so their notifier still gets every call. The install output says so, and that uninstall puts their line back. Uninstall removes exactly what install added. The edited text must parse again with exactly the expected root `notify`, or nothing is written and the reason is shown. A config that does not parse, a `notify` that is not a non-empty list of strings, or one sharing its line with something else is reported and left alone.
- Running install twice changes nothing. A new hook path (the app moved) replaces the old one. A settings file that exists but cannot be read is skipped and left alone (exit code 1). A symlinked file is followed: the real file is written and the link stays. Backups are new 0600 files that never overwrite an earlier backup. The new text goes to a 0600 temp file created with `create_new`, is given the file's own permissions, then renamed into place.

## 3. Cards

- **needs input**, session still running: "Claude in robin is waiting for you." **Open** brings the app hosting the session to the front (the first ancestor of its process inside a `.app`, found with `ps`; Claude only, as Codex sessions have no pid on disk; with none, as in a detached tmux, a card says "I can't find its window. It runs in <folder>.", and once the session has ended "That session has ended. It ran in <folder>.") and **Dismiss**. No typed reply: a running session is answered in its own window, never through a second copy. Shown 2 minutes.
- **needs input**, session no longer running (its Claude process has exited): "… is waiting for you. Type a reply to send it." with a text field and **Dismiss**. A typed reply goes to the confirmation card below.
- Running is checked when the event arrives: for Claude, the pid in `~/.claude/sessions` is alive. A Codex event always counts as running (Codex sends it from a running process).
- **done**: "Codex in api finished." Open (Claude) and Dismiss, 20 seconds.
- These are unasked cards (`offers::Unasked::Agents`): they wait while Robin is busy (a task, a question, a demo, a lesson) or another card, an answer or ink is still up, and no other unasked card replaces any card of this module, asked for or not. One card per session per 5 minutes for "waiting", per 10 minutes for "finished". Two events of one session while waiting become one card. A held "waiting" event older than an hour is dropped, a "finished" one after 5 minutes, and either one when its session has moved on since. "Waiting" cards come first. More than 2 "finished" events held at once become one card: "30 agents finished." with **Show agents**. A "waiting" card covered by another card, Robin's own included, comes back when the screen is free, until an hour after the event arrived. A card with no answer 2 seconds after its time limit counts as lost and holds nothing up.
- Events of a session Robin is resuming are dropped. The user's other sessions in that folder, and a session whose copy is at work, still show.
- **Results** (a reply or an answer) wait for the same things as the cards above, but not for quiet hours to end. They are shown once more if they time out unseen or another card covers them, then not again.
- **Quiet hours** (`rules.md`): events are held and counted. When quiet hours end, one card: "While it was quiet: 2 agents waited for you, 1 finished." with **Show agents**, at most a minute later.

## 4. Voice

All need the wake word and run on the final text. Not while drawing or in a lesson.

| Say | Robin |
|---|---|
| "Robin, what are my agents doing?" ("show my agents", "agent status", …) | a card: agent · folder · state · last activity, waiting first, at most 8 rows |
| "Robin, tell the robin agent to run the tests" ("tell my api agent that …", "ask the web agent to …", "tell Claude in robin to …", "message the robin agent …") | resolves the agent, then a confirmation card |
| "Robin, ask ChatGPT about …", "Robin, ask Claude whether …", "Robin, research …" | the hand-off card |

### Messages

1. The target is matched on the folder name ("robin", "api server" matches `api_server`), filtered by "Claude", "Codex" or "ChatGPT" when said. One session per agent and folder counts: a running one first, then the newest. With no folder named, a lone running session of that agent is the one meant. A name before "agent" with "me", "to", "that", "what", "when", "about", "this", "a" or "an" in it is not taken as one ("send an email to my travel agent"). Several equal matches: a card with up to 4 buttons ("Claude · web-app") asks which. No match: a card says so.
2. The confirmation card shows the agent, the folder, the message and "Runs in <folder>, can edit files there.": **Send** / **Cancel**. For Codex it adds "If it is still open in a terminal, close it there first.", since an idle one cannot be told from an ended one. Nothing runs before Send.
3. A Claude session still open in a terminal gets `--fork-session`: the message goes to a copy of the session, never a second writer on its history, and the card says the reply comes from the copy. This is checked again on a typed reply and on Send: a session opened since then gets a new confirmation card. A Codex session that is running or wrote in the last 2 minutes is not resumed at once: the card offers **Pass on when done**. A click on **Pass on when done** saves the message in `~/Robin/outbox/M-XXXX.json` (0600), robind looks every 5 s, and when the session is quiet and a job place is free it goes through step 4, once, with the message on standard input. `sending` is written before it starts, so after a restart a message that was `sending` is reported as "may or may not have been sent" and is not sent again. One that waited an hour is dropped with a note. Cancelling the job or finishing it removes the file.
4. On Send, in the session's folder, with the message on standard input (never an argument, which every process list shows), with `ROBIN_AGENT_JOB=1`, in its own process group (the whole group is killed after 10 minutes, when the run is cancelled and when robind ends. After a kill or a crash that left robind no time for it, the next robind does it, and only when the group's first process is provably still the same one):
   - `claude --resume <id> [--fork-session] -p --permission-mode default --output-format json`. Never the user's own permission mode (such as `bypassPermissions`). Run without a terminal, Claude refuses any tool that needs an OK, and the result card says how many steps it was not allowed (`permission_denials`). The user's own Claude settings still load: their `allow` rules let those tools run without an OK, and their hooks run.
   - `codex exec resume --ignore-user-config --ignore-rules --skip-git-repo-check -c sandbox_mode="workspace-write" -c approval_policy="never" -c sandbox_workspace_write.network_access=false -c sandbox_workspace_write.exclude_slash_tmp=true -c sandbox_workspace_write.exclude_tmpdir_env_var=true -o <answer file> <id> -`. The user's `config.toml` (which may say `danger-full-access`) and execpolicy rules are not loaded. The sign-in and the session still come from their Codex home. The run writes only inside the session's folder, with no network for commands and not in `/tmp` or `$TMPDIR`, and never waits for an approval. Their model and other config settings do not apply to it either. Checked once with Codex 0.179 against a scratch Codex home set to `danger-full-access`: with these flags `touch ../outside.txt` was refused and `touch ./inside.txt` worked; without them both worked.
   - There is no full-access option. A message is a job ([JOBS.md](JOBS.md)): its start card replaces "Sent", "Robin, cancel the job" stops it, and it counts towards the 2 jobs that run at once.
5. The reply comes back on a card: "Claude in robin replied:" and at most 400 characters, with **Open full answer**. The whole reply is saved to `~/Robin/answers/<unix time>-<hash>.md` (file 0600, folder 0700). A run that failed (signed out, a usage limit, an exit code with no answer) says "did not answer" with the reason, and nothing is saved.

### Hand-off

1. "Ask ChatGPT about this?" with the question, the project and the buttons **ChatGPT** / **Claude** / **Cancel**. ChatGPT is first unless the user said Claude. With a matched project the card also offers **ChatGPT, new folder** and **Claude, new folder**. When facts from the user's history go with the question ([HISTORY.md](HISTORY.md)), the card says how many: "Also sends 2 facts from your history."
2. The project is a folder on this Mac: folders up to two levels under `~/Desktop`, `~/projects`, `~/Projects`, `~/code`, `~/src`, `~/Developer`, `~/Documents` and `~/Robin/projects` (no hidden or build folders, at most 3000). A folder fits when all of its name's words are in the question, or one long word is. A git repository beats any other folder, then a whole-name match, then a shallower folder. Never a folder under `~/Library` or with a hidden component. Under `~/Documents` only a whole-name match counts. With none, the card offers a new folder `~/Robin/projects/<first four key words>`.
3. On a pick, the folder is created if new, then, read only, with the same limits as messages and the question on standard input:
   - `codex exec --sandbox read-only --skip-git-repo-check -o <answer file> -` with `CODEX_HOME` set to `~/Library/Caches/Robin/codex-handoff` (0700). Its `config.toml` holds only the sign-in store, its `auth.json` links to the user's. If Codex has replaced that link with its own copy, the sign-ins may differ: the card says "Sign-in out of sync. Run codex login, then ask again" and nothing runs. After that sign-in Robin moves the copy aside and links again ([BRAINS.md](BRAINS.md)). No MCP servers, hooks or `notify`, and no project is trusted there, so a project's own `.codex/config.toml` is not loaded.
   - `claude -p --no-session-persistence --permission-mode plan --setting-sources user --output-format json`: the user's own settings only, so the project's hooks and MCP servers are not loaded. The run is not saved as a session, so a later message never goes to it.
4. A hand-off is a job ([JOBS.md](JOBS.md)): instead of "Asked ChatGPT", a card and speech say the job started with its ETA, "Robin, how's the job going?" shows it, "Robin, cancel the job" kills it, and at most 2 jobs run at once (a third hand-off says so and runs nothing). The answer is saved to `~/Robin/answers/<unix time>-<hash>.md` (file 0600, folder 0700), never inside the project. A card shows at most 400 characters and the project's path with **Open full answer** (opens the file) and **Dismiss**.
5. A Hands task the user asked for that the planner gives up on (`fail` without a missing detail) gets the same card with the task's goal as the question. Not for a goal Robin read (a notification) and not for a missing detail, which the user can just say.

**A question in the answer.** When the answer ends with a question, the card always shows that question and says how to reply. For 60 s after the card appears (or after "Open full answer") a reply needs no wake word if it uses the question's own words or picks one of its choices: "the ones sent today". With the wake word any reply counts in that minute, and one that fits the question for 5 minutes. The reply goes to the same agent in the same folder, read-only, with the first request, the answer (its beginning and end when it is long) and the question. If that run fails or is cancelled, the question opens again and you can repeat the reply. An order of its own ("Robin, draw the checkout flow") and a question about the screen are never taken as the reply. Dismissing the card leaves only replies with the wake word.

Screen content is never sent: only the user's words, and the history facts the card counts.

### Code work

"Robin, have Codex <task> in <project>" makes a write job in an isolated copy, never in the user's folder.

1. The project must be exactly one git repository among the folders above (same rules as the hand-off, no `~/Library`, no hidden folder) whose name is the words that are left when "Codex", "the" and the like are taken out. None, several, or a folder that is not a repository: it says so and nothing runs. The task is at most 600 characters and the card shows it whole.
2. The card shows the folder and the task: "Let Codex change <folder> in a copy?" **Start in a copy** / **Cancel**, click only. It says the copy has no network, nothing is pushed, and what the user has not committed is not in the copy. The folder and its `.git` are checked again at the click. The same project and task within 2 minutes does not start a second job.
3. On Start, Robin makes `git clone --no-hardlinks --template=` of the folder under `~/Robin/work/<unix time>-<id>/`, removes the remote `origin`, creates the branch `robin/<id>` and notes the commit it started from. Codex runs there with `exec --sandbox workspace-write --ignore-rules --json`, `approval_policy="never"`, no network for commands and no `/tmp`, in Robin's own Codex home. It never gets the user's folder. (`codex exec --worktree` was not used: the folder it makes is Codex's, so Robin could not say where the change is.)
4. Afterwards Robin stages and commits locally on that branch with `git` run under `sandbox-exec` (no network, writes only in the copy, environment cleared, no hooks, no global config), so nothing Codex planted in the copy's git config runs outside the sandbox.
5. The end card says the branch, the folder of the copy and the changed files (at most 8 listed, the rest counted). "Tests (Codex's words)" repeats what Codex said it ran. Robin did not run them. Nothing is merged, pushed or copied back: the user does that.
6. Cancelling kills the whole process group. A crash or restart leaves the copy where it is and starts nothing again.

### Untrusted replies

An agent's reply or answer is shown and saved, never acted on and never given to another model. Only the agent that wrote an answer gets it back, with your reply to its question. Control characters are removed and whitespace collapsed for the card.

## 5. Records

Audit (`audit.jsonl`): `{"kind":"agents", "event", "agent"?, "card"?, "folder"?: hash, counts?, "latency_ms"?, "ok"?}`. Events: `needs_input` and `done` (with `card`: `queued`, `held_quiet` or `dropped`), `card`, `asked`, `status` (with `waiting`, `working`, `done`, `idle`), `message` (`found`), `confirm`, `message_sent`, `message_cancelled`, `handoff_offer` (`new_project`), `handoff`, `handoff_cancelled`, `result` (`ok`, `denied`, `latency_ms`, `handoff`), `busy`. `card` and `confirm` carry `live` or `fork`, and `message` carries `refused: "live"` when a working Codex session was not resumed. Folders are a hash (`memory::detail_hash`). No message, question, answer or folder name. Logs carry ids and counts only.

A connection on `agents.sock` that sends nothing is dropped after 2 seconds per frame. An eval run (`ROBIN_EVAL=1`) does not listen on `agents.sock`, and the module shows nothing and writes no record.

## 6. Not verified live

Unit tests cover the held messages, the project check and the isolated copy of code work on a temporary repository with a fake Codex, the payloads, the installer on copies of real files, discovery on a fake home, the state machine, the routing, and a run of a fake agent (process group killed on timeout, answer saved 0600). Not yet run: a real Claude Code or Codex calling the hook, a real resume, a real hand-off, the Open button, and the cards through the app. The installer has not been run on the real files.
