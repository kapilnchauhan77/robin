# Brains: which model answers

Every model call in robind (Look, both Hands tiers, ambient detect and answer, the running user monitor, the notification summary and the live diagram) goes through `brain.rs`. `providers.rs` names the models each role asks. By default tasks (Hands) run on Claude and everything else on Codex. Suggestion cards use no model.

## Which model answers

Each role takes the first row that is set. Every key of settings.json applies without a restart.

| Order | Tasks | Answers | Drawing |
| --- | --- | --- | --- |
| 1. Environment | `ROBIN_HANDS_BRAIN`, with `ROBIN_HANDS_FAST` and `ROBIN_HANDS_STRONG` for the two tiers | `ROBIN_BRAIN`, with `ROBIN_LOOK_MODEL` (Claude) or `ROBIN_CODEX_MODEL` | `ROBIN_BRAIN`, with `ROBIN_DIAGRAM_MODEL` (Claude) or `ROBIN_CODEX_MODEL` |
| 2. The user's pick | `model_hands` | `model_answers` | `model_drawing` |
| 3. `brain` | not used | `brain` | `brain` |
| 4. Automatic | Claude: Haiku, then Sonnet when it gets hard | Codex | Codex |

- A file with only `brain` moves answers and drawing, never tasks. With `brain` on `claude` nothing goes to Codex, unless a variable or a pick names it.
- A variable that names only a model changes the name inside the AI that was chosen. It never chooses the AI, and it also renames a picked model of that AI. The settings window then shows the model that runs, as set by the environment.
- A picked model serves both tiers of a task: Robin never changes it.
- "Answers" is questions about the screen, lessons, ambient help, the monitor and the notification summary. Under Automatic the last four ask for a Claude model of their own (`ROBIN_TEACH_MODEL` and so on) when Codex does not answer.
- `effort`: `auto` is low, and medium for the strong model of a task. Another value goes to tasks, questions about the screen and the drawing. Lessons and background work keep their own effort, because their time limits are short.
- `claude_path` and `codex_path` name the program, after `ROBIN_CLAUDE` and `ROBIN_CODEX`. It must be a program that no other user can change, checked when the setting is read and again right before each start. A chosen program that cannot be used is not replaced by another one.

A change reaches the next request. A running answer, task or drawing keeps its model: another model for tasks waits until the task ends or a new one begins, and a drawing takes it when it next needs a fresh session. The warm sessions of a role are replaced only when its first model, or that model's program, is another one. The other roles keep theirs. The Codex app-server runs only while some role asks it, and starts or ends with such a change.

### When a model fails

Automatic asks the other signed-in AI, as described under Fallback. A model the user picked has no fallback: its failure is shown on a card with the button that helps. Only a click answers it, not Return and not a spoken yes, and nothing goes to another AI before the click. The card comes for a question and for a task the user said on this Mac. A task from the phone ends with the sentence alone.

| Failure | Button |
|---|---|
| usage limit, busy server, Codex not installed | "Use Claude this time" (or Codex): the same request again, alone on that AI's usual models. The pick stays. "Try again" when the other AI is not usable |
| no connection | "Try again" |
| the AI does not know the model, or this version of Robin cannot use the AI | "Pick a model": up to four models that are ready. The one the user clicks does this request and becomes the pick (`settings_set`) |

The code is `providers::trouble`, `providers::this_time` and `Pool::once`, joined in `Brains::model_failed` and `Brains::on_model_card` in main.rs. With `model_fallback` on, a pick also falls back to the signed-in AIs, except a pick at an address of the user's own (`ollama`, `lmstudio`, `custom`, `custom-openai`): what was meant for this Mac never goes to a company.

Once the user saw text of an answer, a failed turn is not asked again on any model.

### Conversations

`Session::interrupt` ends a turn whose caller went away and throws away its late text, so none of it is in the next turn. When that takes longer than 1 s it returns false, and the caller takes another session. `Session::tokens` tells what the last turn used, and `Session::context` how much the model can hold (200,000 tokens until the AI says so).

## Variables

