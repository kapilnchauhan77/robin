# Robin rules

Copy this file to `~/Robin/rules.md` and edit it. Robin reloads it within 2 seconds of a change.
One rule per line. `Never` and `Ask first` lines can only make Robin stricter than its built-in safety policy.
A line matches an action when all of its main words appear in the action's description ("send money" matches "Send money to Dana").
To limit a `Never` or `Ask first` line to one app, end it with "in" and the app's name in backticks, as below.
It then counts while that app is in front, and when Robin uses that app or a connector of that name from another one.
Under `Ignore apps`, write the app's name as you know it ("Chrome", "Zoom"). Robin does not read, open or use that app.
A card tells you when Robin cannot follow a line, does not know a heading or cannot find an app.

## Never
- send money
- delete files outside Downloads
- send in `Mail`

## Ask first
- email anyone
- post on Slack
- create a calendar event

## Quiet hours
- 22:00-07:00
- 12:30-13:30

## Ignore apps
- 1Password
- Keychain Access

## When
- when I open Zoom, mute Slack
- at 09:00, open Mail
