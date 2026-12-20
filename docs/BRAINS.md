# Brains: which model answers

Every model call in robind (Look, both Hands tiers, ambient detect and answer, the running user monitor, the notification summary and the live diagram) goes through `brain.rs`. Suggestion cards use no model.

| Setting | Default | Meaning |
| --- | --- | --- |
| `ROBIN_BRAIN` | `codex` | `codex` uses OpenAI through the user's Codex CLI. `claude` uses `claude -p` as before. |
| `ROBIN_CODEX_MODEL` | `gpt-6.1-terra` | The model for every role. The Claude model settings (`ROBIN_LOOK_MODEL`, `ROBIN_HANDS_FAST`, ...) apply only on Claude. |
| `ROBIN_CODEX_EFFORT` | `low` | Reasoning effort. A caller that asks for more gets it: the Hands strong tier asks for `medium`. It takes over when the fast tier gives two unusable answers, repeats an action or passes 4 steps. |
| `ROBIN_CODEX` | PATH, then `/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin` | The `codex` binary. |

## Codex app-server

robind starts one `codex app-server` (stdio, JSON-RPC lines) when the daemon starts and keeps it running. If the process dies, robind restarts it after a backoff that starts at 1 s, doubles on each failure and stops growing at 60 s. A good turn resets the backoff.

Protocol calls used (codex-cli 0.179, from `codex app-server generate-json-schema`):

1. `initialize` with `clientInfo`, then the `initialized` notification.
2. `account/read`. The account must be `type: "chatgpt"`. If it is missing (signed out) or is an API key, Codex counts as unavailable.
3. `thread/start` with `model`, `baseInstructions` (the role's system prompt replaces Codex's own), `approvalPolicy: "never"`, `sandbox: "read-only"` and `ephemeral: true`.
4. `turn/start` with `threadId`, `input` (`text` items, and `image` items as `data:` URLs, so no screenshot is written to disk) and `effort`. Replies stream as `item/agentMessage/delta`. The final text is the `agentMessage` in `item/completed`, and the turn ends with `turn/completed` (`status`).
5. `turn/interrupt` when a turn's future is dropped: a timeout, Esc, a cancelled ambient answer or a stopped drawing.
6. `thread/unsubscribe` when a conversation ends.

Each conversation is its own ephemeral thread, so a screenshot is in exactly one conversation. Ephemeral threads write nothing to disk. `thread/unsubscribe` does not unload an ended thread: it stayed listed in `thread/loaded/list` 40 s later (0.179; `thread/delete` and `thread/archive` refuse ephemeral threads). So after 25 conversations (`RECYCLE_AFTER`) new ones go to a fresh app-server, and the old process exits when its last open thread ends. An ended conversation therefore stays in that process's memory for at most about 25 more conversations. Starting a thread on the warm server takes 10 to 200 ms, so Look (2) and Hands (1) keep spare threads, but no warm-up turn is billed. Threads are not reused across questions. The live diagram keeps its own rule: a fresh thread, seeded with the graph, takes over after 12 turns.

### No tools, small context

- Robin runs the app-server with its own `CODEX_HOME` (`~/Library/Caches/Robin/codex`, mode 0700). That home loads no user `AGENTS.md`, skills, plugins, MCP servers or hooks. `auth.json` there is a symlink to the user's own `~/.codex/auth.json` (or `$CODEX_HOME/auth.json`), so both sides see the same sign-in. `OPENAI_API_KEY`, `CODEX_API_KEY` and `OPENAI_BASE_URL` are removed from the environment.
- Features off: `plugins apps shell_tool unified_exec multi_agent goals image_generation browser_use computer_use in_app_browser model_catalog_in_context view_image tool_suggest sleep_tool collaboration_modes code_mode_host code_mode_interrupt hooks deferred_tool_world_state defer_goal_tools incremental_tools incremental_tools_legacy skill_mcp_dependency_install`. Config: `include_permissions_instructions=false`, `include_environment_context=false`, `include_apps_instructions=false`, `include_collaboration_mode_instructions=false`, `web_search="disabled"`, `skills.bundled.enabled=false`, `cli_auth_credentials_store="file"`.
- First-turn input for a one-line prompt, measured: 22.1k tokens with the user's config, 13.7k with features off, 9.4k with Robin's home alone, 5.4k with both. The rest is fixed Codex text: bundled-skill and multi-agent notes that no setting in 0.179 removes. It is cached after the first call.
- Robin still checks every turn. A turn that starts any item other than `userMessage`, `agentMessage` or `reasoning` (a command, a tool, a sub-agent, a web search) is interrupted and fails with `tool_refused`. Every server request (approvals, tool calls) gets a JSON-RPC error. Robin runs every action itself, as before.

### Fallback

When Codex is missing, signed out, backing off, or its first turn of a conversation fails, that conversation runs on the existing Claude path. The log says why once per outage with a code only, for example `robind: brain codex unavailable (codex_signed_out), using claude`, and says `brain codex back` when Codex works again. If the server refuses a request (`codex_error`, for example an idle thread it unloaded), robind first tries once more on a fresh Codex thread. A failure after the first turn is not retried on Claude, because Claude would not have the conversation so far. The live diagram uses Codex while the app-server is up and Claude otherwise.

Logs and audit hold no content. Errors are codes (`codex_down`, `codex_timeout`, `codex_signed_out`, `codex_api_key`, `codex_limit`, `tool_refused`, `model`), and the server's error text is never kept. Audit records of kind `look`, `task`, `ambient`, `monitor` and `notify` gain `backend` (`codex` or `claude`) and `model`.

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

The warm app-server is about 4x faster than `codex exec`. The live test (`cargo test -p robind -- --ignored codex_live --nocapture`) also passes through robind's own client: process, `initialize`, account check and thread in 1.9 s, a text turn in 2.4 s, the System Settings screenshot ("item below Bluetooth" answers `Network`) in 3.0 s, and a new turn after an interrupted one in 2.1 s.

Not measured: how well Hands plans with terra compared with Haiku and Sonnet (re-run hands-eval), and Look accuracy on the look-eval set (`look-eval --cases …` now runs on the selected brain).
