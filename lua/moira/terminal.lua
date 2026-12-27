-- The terminals of Rex: what runs in a pane.
local M = {}

M.CREATOR = "com.superlogical.terminal"

-- Calls a method of a terminal. Returns its answer, or nil and why there is none.
function M.call(session_id, block_id, method)
  return rex.call("block.method", {
    session_id = session_id, block_id = block_id, method = method, args = {},
  })
end

return M
