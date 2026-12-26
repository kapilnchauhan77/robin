# History graph

Robin keeps a graph of the user's people, organisations, projects, repos, meetings and events in `~/Robin/history/graph.json`, so it can answer "who is Nikhil?" and give the model a few facts when a request names someone the user knows. The folder is 0700 and every file in it is 0600.

## 1. Building it: `robin-history refresh`

`robin-history` is a Rust binary in the robind crate (`crates/robind/src/bin/robin-history.rs`, logic in `history_build.rs`). It is Rust rather than a script so that the refresh and the daemon share one implementation of the graph format, the cleanup and the forgotten-names filter (`history.rs`), and so the lock, the atomic writes and the launchd agent are tested with the daemon's tests.

| Source | Read how | Reaches a model |
| --- | --- | --- |
| Obsidian vault (`/Volumes/Elements/OBSIDIAN`; `Attachments` and dot folders skipped) | Ontology Anything (OA), strict mode with `tools/history/history.schema.yaml` | Yes, new and changed notes only, gpt-6.1-terra through the user's Codex sign-in |
| Git repos under `~/Desktop/open` | `git log`, `git remote`, `git branch`: names, remotes (credentials stripped), branches, author names and e-mails, dates and commit counts | No |
| macOS Calendar (holiday calendars skipped) | A private copy of `Calendar.sqlitedb` and its write-ahead log (never the live `-shm` index), replayed in the copy: title, local date, place | No |
| macOS Contacts | Private copies of the AddressBook databases, read-only: name, organisation, job title, e-mail. Never phone numbers | No |
| Hex meetings (only if `hex` is installed) | `hex meetings list --json`: title, date, attendees. Hex is never launched | Only with `hex: model` in `~/Robin/history.md` (then `hex meetings show --json` text goes through the same incremental step as notes) |

Incremental: each note's text (with `[[wikilinks]]` unwrapped, lines unchanged) is hashed with its path, the OA commit, the schema, the conversion version (`CONVERT`) and the model. A hash with a cached result in `~/Robin/history/cache/notes/` is reused. Only the others go to OA, in one run, through the shim (`tools/history/shim.py`, an OpenAI-style endpoint on 127.0.0.1 with a random token, answered by a warm `codex app-server`). A deleted note drops its facts. A read error is never a deletion: a note that cannot be read (or is not UTF-8), a folder that cannot be listed, a vault that cannot be listed and a scan that finds no notes where the last run had some all keep their last results. A note the model fails on keeps its last result and is tried again next run. A structured source that cannot be read keeps its last result too, and so does a Hex meeting whose `show` fails. A git repo that git fails on keeps its own last facts while the others are read. One git or hex command may take 30 s. Then it is killed and counts as failed.

The shim's own cache (`cache/shim`) holds prompts with note text. After each OA run it keeps only the answers that run wrote or read. An answer that should be JSON and is not is refused (502) and never cached. Before the shim starts, robin-history creates Robin's Codex home (`~/Library/Caches/Robin/codex`) and its sign-in link when they are missing. When that fails, or the link was replaced ([BRAINS.md](BRAINS.md)), the notes keep their last results and `status.json` has the code (`codex_home`, `codex_auth_split`). When Codex is signed out, the shim starts it once and refuses the rest of the run's requests.

One run at a time: `~/Robin/history/.refresh.lock` (flock). Outputs are written to a temporary file and renamed into place: `graph.json` (the previous one kept as `graph.prev.json`), `held.json` (what OA refused, with reasons), `graph.mermaid` (40 best-connected nodes), `SUMMARY.md` and `status.json`. Logs and `status.json` hold counts and error codes only.

The shim (with its Codex) and OA each run in their own process group. The group is killed when the run ends, however it ends, and when robin-history gets SIGTERM, SIGINT or SIGHUP. One OA run may take at most 2 hours (`OA_TIMEOUT`). Then it is killed, and the notes it did not finish keep their last results and are tried again next run.

Exit codes: 0 every source and note read, 3 the graph was written but some note or meeting failed (it kept its last facts), 1 nothing was written, 75 another run holds the lock.

### Cleanup (fixes from the trial)

