-- Removes Worktrees, as `moira cleanup` does: it checks them, asks about the hooks of each
-- Project, asks once whether to remove them, and stays open as the report. While it is
-- open, it takes the place of the view and gets all keys. `self.cleanup` is the screen:
--
--   stage     `check`, `hooks`, `confirm`, `run` or `report`
--   entries   what `moira cleanup` says about each Worktree
--   problems  what it couldn't look at or fetch, each { style, text }
--   hooks     by the path of its Project, what to do with the hooks nobody approved
local items = require("moira.dashboard.items")
local jobs = require("moira.dashboard.jobs")
local list = require("moira.dashboard.list")
local look = require("moira.dashboard.look")

local M = {}

-- What scrolls alone, for `list.draw`.
local NAME = "cleanup screen"

local function count(entries, outcome)
  local number = 0
  for _, entry in ipairs(entries) do
    if entry.outcome == outcome then number = number + 1 end
  end
  return number
end

local function worktrees(number) return number == 1 and "1 Worktree" or number .. " Worktrees" end

local function plural(number, one, many) return number == 1 and one or many end

-- Has moira look at Worktrees with these commands, each a list of arguments. Then calls
-- `done(self, reports, problems)`.
local function check(self, commands, done)
  local reports, problems, waiting = {}, {}, #commands
  for i, targets in ipairs(commands) do
    local command = { "cleanup", "--dry-run" }
    for _, target in ipairs(targets) do command[#command + 1] = target end
    jobs.moira_in_pane(self, command, function(block, report, err)
      reports[i] = report or { worktrees = {}, errors = {}, warnings = {}, hooks = {} }
      if err then problems[#problems + 1] = { look.red, err.message } end
      waiting = waiting - 1
      if waiting > 0 then return end
      for _, each in ipairs(reports) do
        for _, failed in ipairs(each.errors) do
          problems[#problems + 1] = { look.red, failed.project .. ": " .. failed.error.message }
        end
        for _, warning in ipairs(each.warnings) do
          problems[#problems + 1] = { look.yellow, warning }
        end
      end
      done(block, reports, problems)
    end)
  end
end

-- The arguments for the marked Worktrees, for each of their Projects.
local function name_marked(self)
  local commands, by_project = {}, {}
  for _, item in ipairs(self.model.items) do
    if self.marked[item.id] then
      local project = item.projects[1].path
      if by_project[project] == nil then
        by_project[project] = { "--project=" .. project, "--skip-missing", "--" }
        commands[#commands + 1] = by_project[project]
      end
      table.insert(by_project[project], item.branch)
    end
  end
  return commands
end

-- Why moira can't tell whether a Worktree is finished that looks like it.
local IS_UNSURE = { pr_unknown = true, issue_unknown = true }

-- Marks all that are finished, by what the last refresh found out: only opening the screen
-- fetches. Until `self.marking` is over or taken back, the screen can't open.
function M.mark_finished(self, say)
  say(self, "Looking for finished Worktrees…", "busy")
  if self.marking then return end
  local marking = {}
  self.marking = marking
  check(self, { { "--all", "--cached" } }, function(block, reports, problems)
    -- The user took it back, and maybe began again.
    if block.marking ~= marking then return end
    block.marking = nil
    local number = 0
    for _, entry in ipairs(reports[1].worktrees) do
      if IS_UNSURE[entry.reason.kind] then
        -- A marked one doesn't have to be finished, so nobody would ask again.
        problems[#problems + 1] = { look.yellow, entry.branch .. ": " .. entry.reason.message }
      -- The listing can be older or newer.
      elseif block.model.by_id[entry.path] then
        block.marked[entry.path] = true
        number = number + 1
      end
    end
    local said = { number == 0 and "No Worktree is finished as of the last refresh"
      or worktrees(number) .. plural(number, " is", " are") .. " finished: c cleans "
        .. plural(number, "it", "them") .. " up" }
    for _, problem in ipairs(problems) do said[#said + 1] = "⚠ " .. problem[2] end
    say(block, table.concat(said, "\n"), #problems > 0 and "problem" or nil)
  end)
end

local function keep(entry, message)
  entry.outcome, entry.reason, entry.programs = "kept", { message = message }, {}
end

-- Goes on to the next question, or to the report if there is nothing to remove.
local function ask(screen)
  screen.asking = table.remove(screen.unapproved, 1)
  if screen.asking then
    screen.stage = "hooks"
  else
    screen.stage = count(screen.entries, "would_remove") > 0 and "confirm" or "report"
  end
end

-- Opens the screen for the marked Worktrees, or else for all that are finished. `reload`
-- is called once some were removed.
function M.open(self, reload)
  local commands = name_marked(self)
  local screen = {
    stage = "check", entries = {}, problems = {}, hooks = {}, unapproved = {},
    is_about_all = #commands == 0, reload = reload,
  }
  self.cleanup, self.tops[NAME] = screen, 1
  check(self, #commands > 0 and commands or { { "--all" } }, function(block, reports, problems)
    -- The user went back, and maybe opened another one.
    if block.cleanup ~= screen then return end
    screen.problems = problems
    local kept = {}
    for _, report in ipairs(reports) do
      local unreadable = {}
      for _, project in ipairs(report.hooks) do
        if project.error then
          unreadable[project.project_path] = project.error.message
        else
          table.insert(screen.unapproved, project)
        end
      end
      for _, entry in ipairs(report.worktrees) do
        entry.checked_at = report.checked_at
        local problem = unreadable[entry.project_path]
        if entry.outcome == "would_remove" and problem then
          keep(entry, "can't read the hooks of its Project: " .. problem)
        end
        table.insert(entry.outcome == "would_remove" and screen.entries or kept, entry)
      end
    end
    for _, entry in ipairs(kept) do table.insert(screen.entries, entry) end
    ask(screen)
  end)
end

local function answer_hooks(self, choice)
  local screen = self.cleanup
  local project = screen.asking
  if choice == "keep" then
    for _, entry in ipairs(screen.entries) do
      if entry.project_path == project.project_path and entry.outcome == "would_remove" then
        keep(entry, "its Project has hooks nobody approved")
      end
    end
  elseif choice == "run" then
    -- Only these: there can be others by then.
    screen.hooks[project.project_path] = "--seen-hooks=" .. rex.json.encode(project.hooks)
  else
    screen.hooks[project.project_path] = "--no-hooks"
  end
  self.tops[NAME] = 1
  ask(screen)
end

local function finish(self)
  local screen = self.cleanup
  local removed = {}
  for _, entry in ipairs(screen.entries) do
    if entry.outcome == "would_remove" then keep(entry, "you stopped before it") end
    if entry.outcome == "removed" then removed[entry.path] = true end
  end
  -- The next listing takes a moment, and could open or select one that is gone.
  items.remove(self.model, removed)
  screen.stage, screen.current = "report", nil
  screen.reload(self)
end

-- Removes the next Worktree. moira looks at each once more just before.
local function remove_next(self)
  local screen = self.cleanup
  local entry
  for _, each in ipairs(screen.entries) do
    if each.outcome == "would_remove" then
      entry = each
      break
    end
  end
  if entry == nil or screen.is_stopping then return finish(self) end
  screen.current, screen.number = entry, screen.number + 1
  screen.follows = true
  local command = {
    "cleanup", "--yes", "--skip-missing", "--project=" .. entry.project_path,
    -- Without the exponent that a large number can get.
    "--checked-at=" .. string.format("%.0f", entry.checked_at),
  }
  if entry.head then command[#command + 1] = "--head=" .. entry.head end
  if entry.branch_outcome == "kept" then command[#command + 1] = "--keep-branch" end
  command[#command + 1] = screen.hooks[entry.project_path]
  command[#command + 1] = "--"
  command[#command + 1] = entry.branch
  jobs.moira_in_pane(self, command, function(block, report, err)
    local done = report and report.worktrees[1]
    local problem = err or report and report.errors[1] and report.errors[1].error
    if done then
      for _, field in ipairs{
        "outcome", "reason", "branch_outcome", "head", "programs", "mismatches", "warnings",
      } do
        entry[field] = done[field]
      end
    elseif report and problem == nil then
      keep(entry, "it isn't there any more")
    else
      entry.outcome, entry.programs = "failed", {}
      -- Without an answer of moira, nobody knows how far it came.
      entry.is_unclear = err ~= nil and err.kind == nil
      entry.reason = { message = problem and problem.message or "moira didn't say what happened" }
    end
    remove_next(block)
  end, { is_unlimited = true })
end

local function remove(self)
  local screen = self.cleanup
  screen.stage, screen.number = "run", 0
  screen.total = count(screen.entries, "would_remove")
  -- The report says what came of them.
  self.marked = {}
  remove_next(self)
end

local function close(self) self.cleanup = nil end

local function stop(self) self.cleanup.is_stopping = true end

local SCROLLS = {
  j = 1, down = 1, k = -1, up = -1,
  g = -math.huge, home = -math.huge, G = math.huge, ["end"] = math.huge,
}

function M.scroll(self, by)
  self.cleanup.follows = false
  -- `list.draw` keeps it within what there is.
  self.tops[NAME] = math.max(1, math.min(self.cleanup.height or 1, (self.tops[NAME] or 1) + by))
end

-- What happens or happened to a Worktree, up to the reason.
local function describe_outcome(entry)
  local fate, head = entry.branch_outcome, entry.head and entry.head:sub(1, 7)
  -- With its last commit, the user can make a branch again.
  local function at(before) return head and ", " .. before .. " " .. head or "" end
  if entry.outcome == "would_remove" then
    if fate == "deleted" then return "remove it with its branch" end
    if fate == "kept" then return "remove it, but keep its branch" end
    return "remove it, with its branch if that is merged"
  end
  if entry.outcome == "removed" then
    if fate == "deleted" then return "removed with its branch" .. at("which was at") end
    if fate == "kept" then return "removed, but its branch is kept" .. at("at") end
    return "removed, but maybe not its branch" .. at("which was at")
  end
  if entry.outcome == "kept" then return "kept" end
  return entry.is_unclear and "maybe not removed" or "not removed"
end

local MARKS = {
  would_remove = { look.blue, "○" },
  removed = { look.green, "✓" },
  kept = { look.dim, "–" },
  failed = { look.red, "✗" },
}

-- Collects lines of { style, text } pieces, each as a row for `list.draw`.
local function writer(width)
  local rows, w = {}, {}
  w.rows = rows
  function w.line(pieces)
    rows[#rows + 1] = { height = 1, draw = function(frame)
      look.pieces(frame, 2, 1, frame.width - 1, pieces)
    end }
  end
  -- `indent` is in cells. A hook can have several lines and tabs.
  function w.text(style, text, indent)
    local space = (" "):rep(indent or 0)
    for part in text:gmatch("[^\n]+") do
      part = part:gsub("%c", " ")
      for _, line in ipairs(look.wrap(part, width - 2 - #space)) do
        w.line{ { look.plain, space }, { style, line } }
      end
    end
  end
  return w
end

local function write_entry(self, w, entry)
  local is_current = entry == self.cleanup.current
  local mark = is_current and look.spinner(self) or MARKS[entry.outcome]
  w.line{
    { mark[1], mark[2] .. " " }, { look.bold, entry.branch }, { look.dim, "  " .. entry.project },
  }
  local outcome = is_current and "removing it" or describe_outcome(entry)
  local style = entry.outcome == "failed" and look.red or look.plain
  w.text(style, outcome .. ": " .. entry.reason.message, 2)
  local programs = table.concat(entry.programs, ", ")
  if programs ~= "" then
    local ends = entry.outcome == "removed" and "closed with its Tabs: " or "ends in its Tabs: "
    w.text(look.yellow, ends .. programs, 2)
  end
  for _, mismatch in ipairs(entry.mismatches) do w.text(look.yellow, "⚠ " .. mismatch, 2) end
  -- Before that, they are the same as those of the whole check.
  if entry.outcome == "removed" then
    for _, warning in ipairs(entry.warnings) do w.text(look.yellow, "⚠ " .. warning, 2) end
  end
end

local function write_hooks(w, project)
  -- Another Project can have the same name.
  w.text(look.dim, project.project_path)
  w.text(look.plain, "Nobody approved them, and removing its Worktrees would run them:")
  for _, hook in ipairs(project.hooks) do
    w.line{}
    w.text(look.bold, hook.type .. (hook.name and " " .. hook.name or ""))
    w.text(look.plain, hook.command, 2)
  end
end

local function describe_report(screen)
  local entries = screen.entries
  local removed, kept = count(entries, "removed"), count(entries, "kept")
  local failed = count(entries, "failed")
  if screen.total == nil then
    if #entries > 0 then return "Nothing can be removed" end
    if #screen.problems > 0 then return "Found nothing to remove" end
    return screen.is_about_all and "No Worktree is finished" or "Nothing to remove"
  end
  local parts = { "Removed " .. removed }
  if kept > 0 then parts[#parts + 1] = "kept " .. kept end
  if failed > 0 then parts[#parts + 1] = failed .. " failed" end
  return table.concat(parts, ", ")
end

-- In each stage: what the keys do, what the last line says about them, and the line at the
-- top, with the question or how far it is.
local STAGES = {
  check = {
    keys = { esc = close },
    hints = { { "esc", "cancel" } },
    title = function(self, screen)
      local what = screen.is_about_all and "Looking for finished Worktrees…"
        or "Checking the selected Worktrees…"
      return { look.spinner(self), { look.bold, " " .. what } }
    end,
  },
  hooks = {
    keys = {
      r = function(self) answer_hooks(self, "run") end,
      s = function(self) answer_hooks(self, "skip") end,
      K = function(self) answer_hooks(self, "keep") end,
      esc = close,
    },
    hints = {
      { "r", "run them this time" }, { "s", "skip every hook" }, { "K", "keep its Worktrees" },
      { "esc", "cancel" },
    },
    title = function(_, screen)
      return { { look.bold, "Run the hooks of " .. screen.asking.project .. "?" } }
    end,
  },
  confirm = {
    keys = { y = remove, n = close, esc = close },
    hints = { { "y", "remove" }, { "esc", "cancel" }, { "j/k", "scroll" } },
    title = function(_, screen)
      return { { look.bold, "Remove " .. worktrees(count(screen.entries, "would_remove")) .. "?" } }
    end,
  },
  run = {
    keys = { esc = stop },
    hints = { { "esc", "stop after this one" } },
    title = function(self, screen)
      local text = " Removing " .. screen.number .. " of " .. screen.total
      if screen.is_stopping then text = text .. ", and then it stops" end
      return { look.spinner(self), { look.bold, text } }
    end,
  },
  report = {
    keys = { esc = close },
    hints = { { "esc", "close" }, { "j/k", "scroll" } },
    title = function(_, screen) return { { look.bold, describe_report(screen) } } end,
  },
}

function M.hints(self)
  local screen = self.cleanup
  return screen.is_stopping and screen.stage == "run" and {} or STAGES[screen.stage].hints
end

function M.press(self, key)
  if SCROLLS[key] then return M.scroll(self, SCROLLS[key]) end
  -- `q` would end the dashboard everywhere else, and a removal with it.
  local does = STAGES[self.cleanup.stage].keys[key == "q" and "esc" or key]
  if does then does(self) end
end

-- Every program that ends, once.
local function list_programs(entries)
  local programs, seen = {}, {}
  for _, entry in ipairs(entries) do
    for _, program in ipairs(entry.programs) do
      if not seen[program] then
        seen[program] = true
        programs[#programs + 1] = program
      end
    end
  end
  return table.concat(programs, ", ")
end

function M.draw(self, frame)
  local screen = self.cleanup
  local title, body = frame:cut_top(1)
  look.pieces(title, 2, 1, title.width - 1, STAGES[screen.stage].title(self, screen))
  title:apply(look.title_line)
  if screen.stage == "check" then return end

  local w = writer(body.width)
  local programs = screen.stage == "confirm" and list_programs(screen.entries) or ""
  if programs ~= "" then
    local text = "This ends what runs in their Tabs: " .. programs
    local lines = look.wrap(text, frame.width - 2)
    -- What the answer is about stays in sight while the rest scrolls, if that leaves room.
    if #lines <= body.height / 2 then
      local head
      head, body = body:cut_top(#lines)
      for y, line in ipairs(lines) do
        look.pieces(head, 2, y, head.width - 1, { { look.yellow, line } })
      end
    else
      w.text(look.yellow, text)
    end
  end

  if screen.stage == "hooks" then
    write_hooks(w, screen.asking)
  else
    for _, entry in ipairs(screen.entries) do
      -- The one before it shows how it went.
      if entry == screen.current and screen.follows then
        self.tops[NAME] = math.max(1, #w.rows - 1)
      end
      write_entry(self, w, entry)
    end
    for _, problem in ipairs(screen.problems) do w.text(problem[1], "⚠ " .. problem[2]) end
  end
  screen.height = #w.rows
  list.draw(self, body, 1, 1, w.rows, NAME)
end

return M
