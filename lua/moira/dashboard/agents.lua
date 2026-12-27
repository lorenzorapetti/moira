-- Which Tabs are open, and what the agents in them say.
local terminal = require("moira.terminal")

local M = {}

-- The states of an agent, by how much each needs the user.
local URGENCY = { idle = 1, working = 2, done = 3, error = 4, blocked = 5 }

function M.is_more_urgent(agent, other)
  return other == nil or URGENCY[agent.state] > URGENCY[other.state]
end

-- Whether the program that reported a state still runs: Rex keeps what it said. If Rex
-- doesn't know its process, it counts as there. Its name can change, as with an exec.
local function is_there(record, processes)
  local pid = record.owner and record.owner.pid
  if pid == nil or processes == nil then return true end
  local function is_it(process) return process ~= nil and process.pid == pid end
  if is_it(processes.child) or is_it(processes.foreground) then return true end
  for _, process in ipairs(processes.ancestors or {}) do
    if is_it(process) then return true end
  end
  return false
end

-- The most urgent agent of a terminal, or nil.
local function find_agent(session_id, block_id)
  local status = terminal.call(session_id, block_id, "program_status")
  local agent, processes
  for _, record in ipairs(status and status.records or {}) do
    if URGENCY[record.state] then
      processes = processes or terminal.call(session_id, block_id, "process")
      local said = {
        state = record.state,
        kind = record.kind,
        app = record.effective_app or record.app,
        message = record.msg or record.title,
      }
      if is_there(record, processes) and M.is_more_urgent(said, agent) then agent = said end
    end
  end
  return agent
end

local function is_open(session_id)
  local list = rex.call("session.list", {})
  for _, session in ipairs(list and list.sessions or {}) do
    if session.session_id == session_id then return true end
  end
  return false
end

-- Reads the windows that are recorded as Tabs, by ID: the most urgent `agent` of each, and
-- whether this block is in it, as `here`. Returns nil and why if Rex doesn't say.
function M.read(self, recorded)
  local list, err = rex.call("session.list", {})
  if err then return nil, err end
  local windows = {}
  for _, session in ipairs(list.sessions or {}) do
    local view, problem = rex.call("session.view", { session_id = session.session_id })
    -- One can close in the meantime.
    if problem and is_open(session.session_id) then return nil, problem end
    for _, window in ipairs(view and view.windows or {}) do
      if recorded[window.window_id] then
        local known = {}
        windows[window.window_id] = known
        for _, layer in ipairs(window.layers or {}) do
          for _, block in ipairs(layer.blocks or {}) do
            if block.block_id == self.id then known.here = true end
            local agent = block.creator_name == terminal.CREATOR
              and find_agent(session.session_id, block.block_id)
            if agent and M.is_more_urgent(agent, known.agent) then known.agent = agent end
          end
        end
      end
    end
  end
  return windows
end

return M
