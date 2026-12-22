-- Everything the user can go to, in one question of the palette.
local binary = require("moira.binary")
local palette = require("moira.palette")
local tabs = require("moira.tabs")

local M = {}

-- From this age on, in seconds, what a source said is noted as old.
local OLD = 10 * 60

local function describe_age(seconds)
  if seconds < 3600 then return math.floor(seconds / 60) .. " min old" end
  return math.floor(seconds / 3600) .. " h old"
end

-- For which Projects `wt` failed, or nil. Their Worktrees are old or not there.
local function describe_wt(projects)
  local failing = {}
  for _, project in ipairs(projects) do
    if project.error then failing[#failing + 1] = project.name end
  end
  if #failing == 0 then return nil end
  if #failing == #projects then return "wt: failing" end
  return "wt: failing for " .. table.concat(failing, ", ")
end

-- What the user should know about where this comes from, or nil if all is well.
local function describe_sources(listed)
  local notes = { describe_wt(listed.projects) }
  for _, source in ipairs(listed.sources) do
    local wrong = {}
    if source.error then wrong[#wrong + 1] = "failing" end
    if source.age == nil then
      wrong[#wrong + 1] = "never fetched"
    else
      if source.age > OLD then wrong[#wrong + 1] = describe_age(source.age) end
      if #source.never_fetched > 0 then
        wrong[#wrong + 1] = "never fetched for " .. table.concat(source.never_fetched, ", ")
      end
    end
    if #wrong > 0 then notes[#notes + 1] = source.name .. ": " .. table.concat(wrong, ", ") end
  end
  return #notes > 0 and table.concat(notes, "; ") or nil
end

local function shorten(path)
  local home = os.getenv("HOME")
  if home and path:sub(1, #home + 1) == home .. "/" then return "~" .. path:sub(#home + 1) end
  return path
end

-- What to call each Project, by path. Names need not be unique.
local function name_projects(projects)
  local uses, names = {}, {}
  for _, project in ipairs(projects) do uses[project.name] = (uses[project.name] or 0) + 1 end
  for _, project in ipairs(projects) do
    names[project.path] = project.name
      .. (uses[project.name] > 1 and ", " .. shorten(project.path) or "")
  end
  return names
end

local function describe_issue(issue)
  local text = issue.key
  if issue.guess then text = text .. " (guess)" end
  if issue.title then text = text .. "  " .. issue.title end
  return text
end

-- Which windows still exist, of the Worktrees with several recorded Tabs.
local function find_living(projects)
  local windows, living = {}, {}
  for _, project in ipairs(projects) do
    for _, worktree in ipairs(project.worktrees) do
      if #worktree.tabs > 1 then
        for _, window in ipairs(worktree.tabs) do windows[#windows + 1] = window end
      end
    end
  end
  if #windows == 0 then return living end
  local found, err = tabs.find(windows)
  if err then rex.log("warn", "moira: can't count the Tabs: " .. err) end
  for i, result in ipairs(found or {}) do
    living[windows[i]] = result.status == "resolved"
  end
  return living
end

-- Which Issues have a Worktree. Returns a function that adds one and a function
-- that tells whether one was added.
local function track_issues()
  local known = {}
  -- By URL, since Projects can share a Tracker, and by Project and key for
  -- those moira knows no more about.
  local function identify(project, issue) return project.path .. "\n" .. issue.key end
  local function add(project, issue)
    known[identify(project, issue)] = true
    if issue.url then known[issue.url] = true end
  end
  local function has(project, issue)
    return known[issue.url] or known[identify(project, issue)]
  end
  return add, has
end

-- Asks where to go. Returns nil if the user cancelled, or else a table with one
-- of these: `open`, the arguments for `moira_open`; `project`, as `moira list`
-- has it; or `folder`, the path of a repo that isn't a Project yet.
function M.choose()
  local listed = binary.run{ "list" }
  local items, choices = {}, {}
  local function add(choice, item)
    item.id = tostring(#items + 1)
    items[#items + 1] = item
    choices[item.id] = choice
  end

  local living = find_living(listed.projects)
  local names = name_projects(listed.projects)
  local mark_worktree, has_worktree = track_issues()
  for _, project in ipairs(listed.projects) do
    for _, worktree in ipairs(project.worktrees) do
      local issue = worktree.issue
      if issue then mark_worktree(project, issue) end
      local count = 0
      for _, window in ipairs(worktree.tabs) do
        if living[window] then count = count + 1 end
      end
      -- Choosing a Worktree must not confirm the guess of its Issue.
      add({ open = { target = worktree.branch, as_branch = true, project = project.path } }, {
        title = worktree.branch,
        subtitle = issue and describe_issue(issue),
        icon = "branch",
        detail = names[project.path] .. (count > 1 and ", " .. count .. " Tabs" or ""),
      })
    end
  end
  for _, project in ipairs(listed.projects) do
    -- A missing Project can't get a Worktree.
    for _, issue in ipairs(project.missing and {} or project.issues) do
      if not has_worktree(project, issue) then
        add({ open = { target = issue.key, project = project.path } }, {
          title = describe_issue(issue),
          subtitle = issue.state,
          icon = "document",
          detail = names[project.path],
        })
      end
    end
  end
  for _, project in ipairs(listed.projects) do
    add({ project = project }, {
      title = project.name,
      subtitle = shorten(project.path),
      icon = "terminal",
      detail = project.missing and "missing Project" or "Project",
    })
  end
  for _, folder in ipairs(listed.folders) do
    add({ folder = folder.path }, {
      title = folder.name,
      subtitle = shorten(folder.path),
      icon = "folder",
      detail = "new Project",
    })
  end
  if #items == 0 then
    binary.fail("there is nothing to go to yet: name a git repo in the config or run moira inside it")
  end

  local notes = describe_sources(listed)
  local answer = palette.pick{
    title = "Go to",
    placeholder = "Worktree, Issue, Project or folder" .. (notes and " (" .. notes .. ")" or ""),
    items = items,
  }
  return answer and choices[answer]
end

return M
