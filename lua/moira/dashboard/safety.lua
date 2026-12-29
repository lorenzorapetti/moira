-- Every Worktree by whether it is safe to remove, and if not, what would be lost or stops
-- it. It goes by the rules of `moira cleanup` and by the last refresh: only the screen for
-- cleanup fetches, and moira checks each Worktree again before it removes it.
local inbox = require("moira.dashboard.inbox")
local items = require("moira.dashboard.items")
local jobs = require("moira.dashboard.jobs")
local look = require("moira.dashboard.look")

local M = {
  name = "cleanup",
  hints = {
    { "␣", "select" }, { "c", "clean up" }, { "?", "help" }, { "⇥", "inbox" },
    { "x", "select finished" }, { "j/k", "move" }, { "[ ]", "group" }, { "⏎", "open" },
    { "/", "filter" }, { "o", "PR" }, { "O", "issue" }, { "a", "account" }, { "r", "reload" },
    { "q", "close" },
  },
}

local GROUPS = {
  { id = "finished", title = "Finished and safe to remove", style = look.green },
  { id = "safe", title = "Safe to remove, but not finished", style = look.blue },
  { id = "changes", title = "Uncommitted work", style = look.yellow },
  { id = "commits", title = "Unmerged commits", style = look.yellow },
  { id = "used", title = "In use", style = look.cyan },
  { id = "never", title = "Can't be removed", style = look.dim },
  { id = "unknown", title = "Couldn't be checked", style = look.red },
}

-- The group for why moira keeps a Worktree. Any other reason is something it can't tell.
local KEPT = {
  uncommitted_changes = "changes",
  operation_in_progress = "changes",
  unmerged_commits = "commits",
  agent_active = "used",
  moira_runs_here = "used",
  locked = "never",
  checked_out_twice = "never",
  detached = "never",
}

local function find_group(entry)
  if entry.outcome == "would_remove" then
    return entry.reason.kind == "safe_to_remove" and "safe" or "finished"
  end
  return KEPT[entry.reason.kind] or "unknown"
end

-- Puts what the last check said into the Worktrees, as their `safety`.
function M.judge(self)
  local checked = self.checked
  if checked == nil then return end
  for _, item in ipairs(self.model.items) do
    if item.kind == "worktree" then
      local entry = checked.entries[item.id]
      if entry then
        local reason = entry.reason.message
        if entry.branch_outcome == "kept" then reason = reason .. ", so its branch would stay" end
        item.safety = { group = find_group(entry), reason = reason, warnings = entry.warnings }
      else
        local problem = checked.problem or checked.problems[item.projects[1].path]
        item.safety = { group = "unknown", reason = problem or "not checked yet", warnings = {} }
      end
    end
  end
end

-- Has moira look at every Worktree, without fetching. While it does, another call only makes
-- it look once more afterwards.
function M.check(self)
  if self.is_checking then
    self.checks_again = true
    return
  end
  self.is_checking = true
  -- Without the flag about hooks, it would also read those of every Project.
  local command = {
    "cleanup", "--dry-run", "--all", "--cached", "--include-unfinished", "--no-hooks",
  }
  jobs.moira_in_pane(self, command, function(block, report, err)
    block.is_checking = false
    local checked = { entries = {}, problems = {}, problem = err and err.message }
    for _, entry in ipairs(report and report.worktrees or {}) do
      checked.entries[entry.path] = entry
    end
    for _, failed in ipairs(report and report.errors or {}) do
      checked.problems[failed.project_path] = failed.error.message
    end
    block.checked = checked
    if block.model then M.judge(block) end
    if block.checks_again then
      block.checks_again = false
      M.check(block)
    end
  end)
end

-- Before the first check, nothing can be said about any.
function M.describe_wait(self)
  return self.checked == nil and "Checking the Worktrees…" or nil
end

-- What the filter looks at.
function M.find_reason(item) return item.safety and item.safety.reason or "" end

-- Only those with Worktrees.
function M.group(shown)
  local groups = {}
  for _, group in ipairs(GROUPS) do
    local own = { title = group.title, style = group.style, items = {} }
    for _, item in ipairs(shown) do
      if item.safety and item.safety.group == group.id then own.items[#own.items + 1] = item end
    end
    if #own.items > 0 then groups[#groups + 1] = own end
  end
  return groups
end

local function describe(item)
  local key = item.issue and item.issue.key .. " · " or ""
  return key .. items.describe_project(item) .. " · " .. item.safety.reason
end

local function write_reason(w, item)
  w.text(look.plain, "→ " .. item.safety.reason)
  for _, warning in ipairs(item.safety.warnings) do w.text(look.yellow, "⚠ " .. warning) end
end

-- `y` is where the frame is in the block.
function M.draw(self, frame, y, groups)
  inbox.draw_list(self, frame, y, groups, {
    name = M.name, describe = describe, write_reason = write_reason,
  })
end

return M
