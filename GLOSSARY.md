# moira

moira follows a piece of work from an Issue to a Worktree, its Tab in Rex, its PR, and its cleanup.

## Language

**Project**:
A git repository moira manages, known by the location of its main worktree. The config can name it, or the user adds it by running moira in it or picking its folder. It has a name, by default its folder's name, which need not be unique. It also has one Rex session, where its new Tabs open: the one the user chooses, or one moira links to it because no other has all its panes in the Project. Two Projects may share a session, but only if the user chooses that.
_Avoid_: Repo, workspace

**Worktree**:
A linked git worktree of a Project, known by its branch. Worktrees with no branch (detached) are not managed by moira.
_Avoid_: Checkout

**Issue**:
A unit of work in a tracker (an Orbit task, a Linear issue, a GitHub issue), known by its key such as `MOIRA-6`, `ENG-12` or `#42`.
_Avoid_: Ticket, task

**Issue Link**:
The fact that a Worktree is for a given Issue. A Worktree has at most one; an Issue may have several Worktrees, though that is unusual.

**Tracker**:
Where a Project's Issues live: one tracker account (Orbit, Linear or GitHub) and the part of it that belongs to the Project, such as Orbit project `MOIRA`, Linear teams `ENG` and `OPS`, or a GitHub repository. A Project has at most one Tracker; a Project without one still has Worktrees, Tabs and PRs.
_Avoid_: Issue source, provider

**Forge**:
Where a Project's PRs and their checks live, found from the Project's git remote unless the config names it. Today only GitHub. A Project's Forge is independent of its Tracker: an Orbit-tracked Project still has its PRs on GitHub.
_Avoid_: Host, remote

**Source**:
A Tracker account or a Forge's host, as something moira fetches from over the network. Several Projects can share one. Each source is fetched, and can fail, on its own.

**State category**:
A user-defined, ordered stage of an Issue (such as backlog, in progress, review, done), shared by every Project. Every Tracker state maps to exactly one State category, and keeps its own name and order where one Tracker's Issues are shown by themselves.
_Avoid_: Status (for the Tracker's own, say Tracker state)

**Tracker state**:
A state of an Issue as its Tracker names and orders it, such as *Todo* or *In Review*. Teams, projects or repositories of one Tracker account can each have their own.
_Avoid_: Status

**Current cycle**:
The cycle of an Orbit project or a Linear team that goes on now: a period of time for which its Issues are planned. A project or team may have none.
_Avoid_: Sprint, iteration

**Start**:
Moving an Issue forward to a started State category and assigning it to me, done when work on it begins. An Issue already further along is never moved back. Where the Tracker has room for only one assignee, as in Linear, an Issue assigned to someone else stays theirs. Where the Tracker has no states between open and closed, as in a GitHub repository without planning statuses, the Issue is only assigned.

**State kind**:
What a State category means to moira: open, started, done or cancelled. Each State category has exactly one; moira's behaviour depends only on the kind, never on a category's name.

**PR**:
The pull request whose head is a Worktree's branch, in whatever state it is. It is always found from the branch, never recorded.
_Avoid_: Merge request

**Tab**:
A Rex tab that belongs to a Worktree, because moira opened it for that Worktree or because it was created in the Worktree's folder. If moira didn't see it being created, the folder it is in when moira first looks counts. It stays the Worktree's Tab wherever its panes or the tab itself go afterwards. A Worktree can have several Tabs.
_Avoid_: Window

**Finished**:
Said of a Worktree when there is evidence that its work is over: its changes are in the default branch, its PR was merged or closed, its Issue is done or cancelled, or its folder is gone.
_Avoid_: Stale, integrated (that is worktrunk's own, broader term)

**Safe to remove**:
Said of a Worktree when removing it would lose no changes or commits, apart from files git ignores.

**Cleanup candidate**:
A Worktree that cleanup suggests because it is Finished. It is only removed if it is also Safe to remove.

**Agent**:
A program in a Tab that reports its state to Rex, such as Claude Code: that it works, waits for the user, is done or failed. A Worktree's Agent is the most urgent one in its Tabs.

**Dashboard**:
The block in Rex that shows every Worktree, and every Issue of mine without one, as an **Inbox** (by what needs me), a **Board** (by how far the work is), a **Rail** (only what has a Tab open or needs me) or a **Cleanup view** (Worktrees only, by whether they are Safe to remove). Its group *Finished* is narrower than Finished: it only goes by the PR and the Issue, and in the Inbox what an Agent or an open PR needs comes first.

**Mismatch**:
A Worktree's PR, Issue and commits disagreeing about whether its work is over, such as a merged PR whose Issue is still open. moira shows it and never fixes it.
