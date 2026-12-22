-- The session where a Project's new Tabs open.
local binary = require("moira.binary")
local palette = require("moira.palette")
local tabs = require("moira.tabs")

local M = {}

-- Records a session for a Project that has none. `choice` is its ID or `new`,
-- and without it the palette asks. Returns the Project's session, or nil if the
-- user cancelled.
function M.settle(opened, choice)
  choice = choice or palette.session(opened)
  if choice == nil then return nil end
  local session_id = choice
  if choice == "new" then
    local created, err = rex.call("session.create", { label = opened.project })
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

return M
