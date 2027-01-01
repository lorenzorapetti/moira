-- Stands in for Rex while the suite uses the dashboard, in plain Lua 5.1. It reads one JSON
-- value for each line of stdin. The first is the scenario:
--
--   options  those of the block
--   state    what Rex saved of an earlier one
--   replies  what Rex answers: {ok = ...} or {err = message} by method, with the ID of
--            the session or block after it if it is about one
--
-- and each other one an event, which it answers with how the block looks then:
--
--   {size = {width, height}}, {key = ..., text = ...}, {mouse = {...}}, {paste = ...},
--   {replies = ...}, {action = ...}, a method the user runs from Rex's palette, or
--   {wait = seconds}, which pass at once
--
-- An answer has `rows`, each a list of {text, style}, or `closed`. `rex.exec` runs the real
-- program. What the scenario didn't prepare is an error in the test.
local folder = arg[1]
package.path = package.path .. ";" .. arg[0]:match("^(.*/)") .. "?.lua"
local common = require("common")
local broken, json = common.broken, common.json
package.path = folder .. "/?.lua;" .. folder .. "/?/init.lua"

local scenario = assert(json.decode(io.read("*l")))
local clock, timers, closed, definition, block = 0, {}, false, nil, nil

-- A letter with its marks, or an icon: here each takes one cell.
local function letters(text)
  local list = {}
  for letter in text:gmatch("[%z\1-\127\194-\244][\128-\191]*") do list[#list + 1] = letter end
  return list
end

local function check_width(width, name)
  if type(width) ~= "number" or width < 0 or width % 1 ~= 0 then
    broken(name .. ": not a width: " .. tostring(width))
  end
end

local text = {}

function text.width(value) return #letters(value) end

function text.truncate(value, width)
  check_width(width, "rex.text.truncate")
  return table.concat(letters(value), "", 1, math.min(width, #letters(value)))
end

function text.pad(value, width) return value .. (" "):rep(width - text.width(value)) end

local function wrap_line(value, width, lines)
  local line = ""
  for space, word in value:gmatch("(%s*)(%S+)") do
    if line == "" then
      line = word
    elseif text.width(line .. space .. word) <= width then
      line = line .. space .. word
    else
      lines[#lines + 1] = line
      line = word
    end
    while text.width(line) > width do
      local rest = letters(line)
      lines[#lines + 1] = table.concat(rest, "", 1, width)
      line = table.concat(rest, "", width + 1)
    end
  end
  lines[#lines + 1] = line
end

function text.wrap(value, width)
  check_width(width, "rex.text.wrap")
  local lines = {}
  for line in (value .. "\n"):gmatch("(.-)\n") do wrap_line(line, math.max(1, width), lines) end
  return lines
end

-- A part of the screen, which is rows of cells of {letter, style}.
local Frame = {}
Frame.__index = Frame

local function cut(frame, x, y, width, height)
  return setmetatable({
    cells = frame.cells, x = frame.x + x, y = frame.y + y, width = width, height = height,
  }, Frame)
end

local function check_cut(size, most)
  check_width(size, "a cut")
  return math.min(size, most)
end

function Frame:cut_left(size)
  size = check_cut(size, self.width)
  return cut(self, 0, 0, size, self.height), cut(self, size, 0, self.width - size, self.height)
end

function Frame:cut_right(size)
  return self:cut_left(self.width - check_cut(size, self.width))
end

function Frame:cut_top(size)
  size = check_cut(size, self.height)
  return cut(self, 0, 0, self.width, size), cut(self, 0, size, self.width, self.height - size)
end

function Frame:cut_bottom(size)
  return self:cut_top(self.height - check_cut(size, self.height))
end

function Frame:print(x, y, style, value)
  if type(style) ~= "table" then broken("print without a style: " .. tostring(value)) end
  if value:find("[%c]") then broken("print of a control character: " .. value) end
  if y < 1 or y > self.height then return end
  for i, letter in ipairs(letters(value)) do
    local at = x + i - 1
    if at >= 1 and at <= self.width then
      self.cells[self.y + y][self.x + at] = { letter, style }
    end
  end
end

-- Lays a style over what is there.
function Frame:apply(style)
  local merged = {}
  for y = 1, self.height do
    for x = 1, self.width do
      local cell = self.cells[self.y + y][self.x + x]
      local both = merged[cell[2]]
      if both == nil then
        both = {}
        for name, value in pairs(cell[2]) do both[name] = value end
        for name, value in pairs(style) do both[name] = value end
        merged[cell[2]] = both
      end
      cell[2] = both
    end
  end
end

-- As Rex draws them: what applies now, the highest priority first, as far as it fits.
function Frame:hints()
  local hints = {}
  for _, method in pairs(definition.methods) do
    if method.hint and method.when(block) then hints[#hints + 1] = method end
  end
  table.sort(hints, function(a, b) return a.hint_priority > b.hint_priority end)
  local line = ""
  for i, method in ipairs(hints) do
    local key = type(method.keys) == "table" and method.keys[1] or method.keys
    local longer = line .. (i > 1 and " · " or "") .. key .. " " .. method.hint
    if text.width(longer) > self.width then break end
    line = longer
  end
  self:print(1, 1, {}, line)
end

function Frame:field(field) self:print(1, 1, {}, field.text) end

local Field = {}
Field.__index = Field

function Field:key(event)
  if event.key == "backspace" then
    local all = letters(self.text)
    self.text = table.concat(all, "", 1, math.max(0, #all - 1))
    return true
  end
  if event.text == nil then return false end
  self:insert(event.text)
  return true
end

function Field:insert(value) self.text = self.text .. value end

local function answer(key)
  local reply = scenario.replies[key]
  if reply == nil then broken("no reply prepared for " .. key) end
  if reply.err then return nil, reply.err end
  return reply.ok
end

rex = {
  exec = common.exec,
  json = json,
  text = text,
  settings = {},
  tui = {
    style = function(style) return style end,
    field = function(options) return setmetatable({ text = options.text or "" }, Field) end,
  },
  time = { monotonic = function() return clock end },
  fs = {
    exists = function(path) return os.rename(path, path) == true end,
    read = common.read,
    remove = os.remove,
  },
  call = function(method, args)
    local about = method == "block.method" and args.method .. " " .. args.block_id
      or args.session_id and method .. " " .. args.session_id
    return answer(about or method)
  end,
  block_type = function(block) definition = block end,
}

require("moira.dashboard")

block = {
  id = "block:dashboard",
  options = scenario.options,
  state = scenario.state or {},
  cache = {},
  close = function() closed = true end,
}

function block:after(seconds, run)
  timers[#timers + 1] = { at = clock + seconds, run = run }
end

function block:every(seconds, run)
  timers[#timers + 1] = { at = clock + seconds, run = run, every = seconds }
end

local function run_timers(until_then)
  while true do
    local next_one, place
    for i, timer in ipairs(timers) do
      if timer.at <= until_then and (next_one == nil or timer.at < next_one.at) then
        next_one, place = timer, i
      end
    end
    if next_one == nil then break end
    clock = next_one.at
    if next_one.every then
      next_one.at = next_one.at + next_one.every
    else
      table.remove(timers, place)
    end
    next_one.run(block)
  end
  clock = until_then
end

local width, height = 80, 24

local function draw()
  local cells = {}
  for y = 1, height do
    cells[y] = {}
    for x = 1, width do cells[y][x] = { " ", {} } end
  end
  definition.draw(block, setmetatable(
    { cells = cells, x = 0, y = 0, width = width, height = height }, Frame
  ))
  local rows = {}
  for y, row in ipairs(cells) do
    local parts = {}
    for _, cell in ipairs(row) do
      local last = parts[#parts]
      if last and last[2] == cell[2] then
        last[1] = last[1] .. cell[1]
      else
        parts[#parts + 1] = { cell[1], cell[2] }
      end
    end
    rows[y] = parts
  end
  return rows
end

-- As Rex does: the block type's own function goes first, and can keep the key.
local function press(event)
  if event.key == " " then event.key = "space" end
  if definition.key(block, event) then return end
  for _, method in pairs(definition.methods) do
    local keys = type(method.keys) == "table" and method.keys or { method.keys }
    for _, key in ipairs(keys) do
      if key == event.key and method.when(block) then return method.run(block, {}) end
    end
  end
end

definition.create(block)
for line in io.lines() do
  local event = assert(json.decode(line))
  if event.size then
    width, height = event.size[1], event.size[2]
  elseif event.key then
    press(event)
  elseif event.action then
    local method = definition.methods[event.action]
    if method.when(block) then method.run(block, {}) end
  elseif event.mouse then
    definition.on.mouse(block, event.mouse)
  elseif event.paste then
    definition.on.paste(block, { text = event.paste })
  elseif event.replies then
    for key, reply in pairs(event.replies) do scenario.replies[key] = reply end
  elseif event.wait then
    run_timers(clock + event.wait)
  end
  io.write(json.encode(closed and { closed = true } or { rows = draw() }), "\n")
  io.flush()
end
