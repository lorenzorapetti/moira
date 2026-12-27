-- Stands in for Rex while the suite runs one action of the plugin, in plain
-- Lua 5.1. `block.lua` does it for the dashboard. It reads a scenario as JSON from stdin:
--
--   setup    Lua code for the table that `setup` gets
--   action   the action to run, with `ctx` and `args`
--   answers  what the user answers to each question in the palette, in order:
--            an id, {text = ...}, {none = reason}, or the text of an input
--   replies  what Rex answers to each method: {ok = ...} or {err = message}
--
-- and prints what happened, as JSON: `result` or `error`, in `did` every call,
-- question and queued client action in order, and in `plugins` those the config
-- registered. `rex.exec` runs the real program. A call the scenario didn't prepare
-- is an error in the test.
local folder = arg[1]
package.path = package.path .. ";" .. arg[0]:match("^(.*/)") .. "?.lua"
local common = require("common")
local broken, json = common.broken, common.json
package.path = folder .. "/?.lua;" .. folder .. "/?/init.lua"

local scenario = assert(json.decode(io.read("*a")))
local did, queued, actions, attached, plugins = {}, {}, {}, {}, {}
local loading = true

-- As in Rex, these need the caller to be attached to the session.
local needs_attach = { ["session.new_window"] = true, ["session.destroy"] = true }

local function call(method, args)
  if loading then broken(method .. " was called while the config loads") end
  args = args or {}
  if method == "session.attach" then
    attached[args.session_id] = true
    return {}
  end
  if needs_attach[method] and not attached[args.session_id] then
    return nil, "stream is not attached to session " .. tostring(args.session_id)
  end
  did[#did + 1] = { call = method, args = args }
  local reply = scenario.replies[method]
  if reply == nil then broken("no reply prepared for " .. method) end
  if reply.err then return nil, reply.err end
  return reply.ok
end

-- Yields, so that a question asked through pcall fails here as it does in Rex.
local function pick(options)
  if type(options.title) ~= "string" then error("rex.ui.pick: title is required", 2) end
  local seen = {}
  for _, item in ipairs(options.items) do
    if seen[item.id] then error("rex.ui.pick: two items have the id " .. item.id, 2) end
    seen[item.id] = true
  end
  if #options.items > 2000 then error("rex.ui.pick: more than 2000 items", 2) end
  did[#did + 1] = { pick = options }
  return coroutine.yield()
end

local function input(options)
  if type(options.title) ~= "string" then error("rex.ui.input: title is required", 2) end
  did[#did + 1] = { input = options }
  return coroutine.yield()
end

-- The functions of `rex.session` work in the session the action runs in.
local function in_session(name)
  return function(args) return call("rex.session." .. name, args) end
end

rex = {
  exec = common.exec,
  call = call,
  log = function() end,
  ui = { pick = pick, input = input },
  json = json,
  session = {
    view = in_session("view"),
    new_window = in_session("new_window"),
    new_split = in_session("new_split"),
    new_layer = in_session("new_layer"),
  },
  plugin = function(plugin) plugins[#plugins + 1] = plugin end,
  layout = {
    block = function(block) return { block = block } end,
    horizontal = function(ratio, a, b)
      return { split = { direction = "horizontal", ratio = ratio, before = a, after = b } }
    end,
    vertical = function(ratio, a, b)
      return { split = { direction = "vertical", ratio = ratio, before = a, after = b } }
    end,
  },
  block = {
    call = function(creator, method)
      local reply = scenario.replies[creator .. "." .. method]
      if reply == nil then broken("no reply prepared for " .. creator .. "." .. method) end
      if reply.err then return nil, reply.err end
      return reply.ok
    end,
  },
  client = {
    queue = function(name, args) queued[#queued + 1] = { queue = name, args = args } end,
  },
  action = function(action)
    if not action.name:match("^[a-z0-9_]+$") then broken("bad action name " .. action.name) end
    if type(action.title) ~= "string" then broken(action.name .. " has no title") end
    actions[action.name] = action
  end,
}

local function finish(outcome)
  outcome.did, outcome.plugins = did, plugins
  print(json.encode(outcome))
  os.exit(0)
end

local loaded, problem = pcall(function()
  require("moira").setup(assert(loadstring("return " .. scenario.setup))())
end)
loading = false
if not loaded then finish({ error = problem }) end

local action = actions[scenario.action] or broken("no action " .. scenario.action)
for name in pairs(scenario.args) do
  if not action.args[name] then finish({ error = "no argument named " .. name }) end
end

local run = coroutine.create(action.run)
local answer = { scenario.ctx, scenario.args }
local asked = 0
while true do
  local ok, result = coroutine.resume(run, answer[1], answer[2])
  if not ok then finish({ error = result }) end
  if coroutine.status(run) == "dead" then
    if asked < #scenario.answers then broken("fewer questions than answers") end
    for _, action in ipairs(queued) do did[#did + 1] = action end
    finish({ result = result })
  end
  asked = asked + 1
  local next_answer = scenario.answers[asked]
  if next_answer == nil then broken("no answer prepared for " .. (did[#did].pick or did[#did].input).title) end
  if type(next_answer) == "table" and next_answer.none then
    answer = { nil, next_answer.none }
  else
    answer = { next_answer }
  end
end
