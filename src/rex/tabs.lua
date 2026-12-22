-- Returns the tabs of every session, or only of `session_id` and there only
-- `window_id`, each with the folders its panes' programs are in, and whether there are
-- panes without a known one. An empty table would become an object in JSON, so empty
-- lists are left out.

-- Returns nil for what isn't there any more, or has no such method. After any
-- other error Rex can't tell the tabs, and the script fails.
local function call(method, args)
  local result, err = rex.call(method, args)
  if err and not err:find("(status=404 ", 1, true) then error(err, 0) end
  return result
end

local only = rex.args
local host = call("server.status").host_id
local sessions = only.session_id and { { session_id = only.session_id } }
  or call("session.list").sessions

local tabs = {}
for _, session in ipairs(sessions or {}) do
  local id = session.session_id
  -- Rex shows the panes only to who is attached.
  local attached = call("session.attach", { session_id = id })
  for _, window in ipairs(attached and attached.view.windows or {}) do
    if only.window_id == nil or only.window_id == window.window_id then
      local folders, has_unknown = {}, false
      for _, layer in ipairs(window.layers or {}) do
        for _, block in ipairs(layer.blocks or {}) do
          -- A pane can run on another machine, where a path means something else.
          local process = block.host_id == host and call("block.method", {
            session_id = id,
            block_id = block.block_id,
            -- Not `pwd`, which a new shell reports only once it has started.
            method = "process",
          })
          local program = process and process.child
          if program and program.cwd then
            table.insert(folders, program.cwd)
          else
            has_unknown = true
          end
        end
      end
      table.insert(tabs, {
        window_id = window.window_id,
        session_id = id,
        folders = folders[1] and folders,
        has_unknown = has_unknown,
      })
    end
  end
end
return { tabs = tabs[1] and tabs }