| Variable | Default | Meaning |
| --- | --- | --- |
| `ROBIN_BRAIN` | not set | `codex` or `claude`, for answers and drawing. |
| `ROBIN_HANDS_BRAIN` | not set | `claude` or `codex`, for tasks. `codex` runs both tiers on the warm app-server, with Claude as the fallback. Why Claude is the default: hands-eval scored 14/20 on `gpt-6.1-terra` against 19/20 on Claude (20 Dec 2026). If `claude` is not installed, tasks use Codex. Task audit records name the backend and model Hands actually use. |
| `ROBIN_HANDS_FAST`, `ROBIN_HANDS_STRONG`, `ROBIN_LOOK_MODEL`, `ROBIN_DIAGRAM_MODEL` | `haiku`, `sonnet`, `haiku`, `haiku` | Claude's models. |
| `ROBIN_CODEX_MODEL` | `gpt-6.1-terra` | Codex's model, for every role. |
| `ROBIN_CODEX_EFFORT` | `low` | Reasoning effort. A caller that asks for more gets it: the Hands strong tier asks for `medium`. It takes over when the fast tier gives two unusable answers, repeats an action or passes 4 steps. |
| `ROBIN_TEACH_MODEL` | `sonnet` | The Claude model for lesson turns ([TEACH.md](TEACH.md)), effort medium. On Codex lessons use `ROBIN_CODEX_MODEL` at medium effort. |
| `ROBIN_CODEX`, `ROBIN_CLAUDE` | PATH, then `/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin` | The programs. |

## Codex app-server

robind starts one `codex app-server` (stdio, JSON-RPC lines) when the daemon starts, if a role asks Codex, and keeps it running. If the process dies, robind restarts it after a backoff that starts at 1 s, doubles on each failure and stops growing at 60 s. It keeps trying until a start works, except when the user has to sign in first: then the next question tries again. A good turn resets the backoff. The app-server runs in its own process group, and robind kills the whole group when it lets the process go.

Protocol calls used (codex-cli 0.179, from `codex app-server generate-json-schema`):

1. `initialize` with `clientInfo`, then the `initialized` notification.
2. `account/read`. The account must be `type: "chatgpt"`. If it is missing (signed out) or is an API key, Codex counts as unavailable.
3. `thread/start` with `model` (each conversation its own: the picked one or `ROBIN_CODEX_MODEL`), `baseInstructions` (the role's system prompt replaces Codex's own), `approvalPolicy: "never"`, `sandbox: "read-only"` and `ephemeral: true`.
4. `turn/start` with `threadId`, `input` (`text` items, and `image` items as `data:` URLs, so no screenshot is written to disk) and `effort`. Replies stream as `item/agentMessage/delta`. The final text is the `agentMessage` in `item/completed`, and the turn ends with `turn/completed` (`status`).
5. `turn/interrupt` when a turn's future is dropped: a timeout, Esc, a cancelled ambient answer or a stopped drawing. A turn dropped before `turn/start` answered is interrupted as soon as its id arrives. A thread that goes on after a dropped turn first waits for that turn's `turn/completed`.
6. `thread/unsubscribe` when a conversation ends.

Each conversation is its own ephemeral thread, so a screenshot is in exactly one conversation. Ephemeral threads write nothing to disk. `thread/unsubscribe` does not unload an ended thread: it stayed listed in `thread/loaded/list` 40 s later (0.179; `thread/delete` and `thread/archive` refuse ephemeral threads). So after 25 conversations (`RECYCLE_AFTER`) new ones go to a fresh app-server, and the old process exits when its last open thread ends. An ended conversation therefore stays in that process's memory for at most about 25 more conversations. Starting a thread on the warm server takes 10 to 200 ms, so Look (2) and Hands (1) keep spare threads, but no warm-up turn is billed. The live diagram keeps one spare thread that did run its short warm-up turn, because that turn takes seconds: one turn at start, after each drawing, and every 4 hours. When that turn fails, Codex is not paused, and it is tried again after 10 minutes. When it failed before that turn (the app-server or the thread missed its start on a busy Mac) nothing was billed, and it is tried again after 5 s, then twice as long each time up to 10 minutes. That try starts the app-server when none is up. A start that fails for it sets no backoff, so the next question starts the app-server at once. While Codex is signed out or over its limit it is not tried. Robin looks at it once a minute and replaces it when its app-server was, so it does not keep an old process alive. Threads are not reused across questions. The live diagram keeps its own rule: a fresh thread, seeded with the graph, takes over after 12 turns.

### No tools, small context

