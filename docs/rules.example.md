# Robin rules

Copy this file to `~/Robin/rules.md` and edit it. Robin reloads it within 2 seconds of a change.
One rule per line. `Never` and `Ask first` lines can only make Robin stricter than its built-in safety policy.
A line matches an action when all of its main words appear in the action's description ("send money" matches "Send money to Dana").

## Never
- send money
- delete files outside Downloads

## Ask first
- email anyone
- post on Slack
- create a calendar event

## Allowed
- open apps
- search the web

## Quiet hours
- 22:00-07:00
- 12:30-13:30

## Ignore apps
- 1Password
- Keychain Access

## When
- when a meeting starts, open the notes doc
- when I open Zoom, mute Slack
- at 09:00, open Mail
- when the build fails, open the build log
