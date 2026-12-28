-- Rex's windows: makes, finds and shows them. A window becomes a Tab once moira
-- records it for a Worktree. The binary never makes one (ADR 0002).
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

-- A layout of one shell in this folder.
function M.shell(folder)
  return rex.layout.block{
    flavor = "com.superlogical.terminal.shell",
    options = { cwd = folder },
  }
end

-- Makes a window in the session and returns its ID. It has no name, so that
-- it shows the title of its pane.
function M.make(session_id, layout)
  local window, err = M.attached("session.new_window", { session_id = session_id, layout = layout })
  if err then binary.fail("can't make a Tab: " .. err) end
  return window.window_id
end

-- Looks for windows by ID, in every session. Returns what Rex says about each,
-- in their order, with a `status`, or nil and an error.
function M.find(windows)
  local found, err = rex.call("target.resolve", { kinds = { "window" }, queries = windows })
  if err then return nil, err end
  return found.results
end

-- Whether the app shows this session, which is nil when the action ran outside one.
local function is_showing(app, session_id)
  for _, shown in ipairs(app.session_ids or {}) do
    if shown == session_id then return true end
  end
  return false
end

-- Whether the app runs on the machine of the Rex server.
local function is_local(app)
  return app.principal ~= nil and app.principal.transport == "unix"
end

-- Whether the user is more likely to look at `app` than at `other`.
local function is_likelier(app, other, session_id)
  local shows = is_showing(app, session_id)
  if shows ~= is_showing(other, session_id) then return shows end
  if is_local(app) ~= is_local(other) then return is_local(app) end
  return app.connected_at > other.connected_at
end

-- The app to switch: the one that ran the action, or else a guess, since Rex can't
-- tell which one the user looks at. An app that shows the session the action ran in
-- goes first, then one on this machine, then the one connected last.
local function find_app(ctx)
  local list, err = rex.call("client.list", { kinds = { "app" } })
  if err then return nil, err end
  local best
  for _, app in ipairs(list.clients or {}) do
    if app.client_id == ctx.client_id then return app end
    if app.connection_state == "connected"
      and (best == nil or is_likelier(app, best, ctx.session_id)) then
      best = app
    end
  end
  if best == nil then return nil, "no Rex app is connected" end
  return best
end

-- Switches the app to a session, and to a window of it if there is one. Returns
-- why it couldn't, or nil.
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
  return err
end

return M
