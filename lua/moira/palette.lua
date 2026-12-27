-- The questions moira asks in Rex's palette. Rex can only ask inside an
-- action, and not through pcall.
local binary = require("moira.binary")

local M = {}

-- The most items Rex takes.
local MAX_ITEMS = 2000

local REASONS = {
  timeout = "nobody answered",
  no_client = "no Rex app is connected",
  unsupported = "no connected Rex app can show questions",
  busy = "the palette already shows another question",
}

-- The answer to a question with this title, or nil if the user cancelled.
local function check(title, answer, why, detail)
  if answer == nil and why ~= "cancelled" then
    local reason = REASONS[why] or detail or tostring(why)
    binary.fail('can\'t ask "' .. title .. '": ' .. reason)
  end
  return answer
end

-- Returns the answer, or nil if the user cancelled. Drops the last items if they
-- are too many.
function M.pick(options)
  for i = #options.items, MAX_ITEMS + 1, -1 do options.items[i] = nil end
  return check(options.title, rex.ui.pick(options))
end

-- Asks which of the Projects that share an Issue gets its Worktree. They are as
-- `moira suggest` has them. Returns one of them or nil.
function M.project(key, projects)
  local items = {}
  for i, project in ipairs(projects) do
    items[i] = {
      id = tostring(i), title = project.project, subtitle = project.project_path, icon = "folder",
    }
  end
  local answer = M.pick{
    title = "Project for " .. key,
    placeholder = "Several share it: choose where its Worktree goes",
    items = items,
  }
  return answer and projects[tonumber(answer)]
end

-- Asks for the branch of the first Worktree of an Issue. `suggested` is there to accept
-- or change. Returns nil if the user cancelled.
function M.branch(key, project_name, suggested)
  local title = "Branch for " .. key .. " in " .. project_name
  local answer = check(title, rex.ui.input{
    title = title, placeholder = "Name of its branch", value = suggested, confirm = "Open",
  })
  answer = answer and answer:match("^%s*(.-)%s*$")
  return answer ~= "" and answer or nil
end

-- Asks about hooks nobody approved. Returns `run`, `skip` or nil.
function M.hooks(hooks)
  local commands = {}
  for i, hook in ipairs(hooks) do
    local name = hook.name and " " .. hook.name or ""
    commands[i] = hook.type .. name .. ": " .. hook.command
  end
  return M.pick{
    title = "Run this Project's hooks?",
    placeholder = "Nobody approved them yet",
    items = {
      {
        id = "run",
        title = "Run them this time",
        subtitle = table.concat(commands, "\n"),
        icon = "terminal",
      },
      { id = "skip", title = "Skip every hook" },
    },
  }
end

-- Asks for the session of a Project, given as { name, path }, which can be one of
-- these living ones. The `likely` ones, given by ID, come first. Returns its ID, `new`
-- or nil.
function M.session(project, living, likely)
  local users = {}
  for _, other in ipairs(binary.run({ "list" }).projects) do
    if other.session_id and other.path ~= project.path then
      local others = users[other.session_id]
      users[other.session_id] = others and others .. ", " .. other.name or other.name
    end
  end
  local items, by_id = {}, {}
  for _, session in ipairs(living) do by_id[session.session_id] = session end
  local function add(session)
    -- Gone, or there already.
    if session == nil then return end
    by_id[session.session_id] = nil
    local used_by = users[session.session_id]
    items[#items + 1] = {
      id = session.session_id,
      title = session.label,
      icon = "terminal",
      detail = used_by and "used by " .. used_by,
    }
  end
  for _, id in ipairs(likely) do add(by_id[id]) end
  items[#items + 1] = { id = "new", title = "New session", icon = "plus" }
  for _, session in ipairs(living) do add(by_id[session.session_id]) end
  return M.pick{
    title = "Session for " .. project.name,
    placeholder = "Where its new Tabs open",
    items = items,
  }
end

-- The branches a Worktree can have: first those that have one, then the local
-- ones and then the remote ones, each with the newest commit first.
local function branches(project)
  local items, seen = {}, {}
  local function add(branch, icon, detail)
    if seen[branch] then return end
    seen[branch] = true
    items[#items + 1] = { id = branch, title = branch, icon = icon, detail = detail }
  end
  -- The main worktree has this one.
  if project.branch then seen[project.branch] = true end
  for _, worktree in ipairs(project.worktrees) do add(worktree.branch, "folder", "Worktree") end

  local run, reason = rex.exec{
    "git", "-C", project.path, "for-each-ref", "--sort=-committerdate",
    "--format=%(refname)", "refs/heads", "refs/remotes",
  }
  if run and not run.ok then reason = run.stderr end
  if reason then binary.fail("can't list the branches of " .. project.name .. ": " .. reason) end
  local remote = {}
  for reference in run.stdout:gmatch("[^\n]+") do
    local branch = reference:match("^refs/heads/(.+)$")
    if branch then
      add(branch, "branch")
    else
      remote[#remote + 1] = reference
    end
  end
  for _, reference in ipairs(remote) do
    local name, branch = reference:match("^refs/remotes/([^/]+)/(.+)$")
    if branch and branch ~= "HEAD" then add(branch, "branch", name) end
  end
  return items
end

-- Asks for a branch of a Project, which can be a new one.
-- Returns it and the Project's path, or nil.
function M.target(project_argument, folder)
  local listed = binary.run({ "list", "--project=" .. (project_argument or ".") }, folder)
  local project = listed.projects[1]
  local answer = M.pick{
    title = "Open Worktree in " .. project.name,
    placeholder = "Branch, or a name for a new one",
    items = branches(project),
    allow_other = true,
  }
  if type(answer) == "table" then answer = answer.text:match("^%s*(.-)%s*$") end
  if answer == nil or answer == "" then return nil end
  return answer, project.path
end

return M
