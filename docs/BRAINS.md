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

## Providers with a key or an address

Claude and Codex sign in on their own and are not in this section. Every other model runs over HTTP from robind (`http.rs`, `http_model.rs`, table in `providers.rs`). All twelve rows, and OpenCode below, are untested: nobody ran them with a real key, so `provider_state.tested` is `false` for all of them. The tests use a loopback fake and fake keys only.

| id | wire | base URL | key header | default model | pictures |
| --- | --- | --- | --- | --- | --- |
| `anthropic` | Anthropic `/v1/messages` | `https://api.anthropic.com` | `x-api-key` | `claude-haiku-5-5` | yes |
| `minimax` | Anthropic | `https://api.minimax.io/anthropic` | `x-api-key` | `DeepSeek-Flash` | yes |
| `deepseek` | Anthropic | `https://api.deepseek.com/anthropic` | `x-api-key` | `deepseek-flash` | no |
| `kimi` | Anthropic | `https://api.moonshot.ai/anthropic` | `Authorization: Bearer` | `kimi-k2.7-code-highspeed` | yes |
| `openrouter` | Anthropic | `https://openrouter.ai/api` | Bearer | `deepseek/deepseek-v4.1-flash` | by model name |
| `openai` | OpenAI `/chat/completions` | `https://api.openai.com/v1` | Bearer | `gpt-5.4-mini` | yes |
| `gemini` | OpenAI | `https://generativelanguage.googleapis.com/v1beta/openai` | Bearer | `gemini-3.8-flash` | yes |
| `groq` | OpenAI | `https://api.groq.com/openai/v1` | Bearer | `openai/gpt-oss-120b` | by model name |
| `ollama` | Ollama `/api/chat` | `http://localhost:11434` | none | `qwen3.6:27b-q4_K_M` | by model name |
| `lmstudio` | OpenAI | `http://localhost:1234/v1` | none | none | by model name |
| `custom` | Anthropic | the user's address | `x-api-key` or Bearer | none | by model name |
| `custom-openai` | OpenAI | the user's address | Bearer | none | by model name |

"By model name" means pictures go to a model whose name says it sees them (`-vl`, `vision`, `gemma3`, `gemma4`, `gpt-5`, `gemini`, `claude` and similar). `providers.<id>.images` (`on`, `off`, `auto`) overrides it. A model that gets no pictures is refused for tasks and answers (`<id>_no_images`) and stays on drawing only.

### Consent and the key

The Keychain holds both. Service `Robin provider`, account `<id> <scheme://host:port>`, so a key or an approval belongs to one address. The value is the key, or `none` (the user approved this address without a key), or `network` (the user also allows plain http to a machine on their own network, never together with a key). No item for the current address means `not_approved`, or `no_key` for a provider whose address is fixed. A changed address in `settings.json` finds no item, so nothing is sent to it until the user approves it in Settings. The values `none` and `network` are this version's convention and the app (PK6) must write them the same way. robind reads the item with `/usr/bin/security` (the key is never in argv), keeps it 300 s, and drops it on a 401 and on `provider_key_changed`. An entry in `providers` that does not parse (bad address, userinfo, a scheme other than http or https) makes that provider unavailable. robind does not guess another address.

### What robind sends and refuses

- `https` goes anywhere. Plain `http` goes only to loopback, or to a private-network address with the `network` item, and never carries a key. A name that resolves to another place is refused after the lookup.
- Redirects are not followed (`<id>_moved`). `Accept-Encoding` is `identity`. A response over 8 MiB is `<id>_too_large`.
- Timeouts: connect 3 s, response head 30 s, 20 s without a byte.
- An end mark is required: a stream that stops without `message_stop`, `[DONE]` or `done:true` is an error, as are an output-limit stop, an error inside a 200 and an empty answer.
- `<think>` text and reasoning fields are never shown. DeepSeek `invoke name="..."` lines are unpacked.
- Setup sends nothing. A conversation sends only when a question or task starts. `provider_test` sends the fixed line "Reply with the word ok.", never the user's content, and `provider_models` sends a GET.
- Logs and audit hold the provider id, an error code, counts and times, never a key, address path, body or text.

### Errors and retries

Codes are `<id>_<what>`: `no_key`, `bad_key`, `not_approved`, `no_credit`, `limit`, `busy`, `offline`, `moved`, `not_running`, `no_model`, `no_images`, `tls`, `too_large`, `model`. A request is retried only before any text came and only for `busy`, `limit` and `offline`: at most twice, after about 0.4 s and 1.2 s, within 6 s. `Retry-After` up to 3 s is waited for, a longer one is not. A request that has another model after it in the chain is retried once only, so the next model gets its turn sooner. A provider with its own address (`ollama`, `lmstudio`, `custom`, `custom-openai`) never falls back to another model without the user's click.

### Effort and context, learned

- `reasoning_effort` goes only on the OpenAI-style wire of `openai`, `gemini`, `groq` and `custom-openai`, and only when the caller or the setting `effort` asked for `low`, `medium` or `high`. Anthropic-style rows and Ollama have no such field in their body, and no other row is sent it.
- A 400 or 422 whose text names `reasoning_effort` is asked again at once, in the same turn, and never counts as a retry. When it names the field as unknown or unsupported, the field is left out from then on. When it refuses the value, the next level is the lowest to try (`low`, `medium`, `high`, then none). What was learned is kept by provider, address and model, only for this run of robind, and holds ids and a level: no text. A new address or another model starts over.
- A 400 that says the model cannot hold the request (`too_large` before any text) halves the context robind assumes for that model (16,000 to 8,000, and again at a later turn, down to 2,000 at the least), asks again once with the older turns left out, and remembers the number the same way. The context never goes up from a guess.
- The context of a model is the table's number (`Row::context`), else 16,000. No row has a number from the provider's documents yet, so the table holds only Ollama's 16,384, which is what Ollama is asked for. A number goes into the table only when it comes from the provider's own document.

