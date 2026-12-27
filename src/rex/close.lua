-- Closes the tabs `windows`, wherever they were moved. One that is closed already is fine.
-- Returns those it couldn't close, each with the reason.
local found, err = rex.call("target.resolve", { kinds = { "window" }, queries = rex.args.windows })
if err then error(err, 0) end

local failed = {}
for _, result in ipairs(found.results) do
  if result.status == "resolved" then
    local id = result.target.session_id
    local _, problem = rex.call("session.attach", { session_id = id })
    if not problem then
      _, problem = rex.call("session.close_window", { session_id = id, window_id = result.query })
    end
    if problem and not problem:find("(status=404 ", 1, true) then
      table.insert(failed, { window_id = result.query, reason = problem })
    end
  end
end
return { failed = failed[1] and failed }
