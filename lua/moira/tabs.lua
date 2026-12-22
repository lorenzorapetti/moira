-- Makes Tabs and shows them. Only this plugin makes them (ADR 0002).
local binary = require("moira.binary")

local M = {}

-- Calls a method that needs its caller to be attached to the session. An app
-- is attached to what it shows, and `rex do` to nothing.
function M.attached(method, args)
  local result, err = rex.call(method, args)
  if err and err:find("not attached", 1, true) then
    local _, refused = rex.call("session.attach", { session_id = args.session_id })
    if refused then return nil, refused end
    result, err = rex.call(method, args)
  end
  return result, err
end

-- Makes a window in the session and returns its ID. It has no name, so that
-- it shows the title of its pane.
function M.make(session_id, layout)
  local window, err = M.attached("session.new_window", { session_id = session_id, layout = layout })
  if err then binary.fail("can't make a Tab: " .. err) end
  return window.window_id
end

-- The app to switch: the one that ran the action, or else the one connected
-- last, since Rex can't tell which one the user looks at.
local function find_app(ctx)
  local list, err = rex.call("client.list", { kinds = { "app" } })
  if err then return nil, err end
  local newest
  for _, app in ipairs(list.clients or {}) do
    if app.client_id == ctx.client_id then return app end
    if app.connection_state == "connected"
      and (newest == nil or app.connected_at > newest.connected_at) then
      newest = app
    end
  end
  if newest == nil then return nil, "no Rex app is connected" end
  return newest
end

-- Switches the app to a window. Returns why it couldn't, or nil.
function M.show(ctx, session_id, window_id)
  local args = { session_id = session_id, window_id = window_id }
  local app, err = find_app(ctx)
  if app and app.client_id == ctx.client_id then
    -- An app always does what its own action asks, Remote Control or not.
    rex.client.queue("session.select", args)
    return nil
  end
  if app then
    _, err = rex.call("client.perform", {
      client_id = app.client_id,
      action = "session.select",
      args = args,
    })
    if err == nil then return nil end
    err = err .. " (is Remote Control on in Rex's app?)"
  end
  return "the Tab is open, but the app couldn't switch to it: " .. err
end

return M