- Robin runs the app-server with its own `CODEX_HOME` (`~/Library/Caches/Robin/codex`). That home loads no user `AGENTS.md`, skills, plugins, MCP servers or hooks. On every daemon start the directory and everything in it are set to 0700 (directories) and 0600 (files), and the app-server runs with umask 077.
- The app-server's environment is cleared. It gets only `HOME`, `PATH` (the `codex` binary's directory, `/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin`, `/usr/bin`, `/bin`), `CODEX_HOME`, `LANG` and `TMPDIR`. No API key, token or other secret from the user's shell reaches it.
- Settings live in Robin's `config.toml` in that home, rewritten on every daemon start (`codex::config_toml`). `--disable` flags did not stop the shell snapshot: a live Robin log showed `feature.shell_snapshot` true, and `shell_snapshots/*.sh` held the user's environment at 0644. With `shell_snapshot = false` in `config.toml`, `codex features list` shows it false. `unified_exec` stays true in 0.179 whatever is set (flag, `[features]` or `experimental_use_unified_exec_tool`), so `shell_tool` is off instead.
- Features off: `plugins apps shell_tool shell_snapshot unified_exec unified_exec_tty write_stdin_approval command_sessions_world_state multi_agent goals image_generation browser_use browser_use_external browser_use_full_cdp_access computer_use in_app_browser in_app_local_automation model_catalog_in_context view_image tool_suggest sleep_tool collaboration_modes code_mode_host code_mode_interrupt hooks deferred_tool_world_state defer_goal_tools incremental_tools incremental_tools_legacy skill_mcp_dependency_install tool_call_mcp_elicitation remote_plugin workspace_dependencies external_agent_memory_import daemon_auto_start`. Config: `include_permissions_instructions=false`, `include_environment_context=false`, `include_apps_instructions=false`, `include_collaboration_mode_instructions=false`, `web_search="disabled"`, `skills.bundled.enabled=false`, `cli_auth_credentials_store="file"`.

### Sign-in

Codex 0.179 has no setting for the path of `auth.json`, and the keyring store is per `CODEX_HOME`, so Robin cannot point its app-server at the user's sign-in directly. `auth.json` in Robin's home is a symlink to the user's own `~/.codex/auth.json` (or `$CODEX_HOME/auth.json`). Robin checks it before each app-server start:

- A missing link, or a link to another place, is (re)created. Removing a symlink never touches the file it points to.
- A regular file there means Codex replaced the link with its own copy. While that copy is newer than the user's file, it may hold the only sign-in that works: Robin leaves it as it is, logs `codex_auth_split` (a code only), answers on Claude and says so on one card per run, with the step below. Once the user's file is newer, the user has signed in again: Robin renames its copy to `auth.json.old-<time>` in the same folder and links again. It compares only the times of the files, reads neither, and never deletes a copy. Robin never writes to the user's `~/.codex`.

For the settings window, `sign_in.rs` asks each AI's own program whether it has an account (`codex login status`, `claude auth status --json`, 5 s at most, 20 s right after a sign-in) and runs its sign-in (`codex login`, `claude auth login`, 5 minutes at most, one at a time). The program opens the browser. Its output may name the account, so robind reads it for a few fixed words and drops it. Codex gets only `HOME`, `PATH`, `CODEX_HOME`, `LANG` and `TMPDIR`, with the user's own Codex home.

