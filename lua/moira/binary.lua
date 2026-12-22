-- Calls the `moira` binary, which has all the logic.
local M = {
  -- The contract with the binary: `PROTOCOL` in src/cli.rs.
  PROTOCOL = 1,
  bin = "moira",
}

-- Stops the action. Rex shows the message to whoever ran it.
function M.fail(message)
  error("moira: " .. message, 0)
end

local function fail_mismatch(theirs)
  local what
  if theirs == nil then
    what = "the plugin and " .. M.bin .. " speak different protocols: upgrade the older one"
  else
    what = "the plugin speaks protocol " .. M.PROTOCOL .. " and " .. M.bin .. " protocol " .. theirs
    if theirs < M.PROTOCOL then M.fail(what .. ": upgrade " .. M.bin) end
    what = what .. ": upgrade the plugin"
  end
  M.fail(what .. ", or run `rex config reload` if you just did")
end

-- Runs a command and returns its JSON, or nil and its error, a table with
-- `kind` and `message`. `cwd` is the folder whose Project it is about. Without
-- it, the command runs in no Project: Rex's own folder can be in some repo,
-- which moira would register.
function M.try(args, cwd)
  local argv = { M.bin, "--protocol", tostring(M.PROTOCOL), "--json" }
  for _, arg in ipairs(args) do argv[#argv + 1] = arg end
  local run, reason = rex.exec(argv, { cwd = cwd or "/" })
  if run == nil then M.fail("can't run " .. M.bin .. ": " .. reason) end
  local answer = rex.json.decode(run.stdout)
  if type(answer) ~= "table" then answer = nil end
  if run.code == 6 then fail_mismatch(answer and answer.error and answer.error.protocol) end
  if answer == nil then
    local said = run.stderr:match("^%s*(.-)%s*$")
    if said == "" then said = "it exited " .. tostring(run.code) .. " without an answer" end
    M.fail(M.bin .. " " .. args[1] .. " failed: " .. said)
  end
  if answer.error then return nil, answer.error end
  return answer
end

-- The same, but an error stops the action.
function M.run(args, cwd)
  local answer, err = M.try(args, cwd)
  if answer == nil then M.fail(err.message) end
  return answer
end

return M
