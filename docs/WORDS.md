# Words in: pause, joining and the router

How Robin decides when a sentence is done, what a later piece of it means, and where a request goes. Code: `crates/robind/src/route.rs` (pure), `engine.rs` (the wiring), `native/macos/Robin/Sources/Ears.swift` (the pause). Wire messages are in [PROTOCOL.md](PROTOCOL.md) (`typed`, `typed_ok`, `listen`, `heard`).

## 1. The pause

`speech_pause_ms` (400 to 2000, default 700) is how long quiet must last before a sentence is sent. `Ears.quietMs` decides, by what was said so far:

| Words so far | Wait |
|---|---|
| a task or any plain sentence | the setting |
| an exact "Robin, open X" | 400 ms, whatever the setting |
| a quit or close | the larger of 700 ms and the setting |
| a question | the larger of 900 ms and the setting |
| the name alone | the larger of 1000 ms and the setting |
| any of these ending in "and", "to", "the", "with", "that" or "my" | 600 ms more, 2000 ms at most in all |

With the talk key down (`Ears.talkKey(down:)`) quiet ends nothing. Letting go ends the sentence at once. `ROBIN_FINALIZE_MS`, `ROBIN_FINALIZE_CMD_MS` and `ROBIN_FINALIZE_QUIT_MS` still replace the plain, open and quit waits for the recorded runs and the benches.

Nothing goes to a model before the sentence is final. A partial opens an exact app and prepares a screenshot, as before, and starts no task, no steer, no dot request and no Codex job.

## 2. Joining

While a task runs (also while it waits for an OK or is paused), final words go on with it as a `Steer`:

- With the name: words that begin with and, then, also, but, or or with, and any other words that are not an order of their own ("Robin, make it bold"). "Robin, open Slack" is the grammar's and replaces the task. A yes, no or stop is the answer to a card or a question and is taken first.
- Without the name: any words that begin within 3 s (`STEER_MS`) after the user's last words for the task. They count as `Untrusted`, so a consequential step still asks. A question, a command of the grammar and a dismissal are not joined. After the end of the task nothing is joined.
- Typed words join as before. Pasted parts join as `Untrusted` and never reach the router.

After words went to the dot or to Codex, more words within 3 s go there whole (`Cont`): the sentence was cut. The dot then shows its card first (`named: false`), so words nobody meant are read before they leave.

`heard` tells the bar: `sent` when Robin acts on the words, `joined` when they were taken as more words for the sentence before. Typed words send none (they are on screen). `live` is not sent yet.

## 3. The microphone button

`listen {on: true}` makes the next sentence addressed to Robin without the name, for 10 s (`LISTEN_MS`). It covers one sentence. `on: false` ends it.

## 4. The router

`route::decide(goal, front_app, projects, trust)` runs after the grammar and the coding agents, before the planner, on final words said with the name or typed. First match wins:

1. The user names a place: "ask my dot (to) …", "tell my dot …", "have my dot …", "ask Codex …", "do it here", "don't ask my dot". The words for the place are the user's, without the words that named it. A dot the user names opens without its card (`named: true`).
2. Screen words (this, here, click, copy, paste, the app in front), a calendar entry, a reminder or a note stay here, also when repeated. A single mail or message stays here. A mail or message that is itself repeated goes on to rule 4.
3. A known project with fix, build, test, refactor, review or commit goes to Codex through the hand-off card (read only, confirmed).
4. A request that is scheduled, repeated or a watch goes to the dot, behind the dot's click-only card: "every Monday …", "tomorrow at 9 …" or a time only at the start, "keep an eye on", "watch for", "while I'm away", "whenever …", "every time …".
5. Everything else is for the planner.

The time words must govern the order. Words after "that", "saying" or "says", words in quotes, and the text of a message never count. A message verb that takes its text directly (tell, text, email, reply, let … know) counts only a time before the verb. Only `Trust::User` is routed. A goal the user typed beside a paste carries the typed part only, and a paste alone starts nothing.

While a task runs, only a place the user names is taken. Other typed words join the task.

## 5. Not built here

Instant commands (undo, new tab, scroll, go to an address, search the web), "use Sonnet" by voice, speech out as soon as the first sentence is complete, the second transcription pass and `live` in `heard` belong to a follow-up unit. A sentence cut before its order is complete ("Robin, every Monday" … "send my files") is not joined: only the pause and the words that need more hold it.
