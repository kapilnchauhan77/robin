# Coding agents

Robin keeps track of the Claude Code and Codex sessions on this Mac. It tells you when one needs you or finishes, passes a message to one after your OK, and hands a question it cannot answer to ChatGPT (Codex) or Claude in a project folder. Code: `crates/robind/src/agents.rs` (a pure state machine tested at its seam), `crates/robind/src/agent_hooks.rs` (hook payloads and the installer), `crates/robind/src/bin/robin-hook.rs`, wired in `main.rs` and routed in `engine.rs`.

## 1. Seeing the sessions

Robin lists sessions active in the last 48 hours, newest first, at most 30. It reads metadata only, never a message:

| Agent | Source | What is read |
|---|---|---|
| Claude Code, running | `~/.claude/sessions/<pid>.json` | pid (checked alive), session id, folder, `busy`/`idle`, last update |
| Claude Code, recent | `~/.claude/projects/*/<id>.jsonl` | the file's mtime, and the `"cwd":"…"` value found as text in its first 64 lines |
| Codex | `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`, the 3 newest day folders | mtime, and `payload.id` and `payload.cwd` of the first line |

Robin never opens Codex's history database. States: **waiting for you** (a "needs input" event with no activity after it), **working** (Claude says busy, or a Codex rollout written in the last 2 minutes), **done** (a "done" event, or a Claude process idle at its prompt), **idle** (anything else).

## 2. Hooks

`robin-hook` sends robind one `agent_event` per hook call: agent, session id, folder and kind. Never the message.

| Agent | Hook | Kind |
|---|---|---|
| Claude Code | `Notification` (a permission or idle prompt) | `needs_input` |
| Claude Code | `Stop` (a turn finished) | `done` |
| Codex | `notify` `agent-turn-complete` | `done` |
| Codex | `notify` with `approval` or `input` in its type | `needs_input` |

The hook exits 0 at once (about 10 ms): no Robin, a slow Robin or a bad payload never holds up or fails the agent. It sends nothing when `ROBIN_AGENT_JOB` is set, so the runs Robin starts itself are never announced.

### Installing

```
robin-hook install --dry-run     # prints the exact diff for both files, writes nothing
robin-hook install               # backs each file up to <file>.robin-backup-<unix time>, then writes it
robin-hook uninstall [--dry-run] # removes Robin's entries only
```

`--claude-settings PATH` and `--codex-config PATH` point it at other files. The hook path written is `robin-hook`'s own (in the app, `Robin.app/Contents/MacOS/robin-hook`). Robin never installs the hooks by itself.

- `~/.claude/settings.json`: one hook group (`"async": true`, `"timeout": 5`, command `'<path>/robin-hook' claude`) is appended to `hooks.Notification` and `hooks.Stop`, after the user's own groups. The file is edited as text: every other byte stays as it was, and uninstall gives back the exact original.
- `~/.codex/config.toml`: with no top-level `notify`, the line `notify = ["<path>/robin-hook", "codex"]` is added at the top. With the user's own `notify`, Robin chains it: `notify = ["<path>/robin-hook", "codex", "--then", <theirs as written>]`. The hook sends its event and then runs their command in its place (`exec`) with the same arguments, so their notifier still gets every call. Uninstall removes exactly what install added. A `notify` Robin cannot read safely (not a list of one-line strings, a comment inside the list, something after it on the line, an empty list) is reported and left alone.
- Running install twice changes nothing. A new hook path (the app moved) replaces the old one. Backups are written 0600 then given the file's own permissions, and never overwrite an earlier backup. The new file goes through a temp file and a rename.

## 3. Cards

- **needs input**: "Claude in robin is waiting for you." A text field takes a typed reply (Return). **Open** brings the app hosting the session to the front (the first ancestor of its process inside a `.app`, found with `ps`; Claude only, as Codex sessions have no pid on disk). **Dismiss**. Shown 2 minutes.
- **done**: "Codex in api finished." Open (Claude) and Dismiss, 20 seconds.
- These are unasked cards (`offers::Unasked::Agents`): they wait while Robin is busy (a task, a question, a demo, a lesson) or another unasked card is up, and no other unasked card replaces them. One card per session per 5 minutes for "waiting", per 10 minutes for "finished". Two events of one session while waiting become one card. A held event older than an hour is dropped. A "waiting" card covered by another card comes back when the screen is free.
- **Quiet hours** (`rules.md`): events are held and counted. When quiet hours end, one card: "While it was quiet: 2 agents waited for you, 1 finished." with **Show agents**.
- A typed reply is never sent straight away: it goes to the confirmation card below.

