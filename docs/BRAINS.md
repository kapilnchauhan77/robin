# Brains: which model answers

Every model call in robind (Look, both Hands tiers, ambient detect and answer, the running user monitor, the notification summary and the live diagram) goes through `brain.rs`. Everything except Hands runs on Codex by default. Hands runs on Claude (`ROBIN_HANDS_BRAIN`). Suggestion cards use no model.

| Setting | Default | Meaning |
| --- | --- | --- |
| `brain` in `~/Robin/settings.json`, or `ROBIN_BRAIN` | `codex` | `codex` uses OpenAI through the user's Codex CLI. `claude` uses `claude -p` as before. `ROBIN_BRAIN` wins over the file. Read at start: a later change waits for a restart ([PROTOCOL.md](PROTOCOL.md), Settings). |
| `ROBIN_HANDS_BRAIN` | `claude` | Where both Hands tiers run. `claude` is `claude -p` with Haiku (fast, low effort) and Sonnet (strong, medium effort), set by `ROBIN_HANDS_FAST` and `ROBIN_HANDS_STRONG`. `codex` runs them on the warm app-server like every other role. Read once at start. If `claude` is not installed, Hands use Codex and the log says `robind: hands claude unavailable (no_claude), using codex` once. If `claude` is signed out or at its limit, the conversation moves to Codex (see Fallback). Task audit records name the backend and model Hands actually use. Why Claude: hands-eval scored 14/20 on `gpt-6.1-terra` against 19/20 on Claude (20 Dec 2026). |
| `ROBIN_CODEX_MODEL` | `gpt-6.1-terra` | The model for every role. The Claude model settings (`ROBIN_LOOK_MODEL`, `ROBIN_HANDS_FAST`, ...) apply only on Claude. |
| `ROBIN_CODEX_EFFORT` | `low` | Reasoning effort. A caller that asks for more gets it: the Hands strong tier asks for `medium`. It takes over when the fast tier gives two unusable answers, repeats an action or passes 4 steps. |
| `ROBIN_TEACH_MODEL` | `sonnet` | The Claude model for lesson turns ([TEACH.md](TEACH.md)), effort medium. On Codex lessons use `ROBIN_CODEX_MODEL` at medium effort. |
| `ROBIN_CODEX` | PATH, then `/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin` | The `codex` binary. |

## Codex app-server

robind starts one `codex app-server` (stdio, JSON-RPC lines) when the daemon starts and keeps it running. If the process dies, robind restarts it after a backoff that starts at 1 s, doubles on each failure and stops growing at 60 s. It keeps trying until a start works, except when the user has to sign in first: then the next question tries again. A good turn resets the backoff. The app-server runs in its own process group, and robind kills the whole group when it lets the process go.

Protocol calls used (codex-cli 0.179, from `codex app-server generate-json-schema`):

1. `initialize` with `clientInfo`, then the `initialized` notification.
2. `account/read`. The account must be `type: "chatgpt"`. If it is missing (signed out) or is an API key, Codex counts as unavailable.
3. `thread/start` with `model`, `baseInstructions` (the role's system prompt replaces Codex's own), `approvalPolicy: "never"`, `sandbox: "read-only"` and `ephemeral: true`.
4. `turn/start` with `threadId`, `input` (`text` items, and `image` items as `data:` URLs, so no screenshot is written to disk) and `effort`. Replies stream as `item/agentMessage/delta`. The final text is the `agentMessage` in `item/completed`, and the turn ends with `turn/completed` (`status`).
5. `turn/interrupt` when a turn's future is dropped: a timeout, Esc, a cancelled ambient answer or a stopped drawing. A turn dropped before `turn/start` answered is interrupted as soon as its id arrives.
6. `thread/unsubscribe` when a conversation ends.

Each conversation is its own ephemeral thread, so a screenshot is in exactly one conversation. Ephemeral threads write nothing to disk. `thread/unsubscribe` does not unload an ended thread: it stayed listed in `thread/loaded/list` 40 s later (0.179; `thread/delete` and `thread/archive` refuse ephemeral threads). So after 25 conversations (`RECYCLE_AFTER`) new ones go to a fresh app-server, and the old process exits when its last open thread ends. An ended conversation therefore stays in that process's memory for at most about 25 more conversations. Starting a thread on the warm server takes 10 to 200 ms, so Look (2) and Hands (1) keep spare threads, but no warm-up turn is billed. The live diagram keeps one spare thread that did run its short warm-up turn, because that turn takes seconds: one turn at start, after each drawing, and every 4 hours. When that turn fails, Codex is not paused, and it is tried again after 10 minutes. Robin looks at it once a minute and replaces it when its app-server was, so it does not keep an old process alive. Threads are not reused across questions. The live diagram keeps its own rule: a fresh thread, seeded with the graph, takes over after 12 turns.

### No tools, small context

