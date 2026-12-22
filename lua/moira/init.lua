-- The Rex plugin of moira. In Rex's init.lua:
--
--   require("moira").setup{
--     bin = "moira",             -- the default: looked up on Rex's PATH
--     layout = function(wt)      -- the default: one shell in the Worktree
--       return rex.layout.block{
--         flavor = "com.superlogical.terminal.shell",
--         options = { cwd = wt.path },
--       }
--     end,
--   }
--   rex.bind("ctrl+b>p", "moira_pick")
--   rex.bind("ctrl+b>w", "moira_open")
--
-- `layout` gets { project, project_path, branch, path, issue, session_id }, where
-- `issue` is { key, title, url, tracker } or nil. This table is a public API:
-- changing or removing a field bumps the protocol (ADR 0002).
--
-- Every file is loaded here, so that an upgrade never mixes versions.
local binary = require("moira.binary")
local palette = require("moira.palette")
local picker = require("moira.picker")
local sessions = require("moira.sessions")
local tabs = require("moira.tabs")

local M = {}

local function one_shell(wt) return tabs.shell(wt.path) end

local layout = one_shell

-- The folder of the pane the action ran in, or nil.
local function focused_folder(ctx)
  if ctx.block_id == nil then return nil end
  local reported = rex.block.call("com.superlogical.terminal", "pwd", {})
  if reported == nil or reported.pwd == nil then return nil end
  -- Most shells report a URL, file://host/path with percent-encoding.
  local path, is_url = reported.pwd:gsub("^file://[^/]*", "")
  if is_url == 0 then return path end
  return (path:gsub("%%(%x%x)", function(hex) return string.char(tonumber(hex, 16)) end))
end

-- Makes or finds the Worktree. Returns nil if the user cancelled.
local function open_worktree(args, folder)
  local target, project = args.target, args.project
  if target == nil then
    target, project = palette.target(project, folder)
    if target == nil then return nil end
  end
  local function try(hooks)
    local command = { "open" }
    if project then command[#command + 1] = "--project=" .. project end
    if args.as_branch then command[#command + 1] = "--as-branch" end
    if args.no_start then command[#command + 1] = "--no-start" end
    if hooks then command[#command + 1] = hooks end
    command[#command + 1] = "--"
    command[#command + 1] = target
    return binary.try(command, folder)
  end
  local opened, err = try(args.no_hooks and "--no-hooks" or nil)
  if err and err.kind == "hooks_need_approval" then
    local answer = palette.hooks(err.hooks)
    if answer == nil then return nil end
    opened, err = try(answer == "run" and "--approve-hooks" or "--no-hooks")
  end
  if err then binary.fail(err.message) end
  return opened
end

-- Which parts of the Issue's Start failed and why, or nil. Parts that failed
-- alike are said together.
local function failed_start(writes)
  local outcomes, parts = {}, {}
  for _, write in ipairs(writes or {}) do
    if write.error_kind then
      local outcome = write.outcome
      if parts[outcome] then
        parts[outcome] = parts[outcome] .. " and " .. write.part
      else
        outcomes[#outcomes + 1] = outcome
        parts[outcome] = write.part
      end
    end
  end
  if #outcomes == 0 then return nil end
  local failures = {}
  for i, outcome in ipairs(outcomes) do failures[i] = parts[outcome] .. " " .. outcome end
  return "the Start of the Issue: " .. table.concat(failures, "; ")
end

local function check_local(ctx)
  if ctx.server ~= nil then
    binary.fail("this session is on another machine, and moira only works with the local Rex")
  end
end

local function open(ctx, args)
  check_local(ctx)
  local folder
  if args.project == nil then
    folder = focused_folder(ctx)
    if folder == nil then
      binary.fail("can't tell which Project you mean: the focused pane has no folder")
    end
  end
  local opened = open_worktree(args, folder)
  if opened == nil then return nil end

  local warnings = opened.warnings or {}
  warnings[#warnings + 1] = failed_start(opened.writes)
  local session_id, window_id, unrecorded
  if opened.tab then
    session_id, window_id = opened.tab.session_id, opened.tab.window_id
  else
    local project = { name = opened.project, path = opened.project_path }
    session_id = opened.session_id or sessions.settle(project, { choice = args.session })
    -- The Worktree stays.
    if session_id == nil then return nil end
    local arranged = layout{
      project = opened.project,
      project_path = opened.project_path,
      branch = opened.branch,
      path = opened.path,
      issue = opened.issue,
      session_id = session_id,
    }
    if type(arranged) ~= "table" then binary.fail("layout(wt) returned no layout") end
    window_id = tabs.make(session_id, arranged)
    local _, err = binary.try{
      "tab", "record", "--project=" .. opened.project_path, "--window=" .. window_id,
      "--", opened.branch,
    }
    unrecorded = err and err.message
  end
  local not_shown = tabs.show(ctx, session_id, window_id)
  if not_shown then
    warnings[#warnings + 1] = "the Tab is open, but the app couldn't switch to it: " .. not_shown
  end
  if unrecorded then
    -- An error and not a warning, which an app wouldn't show: the next open
    -- makes another Tab.
    binary.fail("the Tab is open, but moira can't record it: " .. unrecorded)
  end
  for _, warning in ipairs(warnings) do rex.log("warn", "moira: " .. warning) end
  return {
    project = opened.project,
    project_path = opened.project_path,
    branch = opened.branch,
    path = opened.path,
    session_id = session_id,
    window_id = window_id,
    -- Rex would turn an empty list into an object.
    warnings = #warnings > 0 and warnings or nil,
  }
end

local function pick(ctx)
  check_local(ctx)
  local choice = picker.choose()
  if choice == nil then return nil end
  -- Not through rex.invoke, where Rex can't ask anything.
  if choice.open then return open(ctx, choice.open) end
  -- In a repo, moira makes it a Project.
  local project = choice.project
    or binary.run({ "list", "--project=." }, choice.folder).projects[1]
  local session_id = sessions.show(ctx, project)
  if session_id == nil then return nil end
  return { project = project.name, project_path = project.path, session_id = session_id }
end

function M.setup(opts)
  opts = opts or {}
  if opts.layout ~= nil and type(opts.layout) ~= "function" then
    error("moira: layout has to be a function", 2)
  end
  binary.bin = opts.bin or "moira"
  layout = opts.layout or one_shell

  rex.action{
    name = "moira_open",
    title = "Open Worktree",
    description = "Go to the Tab of a branch's Worktree, or make both.",
    category = "moira",
    keywords = "moira branch issue worktree",
    args = {
      -- An Issue's key or a branch.
      target = "string?",
      -- The target is a branch, even one named like a key.
      as_branch = "boolean?",
      -- A name or a path. Without it, it is the focused pane's Project.
      project = "string?",
      -- The Project's session if it has none: a full ID, or `new`.
      session = "string?",
      no_start = "boolean?",
      no_hooks = "boolean?",
    },
    run = open,
  }

  rex.action{
    name = "moira_pick",
    title = "Go to Work",
    description = "Go to a Worktree or a Project, open an Issue, or add a Project.",
    category = "moira",
    keywords = "moira worktree issue project session folder open",
    run = pick,
  }
end

return M