## 4. Voice

All need the wake word and run on the final text. Not while drawing or in a lesson.

| Say | Robin |
|---|---|
| "Robin, what are my agents doing?" ("show my agents", "agent status", …) | a card: agent · folder · state · last activity, waiting first, at most 8 rows |
| "Robin, tell the robin agent to run the tests" ("tell my api agent that …", "ask the web agent to …", "tell Claude in robin to …", "message the robin agent …") | resolves the agent, then a confirmation card |
| "Robin, ask ChatGPT about …", "Robin, ask Claude whether …", "Robin, research …" | the hand-off card |

### Messages

1. The target is matched on the folder name ("robin", "api server" matches `api_server`), filtered by "Claude", "Codex" or "ChatGPT" when said. The newest session per agent and folder counts. With no folder named, a lone running session of that agent is the one meant. Several equal matches: a card with up to 4 buttons ("Claude · web-app") asks which. No match: a card says so.
2. The confirmation card shows the agent, the folder and the message: **Send** / **Cancel**. Nothing runs before Send. For a Claude session open in a terminal, the card says the reply comes from a resumed copy.
3. On Send, in the session's folder, without stdin, with `ROBIN_AGENT_JOB=1`, killed after 10 minutes: `claude --resume <id> -p "<msg>"` or `codex exec resume --skip-git-repo-check <id> "<msg>"`. The agent runs with its own settings. Leading dashes are trimmed from the message so it never reads as an option. At most 3 runs at a time.
4. The reply comes back on a card: "Claude in robin replied:" and at most 400 characters.

### Hand-off

1. "Ask ChatGPT about this?" with the question, the project and the buttons **ChatGPT** / **Claude** / **Cancel**. ChatGPT is first unless the user said Claude.
2. The project is a folder on this Mac: folders up to two levels under `~/Desktop`, `~/projects`, `~/Projects`, `~/code`, `~/src`, `~/Developer`, `~/Documents` and `~/Robin/projects` (no hidden or build folders, at most 3000). A folder fits when all of its name's words are in the question, or one long word is. Git repositories win ties, then shallower folders. With none, the card offers a new folder `~/Robin/projects/<first four key words>`.
3. On a pick, the folder is created if new, then: `codex exec --sandbox read-only --skip-git-repo-check -o <answer file> "<question>"` or `claude -p "<question>" --permission-mode plan`. Both read only. Same limits as messages.
4. The answer is saved to `<project>/.robin/answers/<unix time>-<slug>.md`. A card shows at most 400 characters with **Open full answer** (opens the file) and **Dismiss**.
5. A Hands task the user asked for that the planner gives up on (`fail` without a missing detail) gets the same card with the task's goal as the question. Not for a goal Robin read (a notification) and not for a missing detail, which the user can just say.

Screen content is never sent: the question is the user's words only.

### Untrusted replies

An agent's reply or answer is shown and saved, never acted on and never given to another model. Control characters are removed and whitespace collapsed for the card.

## 5. Records

Audit (`audit.jsonl`): `{"kind":"agents", "event", "agent"?, "card"?, "folder"?: hash, counts?, "latency_ms"?, "ok"?}`. Events: `needs_input` and `done` (with `card`: `queued`, `held_quiet` or `dropped`), `card`, `asked`, `status` (with `waiting`, `working`, `done`, `idle`), `message` (`found`), `confirm`, `message_sent`, `message_cancelled`, `handoff_offer` (`new_project`), `handoff`, `handoff_cancelled`, `result` (`ok`, `latency_ms`, `handoff`), `busy`. Folders are a hash (`memory::detail_hash`). No message, question, answer or folder name. Logs carry ids and counts only.

An eval run (`ROBIN_EVAL=1`) does not listen on `agents.sock`, and the module shows nothing and writes no record.

## 6. Not verified live

Unit tests cover the payloads, the installer on copies of real files, discovery on a fake home, the state machine and the routing. Not yet run: a real Claude Code or Codex calling the hook, a real resume, a real hand-off, the Open button, and the cards through the app. The installer has not been run on the real files.
