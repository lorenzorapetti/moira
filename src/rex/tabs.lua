-- Returns the tabs of every session, or only of `session_id` and there only
-- `window_id`, each with the folders its panes' programs are in. An empty table
-- would become an object in JSON, so empty lists are left out.
local only = rex.args
local host = rex.call("server.status").host_id
local sessions = only.session_id and { { session_id = only.session_id } }
  or rex.call("session.list").sessions

local tabs = {}
for _, session in ipairs(sessions or {}) do
  local id = session.session_id
  -- Rex shows the panes only to who is attached. Without a result, the session
  -- is gone by now.
  local attached = rex.call("session.attach", { session_id = id })
  for _, window in ipairs(attached and attached.view.windows or {}) do
    if only.window_id == nil or only.window_id == window.window_id then
      local folders = {}
      for _, layer in ipairs(window.layers or {}) do
        for _, block in ipairs(layer.blocks or {}) do
          -- A pane can run on another machine, where a path means something else.
          local process = block.host_id == host and rex.call("block.method", {
            session_id = id,
            block_id = block.block_id,
            -- Not `pwd`, which a new shell reports only once it has started.
            method = "process",
          })
          local program = process and process.child
          if program and program.cwd then table.insert(folders, program.cwd) end
        end
      end
      table.insert(tabs, {
        window_id = window.window_id,
        session_id = id,
        folders = folders[1] and folders,
      })
    end
  end
end
return { tabs = tabs[1] and tabs }
