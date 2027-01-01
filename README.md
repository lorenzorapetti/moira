# moira

moira follows a piece of work from an Issue to a Worktree, its Tab in Rex, its PR and its cleanup. It is a Rust binary and a small Lua plugin for [Rex](https://www.superlogical.com/rex/docs), built on [worktrunk](https://github.com/max-sixty/worktrunk).

It is still being built. Today it shows Projects, their Worktrees with their PRs on GitHub, and your Issues in Orbit, Linear or GitHub, in a [dashboard](#dashboard) inside Rex or a list, opens the Worktree of an Issue or a branch in a Tab, moves the Issue to In progress and assigns it to you, remembers which Issue a Worktree is for, and removes the Worktrees that are [finished](#cleanup).

## Requirements

- `git` and `wt` (worktrunk) 0.84.0 to 0.85.1. The [Nix package](#with-nix-and-home-manager) brings its own, and prefers yours.
- A local Rex, with a server of 1.1.0-preview.5 or later. Its blocks in Lua are still experimental, so a later preview can break the dashboard. Sessions on another machine aren't supported.
- `moira`, `git`, `wt` and `rex` on the PATH of the Rex server
- Optional: [gh](https://cli.github.com), as a source of the token for GitHub
- Optional: [zoxide](https://github.com/ajeetdsouza/zoxide), also on that PATH, to pick folders that aren't Projects yet
- Optional: a [Nerd Font](https://www.nerdfonts.com) in Rex, for the [glyphs](#what-the-glyphs-mean) of the dashboard
- Optional: `xdg-open`, also on that PATH, to open PRs and Issues in the browser from the dashboard
- Remote Control turned on in the settings of Rex's app, so that the dashboard, and `moira open` typed in a terminal, can switch to the Tab. Without it the Tab is still made.

## Installation

### With Nix and home-manager

The flake has a home-manager module that installs moira, writes its config, links the plugin into Rex's config folder, and runs the [daemon](#automatic-refreshes) while Rex runs. In your own flake:

1. Add the input:

   ```nix
   moira = {
     url = "github:lorenzorapetti/moira";
     inputs = {
       nixpkgs.follows = "nixpkgs";
       home-manager.follows = "home-manager";
     };
   };
   ```

2. Import the module in the home-manager config of every host that shares your Rex config, because `require("moira")` fails where it is missing:

   ```nix
   imports = [inputs.moira.homeModules.default];

   programs.moira = {
     enable = true;
     # The contents of config.toml, explained below.
     settings = {
       tracker.work = {
         kind = "linear";
         token_file = "/run/secrets/linear_api_key";
       };
       project."/path/to/repo" = {
         account = "work";
         scope = ["ENG"];
       };
     };
   };
   ```

3. Provide the token of each account as a file that you can read and that isn't in the Nix store, and set its path as the `token_file`. With sops-nix, that is a secret with you as its `owner`, and its `config.sops.secrets.<name>.path`.
4. In Rex's `init.lua`, call `setup` and bind the keys, as under [Rex plugin](#rex-plugin) but without the two lines about `package.path`.
5. Switch, and then run `rex config reload`. Do that after each upgrade of moira too: the module leaves it to you, since it would also load edits you haven't finished.

The build fails if `settings` has a mistake, such as an unknown name. It doesn't look at whether paths and tokens exist.

Two more options are on by default:

- **`worktrunkHook.enable`** adds a `post-remove` hook named `moira` to `programs.worktrunk.settings`, so that a Worktree removed with `wt` is forgotten and its Tabs are closed. It needs `programs.worktrunk.enable`, with `package = null` if you get `wt` elsewhere. It runs [`moira forget`](#worktrees-removed-with-wt).
- **`daemon.enable`** adds the user service `moira.service`, which starts and stops with `rex.service` and never starts Rex. Its log is in `journalctl --user -u moira`. A switch restarts it if moira or `settings` changed.

### From source

In a clone of this repo:

```sh
devenv shell -- cargo build --release
```

This makes `target/release/moira`. Put it on the PATH of the Rex server, or set `bin` in the plugin's [options](#options). Then set up the [plugin](#rex-plugin), and tell moira where your [Issues](#issues) live.

## Rex plugin

Add this to Rex's `init.lua`, with the path of your clone:

```lua
local lua = "/path/to/moira/lua/"
package.path = lua .. "?.lua;" .. lua .. "?/init.lua;" .. package.path
require("moira").setup{}

-- The plugin never binds keys itself.
rex.bind("ctrl+b>p", "moira_pick")
rex.bind("ctrl+b>w", "moira_open")
rex.bind("ctrl+b>m", "moira_dashboard")
```

With the home-manager module, leave out the first two lines: Rex finds the plugin by itself.

Then run `rex config reload`, also after each upgrade of moira.

The last one opens the [dashboard](#dashboard) in a tab. For a popup, or a narrow split that stays open next to your work, say so:

```lua
rex.bind("ctrl+b>i", "moira_dashboard", { place = "popup" })
rex.bind("ctrl+b>r", "moira_dashboard", { place = "split" })
```

### Options

`setup` takes two options, both optional:

```lua
require("moira").setup{
  -- The binary, if it isn't `moira` on Rex's PATH.
  bin = "/path/to/moira/target/release/moira",
  -- How a new Tab looks. The default is one shell in the Worktree.
  layout = function(wt)
    local shell = "com.superlogical.terminal.shell"
    return rex.layout.horizontal(0.6,
      rex.layout.block{ flavor = shell, options = { cwd = wt.path, command = { "nvim" } } },
      rex.layout.block{ flavor = shell, options = { cwd = wt.path } })
  end,
}
```

`wt` has `project`, `project_path`, `branch`, `path` and `session_id`. Its `issue` is always nil for now.

### The picker

`moira_pick` ("Go to Work" in the palette) lists, for all Projects at once:

- **Worktrees**, with their Issue, and how many Tabs they have if there are several. Picking one goes to its Tab, as described [below](#opening-a-worktree).
- **Your Issues without a Worktree.** Picking one makes the Worktree and its Tab, and [Starts](#start) the Issue.
- **Projects.** Picking one shows its [session](#sessions). If moira has to ask for one, a new session gets a shell in the Project's folder.
- **Folders from zoxide** that are the main worktree of a git repo. Picking one makes it a Project and shows its session in the same way.

To use it for the first time:

1. Add your Projects: name each in the [config](#issues) with a `[project."/path/to/repo"]` table, which can be empty. The path is the one of the main worktree. Or run `moira list` anywhere in a repo, or pick its folder if zoxide knows it.
2. For their Issues to show up, set the `account` and `scope` in those tables and run `moira refresh`.
3. Press `ctrl+b>p`, or the key you bound, and type to filter.

It shows what was last fetched and never waits for the network. The text field says which source is failing, was last fetched over 10 min ago, or never was, and for which Projects `wt` failed.

### Opening a Worktree

- **From the picker.**
- **From a key or the palette** (`moira_open`, "Open Worktree"): pick a branch of the focused pane's Project, or type a name for a new one.
- **From the [dashboard](#dashboard):** `⏎` on a Worktree or an Issue.
- **From a Rex terminal:** `moira open <key or branch>`. With `--no-tab` it only makes the Worktree.

All go to the Worktree's Tab if it has one, and make one otherwise. If it has several, they go to the one used last, which `moira daemon` remembers while it runs. If moira doesn't know that one, or it is closed, they go to the oldest.

Rex stops an action after 30 s, which includes worktrunk's `pre-start` hooks when you open from a key. Put slow work in `post-start`.

### Sessions

Each Project has a session where its new Tabs open. The first time it needs one, moira takes the only session that has all its panes in the repo or its Worktrees. If there is none, or several, it asks, with the likely ones first. It also asks if:

- another Project already uses that session
- moira can't tell where one of its panes is, such as one on another machine or one whose program has ended.

moira keeps the session for as long as it exists. `moira session use <id>` changes it.

## Dashboard

The dashboard is a block in Rex. It shows every Worktree of all Projects and your Issues without one, by what needs you, and what the Agents in their Tabs are doing. It has four views, and `tab` goes to the next:

- **Inbox:** a list with what needs you first. From 110 columns on, a pane next to it says all about the row you are on: why it is there, what the Agent says, the Issue, the PR, the Worktree and its last five commits.
- **Board:** a column for each step, from an Issue to a merged PR.
- **Rail:** one line for each Worktree that has a Tab open or needs you, for a split of 40 columns. A cyan bar marks the Worktree whose Tab you are in.
- **Cleanup:** a list like the Inbox, but of every Worktree by [whether it is safe to remove](#the-groups-of-the-cleanup-view), and why not.

To use it for the first time:

1. Set up the [plugin](#rex-plugin) and add your Projects, as in the first two steps for [the picker](#the-picker).
2. Press `ctrl+b>m`, or the key you bound to `moira_dashboard`. You also find it as "Dashboard" in Rex's palette.
3. Press `⏎` on a Worktree to go to its Tab, or on an Issue to make its Worktree. For Rex's app to switch to the Tab, Remote Control has to be on, as under [Requirements](#requirements).
4. Press `?` to see what the glyphs mean and what the keys do.

`moira_dashboard` takes two arguments, both optional:

- **`place`** is `tab`, `popup` or `split`. The default is `tab`, which goes to the dashboard that has a tab in this session already. A second time in the same tab, `popup` and `split` close theirs again.
- **`view`** is the view it starts in: `inbox`, `board`, `rail` or `cleanup`. The default is the Rail in a split, and the Inbox everywhere else.

In a layout of your own, the block is `rex.layout.block{ flavor = "dev.moira.dashboard", options = { view = "rail" } }`.

### The groups of the Inbox

| Group | What is in it |
| --- | --- |
| Needs you | An Agent waits for you, failed or is done. Or the PR has conflicts, failed checks or a review that asks for changes, or is approved and nothing runs any more: merge it, or run cancelled checks again |
| An agent is on it | An Agent works, and nothing needs you |
| In progress | There is no PR yet, or it is a draft. Or your Issue is started, but has no Worktree |
| Waiting for others | The checks run, or the PR waits for a review. Or your Issue has no Worktree and is in one of the [waiting states](#waiting-states) |
| Ready to start | Your Issues that nobody started, without a Worktree |
| Finished | The PR is merged or closed. Or moira knows of none, and the Issue is done or cancelled |

The columns of the Board are To start, Building, In review, To merge and Finished. An Issue without a Worktree is in To start, in Building once it is started, or in In review if it is in a waiting state. In each, what needs you comes first. If they don't all fit, it shows as many as it can, with the one you are in.

An Issue of several Projects with the same `scope` is there once. If one of them has a Worktree for it, only that Worktree is there. Issues that are done or cancelled are left out.

### The groups of the Cleanup view

| Group | What is in it |
| --- | --- |
| Finished and safe to remove | It is [finished](#cleanup), and nothing would be lost |
| Safe to remove, but not finished | Nothing would be lost, but nothing says that the work is over, such as in a new Worktree without commits |
| Uncommitted work | It has uncommitted changes, or a merge or rebase is in progress |
| Unmerged commits | It has commits that aren't in the default branch |
| In use | An Agent works or waits for you in its Tab, or the dashboard itself is there |
| Can't be removed | It is locked, on no branch, or its branch is checked out twice |
| Couldn't be checked | moira can't tell, and the row says why |

A Worktree is only in one group: what is in use or can't be removed comes before what would be lost. To clean up from here, select rows with `space` and press `c`, as under [Cleaning up in the dashboard](#cleaning-up-in-the-dashboard).

It goes by the last refresh and the last `git fetch`, and looks again every 30 s while you are in it. `c` fetches first, so it can come to another answer.

### What the glyphs mean

They are icons of the [Nerd Fonts](https://www.nerdfonts.com), and `?` shows them.

| | Glyph | Meaning |
| --- | --- | --- |
| Agent | yellow `◆` | It waits for you |
| | green `◆` | It is done |
| | red `◆` | It failed |
| | cyan spinner | It works |
| PR | green, grey, magenta or red icon of git | Open, a draft, merged, or closed without merging |
| Checks | green check mark, red cross, grey cross, yellow `◌` | Passed, failed, cancelled, or running |
| Review | green thumb | Approved |
| | yellow pencil | It asks for changes |
| | red warning triangle | Conflicts, which have to be solved first |

The PR, its checks and its review each have their own place at the right. The Rail only has room for the one that matters most.

The Agent of a Worktree is the most urgent one in its Tabs. moira knows of every program that reports its [status](https://www.superlogical.com/rex/docs) to Rex, and forgets one that has exited. One that does nothing has no glyph.

### Keys

| Key | What it does |
| --- | --- |
| `j` `k` or `↓` `↑` | Move to another row, on the Board within its column |
| `h` `l` or `←` `→` | On the Board: go to the previous or the next column |
| `[` `]` | Go to the previous or the next group |
| `g` `G` or `home` `end` | Go to the first or the last row |
| `⏎` | Go to the Tab of the Worktree, or make one. On an Issue, ask for its branch and make the Worktree |
| `s` | [Start](#start) the Issue, without making a Worktree |
| `o` / `O` | Open the PR / the Issue in the browser, with `xdg-open` |
| `/` | Filter by title, Project, branch, Issue key, PR number, or why it is there. `⏎` keeps the filter, and `esc` clears it |
| `space` | Select the Worktree for cleanup, or take that back |
| `x` | Select every [finished](#cleanup) Worktree, also those that the filter or the account hides. It goes by the last refresh and the last `git fetch`, so `c` without a selection can find more. It leaves out what it can't tell about |
| `c` | [Clean up](#cleaning-up-in-the-dashboard) the selected Worktrees, or without any all that are finished |
| `esc` | Clear the filter, or without one take back what is selected for cleanup |
| `a` | Show one Tracker account, then the next, and then all again |
| `C` | Leave out Issues that aren't in the current cycle, or show all again |
| `tab` / `shift-tab` | Go to the next / the previous view |
| `r` | Fetch everything now, with tokens read again |
| `?` | Explain the glyphs and the keys, until the next key |
| `q` | Close the dashboard |

A click moves to a row, and a second one opens it.

You can change these keys in Rex's `init.lua`. `rex actions` lists the actions, which all start with `dev.moira.`, and their keys:

```lua
rex.bind("ctrl+r", "dev.moira.refresh")
rex.unbind("r", "dev.moira.refresh")
```

The line at the bottom shows your keys, but `?` and this table only the default ones. While the dashboard has the focus, Rex's palette has most of its actions too. The keys of the filter and of the [cleanup screen](#cleaning-up-in-the-dashboard) can't be changed.

**Starting work on an Issue:** `⏎` suggests a branch in Rex's palette, which you can change: one that is still linked to the Issue, else the name Linear has for it, or one made from its title. Then moira makes the Worktree, links and [Starts](#start) the Issue as `moira open` does, and opens the Tab. If several Projects share the Issue, it first asks which one. If one of them got a Worktree for the Issue in the meantime, it opens that one. It refuses a branch that already has a Worktree: [link](#issue-links) that to the Issue instead.

- If the Project has worktrunk hooks nobody approved, it asks whether to run them this time or to skip every hook.
- If it can't tell which [session](#sessions) the Tab belongs in, it asks. Without an answer the Worktree stays, without a Tab.

`s` on a Worktree only works with a stored [link](#issue-links), not with a guess. If several Projects share an Issue without a Worktree and their `start_state` or `state_map` differ, `s` changes nothing: make its Worktree to choose the Project.

### Cleaning up in the dashboard

It does the same as [`moira cleanup`](#cleanup), with the same rules about what is finished and what is kept.

1. Select Worktrees with `space`, or everything that is finished with `x`. A selected one has a blue `✓`, and the top right says how many there are. A Worktree you select doesn't have to be finished, but it has to be safe to remove.
2. Press `c`. Without a selection, it is about the finished Worktrees of every Project. moira fetches the default branches, the PRs and the Issues, and lists what it would remove or keep, and why.
3. If a Project has worktrunk hooks nobody approved, it shows them with the Project's path and asks once for each Project: `r` runs them this time, `s` skips every hook, and `K` keeps the Project's Worktrees.
4. Press `y` to remove them. The question names the programs that end with their Tabs. `esc` goes back, and the selection stays.

The Worktrees are removed one at a time, and the screen stays open as the report: each is removed, kept or not removed, with the reason, what happened to its branch, and the commit that was at. A `⚠` is a [Mismatch](#how-up-to-date-it-is) or a warning. `esc` closes it. During the removal, `esc` stops after the current Worktree, however long its hooks take. The report isn't saved.

The Worktree that has the dashboard in one of its Tabs is kept. If you close the dashboard's tab during a removal, the current Worktree is still removed, but no other.

### How up to date it is

It opens with what moira knew last time, and brings that up to date in the background. A spinner at the top right turns until it is.

It looks at the Agents every 2 s, and at everything else every 30 s. What was fetched over 60 s ago is then fetched again, as under [Automatic refreshes](#automatic-refreshes), and shows as soon as it is there. The spinner turns while it fetches, also after `r`. Next to it is how long ago the oldest of it was fetched.

If something fails, the top right names it in red and the last lines say why. What was known before stays.

A `⚠` in the pane of the Inbox is a Mismatch: the PR, the Issue and the commits disagree about whether the work is over. moira only shows it, and only for a stored [link](#issue-links), not for a guess:

- The PR was merged or closed, but the Issue is still open or started.
- The Issue is done or cancelled, but the PR is still open.
- The Issue is done, but its branch has commits outside the default branch and no PR.

### Accounts and cycles

`a` goes through the accounts by name. To put some first, name them in the config, such as `github` for `[tracker.github]`. To start with only the Issues in the current cycle, set `current_cycle`; `C` still shows all of them:

```toml
[dashboard]
view_order = ["work", "github"]
current_cycle = true
```

Orbit and Linear have cycles. Issues of a project or team without a current cycle always show, and so does every Worktree.

The pane of the Inbox also has the priority, the labels and the assignees of an Issue, as far as its Tracker has them:

- **GitHub** has no priority for an Issue. moira asks for the first ten labels and assignees of an Issue.
- **Linear** has one assignee. moira asks for the first five labels of an Issue.
- **Orbit** needs a token that may read the labels of the project and the members of the workspace. Without that, or while Orbit can't be asked for them, the labels and the assignees stay empty or as they were. moira asks for these lists at most every ten minutes, so the name of a new label can take that long to show.

## Issue Links

Tell moira in `~/.config/moira/config.toml` where a Project's Issues live. A repo named there is a Project from then on:

```toml
[tracker.work]
kind = "linear" # or "orbit", which also needs a base_url, or "github"

[project."/path/to/repo"]
account = "work"
scope = ["ENG"] # the prefixes of its keys; for GitHub see below
```

- **`moira link ENG-12`** stores that the current Worktree is for that Issue, and **`moira unlink`** clears it. `--branch` chooses another Worktree. In a shell, a GitHub key needs quotes: `moira link '#42'`.
- **Guesses:** a Worktree without a stored link gets one from its branch's name, such as `eng-12-login` or, for GitHub, `42-login`. `moira list` marks it as a guess, and it isn't stored unless you confirm it with `moira link --guess` or open the Issue.
- **`moira link --guess`** looks for the Issues of all the Project's Worktrees without a stored link, such as those you made without moira. `--project` chooses another Project.

### Finding the Issues of existing Worktrees

Run `moira link --guess` in the Project's repo. For each Worktree without a stored link, it takes the first of these that gives an Issue:

1. The key in the branch's name, as in `moira list`.
2. The Issue the Tracker itself ties to the branch. Only Linear does that.
3. A key in the title, or else in the body, of the branch's [PR](#prs). If the title has several, or the body does, the one after a word such as `Closes` or `Fixes` wins. A key in the title still comes before one the body closes. If several are left, moira shows them and you choose.

It shows each match with the Issue's title and where it comes from, and asks before it stores the link:

```
login  ENG-12  Fix the login  (from the title of PR #51)
Link login to ENG-12? [y/N]
```

Only keys in the Project's `scope` count. In a PR, `#42` is an Issue of the PR's own repository, and `owner/name#42` or the URL of an Issue can be of another. A key the Tracker doesn't have is reported and not offered. For Worktrees without a match, it prints the `moira link KEY --branch BRANCH` to run yourself.

Unlike `moira list`, it asks the Tracker and the Forge right away. If one of them fails, it says so, goes on with what it can still find, and exits 1. It also exits 1 if it couldn't store a link you confirmed. A match it couldn't check with the Tracker has the title "title unknown". It never Starts an Issue or changes anything in the Tracker or the Forge. With `--json`, or without a terminal, it only shows the matches and stores nothing.

### How long a link lasts

A stored link lasts as long as the branch, even without a Worktree. Renaming the branch loses it.

## Issues

moira works with Issues in Orbit, Linear and GitHub.

### Orbit

```toml
[tracker.lab]
kind = "orbit"
base_url = "https://orbit.example.com"
token_file = "/run/secrets/orbit_token" # or token_command, or the variable ORBIT_TOKEN

[project."/path/to/repo"]
account = "lab"
scope = ["MOIRA"]
```

Create the token in Orbit under Settings → API & MCP. It has to be a personal one, with `tasks:write` for those projects. With `tasks:read` everything works but Start.

### Linear

```toml
[tracker.work]
kind = "linear"
token_file = "/run/secrets/linear_api_key" # or token_command, or the variable LINEAR_API_KEY

[project."/path/to/other/repo"]
account = "work"
scope = ["ENG", "OPS"] # the keys of its teams
```

Create a personal API key in Linear under Settings → Security & access, with access to those teams. A key limited to Read works for everything but Start.

New branches get the name Linear suggests, as in its "Copy git branch name".

### GitHub

```toml
[tracker.github]
kind = "github"

[project."/path/to/third/repo"]
account = "github"
# scope = ["owner/name"] # the default is the repository of the remote `origin`
```

The token comes from `token_file` or `token_command`, or else from `GH_TOKEN` or `GITHUB_TOKEN`, or else from `gh auth token`. The one of `gh` can do everything moira needs. For a GitHub Enterprise Server, add `base_url = "https://github.example.com/api/v3"`.

The default `scope` needs a remote with the host itself in its URL. With an alias from your ssh config, set the `scope`.

An Issue's state is its [planning status](https://docs.github.com/graphql/reference/objects#planningstatus), such as "In progress". That is a public preview of GitHub's. An Issue without one is Open, Closed, Not planned or Duplicate. Where a repository has no planning statuses, a Start only assigns the Issue to you.

### Hidden states

To never see the Issues in some states, name those states in the `[tracker]` table, as the Tracker calls them. Case doesn't matter:

```toml
[tracker.work]
kind = "linear"
hidden_states = ["Icebox"]
```

Their Issues are left out of the dashboard, of `moira list` and of the picker in Rex. A Worktree is always shown, with its Issue, and `moira open ENG-12` still works for a hidden one.

### Waiting states

Trackers often have started states in which others have to act, such as for QA. Name those in the `[tracker]` table, as the Tracker calls them. Case doesn't matter:

```toml
[tracker.work]
kind = "linear"
waiting_states = ["Ready for QA", "In Testing", "Ready for Production"]
```

The Inbox then has their Issues under Waiting for others, and the Board under In review. A Worktree still goes by its Agent and its PR. A state that is also in `hidden_states` is hidden.

### Commands

- **`moira open MOIRA-12`** opens the Worktree linked to that Issue, or else the one whose branch name has the key, and links it. If there is none, it makes one, on the branch still linked to the Issue or else on a new one: the Tracker's suggestion, or a name such as `moira-12-fix-the-login`. A branch named exactly as you typed wins over all of these, and is linked to the Issue unless you add `--as-branch`. Outside a Project, the key's prefix decides which one it is. In a shell, a GitHub key needs quotes: `moira open '#42'`.
- **`moira refresh`** fetches your Issues that aren't done or cancelled, and the Issues and [PRs](#prs) of your Worktrees, and exits 1 if a source failed. `--project` fetches for one Project only.
- **`moira list`** shows them as last fetched, with how long ago that was and what went wrong since. It never waits for the network, but it [starts a refresh](#automatic-refreshes) of what is old. It also shows the repos zoxide knows that aren't Projects yet.

What was fetched, and which Tabs were used last, is in `~/.cache/moira`, which is safe to delete.

### Start

To Start an Issue is to move it to In progress and to add you to its assignees. Linear has room for only one, so there an Issue of somebody else stays theirs. This happens:

- when `moira open MOIRA-12`, or the same from Rex, makes the Issue's Worktree. Opening one that is there already changes nothing in the Tracker, and neither does opening a branch by its own name, even one named `moira-12`.
- when you make the Issue's Worktree in the [dashboard](#dashboard) or the picker.
- on **`moira start MOIRA-12`**, or `s` in the dashboard, which make no Worktree.

An Issue that is already further stays where it is, and one that is done or cancelled isn't changed at all. If the Tracker can't be reached or refuses, the Worktree stays and moira only warns: try again with `moira start`.

Both settings go in the `[tracker]` table, or in a `[project]` table, which wins:

```toml
start_state = "In Progress" # has to be of the kind started; the default is the first such state
start_on_open = false       # only `moira start` and `s` Start an Issue
```

`moira open --no-start` leaves the Issue alone once.

## Splitting the config

`include` lets you publish `config.toml`, say in your dotfiles, and keep accounts, clients' Projects and local paths in a file that stays private:

```toml
# ~/.config/moira/config.toml, public. TOML wants include before the first table.
include = ["private.toml"]

[refresh]
interval = "5m"
```

```toml
# ~/.config/moira/private.toml, kept out of the public repo
[tracker.work]
kind = "linear"
token_file = "/run/secrets/linear_api_key"

[project."/path/to/repo"]
account = "work"
scope = ["ENG"]
```

- **Paths** are absolute, start with `~/`, or are relative to the folder of `config.toml`. If that is a link, it is the link's folder that counts.
- **Any table** can be in any of the files, and one table can be spread over several. If two files set the same key, the included one wins over `config.toml`, and the last in the array wins over the others. A list such as `scope` is replaced as a whole. Case doesn't matter in the states of a `state_map` and the hosts of `[forge]`.
- **`[[state_category]]`** can only be in one file, because its order has a meaning.
- **A missing file** is only a warning. A Project whose account is in it has no Issues until the file is there.
- An included file can't include others.

`moira config check <file>` checks a config with the files it includes. If one of those is missing, it warns, and accepts what that file could define or replace.

## Automatic refreshes

After it has answered, `moira list` starts a refresh in the background of what was fetched over 60 s ago. While a Rex app is connected, `moira daemon` also refreshes what is over 5 min old, or over the interval if that is longer. To change that:

```toml
[refresh]
interval = "5m" # at least "30s", or "off" for only `moira refresh`
```

If a source fails, its old data stays, and automatic refreshes leave it alone for a while:

- **Too many requests:** for as long as it says. This holds for `moira refresh`, `moira start` and opening an Issue too.
- **Unreachable:** for 1, 2, 4 and 8 minutes, and then 10 each time.
- **Token rejected:** until `moira refresh` works. `moira daemon` tries it once more when it starts.
- **Under 10% left of the hourly budget** of GitHub or Linear, which you share with tools such as `gh`: until it starts again.

## PRs

`moira list` shows the PR of each Worktree's branch with its checks, as `moira refresh` last fetched them, wherever the Project's Issues live. moira never creates or changes a PR, and never pushes.

- **Which PR:** the newest open one, or else the newest. One from a fork with a branch of the same name isn't yours, unless your branch is pushed to that fork. If `git push` gives your branch another name there, moira looks for that one.
- **Checks** are summed up as `gh pr checks` does.
- **`PR unknown`** and `not up to date` mean that the last refresh couldn't tell, and `PR not fetched yet` that none has looked. Without a PR there is nothing. In JSON, `pr_lookup` says which it is.

For github.com nothing has to be set up. The token has to be able to read checks too, or the lookup fails. It comes from `GH_TOKEN` or `GITHUB_TOKEN`, or else from `gh auth token`. To use another one, or a GitHub Enterprise Server:

```toml
[forge."github.com"]
token_file = "/run/secrets/github_token" # or token_command

[forge."github.example.com"] # its API is at https://github.example.com/api/v3, or else set the base_url
```

moira finds the repository from the remote `origin`. If that is your fork, or has an alias from your ssh config as its host, name the repository the PRs are in. For a Project with its Issues in GitHub, it is also the default `scope`:

```toml
[project."/path/to/repo"]
forge = "github.com/owner/name"
```

## Cleanup

`moira cleanup` removes the Worktrees of the Project you are in that are finished, with their branches and Tabs.

1. Run `moira cleanup --dry-run` to see which would be removed, and why it would keep the others. This changes nothing.
2. Run `moira cleanup`. It shows the same, asks once, and removes them one at a time.

```
moira  login  would be removed with its branch: PR #47 was merged into main
moira  spike  would be removed, but its branch is kept: PR #50 was closed without merging
moira  search  kept: it has uncommitted changes
```

`--project` chooses another Project and `--all` looks at every one; outside a Project you need one of them. It first fetches the default branch, the PRs and the Issues. If the default branch can't be fetched, it warns and goes on with what is there.

**A Worktree is finished** if it has no open PR and one of these is true:

- Its changes are in the default branch, also squashed or rebased. A new branch without commits of its own doesn't count.
- Its PR was merged into the default branch, or was closed without merging. A closed one doesn't count while the Issue in the stored [link](#issue-links) is open or started.
- The Issue in its stored link is done or cancelled. A guess never counts.
- Its folder is gone.

**It is only removed if nothing gets lost.** It is kept if it has uncommitted changes, a merge or rebase in progress, or commits that aren't in the default branch, and if moira can't check one of these. One that looks finished is also kept if its PR or Issue can't be checked. If the PR was closed or the Issue cancelled, such commits don't keep the Worktree, but the branch stays. Files that git ignores don't count, and would be deleted.

If moira doesn't know the [host of the PRs](#prs), it warns that it can't look for them. An open PR doesn't keep the Worktree then.

**Never removed:** the main worktree, a detached or locked one, one whose branch is checked out twice, and any that moira runs in, by its folder or by its Tab.

To remove Worktrees that aren't finished, name their branches: `moira cleanup login search`. They have to be safe to remove all the same.

**Just before each removal**, moira looks again at its files, commits, lock and Tabs, but doesn't ask about its PR and Issue again. A Worktree is kept if it has a new commit by then, or anything else there that would have kept it. moira never forces a removal, and never deletes a branch on the remote. After a removal it says which commit a deleted branch was at, so `git branch login 1a2b3c4` brings it back.

**Tabs.** An Agent that is working or waiting for you in one of its Tabs keeps the Worktree. Other programs are named before you confirm, and end when their Tab is closed. A Tab that also has a pane outside the Worktree's folder stays open, and moira says so. If Rex isn't running, the Worktree is removed all the same. If Rex can't tell what is in the Tabs, it is kept.

**Hooks.** If the Project has [worktrunk hooks](https://worktrunk.dev/hook/) that nobody approved, moira shows them and asks whether to run them this time, skip every hook, or keep the Project's Worktrees. `--approve-hooks` and `--no-hooks` answer that beforehand. If moira can't read the hooks, it keeps the Worktrees unless you use one of these. If a `pre-remove` hook fails, the Worktree stays.

**In scripts.** With `--json`, or without a terminal, it needs `--dry-run` or `--yes`. `--yes` never approves hooks: without one of the two flags above, those Worktrees are kept. It exits 1 if a removal failed, a branch you named was kept, or moira couldn't look at a Project.

With `--json`, each entry of `worktrees` has an `outcome` (`would_remove`, `removed`, `kept` or `failed`), a `reason` with a `kind` and a `message`, a `branch_outcome` (`deleted`, `kept`, or null if the Worktree is still there or moira can't tell), its last commit as `head`, its `tabs`, the `programs` in those that are closed, `mismatches` and `warnings`. `path` is its folder. `errors` has the Projects moira couldn't look at, and `warnings` what it couldn't fetch, so a finished Worktree can be missing. In a dry run, `hooks` has the hooks nobody approved, for each Project with something to remove, and `checked_at` is when it began to fetch, in milliseconds since 1970.

### Worktrees removed with `wt`

`moira forget <branch>` drops the Tabs moira recorded for a Worktree that is gone, and its Issue Link once the branch is gone too. `--unlink` drops the link in any case, and `--close-tab` closes the Tabs, except one that also has a pane elsewhere. It does nothing if the branch has a Worktree again, and running it twice is fine.

To have `wt remove` run it, add this to `~/.config/worktrunk/config.toml`. The [home-manager module](#with-nix-and-home-manager) does it for you:

```toml
[post-remove]
moira = "moira forget --project {{ repo_path }} {{ branch }} --close-tab"
```

Without the hook, moira forgets such Worktrees the next time it lists them, but their Tabs stay open.

## Development

The tools come from [devenv](https://devenv.sh): `devenv shell -- cargo test` runs the suite, and `devenv shell -- test-oldest-wt` runs it on the oldest supported `wt`. `nix flake check` builds the package, without the suite, and checks the home-manager module. `nix fmt flake.nix nix` formats them.
