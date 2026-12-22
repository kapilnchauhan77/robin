# Demo guides

A demo guide tells Robin how to run a product demo live: what to do on screen, what to say, what to point at and where to wait for the presenter. The user or another agent writes it. Robin runs it only after the user says yes, and runs each step as a Hands task (docs/HANDS.md section 1) with guide trust, so every approval and refusal rule still holds and more actions wait for the OK than in a task the user said. Code: `crates/robind/src/guide.rs`. Example: [guide.example.md](guide.example.md).

## Format

A guide is Markdown or JSON (JSON when the text starts with `{`). At most 64 KB and 50 steps, counting the steps `app` and `url` add. Parsing is strict: anything it does not know is refused with the line or step number, and nothing of a refused guide runs.

### Markdown

```markdown
---
robin-guide: 1
app: Linear
url: https://linear.app/acme
---
# Billing tour

Optional description, not run.

1. Open Settings > Billing
   say: Billing lives under Settings.
   highlight: Billing
2. Click Upgrade
   wait: next
3. Close the dialog
```

- Front matter (optional, between `---` lines): `robin-guide` (a marker, any value), `title`, `app`, `url`. Any other key is an error.
- Title: a `# ` heading or `title:` in the front matter. Required. One only.
- Steps: lines starting `1.` or `1)`. The text is the instruction for Hands, at most 500 characters.
- Under a step, each at most once, with or without a leading `- `:
  - `say:` a talking point shown on a card before the step acts (at most 400 characters),
  - `highlight:` the label of an element to ink before the step acts (at most 80 characters),
  - `wait: next` to wait for "next" after the step.
- Text between the title and the first step is a description. Any other line after the first step is an error.
- `app` adds a first step "Open the app <app>". `url` (https only) adds "Open <url> in the browser".

### JSON

```json
{"robin-guide": 1, "title": "Billing tour", "app": "Linear",
 "steps": [{"do": "Open Settings > Billing", "say": "Billing lives under Settings.", "highlight": "Billing"},
           {"do": "Click Upgrade", "wait": "next"}]}
```

Same fields and limits. Unknown fields are refused.

## Giving Robin a guide

1. Drop the file on Robin's mark. A `.md`, `.markdown` or `.json` file named `*guide*`, or one whose first 2 KB carry `robin-guide`, becomes the latest guide, and a card asks "Run demo: <title>?" (Run / Not now, Enter and Esc stay with your app). Of several files the first that parses counts. A guide that is refused shows "That guide was not loaded: <reason>", and no earlier guide stays the latest. A file that does not parse counts as a guide only with the `robin-guide` marker, `demo` in its `*guide*` name, or the path or title of the latest guide: a `brand-guide.md` is left alone. The dropped file is also the subject of the next request, as any dropped file.
2. From a terminal or another agent: `robin-guide run <file>` loads it and shows the same "Run demo: <title>?" card, `robin-guide load <file>` only loads it. A guide from the socket never starts by itself: it runs only on the user's yes (Run, or "Robin, run this demo"). The tool talks to robind over `~/Library/Application Support/Robin/guide.sock` (mode 0600; robind accepts only connections from the same user) and prints the guide id, title and step count, or why it was refused.
3. "Robin, run this demo" (also "run the demo", "run the demo guide", "start the demo") runs the latest guide.

The Run card never covers another card and never replaces a running task: while a task, its approval, a question, a demo or another unasked card is up, it waits (at most 30 minutes) and shows once Robin is idle. "Robin, run this demo" said while a task or its approval is up, or Run pressed then, queues the card the same way. A yes on a Run card runs only the guide the card offered. If another guide replaced it meanwhile, nothing starts and a fresh "Run demo: <new title>?" card follows under the same rules, and a queued request for a replaced guide is dropped. When Robin is idle it shows the card "The demo changed; say run the demo to start <new title>" instead of offering the new guide. A queued Run card also waits until the last result card (a task's answer or error) has gone, so it does not wipe it. Starting a demo by voice dismisses a visible Run card.

In an eval run (`ROBIN_EVAL=1`) robind does not listen on `guide.sock` and a dropped guide shows no card.

## Running

- Before a step acts, its `say` shows as a card and its `highlight` is inked: Robin reads the front window's elements (text only, as ambient help does) and boxes the element whose label matches best. Both show for 2.5 to 6 s by the talking point's length, then the step's task starts. Hands clears the card and ink when it starts.
- Each step is a Hands task with the step's instruction as the goal and the usual limits (15 actions, 120 s). The user did not write the guide, so a step runs with guide trust (docs/HANDS.md 1.4): only a press or click on a control (not a group or window) whose label the step names as whole words ("Click Upgrade" presses Upgrade), opening an app the step names, and focus, scroll and wait run without the OK. Typing, keys, opening a URL (also the `url` step), skills, connector tools and any other press wait for the OK. Pressing Send, deleting or paying waits for the OK even when the step names it, and secure fields are refused. Text on the screen during a demo is untrusted as always. A guide can only describe goals: it never runs shell commands or AppleScript.
- After a step, the next one starts, or with `wait: next` Robin waits (the mark says "Say “next” to go on").
- Voice: "next" (or "go on", "continue"; "Robin, next" with no demo running answers "No demo is running.", also after robind restarted), "back" (shows the previous talking point again, nothing is undone), "skip", "pause" (after the running step), "retry" (after a failure), "stop". While the guide waits or is paused these need no wake word. While a step runs they need "Robin". While a step's task waits for an OK, "yes" and "no" answer the task and "stop" ends the demo. "Stop" also stops a task of your own that runs or waits during the demo. With no task running, "Robin, stop it", "cancel", "never mind" and "forget it" end it too. Esc twice stops the demo.
- When the user asks Robin for something of their own while a demo runs (during a step's talking point, or while a step's task runs), the demo pauses with the card "Demo paused while Robin does your request. Say next to go on." The step is not started over the user's task and is not counted as failed. "Next" runs that step again. Said while the request still runs, it only answers "Robin is still doing your request. Say next when it is done.", and so do "skip" and "retry".
- A failed step pauses the guide with a card: "Step 4 failed: <short reason>. Say retry, skip or stop."
- A guide waiting or paused for 30 minutes stops. A new guide run replaces the old one, but never a running task. No suggestion, ambient or notification card shows while a demo runs.

## Records

`audit.jsonl` gets `{kind:"guide", event:"load", id, steps}`, one `{kind:"guide_step", guide, step, ok (true, false, or null when skipped), skipped, ms}` per finished step, and `{kind:"guide", event:"run", id, steps, ended:"done|stopped|esc|replaced|timeout", done, failed, skipped, ms}`, plus the usual Hands `task` and `act` records. Never the title, instructions, talking points or highlights. The log gets step counts only.
