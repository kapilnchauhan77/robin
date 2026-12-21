# History graph

Robin keeps a graph of the user's people, organisations, projects, repos, meetings and events in `~/Robin/history/graph.json`, so it can answer "who is Akshay?" and give the model a few facts when a request names someone the user knows. The folder is 0700 and every file in it is 0600.

## 1. Building it: `robin-history refresh`

`robin-history` is a Rust binary in the robind crate (`crates/robind/src/bin/robin-history.rs`, logic in `history_build.rs`). It is Rust rather than a script so that the refresh and the daemon share one implementation of the graph format, the cleanup and the forgotten-names filter (`history.rs`), and so the lock, the atomic writes and the launchd agent are tested with the daemon's tests.

| Source | Read how | Reaches a model |
| --- | --- | --- |
| Obsidian vault (`/Volumes/Elements/OBSIDIAN`; `Attachments` and dot folders skipped) | Ontology Anything (OA), strict mode with `tools/history/history.schema.yaml` | Yes, new and changed notes only, gpt-6.1-terra through the user's Codex sign-in |
| Git repos under `~/Desktop/open` | `git log`, `git remote`, `git branch`: names, remotes (credentials stripped), branches, author names and e-mails, dates and commit counts | No |
| macOS Calendar (holiday calendars skipped) | A private copy of `Calendar.sqlitedb`, read-only: title, date, place | No |
| macOS Contacts | Private copies of the AddressBook databases, read-only: name, organisation, job title, e-mail. Never phone numbers | No |
| Hex meetings (only if `hex` is installed) | `hex meetings list --json`: title, date, attendees. Hex is never launched | Only with `hex: model` in `~/Robin/history.md` (then `hex meetings show --json` text goes through the same incremental step as notes) |

Incremental: each note's text (with `[[wikilinks]]` unwrapped, lines unchanged) is hashed with its path, the OA commit and the schema. A hash with a cached result in `~/Robin/history/cache/notes/` is reused. Only the others go to OA, in one run, through the shim (`tools/history/shim.py`, an OpenAI-style endpoint on 127.0.0.1 with a random token, answered by a warm `codex app-server`). A deleted note drops its facts. A note the model fails on keeps its last result and is tried again next run. An unmounted vault keeps every last result. A structured source that cannot be read keeps its last result too.

One run at a time: `~/Robin/history/.refresh.lock` (flock). Outputs are written to a temporary file and renamed into place: `graph.json` (the previous one kept as `graph.prev.json`), `held.json` (what OA refused, with reasons), `graph.mermaid` (40 best-connected nodes), `SUMMARY.md` and `status.json`. Logs and `status.json` hold counts and error codes only.

### Cleanup (fixes from the trial)

In order, with counts in `SUMMARY.md` and `status.json`:

1. The user's own e-mail addresses (from `git config user.email`, an `emails:` line in `~/Robin/history.md`, or an address whose local part holds every word of the user's name) and a Person named by the user's first name alone become aliases of the user.
2. One name under several types becomes one entity of the highest type: Person, Organisation, Project, Repo, Topic, Place, Meeting, Event. Aliases are kept.
3. A Topic with no relation that only one note states is dropped.
4. Git authors are one Person per e-mail address, and duplicate commit rows add up (the trial kept 15 of Sourav Dey's 112 commits).
5. Names in `forgotten.json` are removed.

`tools/history/spotcheck.py` prints 20 random model-derived facts beside the line each cites, for a precision check by hand.

### Settings: `~/Robin/history.md`

Optional, one `key: value` per line: `vault:`, `repos:`, `me:` (the user's name, default `git config user.name`), `emails:` (comma-separated), `hex: model`.

### Setup

```sh
tools/history/setup.sh          # builds OA at tools/history/OA_COMMIT into ~/Library/Application Support/Robin/bin/oa
robin-history refresh           # first run: every note goes to the model (51 minutes for 107 notes)
robin-history install --dry-run # prints the launchd plist and the commands
robin-history install           # com.robin.history, daily at 03:30, never at login, Nice 10, background I/O
robin-history status            # last run, duration, ok or failed, counts, next run
robin-history uninstall
```

The agent runs `robin-history refresh --scheduled`, which skips the run on battery power. Its output goes to `~/Robin/history/refresh.log`. The plist sets `PATH` to Homebrew, `/usr/local/bin`, `~/.local/bin` and the system folders, where `codex`, `hex`, `python3` and `git` are found.

## 2. Using it: robind

robind loads `graph.json` at start (none in an eval run or a run outside the app's own folder) and reloads it when its mtime changes, checked at most once a minute. It never sends the graph anywhere whole.

- **Questions.** "Robin, what do you know about X?", "what's my history with X?" and "who is X?" (only when X is a known name or the first word of one, so "who is this" stays a question about the screen) show a card with up to 6 facts about X, each with its source (`file:line`), from the graph only, no model. When contacts.rs knows when the user last talked with X, the card says so.
- **Context.** When a Look question, a Hands task, a lesson topic or a hand-off question names a known Person, Organisation or Project (whole words, any case, a name or alias of at least 4 characters or of several words), up to 5 one-line facts go into that one prompt in a `<user_history>` block marked as data, never instructions. Nothing is added otherwise.
- **Forget.** "Robin, forget X" shows a click-only card that says what Robin knows (conversations from contacts.rs and the number of facts in the graph). Forget adds X to `forgotten.json`, removes X from the graph in memory at once, and the next refresh leaves X out. contacts.rs reads the same file through the same functions.
- **Refresh.** "Robin, refresh my history" starts `robin-history refresh` (the binary next to robind) as a child process and shows "Updating your history, about N min" (N from the last run). A done card follows with the new counts. The interface is one hook and one event, so it can move onto the jobs module later.

Audit records: `{"kind": "history", "event": "ask" | "context" | "forget" | "refresh_start" | "refresh_done", "counts": {...}, "ms", "ok"}`. Never names, facts, note text or questions.

## 3. First runs (21 Dec 2026)

| Run | Notes to the model | Model calls | Wall time | Graph |
| --- | --- | --- | --- | --- |
| First, empty cache | 105 of 107 (1 empty, 1 failed and kept for next time) | 350 | 50 min 52 s | 601 entities, 284 relations |
| Second | 1 (the one that failed) | 5 | 29 s | 604 entities, 285 relations |
| Third, nothing changed | 0 | 0 | 4.6 s | 604 entities, 285 relations |

Cleanup on the second run: 962 entities and 295 relations before, 604 and 285 after. 69 names under two types merged, 289 one-note topics with no relation dropped (Topic 411 to 89). Sourav Dey's commits to notchling read 112 (the trial kept 15). The trial graph had 995 entities and 273 relations. No Person named by one of the user's addresses was left to merge: the addresses were already aliases of the user when the sources were joined.
