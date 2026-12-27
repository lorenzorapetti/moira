-- Returns those of the tabs `windows` that are still there, wherever they were moved, each
-- with its panes: where its program is, what runs in the foreground, and what programs
-- there say they do. An empty table would become an object in JSON, so empty lists are
-- left out.

-- Returns nil for what isn't there any more, or has no such method. After any
-- other error Rex can't tell what is in the tabs, and the script fails.
local function call(method, args)
  local result, err = rex.call(method, args)
  if err and not err:find("(status=404 ", 1, true) then error(err, 0) end
  return result
end

local SHELLS = {
  ash = true, bash = true, dash = true, elvish = true, fish = true, ksh = true, nu = true,
  pwsh = true, sh = true, tcsh = true, xonsh = true, zsh = true,
}

-- What the user calls a process, as Rex's docs say to label one.
local function name_of(process)
  local name = process.script or process.argv0 or process.name
  return (name:gsub("^%-", ""):gsub("^.*/", ""))
end

-- Whether a process with this ID still runs in the terminal: Rex keeps what programs said.
-- If Rex doesn't know who said it, it counts as there.
local function is_there(pid, process)
  if pid == nil then return true end
  local function is_it(other) return other ~= nil and other.pid == pid end
  if is_it(process.child) or is_it(process.foreground) then return true end
  for _, other in ipairs(process.ancestors or {}) do
    if is_it(other) then return true end
  end
  return false
end

local host = call("server.status").host_id

local function read_pane(session_id, block)
  local pane = { block_id = block.block_id }
  local function ask(method)
    return call("block.method", {
      session_id = session_id, block_id = block.block_id, method = method,
    })
  end
  local process = block.creator_name == "com.superlogical.terminal" and ask("process")
  if not process then
    -- Not a terminal, or closed just now.
    pane.is_elsewhere = true
    return pane
  end
  local child, foreground = process.child, process.foreground
  -- On another machine, a path means something else.
  if block.host_id == host and child then pane.folder = child.cwd end
  -- Without a program, it only shows what an ended one left.
  pane.is_elsewhere = child ~= nil and pane.folder == nil
  local agents, speaks = {}, false
  local status = ask("program_status")
  for _, record in ipairs(status and status.records or {}) do
    local pid = record.owner and record.owner.pid
    if is_there(pid, process) then
      if foreground and pid == foreground.pid then speaks = true end
      table.insert(agents, {
        app = record.effective_app or record.app or (record.owner and record.owner.name),
        state = record.state,
      })
    end
  end
  pane.agents = agents[1] and agents
  if foreground and not speaks and not SHELLS[name_of(foreground)] then
    pane.program = name_of(foreground)
  end
  return pane
end

local found = call("target.resolve", { kinds = { "window" }, queries = rex.args.windows })
local tabs = {}
for _, result in ipairs(found.results) do
  local id = result.target and result.target.session_id
  -- Rex shows the panes only to who is attached.
  local attached = result.status == "resolved" and call("session.attach", { session_id = id })
  for _, window in ipairs(attached and attached.view.windows or {}) do
    if window.window_id == result.query then
      local panes = {}
      for _, layer in ipairs(window.layers or {}) do
        for _, block in ipairs(layer.blocks or {}) do
          table.insert(panes, read_pane(id, block))
        end
      end
      table.insert(tabs, { window_id = window.window_id, panes = panes[1] and panes })
    end
  end
end
return { tabs = tabs[1] and tabs }