In order, with counts in `SUMMARY.md` and `status.json`:

1. The user's own e-mail addresses (from `git config user.email`, an `emails:` line in `~/Robin/history.md`, or an address whose local part holds every word of the user's name) and a Person named by the user's first name alone become aliases of the user. So does a Person with one of those addresses as `email`.
2. One name under several types becomes one entity of the highest type: Person, Organisation, Project, Place, Meeting, Event. Repos and Topics join only each other (Repo wins), so a repo or topic never becomes a Project. Aliases are kept.
3. A Topic with no relation that only one note states is dropped.
4. Git authors are one Person per e-mail address, and duplicate commit rows add up (the trial kept 15 of Sourav Dey's 112 commits). Git's placeholder names (Your Name, root, user, admin, unknown) and bots (`[bot]`, or "bot" as a word of the name or of the address's local part) are left out.

Entities are joined (when sources are combined and in step 2) by full names, multi-word aliases and e-mail addresses only. A multi-word name's one-word aliases (a first name, a git handle) never join it to anything, so Nikhil Sen and Nikhil Kumar stay two people.
5. Names in `forgotten.json` are removed, from `held.json` too. When that file is damaged the refresh stops (exit 1) and robind keeps the graph it has: a forgotten name never comes back because the list could not be read. contacts.rs records and shows nothing until then either. A card names the file to repair when the graph cannot load, when a refresh fails and when the user says "forget X". After the repair robind goes on without a restart.

`tools/history/spotcheck.py` prints 20 random model-derived facts beside the line each cites, for a precision check by hand.

### Settings: `~/Robin/history.md`

Optional, one `key: value` per line: `vault:`, `repos:`, `me:` (the user's name, default `git config user.name`), `emails:` (comma-separated), `hex: model`.

### Setup

```sh
tools/history/setup.sh          # builds OA at tools/history/OA_COMMIT into ~/Library/Application Support/Robin/bin/oa
robin-history refresh           # first run: every note goes to the model (51 minutes for 107 notes)
robin-history install --dry-run # prints the launchd plist and the commands
robin-history install           # creates ~/Robin/history (0700), then com.robin.history: daily at 03:30, never at login, Nice 10, background I/O
robin-history status            # last run, duration, ok or failed, counts, next run
robin-history uninstall
```

The agent runs `robin-history refresh --scheduled`, which skips the run on battery power. Its output goes to `~/Robin/history/refresh.log`. The plist sets `PATH` to Homebrew, `/usr/local/bin`, `~/.local/bin` and the system folders, where `codex`, `hex`, `python3` and `git` are found.

### Privacy permissions of the scheduled run

The launchd agent starts `robin-history` itself, so macOS privacy permissions (TCC) are checked against that binary, not against Robin.app. It does not get Robin.app's Calendar, Contacts or removable-volume access, even though it sits inside the app bundle. A refresh started by voice is different: robind starts it, robind runs under Robin.app, and the app's permissions apply.

What follows, until `robin-history` is given access itself:

- Calendar and Contacts cannot be copied. Each keeps its last result, and `robin-history status` shows `calendar: kept last (copy:PermissionDenied)` and the same for contacts (or `failed (...)` before any good run).
- The vault on `/Volumes/Elements` cannot be listed. Its notes keep their last results, and status shows `notes: vault not readable (not mounted or no access): kept last results`.
- Git repos under the home folder and Hex are not affected.
- The run exits 0 when nothing else failed, so a run that only kept last results is not reported as a failure. Status is where it shows.

To let the scheduled run read them, add `Robin.app/Contents/MacOS/robin-history` under System Settings, Privacy & Security, Full Disk Access (Calendar and Contacts files) and allow it removable volumes under Files & Folders. This was not tried on a machine yet: the agent has not been installed.

## 2. Using it: robind

robind loads `graph.json` at start (none in an eval run or a run outside the app's own folder) and reloads it when its mtime changes, checked at most once a minute. The file is read and parsed on a worker thread, never on the main loop. It never sends the graph anywhere whole.

- **Questions.** "Robin, what do you know about X?", "what's my history with X?" and "who is X?" go to history only when X is a name the graph knows (a person, organisation or project) or contacts.rs knows, or the first word of one. When a first word fits several, the card lists them and asks for the full name. Anything else ("who is this", "what do you know about quantum computing") stays a question for Look. The card shows up to 6 facts about X, each with its source (`file:line`), from the graph only, no model. When contacts.rs knows when the user last talked with X, the card says so.
- **Context.** When a Look question, a Hands task, a lesson topic or a hand-off question names a known Person, Organisation or Project, up to 5 one-line facts go into that one prompt in a `<user_history>` block marked as data, never instructions. A name counts as whole words (also with a possessive "'s"), by its full name or a multi-word alias (never a git handle). A one-word name must be written capitalised, be at least 4 characters and not be a common word ("Work", "Robin"). Every fact is one line of at most 160 characters with no `<` or `>`, so a meeting title cannot close the block or add lines. A hand-off carries the facts set with its own question, through its card, which says how many: a cancelled card drops them, and research jobs and document questions get none. Nothing is added otherwise.
- **Forget.** "Robin, forget X" finds X the way a question does ("Nikhil" finds Nikhil Sen) and the click-only card names that entity, with what Robin knows (conversations from contacts.rs and the number of facts in the graph). When several known names fit, a card lists them and asks for the full name, and nothing is forgotten, also when a chat has exactly the name said. Forget adds the name as said, the entity's name, its multi-word aliases and its e-mail addresses to `forgotten.json`. Its one-word aliases are not added, because other people may share them. "Forget" in the settings window's list of names means that chat: a person of the graph goes with it only when the name is exactly theirs. When the graph has no such person, the name is added as `chat:<name>`: it hides the conversations, keeps a person of exactly that name out of later refreshes, and leaves everyone and everything else in the graph. The conversations with any of these names go too. Any Person named only by the first word of a forgotten full name goes too, and so does any meeting, event or topic whose name contains a forgotten full name or e-mail address. Everything else that stays (a project, a relation) loses the properties, aliases, evidence and source paths that contain one. A project or organisation keeps its own name, and a forgotten one-word name is not searched for in other text, because others may share it. On disk, `graph.json` is rewritten without them, `held.json` without the items that name them, `graph.mermaid` and `SUMMARY.md` are written again and `graph.prev.json` is deleted. Then the graph in memory loses them. When a file cannot be written, the card says that not everything was removed, and "forget X" can be said again. robind also removes what is left of a forgotten name from the conversation files at its next write and at its next start. The per-note cache still holds them, but every refresh applies `forgotten.json` before writing. contacts.rs reads the same file through the same functions.
- **Refresh.** "Robin, refresh my history" starts `robin-history refresh` (the binary next to robind) as a child process and shows "Updating your history, about N min" (N from the last run). A done card follows with the new counts, once an answer on screen has gone. Exit code 3 reads as updated with the number of notes that could not be read, and exit code 1 shows a failure card. The card also says when the vault was not reachable and when Ontology Anything is not installed. The interface is one hook and one event, so it can move onto the jobs module later.

Audit records: `{"kind": "history", "event": "ask" | "context" | "forget" | "refresh_start" | "refresh_done", "counts": {...}, "ms", "ok"}`. Never names, facts, note text or questions.

## 3. First runs (21 Dec 2026)

| Run | Notes to the model | Model calls | Wall time | Graph |
| --- | --- | --- | --- | --- |
| First, empty cache | 105 of 107 (1 empty, 1 failed and kept for next time) | 350 | 50 min 52 s | 601 entities, 284 relations |
| Second | 1 (the one that failed) | 5 | 29 s | 604 entities, 285 relations |
| Third, nothing changed | 0 | 0 | 4.6 s | 604 entities, 285 relations |

Cleanup on the second run: 962 entities and 295 relations before, 604 and 285 after. 69 names under two types merged, 289 one-note topics with no relation dropped (Topic 411 to 89). Sourav Dey's commits to notchling read 112 (the trial kept 15). The trial graph had 995 entities and 273 relations. No Person named by one of the user's addresses was left to merge: the addresses were already aliases of the user when the sources were joined.