- Robin runs the app-server with its own `CODEX_HOME` (`~/Library/Caches/Robin/codex`). That home loads no user `AGENTS.md`, skills, plugins, MCP servers or hooks. On every daemon start the directory and everything in it are set to 0700 (directories) and 0600 (files), and the app-server runs with umask 077.
- The app-server's environment is cleared. It gets only `HOME`, `PATH` (the `codex` binary's directory, `/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin`, `/usr/bin`, `/bin`), `CODEX_HOME`, `LANG` and `TMPDIR`. No API key, token or other secret from the user's shell reaches it.
- Settings live in Robin's `config.toml` in that home, rewritten on every daemon start (`codex::config_toml`). `--disable` flags did not stop the shell snapshot: a live Robin log showed `feature.shell_snapshot` true, and `shell_snapshots/*.sh` held the user's environment at 0644. With `shell_snapshot = false` in `config.toml`, `codex features list` shows it false. `unified_exec` stays true in 0.179 whatever is set (flag, `[features]` or `experimental_use_unified_exec_tool`), so `shell_tool` is off instead.
- Features off: `plugins apps shell_tool shell_snapshot unified_exec unified_exec_tty write_stdin_approval command_sessions_world_state multi_agent goals image_generation browser_use browser_use_external browser_use_full_cdp_access computer_use in_app_browser in_app_local_automation model_catalog_in_context view_image tool_suggest sleep_tool collaboration_modes code_mode_host code_mode_interrupt hooks deferred_tool_world_state defer_goal_tools incremental_tools incremental_tools_legacy skill_mcp_dependency_install tool_call_mcp_elicitation remote_plugin workspace_dependencies external_agent_memory_import daemon_auto_start`. Config: `include_permissions_instructions=false`, `include_environment_context=false`, `include_apps_instructions=false`, `include_collaboration_mode_instructions=false`, `web_search="disabled"`, `skills.bundled.enabled=false`, `cli_auth_credentials_store="file"`.

### Sign-in

Codex 0.179 has no setting for the path of `auth.json`, and the keyring store is per `CODEX_HOME`, so Robin cannot point its app-server at the user's sign-in directly. `auth.json` in Robin's home is a symlink to the user's own `~/.codex/auth.json` (or `$CODEX_HOME/auth.json`). Robin checks it before each app-server start:

- A missing link, or a link to another place, is (re)created. Removing a symlink never touches the file it points to.
- A regular file there means Codex replaced the link with its own copy. Robin leaves the file as it is, logs `codex_auth_split` (a code only), answers on Claude and says so on one card per run, with the steps below. Robin never writes to the user's `~/.codex`.

The risk: ChatGPT refresh tokens are single use. If Codex refreshes the tokens by writing a new file and renaming it over `auth.json`, the rename replaces the link, Robin's copy holds the new refresh token, and the user's own file keeps the used one. The user's Codex CLI is then signed out at its next refresh. Robin detects the split only after it happened. To fix it, sign in again with `codex login` and delete `~/Library/Caches/Robin/codex/auth.json`. Robin links it again on the next start.
- First-turn input for a one-line prompt, measured: 22.1k tokens with the user's config, 13.7k with features off, 9.4k with Robin's home alone, 5.4k with both. The rest is fixed Codex text: bundled-skill and multi-agent notes that no setting in 0.179 removes. It is cached after the first call.
- Robin still checks every turn. A turn that starts any item other than `userMessage`, `agentMessage`, `reasoning`, `plan` or `contextCompaction` (a command, a file change, an MCP or other tool call, a sub-agent, a web search, an image) is interrupted and fails with `tool_refused`. Every server request (approvals, tool calls) gets a JSON-RPC error. Robin runs every action itself, as before.
- Not covered by that check: with every feature above off, 0.179 still gives the model some tools that start no item. On 20 Dec 2026 a turn asked to use them really called `collaboration.list_agents` and `functions.request_user_input_async` (the app-server's own `codex.tool_result` log events), and Robin saw only `agentMessage` items. No setting found removes them. They run no command and read no file. `spawn_agent` was not tried; a sub-agent should start a `collabAgentToolCall` item, which Robin refuses.

### Fallback

When Codex is missing, signed out, backing off, or its first turn of a conversation fails, that conversation runs on the existing Claude path. Codex waits stay well below every caller's timeout (Look 20 s, Hands 30 s), so the Claude retry has time: a request waits at most 5 s, a start (launch, `initialize`, account check) 4 s, opening a conversation 6 s. A request on a process that already ended fails at once, and a pool drops warm threads of an ended process. A turn that fails on the sign-in (`codex_signed_out`) or the usage limit (`codex_limit`) sends new conversations to Claude for 5 minutes. A turn with no answer text after 10 s (20 s above low effort) stops with `codex_timeout` and sends them there for 1 minute. The app-server then starts again on its own, so new drawings return to Codex too. After a sign-in or limit pause it starts with the next question instead, or as soon as the settings window sees that the user signed in again. If `claude` is not installed, a slow turn has only its caller's timeout and does not pause Codex, and the app-server starts again on its own after any pause. While Codex is paused, pools drop their warm Codex threads. A pool also drops a warm `claude` that ended, and gives up on a warm-up after 30 s. When the other backend is not installed, the first one's limit, sign-in or connection error stays the reason. A usage limit and a needed sign-in show a card that names Codex or Claude, no network shows its own card, and a task ends at once on them. Both CLIs retry a failed connection for longer than the callers wait, so the second connection failure without an HTTP status in one turn ends it (`codex_offline`, `claude_offline`). The log says why once per outage with a code only, for example `robind: brain codex unavailable (codex_signed_out), using claude`, and says `brain codex back` when Codex works again. Hands work the other way round: Claude first, and Codex when Claude cannot open or fails the first turn. If the server refuses a request (`codex_error`, for example an idle thread it unloaded), robind first tries once more on a fresh Codex thread. A failure after the first turn is not retried on Claude, because Claude would not have the conversation so far. The live diagram uses Codex while the app-server is up and Claude otherwise. A drawing session whose app-server died or did not answer ends, and the next session runs on Claude for 60 s.

Logs and audit hold no content. Errors are codes (`codex_down`, `codex_timeout`, `codex_signed_out`, `codex_api_key`, `codex_auth_split`, `codex_limit`, `codex_offline`, `claude_limit`, `claude_signed_out`, `claude_offline`, `no_claude`, `tool_refused`, `model`), and the server's error text is never kept. Audit records of kind `look`, `task`, `ambient`, `monitor` and `notify` gain `backend` (`codex` or `claude`) and `model`.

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
