# moira

moira follows a piece of work from an Issue to a Worktree, its Tab in Rex, its PR and its cleanup. It is a Rust binary and a small Lua plugin for [Rex](https://www.superlogical.com/rex/docs), built on [worktrunk](https://github.com/max-sixty/worktrunk).

It is still being built. Today it lists Projects and their Worktrees, and opens a branch's Worktree in a Tab.

## Requirements

- `git` and `wt` (worktrunk) 0.84.0 to 0.85.1
- A local Rex. Sessions on another machine aren't supported.
- `moira`, `git`, `wt` and `rex` on the PATH of the Rex server
- Remote Control turned on in the settings of Rex's app, so that `moira open` typed in a terminal can switch to the Tab. Without it the Tab is still made.

## Rex plugin

Add this to Rex's `init.lua`, with the path of your clone:

```lua
local lua = "/path/to/moira/lua/"
package.path = lua .. "?.lua;" .. lua .. "?/init.lua;" .. package.path
require("moira").setup{}

-- The plugin never binds keys itself.
rex.bind("ctrl+b>w", "moira_open")
```

Then run `rex config reload`, also after each upgrade of moira.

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

### Opening a Worktree

- **From a key or the palette** ("Open Worktree"): pick a branch of the focused pane's Project, or type a name for a new one.
- **From a Rex terminal:** `moira open <branch>`. With `--no-tab` it only makes the Worktree.

Both go to the Worktree's Tab if it has one, and make one otherwise. The first time, moira asks which session the Project's Tabs open in. `moira session use <id>` changes it later.

Rex stops an action after 30 s, which includes worktrunk's `pre-start` hooks when you open from a key. Put slow work in `post-start`.

## Development

The tools come from [devenv](https://devenv.sh): `devenv shell -- cargo test` runs the suite, and `devenv shell -- test-oldest-wt` runs it on the oldest supported `wt`.
