# State holds only moira's own facts

moira's state file records only what no other tool knows: the Projects it manages with the Rex session of each, stored Issue Links, and which Rex tabs are a Worktree's Tabs. Issue Links and Tabs are keyed by Project and branch. Worktrees come from worktrunk (`wt list`), PRs from the forge, and git state from worktrunk, so moira treats all of these as rebuildable cache and never as identity. A Worktree made outside moira therefore needs no adoption step: it appears the next time moira reads `wt list`.

Which Tab was used last is the exception: no other tool knows it, but it is in the cache too. It changes with every switch of tabs, and losing it only means that `moira open` goes to the oldest Tab until the next switch.

## Considered Options

- **Record every Worktree, adopting outside ones** (what rex-workspaces does): it would duplicate worktrunk's list and drift from it whenever a worktree is created or removed without moira.
- **Record the Rex server's `instance_id` with each Tab** (also rex-workspaces): Rex keeps sessions and window IDs across server restarts, so this would make every Tab look stale after a restart. A Tab is recorded by its window ID, and moira asks Rex whether it still exists and which session it is in.
- **Record the session with each Tab**: a tab can be moved to another session and keeps its window ID, so the stored session could only go stale.
- **Find a Project's session by its label**: users and agents rename sessions, and two Projects can have the same name. moira stores the session's ID instead. The user chooses it, unless exactly one session has all its panes in the Project's repo, detached worktrees included, and no other Project uses it: then moira links that one. Panes move too, so moira looks at them only while the Project has no living session, and never replaces one that is.

## Consequences

- An Issue Link survives its Worktree being removed for as long as the branch exists, and it is lost if the branch is renamed.
- Removal hooks (worktrunk `post-remove`, Claude Code `WorktreeRemove`) only make moira forget things sooner. Lazy reconciling reaches the same result without them.
