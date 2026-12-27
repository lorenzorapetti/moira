-- Columns for how far the work is, from an Issue to a merged PR.
local list = require("moira.dashboard.list")
local look = require("moira.dashboard.look")

local M = {
  name = "board",
  -- `j` and `k` stay in the column.
  has_columns = true,
  hints = {
    { "⏎", "open" }, { "?", "help" }, { "⇥", "rail" }, { "s", "start" }, { "h/l", "column" },
    { "j/k", "card" }, { "/", "filter" }, { "o", "PR" }, { "O", "issue" }, { "a", "account" },
    { "C", "cycle" }, { "r", "reload" }, { "q", "close" },
  },
}

-- The least width of a column.
local COLUMN = 30

local STAGES = {
  { id = "issue", title = "To start", style = look.blue },
  { id = "build", title = "Building", style = look.yellow },
  { id = "review", title = "In review", style = look.cyan },
  { id = "merge", title = "To merge", style = look.green },
  { id = "finished", title = "Finished", style = look.dim },
}

-- All of them, even without items. What needs the user comes first in each.
function M.group(items)
  local groups = {}
  for i, stage in ipairs(STAGES) do
    local own, later = {}, {}
    for _, item in ipairs(items) do
      if item.stage == stage.id then
        local part = item.group == "you" and own or later
        part[#part + 1] = item
      end
    end
    for _, item in ipairs(later) do own[#own + 1] = item end
    groups[i] = { title = stage.title, style = stage.style, items = own }
  end
  return groups
end

local function card(self, item, width)
  local room = width - 5
  local title = look.wrap(item.title, room)
  local lines = math.min(#title, 2)
  -- What doesn't fit ends in an ellipsis.
  if #title > 2 then title[2] = look.fit(title[2] .. " " .. title[3], room) end
  local height = lines + 1
  return { height = height, item = item, draw = function(frame)
    if item.id == self.state.selected then
      for y = 1, height do frame:print(1, y, look.blue, "▌") end
    end
    local agent = look.agent(self, item)
    if agent then frame:print(2, 1, agent[1], agent[2]) end
    for y = 1, lines do look.pieces(frame, 4, y, width - 2, { { look.plain, title[y] } }) end
    local right = width - look.PR_WIDTH - 1
    look.pieces(frame, 4, height, right - 1, {
      { look.dim, item.issue and item.issue.key or item.project },
    })
    look.pr(frame, right + 1, height, item.pr)
  end }
end

-- The first column to show of `count`, so that the selected one is among them.
local function find_first(self, groups, count)
  local selected = 1
  for g, group in ipairs(groups) do
    for _, item in ipairs(group.items) do
      if item.id == self.state.selected then selected = g end
    end
  end
  local first = math.min(self.first_column or 1, #groups - count + 1)
  first = math.min(math.max(first, selected - count + 1), selected)
  self.first_column = first
  return first
end

local function draw_title(frame, group, before, after)
  look.pieces(frame, 1, 1, frame.width, {
    { group.style, before and " ‹ " or " ● " }, { look.bold, group.title },
    { look.dim, "  " .. #group.items .. (after and " ›" or "") },
  })
  frame:apply(look.title_line)
end

-- `y` is where the frame is in the block.
function M.draw(self, frame, y, groups)
  local count = math.max(1, math.min(#groups, math.floor(frame.width / COLUMN)))
  local first = find_first(self, groups, count)
  local last = first + count - 1
  local x, rest = 1, frame
  for g = first, last do
    local group, column = groups[g], nil
    local width = math.floor(rest.width / (last - g + 1))
    column, rest = rest:cut_left(width)
    local title, cards = column:cut_top(1)
    draw_title(title, group, g == first and g > 1, g == last and g < #groups)
    local rows = {}
    for i, item in ipairs(group.items) do rows[i] = card(self, item, width) end
    list.draw(self, cards, x, y + 1, rows, M.name .. g)
    x = x + width
  end
end

return M
