-- A narrow split that stays open: one line for each Worktree with a Tab open or that needs
-- the user, and how many more there are.
local list = require("moira.dashboard.list")
local look = require("moira.dashboard.look")

local M = {
  name = "rail",
  hints = {
    { "⏎", "go" }, { "?", "help" }, { "⇥", "cleanup" }, { "/", "filter" }, { "j/k", "move" },
    { "o", "PR" }, { "O", "issue" }, { "c", "clean up" }, { "r", "reload" }, { "q", "close" },
  },
}

-- One for each Project, in their order.
function M.group(items)
  local groups, by_project = {}, {}
  for _, item in ipairs(items) do
    if item.kind == "worktree" and (item.open > 0 or item.group == "you") then
      local project = item.projects[1]
      local group = by_project[project.path]
      if group == nil then
        group = { title = project.name, items = {} }
        by_project[project.path] = group
        groups[#groups + 1] = group
      end
      group.items[#group.items + 1] = item
    end
  end
  return groups
end

local function heading(group)
  return { height = 1, draw = function(frame)
    look.pieces(frame, 2, 1, frame.width, { { look.dim, group.title } })
  end }
end

local function row(self, item)
  return { height = 1, item = item, draw = function(frame)
    if item.here then frame:print(1, 1, look.cyan, "▌") end
    local agent = look.agent(self, item)
    if agent then frame:print(2, 1, agent[1], agent[2]) end
    if self.marked[item.id] then frame:print(3, 1, look.blue, look.MARK) end
    -- A tag such as [Shop] costs too much room here.
    local title = item.title:gsub("^%b[]%s*", "")
    if title == "" then title = item.title end
    look.pieces(frame, 4, 1, frame.width - 3, {
      { item.here and look.bold or look.plain, title },
    })
    local glyph = look.main_pr_glyph(item.pr)
    if glyph then frame:print(frame.width - 1, 1, glyph[1], glyph[2]) end
  end }
end

-- `y` is where the frame is in the block. `items` are also those it leaves out.
function M.draw(self, frame, y, groups, items)
  local body, bottom = frame:cut_bottom(1)
  local rows, hidden = {}, 0
  for _, item in ipairs(items) do
    if item.kind == "worktree" then hidden = hidden + 1 end
  end
  for _, group in ipairs(groups) do
    rows[#rows + 1] = heading(group)
    for _, item in ipairs(group.items) do rows[#rows + 1] = row(self, item) end
    hidden = hidden - #group.items
  end
  list.draw(self, body, 1, y, rows, M.name)
  if hidden > 0 then
    local more = hidden == 1 and "1 more Worktree" or hidden .. " more Worktrees"
    look.pieces(bottom, 2, 1, bottom.width, { { look.dim, more } })
  end
  bottom:apply(look.title_line)
end

return M
