-- Everything by what needs the user first, and in a wide block all about the selected item.
local items = require("moira.dashboard.items")
local list = require("moira.dashboard.list")
local look = require("moira.dashboard.look")

local M = {
  name = "inbox",
  hints = {
    { "⏎", "open" }, { "?", "help" }, { "⇥", "board" }, { "s", "start" }, { "j/k", "move" },
    { "[ ]", "group" }, { "/", "filter" }, { "c", "clean up" }, { "o", "PR" }, { "O", "issue" },
    { "a", "account" }, { "C", "cycle" }, { "r", "reload" }, { "q", "close" },
  },
}

-- From this width on, there is room for the details.
local WIDE = 110
-- The width of the names of facts.
local NAMES = 10

local GROUPS = {
  { id = "you", title = "Needs you", style = look.yellow },
  { id = "agent", title = "An agent is on it", style = look.cyan },
  { id = "progress", title = "In progress", style = look.blue },
  { id = "others", title = "Waiting for others", style = look.dim },
  { id = "ready", title = "Ready to start", style = look.blue },
  { id = "finished", title = "Finished", style = look.dim },
}

-- Only those with items.
function M.group(items)
  local groups = {}
  for _, group in ipairs(GROUPS) do
    local own = { title = group.title, style = group.style, items = {} }
    for _, item in ipairs(items) do
      if item.group == group.id then own.items[#own.items + 1] = item end
    end
    if #own.items > 0 then groups[#groups + 1] = own end
  end
  return groups
end

-- `describe(item)` is what the second line says.
local function row(self, item, describe)
  return { height = 2, item = item, draw = function(frame)
    if item.id == self.state.selected then look.selection_bar(frame) end
    if self.marked[item.id] then frame:print(2, 1, look.blue, look.MARK) end
    local right = frame.width - look.PR_WIDTH - 1
    -- The Agent is part of the title: without one, the title starts at the edge.
    local agent = look.agent(self, item)
    local title = { { look.plain, item.title } }
    if agent then table.insert(title, 1, { agent[1], agent[2] .. " " }) end
    look.pieces(frame, 3, 1, right - 1, title)
    look.pieces(frame, 3, 2, right - 1, { { look.dim, describe(item) } })
    look.pr(frame, right + 1, 1, item.pr)
  end }
end

local AGENT_STATES = {
  blocked = "waits for you", error = "failed", done = "is done", working = "works",
}
local PR_STATES = { merged = "merged", closed = "closed without merging" }
local CHECKS = {
  passed = "passed", pending = "running", failed = "failed", cancelled = "cancelled",
}
local REVIEWS = {
  approved = "approved", changes_requested = "changes requested", review_required = "required",
}
local MERGEABILITY = { mergeable = "no conflicts", conflict = "conflicts" }

-- Writes about an item from top to bottom, for as long as there is room.
local function writer(frame)
  local y = 1
  local w = {}
  function w.line(pieces)
    if y <= frame.height then look.pieces(frame, 2, y, frame.width - 1, pieces) end
    y = y + 1
  end
  function w.text(style, text)
    for _, line in ipairs(look.wrap(text, frame.width - 2)) do w.line{ { style, line } } end
  end
  function w.section(title)
    if y <= frame.height then
      local _, rest = frame:cut_top(y - 1)
      local line = rest:cut_top(1)
      look.pieces(line, 2, 1, line.width - 1, { { look.bold, title } })
      line:apply(look.title_line)
    end
    y = y + 1
  end
  function w.fact(name, value, style)
    if value == nil or value == "" then return end
    w.line{ { look.dim, rex.text.pad(name, NAMES) }, { style or look.plain, value } }
  end
  return w
end

local function write_issue(w, issue)
  w.section("Issue")
  if issue == nil then return w.text(look.dim, "none") end
  w.fact("key", issue.key .. (issue.guess and " (a guess)" or ""))
  -- One that its Tracker doesn't have is no problem of that Source, so only this says it.
  if issue.error then w.text(look.red, issue.error.message) end
  w.fact("state", issue.state or issue.error == nil and "never fetched" or nil)
  w.fact("priority", issue.priority)
  w.fact("labels", table.concat(issue.labels or {}, ", "))
  w.fact("assignee", table.concat(issue.assignees or {}, ", "))
end

local function write_pr(w, item)
  local pr, lookup = item.pr, item.pr_lookup
  w.section("Pull request")
  if lookup.error then w.text(look.red, lookup.error.message) end
  if pr == nil then
    local unknown = lookup.outcome == "never" and "never fetched"
    if lookup.error == nil then w.text(look.dim, unknown or "none") end
    return
  end
  w.fact("number", "#" .. string.format("%d", pr.number))
  w.fact("state", PR_STATES[pr.state] or pr.draft and "draft" or "open")
  if pr.state ~= "open" then return end
  w.fact("checks", pr.checks and CHECKS[pr.checks.state] or "none")
  w.fact("review", REVIEWS[pr.reviews or ""] or "none asked for")
  w.fact("merging", MERGEABILITY[pr.mergeability] or "not known yet")
end

local function write_worktree(self, w, item)
  w.section("Worktree")
  w.fact("project", items.describe_project(item))
  w.fact("branch", item.branch)
  w.fact("tabs", item.open == 0 and "none open" or item.open .. " open")
  local log = self.logs[item.path]
  if log == nil then return w.text(look.dim, "reading the commits…") end
  if log.problem then return w.text(look.red, log.problem) end
  for _, commit in ipairs(log.commits) do
    w.line{
      { look.dim, rex.text.pad(look.fit(commit.age, NAMES - 1), NAMES) },
      { look.plain, commit.subject },
    }
  end
end

local function draw_details(self, frame, item, write_reason)
  local w = writer(frame)
  w.text(look.bold, item.title)
  write_reason(w, item)
  if item.mismatch then w.text(look.yellow, "⚠ " .. item.mismatch) end
  local agent = look.agent(self, item)
  if agent then
    w.section("Agent")
    w.line{
      { agent[1], agent[2] .. " " }, { look.plain, item.agent.app or "a program" },
      { look.dim, " " .. AGENT_STATES[item.agent.state] },
    }
    if item.agent.message then w.text(look.plain, item.agent.message) end
  end
  write_issue(w, item.issue)
  if item.kind == "issue" then
    return w.fact("in", table.concat(items.list_projects(item, "name"), ", "))
  end
  write_pr(w, item)
  write_worktree(self, w, item)
end

-- Draws groups of items with the details next to them, also for a view that has the same
-- look. `view` has its `name`, `describe(item)` for the second line of a row, and
-- `write_reason(w, item)` for why the item is in its group. `y` is where the frame is in the
-- block.
function M.draw_list(self, frame, y, groups, view)
  local rows = {}
  for _, group in ipairs(groups) do
    rows[#rows + 1] = list.heading(group)
    for _, item in ipairs(group.items) do rows[#rows + 1] = row(self, item, view.describe) end
  end
  local left, item = frame, self.model.by_id[self.state.selected or ""]
  if frame.width >= WIDE and item then
    local right
    left, right = frame:cut_right(math.floor(frame.width * 0.38))
    for line = 1, right.height do right:print(1, line, look.dim, "│") end
    local _, details = right:cut_left(1)
    draw_details(self, details, item, view.write_reason)
    self.shown_path = item.path
  end
  list.draw(self, left, 1, y, rows, view.name)
end

local function describe(item)
  local key = item.issue and item.issue.key .. " · " or ""
  return key .. items.describe_project(item)
end

local function write_reason(w, item) w.text(item.reason_style, "→ " .. item.reason) end

function M.draw(self, frame, y, groups)
  M.draw_list(self, frame, y, groups, {
    name = M.name, describe = describe, write_reason = write_reason,
  })
end

return M
