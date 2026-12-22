-- The session where a Project's new Tabs open.
local binary = require("moira.binary")
local palette = require("moira.palette")
local tabs = require("moira.tabs")

local M = {}

local function is_living(session_id)
  if session_id == nil then return false end
  local list, err = rex.call("session.list")
  if err then binary.fail("can't list Rex's sessions: " .. err) end
  for _, session in ipairs(list.sessions or {}) do
    if session.session_id == session_id then return true end
  end
  return false
end

-- Records a session for a Project that has none. `choice` is its ID or `new`,
-- and without it the palette asks. A new one gets these windows, if any. Returns
-- the Project's session, or nil if the user cancelled.
function M.settle(opened, choice, windows)
  choice = choice or palette.session(opened)
  if choice == nil then return nil end
  local session_id = choice
  if choice == "new" then
    local created, err = rex.call("session.create", {
      label = opened.project,
      initial_windows = windows,
    })
    if err then binary.fail("can't make a session: " .. err) end
    session_id = created.session_id
  end
  local recorded = binary.run{
    "session", "record", "--project=" .. opened.project_path, "--", session_id,
  }
  if choice == "new" and recorded.session_id ~= session_id then
    -- Another open recorded one first. moira closes a session only here.
    local _, err = tabs.attached("session.destroy", { session_id = session_id })
    if err then rex.log("warn", "moira: can't close the extra session: " .. err) end
  end
  return recorded.session_id
end

-- Shows the session of a Project, given as `moira list` has it. If it has none
-- that is living, the palette asks for one. Returns its ID, or nil if the user
-- cancelled.
function M.show(ctx, project)
  local session_id = is_living(project.session_id) and project.session_id
    or M.settle(
      { project = project.name, project_path = project.path },
      nil,
      -- Not a Tab: those belong to Worktrees. Without it, there is nothing to see.
      { { layout = tabs.shell(project.path) } }
    )
  if session_id == nil then return nil end
  local err = tabs.show(ctx, session_id)
  if err then binary.fail("the app couldn't switch to the session: " .. err) end
  return session_id
end

return M
