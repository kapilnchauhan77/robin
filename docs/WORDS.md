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

## 5. Instant commands

A whole phrase, and only the whole phrase, is done at once: no model, no plan. Code: `grammar::instant` (the table), `sites::address` and `sites::search_url` (links), `engine.rs` (`quick_for`: who said it, where, when), `hands.rs` (`Hook::Quick`: the check and the action).

**Who.** The user's own words: said with the name, after the microphone button (`listen`), or typed. Never room talk without the name. Never pasted text: when any part of a typed text was pasted, no part of it is an instant command, and the router and shortcuts skip it too (I31). Not while a task runs (the words then join it as before), not while a lesson, a guide or a drawing takes the words, and not with `instant_commands` off.

**What.** Keys, in any app: undo, redo, copy, copy that, select all, find, zoom in, zoom out, new window, open a new window. Paste, paste it, save and save it ask (below). In browsers, Finder, Terminal and iTerm: new tab, open a new tab, open new tab, close tab, close this tab, close the tab, next tab, previous tab. Only in browsers: reload, reload the page, refresh, refresh the page and reopen closed tab (Cmd-Shift-T hides the tab bar in Finder). In browsers and Finder: go back, go forward. The app in front when the sentence is final must be one of them, and the look that comes for the key must still show one: else nothing is pressed and the card says so. "Reload" in an app that is no browser is still Robin's own restart, and "reload yourself" always is.

Scrolling: scroll up, down, left or right (5 lines), with a bit or a little (2), a lot (15), more (5) or a page (25). It scrolls what is under the pointer. Within 15 s of the last scroll (`REPEAT_MS`, inclusive, each scroll starts it again): again (the same), more (5), a little more and a bit more (2), page up and page down (25 in their own direction). After the 15 s they are ordinary words.

Links: open, launch, start, go to, switch to or open up an address, with the same weight as "open X". A name that an app or a site of `sites.rs` has stays the grammar's own ("go to GitHub", "switch to Calculator", "open up Wikipedia"). `search the web for X` and `google X` open the search page of the default browser, with the user's words only.

An address is a name with a known ending (`github.com`, or "github dot com" when spoken, with "slash" and "colon" for a path and a port), `localhost`, a `.local` name or an IP address. It opens with `https`, or with `http` for this Mac and the private networks (127, 10, 172.16 to 172.31, 192.168). An explicit `http` for a public name becomes `https`. It is no address, and so a task for the planner and its check, when it is: a name that can be a file (`notes.md`, `build.sh`, `Safari.app`, `logo.ai`, `Makefile.in`: the endings of `FILE_ENDINGS`, unless the site is one `sites.rs` knows), another scheme (`file:`, `javascript:`, `data:`, `ftp:`, `ssh:`, `smb:`, `mailto:`, `x-apple.systempreferences:`), a path on this Mac, a name with `@`, a space, a backslash, a letter outside ASCII or `xn--`, a doubtful number (`999.1.1.1`, `010.0.0.1`, port 0), or more words than the address.

**The check.** Each command is a task of one action, `Hook::Quick`, which `Hands` judges as it judges a model's line: `check`, the rules of `rules.md`, ignored apps, the OK card and its invalidation (a touched card looks again and asks again, and a changed app, a click or a key withdraws it), `execute` and `act_cancel`. The look asks for no picture. It ends with the result of its action: a failure or an unknown result ends it with a card and is never tried again, and no model is asked at any point. A link is judged by the user's words: github.com after "go to github.com" goes, the same address after other words asks, and so does a private address (the card shows it). Paste asks unless the focus is an empty text field, and save asks unless the window is called "Untitled". The task is not what "again" or a correction refers to later, and it leaves what was dropped on the mark for the next task.

`remove the arrow` takes the newest arrow off the ink (`clear_ink{only:"arrow"}`). It changes no app (I29).

## 6. Models by voice

Whole phrase only, with the name, after the microphone button, or typed (`providers::spoken` reads it, `route::model_reply` answers): "use Sonnet", "use Haiku for tasks", "use Sonnet for answers", "use Sonnet this time", "go back to automatic", "which model are you using?". The scope is in the words:

| Said | Effect | Kept |
|---|---|---|
| "use X" | Tasks and answers when supported. Name drawing explicitly to change it. | settings.json, written by the app |
| "use X for tasks / answers / drawing" | that role alone | settings.json |
| "use X this time", "… for answers this time" | The next local task or, when named, the next answer uses X alone. | A new choice for that role replaces it. Other roles keep their choices. |
| "go back to automatic" | Reset all three roles and cancel pending choices. | settings.json |
| "which model are you using?" | each role: the pick, or "automatic, now" and the model | |

A running task keeps its model, and the card says which ("The task that runs keeps Haiku."). A model that is not set up changes nothing and answers "Opus isn't set up." with a Settings button (a `task_state` with `fix: "provider"`: there is no card with a Settings button yet). A model that cannot do the role answers "Opus can't do drawing." A one-time pick of the drawing model is refused: it runs all the time. A longer request that names a model ("use Sonnet to write a poem") is a task and changes nothing. The settings stay untouched until the app has written them: the card says what will hold.

## 7. Speech out

The first full sentence of an answer is said when it is over, which is when the text that follows it has begun (`look::first_sentence`: after a full stop, question mark or exclamation mark with a space and a capital or digit after it, not after "Dr.", "e.g.", a single letter or a list number). It goes as `speak{id: "an.<id>"}`. The rest goes when the answer is whole, as `an.<id>.2`, and nothing is said twice. An answer of one sentence is said whole as before. When the whole answer does not begin with the sentence that was said (another model took over), it is said whole under `.2`. Esc on the answer (`card_closed`) stops both ids in the app, also the second when it is still to come. "Robin, clear" while the answer arrives stops what began, with `speak_stop`.

## 8. Not built here

The second transcription pass and `live` in `heard`. The prepared look (`Hands::prepare`, I27) does not exist in `hands.rs` yet: an instant command takes its own look, without a picture, when it is said. A sentence cut before its order is complete ("Robin, every Monday" … "send my files") is not joined: only the pause and the words that need more hold it. A provider that is not in the picker (a Gemini row of PK3b) is not a model name yet, so "use Gemini" is an ordinary request.
