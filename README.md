# moira

moira follows a piece of work from an Issue to a Worktree, its Tab in Rex, its PR and its cleanup. It is a Rust binary and a small Lua plugin for [Rex](https://www.superlogical.com/rex/docs), built on [worktrunk](https://github.com/max-sixty/worktrunk).

It is still being built. Today it shows Projects, their Worktrees with their PRs on GitHub, and your Issues in Orbit, Linear or GitHub, in a [dashboard](#dashboard) or a list, opens the Worktree of an Issue or a branch in a Tab, moves the Issue to In progress and assigns it to you, and remembers which Issue a Worktree is for.

## Requirements

- `git` and `wt` (worktrunk) 0.84.0 to 0.85.1. The [Nix package](#with-nix-and-home-manager) brings its own, and prefers yours.
- A local Rex. Sessions on another machine aren't supported.
- `moira`, `git`, `wt` and `rex` on the PATH of the Rex server
- Optional: [gh](https://cli.github.com), as a source of the token for GitHub
- Optional: [zoxide](https://github.com/ajeetdsouza/zoxide), also on that PATH, to pick folders that aren't Projects yet
- Optional: `xdg-open`, to open PRs and Issues in the browser from the dashboard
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

- **`worktrunkHook.enable`** adds a `post-remove` hook named `moira` to `programs.worktrunk.settings`, so that a Worktree removed with `wt` is forgotten and its Tabs are closed. It needs `programs.worktrunk.enable`, with `package = null` if you get `wt` elsewhere. The command it runs, `moira forget`, isn't built yet, so for now the hook fails in the background and changes nothing.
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
```

With the home-manager module, leave out the first two lines: Rex finds the plugin by itself.

Then run `rex config reload`, also after each upgrade of moira.

This binds a key that runs the [dashboard](#dashboard) in a new tab:

```lua
rex.action{
  name = "moira_dashboard",
  title = "Dashboard",
  run = function()
    local _, err = rex.session.new_window{
      layout = rex.layout.block{
        flavor = "com.superlogical.terminal.shell",
        options = { command = { "moira" } },
      },
    }
    if err then error(err, 0) end
  end,
}
rex.bind("ctrl+b>m", "moira_dashboard")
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

`moira` without arguments, or `moira dashboard`, shows every Worktree of all Projects with its changes, how far it is ahead of and behind the default branch, its PR and checks, its Issue and its Tabs. Next to it, each Tracker account that a Project uses has a view of its own with your Issues there, also those without a Worktree. From there you open a Worktree in its Tab, or start work on an Issue.

To use it for the first time:

1. Add your Projects, as in the first two steps for [the picker](#the-picker).
2. For the views with Issues, set the `account` and `scope` of those Projects, as under [Issues](#issues). Each account gets a view with the name it has in the config, such as `github` for `[tracker.github]`.
3. Run `moira` in a terminal, or bind a key to it as under [Rex plugin](#rex-plugin).
4. Press `tab` for your Issues in the first account, by their state in the Tracker, and again for the next account. `shift-tab` goes back, `g` groups them by Project instead, and `v` shows more about the selected row.
5. Press `⏎` on an Issue to make its Worktree, or on one that has a Worktree to go to its Tab. The Tab needs the [Rex plugin](#rex-plugin), and Remote Control has to be on for Rex's app to switch to it, as under [Requirements](#requirements).

| Key | What it does |
| --- | --- |
| `↑` `↓` or `k` `j` | Move the selection |
| `]` `[` | Go to the first row of the next or the previous group |
| `home` `end` | Go to the first or the last row |
| `⏎` | Go to the Tab of the Worktree, or make one. On an Issue without a Worktree, ask for its branch and make it |
| `s` | [Start](#start) the Issue, without making a Worktree |
| `/` | Search projects, branches, Issue keys and titles. `⏎` or `esc` keeps the filter, and `esc` then clears it |
| `tab` / `shift-tab` | Go to the next / the previous view: the Worktrees, then the accounts by name, and around. `view_order` changes the order |
| `v` | Switch between the table and the detail layout |
| `g` | Group by Project or by state: the State category among the Worktrees, and the Tracker's own state in the view of an account |
| `a` | In the views with Issues: show yours or everybody's |
| `f` | In the views with Issues: show all, only those with a Worktree, or only those without one |
| `C` | In the views with Issues: show only those in the current cycle, or all again |
| `o` / `O` | Open the PR / the Issue in the browser, with `xdg-open` |
| `r` | Fetch everything now, with tokens read again |
| `q` | Quit, unless it is still opening or starting something. `ctrl-c` always quits |

**Starting work on an Issue:** `⏎` suggests a branch, which you can change: one that is still linked to the Issue, else the name Linear has for it, or one made from its title. `⏎` again makes the Worktree, links and [Starts](#start) the Issue as `moira open` does, and opens the Tab. If several Projects share the Issue, choose one first with `↑` `↓`; `tab` goes to the branch and back. If one of them got a Worktree for the Issue in the meantime, moira makes no second one. A branch that already has a Worktree can't be chosen: [link](#issue-links) it to the Issue instead.

- If the Project has worktrunk hooks nobody approved, it asks whether to run them this time or to skip every hook.
- If it can't tell which [session](#sessions) the Tab belongs in, it asks. `esc` leaves the Worktree without a Tab.
- If Rex isn't running, it still makes the Worktree, and says that there is no Tab.

`s` on a Worktree only works with a stored [link](#issue-links), not with a guess. If several Projects share an Issue without a Worktree and their `start_state` or `state_map` differ, `s` changes nothing: make its Worktree to choose the Project.

**`moira was updated, restart it`** means that a newer moira wrote its state. The dashboard goes on with what it last read, but opens nothing until you quit it and start it again.

The view of an account is there even when it has no Issues. A red `⚠` by its name means that the last refresh of it failed, and a line at the bottom says why. In a narrow terminal, `…` stands for the views that have no room.

It groups the Issues by the Tracker's own states, in the Tracker's order: first the open ones, then the started ones. States with the same name are one group if they are of the same kind, also those of several teams, projects or repositories. If your `state_map` maps a state to a State category, the state keeps its name, but whether it counts as open, started, done or cancelled comes from the category. Issues fetched before moira knew that order come last until the next refresh.

To put the views in another order, name them in the config. `worktrees` is the view with the Worktrees, and the others are accounts, such as `github` for `[tracker.github]`. Views you leave out come after these, in their usual order. The dashboard starts in the first view:

```toml
[dashboard]
view_order = ["work", "worktrees", "github"]
```

To start in another one, name it in the same way: `moira dashboard --view github`.

What `g`, `a`, `f` and `C` choose holds for the views of all accounts, and the Worktrees have a `g` of their own. A search holds for every view.

`C` works in Orbit and Linear, where a project or team has a cycle that goes on now. If an account has Issues of several, those of a project or team without a current cycle are left out. The view of an account without any current cycle, such as one of GitHub, keeps showing all its Issues. To start the dashboard with only the current cycle, put this in the config; `C` still shows all of them:

```toml
[dashboard]
current_cycle = true
```

Between an Issue and its Worktree, the view of an account has two more columns with what else the Tracker says about the Issue:

| Column | First line | Second line |
| --- | --- | --- |
| `priority` | Its priority: `‼ urgent`, `↑ high`, `= medium` or `↓ low` | How long ago it last changed in the Tracker, such as `2h ago` |
| `labels` | Its first label, and `+2` for two more | Who it is assigned to, only while `a` shows everybody's Issues |

What an Issue lacks stays empty, and so does what its Tracker doesn't have:

- **GitHub** has no priority for an Issue. The assignees are their logins, the first with `+1` for one more. moira asks for the first ten labels and assignees of an Issue, so it never shows more than `+9`.
- **Linear** has one assignee. moira asks for the first five labels of an Issue, so it never shows more than `+4`.
- **Orbit** needs a token that may read the labels of the project and the members of the workspace. Without that, or while Orbit can't be asked for them, the labels and the assignees stay empty or as they were. moira asks for these lists at most every ten minutes, so the name of a new label can take that long to show.

A terminal with fewer than 112 columns has no room for `labels`. The Worktrees, the detail layout, the picker and `moira list` show none of this. Issues that were fetched before moira knew these facts get them with the next refresh.

Issues that are done or cancelled are left out. An Issue of several Projects with the same `scope` is there once: grouped by Project, it is under the Project of its Worktree, or else under the names of all of them.

The detail layout is a list with a pane about the selected row: its changes, PR, Issue and Tabs, and how old all of that is. To start with it, run `moira dashboard --layout detail` or put it in the config. The tables `[keys.dashboard]` and `[keys.common]` change the keys, and the first wins. `[keys.new_worktree]` does the same for all its dialogs, with `confirm`, `cancel` and `next_field`, except that only `ctrl-c` quits from a dialog:

```toml
[dashboard]
layout = "detail"

[keys.dashboard]
refresh = "ctrl-r"
open_pr = "p"
```

The other names are `open`, `start`, `open_issue`, `search`, `next_group`, `previous_group`, `first`, `last`, `switch_view`, `previous_view`, `switch_layout`, `switch_grouping`, `toggle_every_issue`, `filter_issues` and `toggle_current_cycle`, and in both tables `up`, `down` and `quit`.

A `⚠` line in the pane is a Mismatch: the PR, the Issue and the commits disagree about whether the work is over. moira only shows it, and only for a stored [link](#issue-links), not for a guess:

- The PR was merged or closed, but the Issue is still open or started.
- The Issue is done or cancelled, but the PR is still open.
- The Issue is done, but its branch has commits outside the default branch and no PR.

In the table layout a row has two lines, and each column holds two facts that belong together. The names of the columns stay at the top while the rows scroll:

| Column | First line | Second line |
| --- | --- | --- |
| worktree | The branch. For an Issue without a Worktree, `⏎ to start` | Its changes |
| issue | The title of the Issue, or `no issue` | Its key and its state in the Tracker. Grouped by state, the Project, without the state if the title of the group says it already |
| PR | Its number and state | Its checks |
| tabs | The open Tabs | How old the row is, only when that is too old to trust. While the row is fetched, a spinner |

The Worktrees have the worktree column first, and the view of an account the issue column. What has nothing to say is left empty, except that a Worktree without changes says `clean`.

- **Changes:** `↑` and `↓` count the commits ahead and behind, `● +10 -2` is what isn't committed, and `✗conflict` means that it has conflicts or that a merge with the default branch would. `old` is what `wt` said some time ago, because it fails now.
- **Issue:** `~` marks a [guess](#issue-links), and `shared` an Issue with several Worktrees in the Project. An Issue that was never fetched has its key in place of the title. In the view of an account, `+1` after the branch counts its other Worktrees.
- **Tabs:** `▣ 2` counts the open ones. `…` means that Rex wasn't asked yet, and `?` that it can't answer.
- **Age:** how long ago the Tracker and the Forge last answered. The one at the top right is for all of them: yellow from 2 min, red with `⚠` from 10 min. A row only has its own below its Tabs from 10 min, or `never`. If one of them fails, only what it couldn't fetch has a `⚠` in its column, with the age of what it still shows: after the key of an Issue, and below a PR. A line at the bottom says why.

While it has the focus, it looks at the Worktrees every 5 s and fetches what is over 60 s old, and PRs whose checks are running every 15 s, for up to 30 min. Without the focus, it fetches what is over 5 min old. The interval under [Automatic refreshes](#automatic-refreshes) replaces the 60 s, and the 5 min if it is longer. Everybody's Issues are only fetched while `a` shows them: when you press it, and then every 5 min, or at the interval if it is longer. `"off"` leaves only `r` and pressing `a`.

**`daemon not running`** at the bottom means that Rex runs without `moira daemon`, so moira only notices tabs you create yourself once it runs again, and doesn't notice which Tab you use. The [home-manager module](#with-nix-and-home-manager) runs the daemon for you, and `journalctl --user -u moira` says why it stopped. Without the module, run `moira daemon` in a terminal. The line goes away within a few seconds.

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

Their Issues are left out of the dashboard's views of the account, of `moira list` and of the picker in Rex, mine and everybody's. A Worktree is always shown, with its Issue, and `moira open ENG-12` still works for a hidden one.

### Commands

- **`moira open MOIRA-12`** opens the Worktree linked to that Issue, or else the one whose branch name has the key, and links it. If there is none, it makes one, on the branch still linked to the Issue or else on a new one: the Tracker's suggestion, or a name such as `moira-12-fix-the-login`. A branch named exactly as you typed wins over all of these, and is linked to the Issue unless you add `--as-branch`. Outside a Project, the key's prefix decides which one it is. In a shell, a GitHub key needs quotes: `moira open '#42'`.
- **`moira refresh`** fetches your Issues that aren't done or cancelled, and the Issues and [PRs](#prs) of your Worktrees, and exits 1 if a source failed. `--project` fetches for one Project only.
- **`moira list`** shows them as last fetched, with how long ago that was and what went wrong since. It never waits for the network, but it [starts a refresh](#automatic-refreshes) of what is old. It also shows the repos zoxide knows that aren't Projects yet.

What was fetched, and which Tabs were used last, is in `~/.cache/moira`, which is safe to delete.

### Start

To Start an Issue is to move it to In progress and to add you to its assignees. Linear has room for only one, so there an Issue of somebody else stays theirs. This happens:

- when `moira open MOIRA-12`, or the same from Rex, makes the Issue's Worktree. Opening one that is there already changes nothing in the Tracker, and neither does opening a branch by its own name, even one named `moira-12`.
- when you make the Issue's Worktree in the [dashboard](#dashboard).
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

## Development

The tools come from [devenv](https://devenv.sh): `devenv shell -- cargo test` runs the suite, and `devenv shell -- test-oldest-wt` runs it on the oldest supported `wt`. `nix flake check` builds the package, without the suite, and checks the home-manager module. `nix fmt flake.nix nix` formats them.
