-- Lists that scroll, and which item in them is selected. A view has several groups, each
-- { title, style, items }.
local look = require("moira.dashboard.look")

local M = {}

-- The group and the place in it of what is selected, or nil.
function M.find_place(self, groups)
  for g, group in ipairs(groups) do
    for i, item in ipairs(group.items) do
      if item.id == self.state.selected then return g, i end
    end
  end
end

-- Keeps the selection on something that shows. Without the selected item, it goes to
-- the one that took its place.
function M.settle(self, groups)
  local place, instead, at = 0, nil, nil
  for _, group in ipairs(groups) do
    for _, item in ipairs(group.items) do
      place = place + 1
      if item.id == self.state.selected then
        self.place = place
        return
      end
      if instead == nil or place <= (self.place or 1) then instead, at = item, place end
    end
  end
  self.state.selected, self.place = instead and instead.id, at
end

-- Moves the selection by this many items, over all groups or only `within` its own.
function M.move(self, groups, by, within)
  local g, i = M.find_place(self, groups)
  if g == nil then return end
  local list = groups[g].items
  if not within then
    list = {}
    for n, group in ipairs(groups) do
      if n == g then i = i + #list end
      for _, item in ipairs(group.items) do list[#list + 1] = item end
    end
  end
  self.state.selected = list[math.max(1, math.min(#list, i + by))].id
end

-- Selects the first item of the next group that has any, or of the previous one if `by`
-- is -1. `keeps_row` selects the one as far down as the selected one instead.
function M.jump(self, groups, by, keeps_row)
  local g, row = M.find_place(self, groups)
  if g == nil then return end
  repeat g = g + by until groups[g] == nil or #groups[g].items > 0
  if groups[g] == nil then return end
  local items = groups[g].items
  self.state.selected = items[keeps_row and math.min(row, #items) or 1].id
end

-- Draws the title of a group. The arrows say that there are groups `before` or `after` it
-- which don't show.
function M.draw_title(frame, group, before, after)
  look.pieces(frame, 1, 1, frame.width, {
    { group.style, before and " ‹ " or " ● " }, { look.bold, group.title },
    { look.dim, "  " .. #group.items .. (after and " ›" or "") },
  })
  frame:apply(look.title_line)
end

-- The line above the items of a group.
function M.heading(group)
  return { height = 1, draw = function(frame) M.draw_title(frame, group) end }
end

-- Which row comes first, so that the selected one shows, with its heading if that is right
-- above it, and no space is left at the end while rows are hidden at the start.
local function find_top(rows, selected, top, height)
  top = math.max(1, math.min(top, #rows))
  if selected then
    local above = rows[selected - 1]
    top = math.min(top, above and above.item == nil and selected - 1 or selected)
    local used = 0
    for i = top, selected do used = used + rows[i].height end
    while used > height and top < selected do
      used = used - rows[top].height
      top = top + 1
    end
  end
  local below = 0
  for i = top, #rows do below = below + rows[i].height end
  while top > 1 and below + rows[top - 1].height <= height do
    top = top - 1
    below = below + rows[top].height
  end
  return top
end

-- Draws rows of { height, draw(frame), item } from top to bottom. `x` and `y` are where
-- the frame is in the block, for the mouse. `name` tells apart what scrolls alone.
function M.draw(self, frame, x, y, rows, name)
  if #rows == 0 then return end
  local selected
  for i, row in ipairs(rows) do
    if row.item and row.item.id == self.state.selected then selected = i end
  end
  local top = find_top(rows, selected, self.tops[name] or 1, frame.height)
  self.tops[name] = top
  local rest = frame
  for i = top, #rows do
    local row, line = rows[i], nil
    if rest.height < row.height then break end
    line, rest = rest:cut_top(row.height)
    row.draw(line)
    if row.item then
      self.hits[#self.hits + 1] =
        { x = x, y = y, width = frame.width, height = row.height, id = row.item.id }
      -- After the text, which would print without this background.
      if i == selected then line:apply(look.selected_line) end
    end
    y = y + row.height
  end
end

return M
