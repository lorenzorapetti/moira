-- The line at the top, which says what is shown, and the lines at the bottom, which say
-- what went wrong or which keys there are.
local look = require("moira.dashboard.look")

local M = {}

-- The most lines that problems and messages take.
local MOST_LINES = 5

local function describe_age(seconds)
  if seconds < 60 then return "just now" end
  if seconds < 3600 then return math.floor(seconds / 60) .. "m ago" end
  if seconds < 86400 then return math.floor(seconds / 3600) .. "h ago" end
  return math.floor(seconds / 86400) .. "d ago"
end

-- What is shown, and how old it is.
local function describe_listing(self, account, is_this_cycle)
  local model = self.model
  if model == nil then return {} end
  local parts = {}
  local function add(style, text)
    if #parts > 0 then parts[#parts + 1] = { look.dim, " · " } end
    parts[#parts + 1] = { style, text }
  end
  if account then add(look.bold, account) end
  if is_this_cycle then add(look.dim, "this cycle") end
  local marked = 0
  for _ in pairs(self.marked) do marked = marked + 1 end
  if marked > 0 then add(look.blue, marked .. " selected") end
  if model.failing or self.load_problem then
    add(look.red, "⚠ " .. (self.load_problem and "moira" or model.failing) .. " fails")
  elseif model.age then
    add(look.dim, describe_age(model.age + rex.time.monotonic() - model.read))
  elseif model.has_sources then
    add(look.dim, "never fetched")
  end
  return parts
end

-- `account` is the chosen one, if any. The spinner turns until what shows is up to date.
function M.draw_top(self, frame, account, is_this_cycle)
  local parts, width = describe_listing(self, account, is_this_cycle), 1
  if self.is_updating or self.is_checking then
    table.insert(parts, 1, look.spinner(self))
    table.insert(parts, 2, { look.dim, " " })
  end
  for _, part in ipairs(parts) do width = width + rex.text.width(part[2]) end
  local left, right = frame:cut_right(math.min(width, math.max(0, frame.width - 12)))
  look.pieces(right, 1, 1, right.width, parts)
  local prompt, input = left:cut_left(3)
  prompt:print(1, 1, self.field and look.bold or look.dim, " / ")
  if self.field then return input:field(self.field) end
  local query = self.state.query
  look.pieces(input, 1, 1, input.width - 1, {
    { query ~= "" and look.bold or look.dim, query ~= "" and query or "filter" },
  })
end

-- The problems, and then the message or the keys. Without `hints`, the last line is left empty
-- for those of Rex.
function M.describe_bottom(self, hints, width)
  local lines = {}
  local function add(style, text)
    for line in text:gmatch("[^\n]+") do
      for _, part in ipairs(look.wrap(line, width - 2)) do
        if #lines < MOST_LINES then lines[#lines + 1] = { { style, part } } end
      end
    end
  end
  local message = self.message
  if message then add(message.how == "problem" and look.yellow or look.plain, message.text) end
  if self.model and self.load_problem then add(look.red, "⚠ " .. self.load_problem) end
  if self.rex_problem then add(look.red, "⚠ " .. self.rex_problem) end
  for _, problem in ipairs(self.model and self.model.problems or {}) do
    add(look.red, "⚠ " .. problem)
  end
  if message == nil then
    local keys, used = {}, 0
    for _, hint in ipairs(hints or {}) do
      used = used + rex.text.width(hint[1] .. hint[2]) + 3
      if used > width then break end
      keys[#keys + 1] = { look.bold, hint[1] }
      keys[#keys + 1] = { look.dim, " " .. hint[2] .. "  " }
    end
    lines[#lines + 1] = keys
  end
  return lines
end

return M
