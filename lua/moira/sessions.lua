-- The session where a Project's new Tabs open.
local binary = require("moira.binary")
local palette = require("moira.palette")
local tabs = require("moira.tabs")

local M = {}

local function list_living()
  local list, err = rex.call("session.list")
  if err then binary.fail("can't list Rex's sessions: " .. err) end
  return list.sessions or {}
end

local function is_living(session_id)
  if session_id == nil then return false end
  for _, session in ipairs(list_living()) do
    if session.session_id == session_id then return true end
  end
  return false
end

-- Records a session for a Project, given as { name, path }, that has none.
-- `options.choice` is its ID or `new`. Without it, moira takes the only session with
-- all its panes in the Project, or else the palette asks. A new one gets
-- `options.windows`, if any. Returns the Project's session, or nil if the user
-- cancelled.
function M.settle(project, options)
  local choice = options.choice
  if choice == nil then
    local linked, err = binary.try{ "session", "link", "--project=" .. project.path }
    -- The user can still choose.
    if err then rex.log("warn", "moira: can't compare the sessions: " .. err.message) end
    if linked and linked.session_id then return linked.session_id end
    choice = palette.session(project, list_living(), linked and linked.likely or {})
  end
  if choice == nil then return nil end
  local session_id = choice
  if choice == "new" then
    local created, err = rex.call("session.create", {
      label = project.name,
      initial_windows = options.windows,
    })
    if err then binary.fail("can't make a session: " .. err) end
    session_id = created.session_id
  end
  local recorded = binary.run{
    "session", "record", "--project=" .. project.path, "--", session_id,
  }
  if choice == "new" and recorded.session_id ~= session_id then
    -- Another open recorded one first. moira closes a session only here.
    local _, err = tabs.attached("session.destroy", { session_id = session_id })
    if err then rex.log("warn", "moira: can't close the extra session: " .. err) end
  end
  return recorded.session_id
end

-- Shows the session of a Project, given as `moira list` has it. If it has none
-- that is living, it gets one as `settle` says. Returns its ID, or nil if the user
-- cancelled.
function M.show(ctx, project)
  local session_id = project.session_id
  if not is_living(session_id) then
    if project.missing then binary.fail("the Project at " .. project.path .. " is missing") end
    session_id = M.settle(project, {
      -- Not a Tab: those belong to Worktrees. Without it, there is nothing to see.
      windows = { { layout = tabs.shell(project.path) } },
    })
    if session_id == nil then return nil end
  end
  local err = tabs.show(ctx, session_id)
  if err then binary.fail("the app couldn't switch to the session: " .. err) end
  return session_id
end

return M