### OpenCode (optional, untested)

`opencode` is a provider the user can pick (`opencode/<model>` or `opencode/<company>/<model>`; the company is `opencode` when none is named). Nobody ran it with the real program. The code was written from the contract the parent read from opencode.ai (the CLI, permissions, build API and OpenAPI pages) and tested against a substitute server that is this repo's own test binary. It is in `opencode.rs` and not in `TABLE`, so nothing that walks the table asks it.

When it runs:

- Only inside a turn of a conversation whose model the user picked, after consent. Opening a conversation, a warm spare, `provider_models`, `provider_test`, setup, the state of Settings and a fallback never start it. No chain falls back to it, and a pick of it never falls back to another AI, with or without `model_fallback`.
- Consent is a Keychain item of service `Robin provider`, account `opencode local:<company>`, value `none`. It is for one model company, and the app writes it as it writes the other items, then sends `provider_key_changed {provider:"opencode"}`. Any other value is no consent. It is read again at the start of each turn, so taking it back stops the next turn before any request.
- The program is found without being run (`ROBIN_OPENCODE`, PATH, `~/.opencode/bin`, `~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin`) and only when no other user can change it (`safe_program`). It is never started with `--help` or `--version`.

What contains it:

- One `opencode serve --hostname 127.0.0.1 --port <port>` per robind, shared by its conversations, in its own process group, with stdin, stdout and stderr closed. Its folder is `$TMPDIR/robin-opencode-<random>`, mode 0700, with an empty working folder and its own `HOME`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME`, `XDG_CACHE_HOME` and `TMPDIR`. Its environment is cleared and holds those, `PATH=/usr/bin:/bin`, `LANG` and `OPENCODE_PASSWORD`. It sees none of the user's files, configuration, credentials, plugins or MCP servers, and has no credentials of its own: only a model company that needs none can answer. Folders of an earlier robind that was killed are removed when one starts, when they are older than an hour.
- The password is 32 random bytes in hex. It is in the child's environment and in an `Authorization: Basic` header (`opencode` is the user name) that only `Auth::Local` writes, and only to a loopback address written as an address. It is in no argument, file, log or error.
- Before the password is sent, `lsof` must show that a process of the server's group listens on `127.0.0.1` on that port, and a request without the password must be answered 401. Otherwise the group is killed and the turn fails with `opencode_unverified`. A program that ends or never listens fails with `opencode_down` or `opencode_offline`.
- Each session is created with `agent: "plan"`, `location.directory` the empty working folder, the model and company that were allowed, and `permissions` `[{"action":"*","resource":"*","effect":"deny"}]`. The session the server describes must show the same folder, the same deny rule and, when it names one, the same model. Otherwise the turn fails with `opencode_unverified` and no question is sent.
- The question is sent with `prompt` (the system text only in the first one), then `wait`, then the messages are read. The answer is the last assistant message that is new in this turn and comes after this turn's own user message, is complete (`time.completed` set), has no `error`, and whose `finish` is `stop` or `end_turn` when it has one. Its `text` parts are the answer. `reasoning` parts are dropped. Any other kind of part (a tool, a file, a sub-task) fails the turn with `opencode_tool_refused`. A turn without such a message is `opencode_model`. The answer then goes through the same reader as the HTTP wires (`<think>` removed, DeepSeek markup unpacked) and the same parser as everything else. Nothing is parsed from a tool.
- A turn whose caller went away is stopped with `interrupt` before the next question and by `Session::interrupt`. A conversation that failed is not used again. The server ends, with its whole process group, and its folder goes when the last conversation that used it is dropped. Pictures go as `data:` files only when `providers.opencode.images` is `on`, because how the real server takes them is not known.
- A turn takes 120 s at most. Errors are `opencode_<what>` codes (`not_approved`, `not_running`, `no_model`, `no_images`, `unverified`, `down`, `offline`, `busy`, `limit`, `tool_refused`, `model`), and the log holds the code only.

What the settings client sees: `providers` has an entry `{"id":"opencode","state":...,"has_key":false,"origin":null,"approved":...,"where":"internet","tested":false}`. `state` is `not_running` while no usable program is found, `not_approved` without the consent item, a code after a failed turn, else `ready`. `where` is `internet` because the model company is. The picker row is `opencode/<model>` in the group `OpenCode`, for drawing only unless `images` is `on`.

Unproven until a live run: the field names of the session and message items that `opencode.rs` reads (`data.id`, `data.location.directory`, `data.permissions`, `data.model`, `time.completed`, `error`, `finish`, `content[].type`), that `plan` and the deny rule really stop every tool, that a server without any credentials answers a free model, that `lsof -g` sees the real server's listener, and that `--hostname 127.0.0.1` does not also open another address. A real server that words any of these differently is refused, not guessed.

### Not done yet

No connection reuse (each turn pays a TCP and TLS handshake), no context size from a provider's document (16,000 counts, Ollama 16,384), no learned effort for the Anthropic-style wires or for Ollama's `think`, learned effort and context are not saved over a restart, `provider_test` and `provider_models` refuse `opencode` (they would start it), and the settings state still reports two signed-in AIs in `ai`, with the providers in `providers`.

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
