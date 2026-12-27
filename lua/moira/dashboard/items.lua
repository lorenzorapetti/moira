-- What the dashboard shows: every Worktree, and every Issue without one.
local M = {}

-- What the Issue with this key is known by, where it has no URL yet: Projects of one
-- account share it.
local function identify_by_key(project, issue)
  return (project.account or project.path) .. "\n" .. issue.key
end

local function identify(project, issue) return issue.url or identify_by_key(project, issue) end

local function read_worktree(project, worktree)
  local issue, pr = worktree.issue, worktree.pr
  return {
    id = worktree.path,
    kind = "worktree",
    title = issue and issue.title or pr and pr.title or worktree.branch,
    project = project.name,
    project_path = project.path,
    account = project.account,
    branch = worktree.branch,
    path = worktree.path,
    issue = issue,
    pr = pr,
    pr_lookup = worktree.pr_lookup,
    mismatch = worktree.mismatch,
    recorded = worktree.tabs,
  }
end

-- What failed, in words, and the name of the first source or Project that did.
local function read_problems(listed)
  local problems, failing = {}, nil
  local function add(from)
    if from.error == nil then return end
    failing = failing or from.name
    problems[#problems + 1] = from.name .. ": " .. from.error.message
  end
  for _, source in ipairs(listed.sources) do add(source) end
  for _, project in ipairs(listed.projects) do add(project) end
  return problems, failing
end

-- Reads the answer of `moira list`.
function M.read(listed)
  local model = {
    items = {},
    by_id = {},
    -- The Worktree of each Issue that has one, by what the Issue is known by.
    worktree_of = {},
    accounts = listed.dashboard.accounts,
    current_cycle = listed.dashboard.current_cycle,
    has_sources = #listed.sources > 0,
    read = rex.time.monotonic(),
  }
  local function add(item)
    model.items[#model.items + 1] = item
    model.by_id[item.id] = item
  end
  for _, project in ipairs(listed.projects) do
    for _, worktree in ipairs(project.worktrees) do
      local item, issue = read_worktree(project, worktree), worktree.issue
      if issue then
        model.worktree_of[identify(project, issue)] = item.id
        model.worktree_of[identify_by_key(project, issue)] = item.id
      end
      add(item)
    end
  end
  for _, project in ipairs(listed.projects) do
    -- A missing Project can't get a Worktree.
    for _, issue in ipairs(project.missing and {} or project.issues) do
      local id = identify(project, issue)
      local known = model.by_id[id]
      if known then
        known.projects[#known.projects + 1] = project.name
        known.project_paths[#known.project_paths + 1] = project.path
        known.project = #known.projects .. " Projects"
      elseif not (model.worktree_of[id] or model.worktree_of[identify_by_key(project, issue)]) then
        add{
          id = id,
          kind = "issue",
          title = issue.title,
          project = project.name,
          projects = { project.name },
          project_paths = { project.path },
          account = project.account,
          issue = issue,
          recorded = {},
        }
      end
    end
  end
  for _, source in ipairs(listed.sources) do
    if source.age then model.age = math.max(model.age or 0, source.age) end
  end
  model.problems, model.failing = read_problems(listed)
  return model
end

-- Whether every word of the query is somewhere in what is known about the item.
local function matches(item, query)
  local pr = item.pr
  local known = {
    item.title, item.project, item.branch or "", item.issue and item.issue.key or "",
    pr and "#" .. string.format("%d", pr.number) or "", item.reason,
    table.concat(item.projects or {}, " "),
  }
  local text = table.concat(known, " "):lower()
  for word in query:lower():gmatch("%S+") do
    if not text:find(word, 1, true) then return false end
  end
  return true
end

-- The items to show: those of one `account`, or of all without one, that match the
-- `query`. `current_cycle` leaves out Issues of other cycles, unless they have a Worktree.
-- Those of a team or project without a current cycle stay.
function M.choose(model, account, current_cycle, query)
  local chosen = {}
  for _, item in ipairs(model.items) do
    local other_cycle = item.kind == "issue" and item.issue.is_in_current_cycle == false
    if (account == nil or item.account == account)
      and not (current_cycle and other_cycle)
      and matches(item, query) then
      chosen[#chosen + 1] = item
    end
  end
  return chosen
end

return M
