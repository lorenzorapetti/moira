# Only the plugin makes Tabs

A Worktree's Tab is laid out by the `layout(wt)` callback in the Rex Lua plugin's `setup{}`, so the plugin's code for its action `moira_open`, which the picker `moira_pick` also runs, is the only code that creates a Tab. The binary never creates one. The user can: a tab they create in a Worktree's folder also becomes one of its Tabs, and moira only records it. The dashboard, which is a block of the plugin with a process of its own, and `moira open` typed in a Rex terminal hand off to `rex do moira_open`, and the plugin creates the window, records it with `moira tab record`, and switches the app to it. The binary never creates a session either. It reads Rex to check Tabs, sessions, panes and programs, and it closes a Worktree's Tabs when cleanup or `moira forget --close-tab` removes the Worktree (MOIRA-12). When called with `--json` it never hands off, so the plugin calling it can't loop.

## Considered Options

- **The binary creates Tabs through the `rex` CLI**: the dashboard would need no other action, but the layout would need a second, non-Lua definition that drifts from the `setup{}` one.
- **The dashboard only jumps to existing Tabs**: simpler, but starting a Worktree from an Issue in the dashboard would leave the user to open its Tab somewhere else.

## Consequences

- The dashboard runs `rex do` in the background with its own block as `--block`, so that the questions in the palette go to the app that shows it, and its keys work meanwhile. It asks nothing about a Tab itself: a block has no palette. Its cleanup screen does ask, before it removes Worktrees, because the answer and the report belong on the same screen and no palette is needed.
- `moira open` typed in Rex makes the Worktree itself and only then hands off. So `--base` and the hook flags stay in the binary, slow hooks don't run into Rex's 30 s limit for actions, and the Worktree is there even if the plugin isn't. The hand-off passes `no_hooks`, because the plugin's own call of `moira open --json` would run the switch hooks a second time.
- Opening a Tab takes one extra process hop (`rex do`), and the plugin has to find the app client (`client.list` with `kinds = ["app"]`) to switch to the Tab, because a `rex do` client has no screen. The app accepts this only with Remote Control turned on, which is off by default. If it refuses, or no app is connected, the Tab is still made and recorded and moira says it couldn't switch. When several apps are connected, the plugin picks the most recently connected one, since Rex can't tell which one the user is looking at.
- The `wt` table passed to `layout(wt)` is a public API: fields can be added later, but changing or removing one means bumping the protocol.
