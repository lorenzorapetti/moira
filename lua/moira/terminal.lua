-- The sessions and panes of Rex, and the terminals in them.
local M = {}

M.CREATOR = "com.superlogical.terminal"

-- Whether the answer of `session.list` has this session.
function M.has_session(list, session_id)
  for _, session in ipairs(list and list.sessions or {}) do
    if session.session_id == session_id then return true end
  end
  return false
end

-- Every pane in a window of `session.view`, in all its layers.
function M.panes(window)
  local panes = {}
  for _, layer in ipairs(window.layers or {}) do
    for _, block in ipairs(layer.blocks or {}) do panes[#panes + 1] = block end
  end
  return panes
end

-- Calls a method of a terminal. Returns its answer, or nil and why there is none.
function M.call(session_id, block_id, method)
  return rex.call("block.method", {
    session_id = session_id, block_id = block_id, method = method, args = {},
  })
end

return M