The risk: ChatGPT refresh tokens are single use. If Codex refreshes the tokens by writing a new file and renaming it over `auth.json`, the rename replaces the link, Robin's copy holds the new refresh token, and the user's own file keeps the used one. The user's Codex CLI is then signed out at its next refresh. Robin detects the split only after it happened. To fix it, run `codex login`, or press "Sign in to Codex" in Settings, Status, which shows "Sign-in out of sync". Robin links again when it next starts the app-server, at the latest with the next question.
- First-turn input for a one-line prompt, measured: 22.1k tokens with the user's config, 13.7k with features off, 9.4k with Robin's home alone, 5.4k with both. The rest is fixed Codex text: bundled-skill and multi-agent notes that no setting in 0.179 removes. It is cached after the first call.
- Robin still checks every turn. A turn that starts any item other than `userMessage`, `agentMessage`, `reasoning`, `plan` or `contextCompaction` (a command, a file change, an MCP or other tool call, a sub-agent, a web search, an image) is interrupted and fails with `tool_refused`. Every server request (approvals, tool calls) gets a JSON-RPC error. Robin runs every action itself, as before.
- Not covered by that check: with every feature above off, 0.179 still gives the model some tools that start no item. On 20 Dec 2026 a turn asked to use them really called `collaboration.list_agents` and `functions.request_user_input_async` (the app-server's own `codex.tool_result` log events), and Robin saw only `agentMessage` items. No setting found removes them. They run no command and read no file. `spawn_agent` was not tried; a sub-agent should start a `collabAgentToolCall` item, which Robin refuses.

### Fallback

This is what happens where a role has another AI to ask. When Codex is missing, signed out, backing off, or its first turn of a conversation fails, that conversation runs on the existing Claude path. Codex waits stay well below every caller's timeout (Look 20 s, Hands 30 s), so the Claude retry has time: a request waits at most 5 s, a start (launch, `initialize`, account check) 4 s, opening a conversation 6 s. A request on a process that already ended fails at once, and a pool drops warm threads of an ended process. A turn that fails on the sign-in (`codex_signed_out`) or the usage limit (`codex_limit`) sends new conversations to Claude for 5 minutes. A turn with no answer text after 10 s (20 s above low effort) stops with `codex_timeout` and sends them there for 1 minute. The app-server then starts again on its own, so new drawings return to Codex too. After a sign-in or limit pause it starts with the next question instead, or as soon as the settings window sees that the user signed in again. If `claude` is not installed, a slow turn has only its caller's timeout and does not pause Codex, and the app-server starts again on its own after any pause. While Codex is paused, pools drop their warm Codex threads. A pool also drops a warm `claude` that ended, and gives up on a warm-up after 30 s. When the other backend is not installed, the first one's limit, sign-in or connection error stays the reason. A usage limit and a needed sign-in show a card that names Codex or Claude, no network shows its own card, and a task ends at once on them. Both CLIs retry a failed connection for longer than the callers wait, so the second connection failure without an HTTP status in one turn ends it (`codex_offline`, `claude_offline`). The log says why once per outage with a code only, for example `robind: brain codex unavailable (codex_signed_out), using claude`, and says `brain codex back` when Codex works again. Hands work the other way round: Claude first, and Codex when Claude cannot open or fails the first turn. If the server refuses a request (`codex_error`, for example an idle thread it unloaded), robind first tries once more on a fresh Codex thread. A failure after the first turn is not retried on Claude, because Claude would not have the conversation so far. The live diagram asks the first of its models whose AI works. A drawing session whose AI died, did not answer or refused ends, and the next session runs on the other AI for 60 s. When only Codex can draw, a slow turn has only the drawing's own timeout, and after a crash the drawing waits until Codex starts again ("Waiting for Codex…"). It ends at once, with the reason, at a usage limit or a needed sign-in. A Codex pause counts for every role: after a turn without an answer, a role that asks only Codex fails with `codex_timeout` until the pause ends.

A model the AI does not know (`codex_no_model`, `claude_no_model`) and a busy server (`codex_busy`, `claude_busy`) fail that request only. They say nothing about the AI, so other requests still go to it. A task ends at once on an unknown model, a missing Codex (`codex_missing`) and an AI this version cannot use (`no_provider`). It asks a busy server again.

Logs and audit hold no content. Errors are codes (`codex_down`, `codex_timeout`, `codex_signed_out`, `codex_api_key`, `codex_auth_split`, `codex_limit`, `codex_offline`, `codex_no_model`, `codex_busy`, `codex_missing`, `claude_no_model`, `claude_busy`, `no_provider`, `claude_limit`, `claude_signed_out`, `claude_offline`, `no_claude`, `tool_refused`, `model`), and the server's error text is never kept. Audit records of kind `look`, `task`, `ambient`, `monitor` and `notify` gain `backend` (`codex` or `claude`) and `model`.

## Latency on this Mac (20 Dec 2026)

Model `gpt-6.1-terra`, effort low, ChatGPT sign-in. Text is a one-line strict-JSON decision. Image is one 1500x1000 PNG with "where is the Compose button" (all answers correct: `{"x":1310,"y":125}`). Each warm call was a fresh thread started after the previous call ended.

| Path | Text | Image |
| --- | --- | --- |
| `codex exec --ephemeral` (cold process each call, user config), 3 runs | 8.6, 8.9, 11.4 s | 10.7, 11.6, 13.2 s |
| app-server cold: process + `initialize` | 0.39 s | |
| app-server cold: first `thread/start` | 0.19 s | |
| app-server cold: first turn | 3.08 s | |
| app-server warm, 10 calls: p50 / p90 | 2.08 / 2.91 s (min 1.88, max 3.67) | 2.89 / 3.60 s (min 2.59, max 3.85) |
| `thread/start` on the warm server, p50 | 0.01 s | 0.02 s |

The warm app-server is about 4x faster than `codex exec`. The live tests (`cargo test -p robind --lib -- --ignored codex_live --nocapture --test-threads=1`; one of them kills the app-server, so they must not run in parallel) also pass through robind's own client: process, `initialize`, account check and thread in 1.9 s, a text turn in 2.4 s, the System Settings screenshot ("item below Bluetooth" answers `Network`) in 3.0 s, and a new turn after an interrupted one in 2.1 s. With the app-server killed under a warm pooled session, the next question was answered on Claude in 4.1 s (20 Dec 2026).

Hands on terra scored 14/20 in hands-eval against 19/20 for Haiku and Sonnet (20 Dec 2026, target 18), so Hands stays on Claude. Not measured:  Look accuracy on the look-eval set (`look-eval --cases …` now runs on the selected brain).
