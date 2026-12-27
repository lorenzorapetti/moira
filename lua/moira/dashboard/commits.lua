-- The last commits of the Worktree in the details.
local jobs = require("moira.dashboard.jobs")

local M = {}

local COMMITS = 5

-- Reads the commits of the Worktree in the details, once it stays there for a moment, and
-- again after each listing.
function M.read(self)
  local path = self.shown_path
  local is_new = path ~= self.path_before
  self.path_before = path
  if path == nil or is_new then return end
  local known = self.logs[path]
  if known and known.model == self.model then return end
  local run, reason = rex.exec({
    "git", "--no-optional-locks", "-C", path, "log", "-" .. COMMITS, "--no-show-signature",
    "--format=%cr%x09%s",
  }, { timeout = 3 })
  local log = { model = self.model, commits = {} }
  self.logs[path] = log
  if run == nil or run.code ~= 0 then
    log.problem = "can't read the commits: " .. jobs.clean(run and run.stderr or tostring(reason))
    return
  end
  for line in run.stdout:gmatch("[^\n]+") do
    local age, subject = line:match("^(.-)\t(.*)$")
    log.commits[#log.commits + 1] = { age = age:gsub(" ago$", ""), subject = subject }
  end
end

return M
