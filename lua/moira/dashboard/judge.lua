-- What each item needs next, and how far its work is.
local look = require("moira.dashboard.look")

local M = {}

local QUESTIONS = {
  permission = "an agent asks to do something",
  question = "an agent has a question",
  auth = "an agent needs a login",
}

local function has_unknown_pr(item)
  local outcome = item.pr_lookup and item.pr_lookup.outcome
  return outcome == "failed" or outcome == "never"
end

-- Why nobody has to work on it any more, or nil.
local function find_end(item)
  local pr, issue = item.pr, item.issue
  if pr and pr.state == "merged" then return "the PR is merged" end
  if pr and pr.state == "closed" then return "the PR was closed without merging" end
  if pr == nil and issue and issue.kind == "done" then return "the Issue is done" end
  if pr == nil and issue and issue.kind == "cancelled" then return "the Issue is cancelled" end
  return nil
end

-- The group of the Inbox, the reason in words, and the style of that.
local function find_group(item, end_reason)
  local pr, agent = item.pr, item.agent
  if item.kind == "issue" then
    if item.issue.is_waiting then
      return "others", "the Issue waits: " .. item.issue.state, look.dim
    end
    if item.issue.kind == "started" then
      return "progress", "started, but it has no Worktree here", look.yellow
    end
    return "ready", "nobody started it yet", look.blue
  end
  local state = agent and agent.state
  if state == "blocked" then
    return "you", QUESTIONS[agent.kind] or "an agent waits for you", look.yellow
  end
  if state == "error" then return "you", "an agent failed", look.red end
  if state == "done" then return "you", "an agent is done", look.green end
  local checks = pr and pr.checks and pr.checks.state
  if pr and pr.state == "open" then
    if pr.mergeability == "conflict" then return "you", "the PR has conflicts", look.red end
    if checks == "failed" then return "you", "checks of the PR failed", look.red end
    if pr.reviews == "changes_requested" then
      return "you", "the review asks for changes", look.yellow
    end
    if pr.reviews == "approved" and not pr.draft and checks ~= "pending" then
      if checks == "cancelled" then
        return "you", "the PR is approved, but its checks were cancelled", look.yellow
      end
      return "you", "the PR is approved: merge it", look.green
    end
  end
  if state == "working" then return "agent", "an agent works on it", look.cyan end
  if end_reason then
    local next_step = has_unknown_pr(item) and pr == nil
        and ", but moira doesn't know yet if it has a PR"
      or ": clean it up"
    return "finished", end_reason .. next_step, look.dim
  end
  if pr == nil then
    if has_unknown_pr(item) then
      return "progress", "moira doesn't know yet if it has a PR", look.dim
    end
    return "progress", "it has no PR yet", look.dim
  end
  if pr.draft then return "progress", "the PR is a draft", look.dim end
  if checks == "pending" then return "others", "the checks run", look.cyan end
  return "others", "the PR waits for a review", look.dim
end

local function find_stage(item, end_reason)
  local pr = item.pr
  if item.kind == "issue" then
    if item.issue.is_waiting then return "review" end
    return item.issue.kind == "started" and "build" or "issue"
  end
  if end_reason then return "finished" end
  if pr == nil or pr.draft then return "build" end
  return pr.reviews == "approved" and "merge" or "review"
end

-- Sets the `group` of the Inbox and the `stage` of the Board, and the `reason` for the
-- group with its style.
function M.judge(item)
  local end_reason = item.kind == "worktree" and find_end(item) or nil
  item.group, item.reason, item.reason_style = find_group(item, end_reason)
  item.stage = find_stage(item, end_reason)
end

return M
