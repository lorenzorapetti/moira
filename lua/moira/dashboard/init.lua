-- The dashboard as a block of Rex: the Inbox, the Board, the Rail and the Cleanup view.
-- Rex runs it in a process of its own, which `setup` registers with the `bin` as a setting. It changes
-- nothing itself: moira and the action `moira_open` do. The screen for cleanup shows
-- instead of a view.
local agents = require("moira.dashboard.agents")
local bars = require("moira.dashboard.bars")
local binary = require("moira.binary")
local cleanup = require("moira.dashboard.cleanup")
local commits = require("moira.dashboard.commits")
local items = require("moira.dashboard.items")
local jobs = require("moira.dashboard.jobs")
local judge = require("moira.dashboard.judge")
local list = require("moira.dashboard.list")
local look = require("moira.dashboard.look")
local safety = require("moira.dashboard.safety")

binary.bin = rex.settings.bin or binary.bin

-- In the order `tab` goes through them.
local VIEWS = {
  require("moira.dashboard.inbox"),
  require("moira.dashboard.board"),
  require("moira.dashboard.rail"),
  safety,
}

-- How often to look, in seconds: for answers, at the agents, and at everything.
local TICK, AGENTS, LIST = 0.25, 2, 30
-- How long a message stays that isn't a problem.
local MESSAGE = 6

local function find_view(self)
  for i, view in ipairs(VIEWS) do
    if view.name == self.state.view then return view, i end
  end
  return VIEWS[1], 1
end

-- Says something in the last line. A `problem` stays until the next key, and what is
-- still `busy` until it is over.
local function say(self, text, how)
  self.message = text and { text = text, how = how, at = rex.time.monotonic() }
end

local function selected(self)
  return self.model and self.model.by_id[self.state.selected or ""]
end

local function shows_current_cycle(self)
  if self.state.current_cycle == nil then return self.model.current_cycle end
  return self.state.current_cycle
end

-- The chosen account, unless no Project uses it any more.
local function find_account(self)
  for i, account in ipairs(self.model.accounts) do
    if account == self.state.account then return account, i end
  end
  return nil, 0
end

-- The items to show, and their groups in the view.
local function arrange(self)
  local view = find_view(self)
  local shown = items.choose(self.model, find_account(self), shows_current_cycle(self),
    self.state.query, view.find_reason)
  return view.group(shown), shown
end

-- Puts what the windows say into the Worktrees.
local function judge_all(self)
  for _, item in ipairs(self.model.items) do
    item.open, item.agent, item.here = 0, nil, false
    for _, id in ipairs(item.recorded) do
      local window = self.windows[id]
      if window then
        item.open = item.open + 1
        item.here = item.here or window.here
        if window.agent and agents.is_more_urgent(window.agent, item.agent) then
          item.agent = window.agent
        end
      end
    end
    judge.judge(item)
  end
  safety.judge(self)
end

-- Only the Cleanup view needs it, and it takes a moment.
local function check_safety(self)
  if find_view(self) == safety then safety.check(self) end
end

local function look_at_agents(self)
  if self.model == nil then return end
  local recorded = {}
  for _, item in ipairs(self.model.items) do
    for _, id in ipairs(item.recorded) do recorded[id] = true end
  end
  local windows, err = agents.read(self, recorded)
  self.rex_problem = err and "Rex: " .. tostring(err)
  if windows then self.windows = windows end
  judge_all(self)
end

-- Takes back the selection for cleanup of what is gone since the model `before`, and says
-- so: without any, `c` is about everything that is finished.
local function drop_marks(self, before)
  local gone = {}
  for id in pairs(self.marked) do
    if self.model.by_id[id] == nil then
      self.marked[id] = nil
      gone[#gone + 1] = before.by_id[id].branch
    end
  end
  if #gone == 0 then return end
  table.sort(gone)
  say(self, table.concat(gone, ", ") .. (#gone == 1 and " is gone, so it isn't selected any more"
    or " are gone, so they aren't selected any more"), "problem")
end

local function show(self, listed)
  local before = self.model
  self.model = items.read(listed)
  -- The Issue that was selected can have a Worktree now.
  local worktree = self.model.worktree_of[self.state.selected or ""]
  if worktree then self.state.selected = worktree end
  drop_marks(self, before)
  look_at_agents(self)
  check_safety(self)
end

local load

-- Fetches from the network with this command, and then calls `done(self, err)`, which has
-- to load what came.
local function fetch(self, command, done)
  self.fetches, self.is_updating = self.fetches + 1, true
  jobs.moira(self, command, function(block, _, err)
    block.fetches = block.fetches - 1
    done(block, err)
  end)
end

-- Reads what there is now, and has fetched what is old. After a fetch, `is_fetched` keeps
-- a source that is still old, such as one another process asks, from being tried again at
-- once.
function load(self, is_fetched)
  -- Something can have changed since that one began.
  if self.is_loading then
    local before = self.loads_again
    self.loads_again = { is_fetched = is_fetched or before and before.is_fetched }
    return
  end
  self.is_loading = true
  jobs.moira(self, { "list", "--no-refresh" }, function(block, listed, err)
    block.is_loading = false
    block.load_problem = err and err.message
    -- One from before a removal would bring back what is gone.
    if listed and not block.is_outdated then show(block, listed) end
    block.is_outdated = false
    local again = block.loads_again
    if again then
      block.loads_again = nil
      return load(block, is_fetched or again.is_fetched)
    end
    block.is_updating = block.fetches > 0
    if listed and listed.refresh_due and not is_fetched and block.fetches == 0 then
      -- What failed at a source comes with the next listing.
      fetch(block, { "refresh", "--if-old" }, function(again) load(again, true) end)
    end
  end)
end

-- Shows what was known last time at once, and brings it up to date in the background.
local function begin(self)
  local listed = jobs.ask{ "list", "--cached" }
  if listed then
    show(self, listed)
    -- Only the listing to come knows that there is nothing.
    if #self.model.items == 0 then self.model = nil end
  end
  load(self)
end

local function open(self)
  local item = selected(self)
  if item == nil or self.is_opening then return end
  local args, name
  if item.kind == "issue" then
    name = item.issue.key
    local paths = items.list_projects(item, "path")
    args = {
      target = item.issue.key,
      project = paths[1],
      projects = paths,
      ask_branch = true,
    }
  else
    name = item.branch
    -- moira would make it again.
    if not rex.fs.exists(item.path) then
      say(self, "the Worktree " .. name .. " isn't there any more", "problem")
      return load(self)
    end
    args = { target = item.branch, as_branch = true, project = item.projects[1].path }
  end
  self.is_opening = true
  say(self, "Opening " .. name .. "…", "busy")
  local command = {
    "rex", "--autostart=false", "do", "moira_open", "--json", "--block=" .. self.id,
    "--args=" .. rex.json.encode(args),
  }
  jobs.run(self, command, function(block, run)
    block.is_opening = false
    -- What was made stays, however it ended.
    load(block)
    if run.code ~= 0 then return say(block, jobs.clean(run.stderr), "problem") end
    local opened = rex.json.decode(run.stdout)
    if type(opened) ~= "table" then return say(block, "Cancelled") end
    if opened.warnings then
      return say(block, table.concat(opened.warnings, "\n"), "problem")
    end
    say(block, "Opened " .. opened.branch)
  end)
end

local function start(self)
  local item = selected(self)
  if item == nil then return end
  local issue = item.issue
  if issue == nil then return say(self, "no Issue is linked to " .. item.branch, "problem") end
  if issue.guess then
    local text = issue.key .. " is only a guess: link it with `moira link` first"
    return say(self, text, "problem")
  end
  local command = { "start" }
  for _, path in ipairs(items.list_projects(item, "path")) do
    command[#command + 1] = "--project=" .. path
  end
  command[#command + 1] = "--"
  command[#command + 1] = issue.key
  say(self, "Starting " .. issue.key .. "…", "busy")
  jobs.run(self, binary.argv_in_words(command), function(block, run)
    load(block)
    local said = {}
    for line in (run.stdout .. "\n" .. run.stderr):gmatch("[^\n]+") do
      said[#said + 1] = line:gsub("^error: ", ""):gsub("^warning: ", "")
    end
    local is_fine = run.code == 0 and run.stderr == ""
    say(block, table.concat(said, "\n"), not is_fine and "problem" or nil)
  end)
end

local function refresh(self)
  say(self, "Fetching everything again…", "busy")
  local own = self.message
  -- What failed at a source comes with the next listing.
  fetch(self, { "refresh" }, function(block, err)
    if err then
      say(block, err.message, "problem")
    elseif block.message == own then
      say(block, nil)
    end
    load(block)
  end)
end

local function browse(what, name)
  return function(self)
    local item = selected(self)
    if item == nil then return end
    local url = item[what] and item[what].url
    if url == nil then return say(self, "there is no " .. name .. " to open here", "problem") end
    -- It comes from a service, and xdg-open also runs programs.
    if not url:match("^https?://") then
      return say(self, "this isn't a web page: " .. url, "problem")
    end
    say(self, "Opening " .. url)
    jobs.run(self, { "xdg-open", url }, function(block, run)
      if run.code ~= 0 then
        say(block, "xdg-open failed: " .. jobs.clean(run.stderr), "problem")
      end
    end)
  end
end

local function next_account(self)
  local accounts = self.model.accounts
  if #accounts == 0 then return say(self, "no Project has a Tracker", "problem") end
  local _, i = find_account(self)
  self.state.account = accounts[i + 1]
end

local function next_view(by)
  return function(self)
    local _, i = find_view(self)
    self.state.view = VIEWS[(i - 1 + by) % #VIEWS + 1].name
    check_safety(self)
  end
end

local function move(by)
  return function(self) list.move(self, arrange(self), by, find_view(self).has_columns) end
end

local function jump(by)
  return function(self) list.jump(self, arrange(self), by) end
end

local function go_sideways(by)
  return function(self)
    if find_view(self).has_columns then list.jump(self, arrange(self), by, true) end
  end
end

local function filter(self, text)
  self.field = rex.tui.field{ text = text }
  self.state.query = text
end

local function clear_filter(self)
  self.field, self.state.query = nil, ""
end

-- Takes back what is there last: the filter, and then the Worktrees selected for cleanup.
local function clear(self)
  if self.state.query == "" then
    self.marked = {}
    if self.marking then
      self.marking = nil
      say(self, nil)
    end
  end
  clear_filter(self)
end

local function mark(self)
  local item = selected(self)
  if item == nil then return end
  if item.kind == "issue" then
    return say(self, item.issue.key .. " has no Worktree to clean up", "problem")
  end
  self.marked[item.id] = not self.marked[item.id] or nil
end

local function mark_finished(self) cleanup.mark_finished(self, say) end

local function clean_up(self)
  -- What it finds belongs to the selection. This says again that it is still looking.
  if self.marking then return mark_finished(self) end
  say(self, nil)
  -- What is left is known: nothing has to be fetched.
  cleanup.open(self, function(block)
    block.is_outdated = block.is_loading
    load(block, true)
  end)
end

-- What a key or Rex's palette does here. Nothing shows behind the cleanup screen, which has
-- keys of its own, and most need something to show.
local function method(title, keys, run, more)
  local made = { title = title, keys = keys }
  for name, value in pairs(more) do made[name] = value end
  function made.when(self)
    if self.cleanup or not more.any_time and self.model == nil then return false end
    return not more.needs_columns or find_view(self).has_columns == true
  end
  function made.run(self)
    -- The palette doesn't go through `on_key`.
    self.clicked, self.explains = nil, false
    if self.message and self.message.how == "problem" then say(self, nil) end
    run(self)
  end
  made.any_time, made.needs_columns = nil, nil
  return made
end

-- One that moves the selection, which is of no use in the palette.
local function movement(title, keys, run, more)
  local all = { palette = false, repeats = true }
  for name, value in pairs(more or {}) do all[name] = value end
  return method(title, keys, run, all)
end

-- The actions `dev.moira.<name>`, whose keys the user can change with `rex.bind`. Their names
-- are a public API. The hints show at the bottom, as many as fit, the highest priority first.
local METHODS = {
  open = method("Open", "enter", open, { hint = "open", hint_priority = 150 }),
  help = method("Explain Glyphs and Keys", "?", function(self) self.explains = true end,
    { hint = "help", hint_priority = 140, any_time = true }),
  next_view = method("Next View", "tab", next_view(1),
    { hint = "view", hint_priority = 130, any_time = true }),
  previous_view = method("Previous View", "shift+tab", next_view(-1), { any_time = true }),
  start = method("Start Issue", "s", start, { hint = "start", hint_priority = 120 }),
  select = method("Select for Cleanup", "space", mark, { hint = "select", hint_priority = 110 }),
  clean_up = method("Clean Up", "c", clean_up, { hint = "clean up", hint_priority = 100 }),
  select_finished = method("Select Finished", "x", mark_finished,
    { hint = "select finished", hint_priority = 95 }),
  filter = method("Filter", "/", function(self) filter(self, self.state.query) end,
    { hint = "filter", hint_priority = 90 }),
  open_pr = method("Open PR in Browser", "o", browse("pr", "PR"),
    { hint = "PR", hint_priority = 80 }),
  open_issue = method("Open Issue in Browser", "O", browse("issue", "Issue"),
    { hint = "issue", hint_priority = 70 }),
  next_account = method("Next Account", "a", next_account,
    { hint = "account", hint_priority = 50 }),
  current_cycle = method("Only Current Cycle", "C",
    function(self) self.state.current_cycle = not shows_current_cycle(self) end, {
      hint = "cycle", hint_priority = 40,
      checked = function(self) return self.model ~= nil and shows_current_cycle(self) == true end,
    }),
  refresh = method("Fetch Again", "r", refresh,
    { hint = "reload", hint_priority = 30, any_time = true }),
  close = method("Close Dashboard", "q", function(self) self:close() end,
    { hint = "close", hint_priority = 20, any_time = true }),
  -- Not `clear`, which Rex gives every block and doesn't let one replace.
  take_back = method("Clear Filter or Selection", "esc", clear, { palette = false }),
  down = movement("Move Down", { "j", "down" }, move(1)),
  up = movement("Move Up", { "k", "up" }, move(-1)),
  first = movement("Move to Start", { "g", "home" }, move(-math.huge), { repeats = false }),
  last = movement("Move to End", { "G", "end" }, move(math.huge), { repeats = false }),
  next_group = movement("Next Group", "]", jump(1)),
  previous_group = movement("Previous Group", "[", jump(-1)),
  next_column = movement("Next Column", { "l", "right" }, go_sideways(1),
    { hint = "column", hint_priority = 115, needs_columns = true }),
  previous_column = movement("Previous Column", { "h", "left" }, go_sideways(-1),
    { needs_columns = true }),
}

-- Rex calls this for each key before the methods, which don't get it if this returns true.
local function on_key(self, event)
  self.clicked = nil
  if self.message and self.message.how == "problem" then say(self, nil) end
  if self.cleanup then
    cleanup.press(self, event.key)
    return true
  end
  -- What the other keys do wouldn't show behind it.
  if self.explains then
    self.explains = false
    return true
  end
  if self.field == nil then return false end
  -- These move the selection meanwhile.
  if event.key == "up" or event.key == "down" then return false end
  if event.key == "esc" then
    clear_filter(self)
  elseif event.key == "enter" then
    self.field = nil
  elseif self.field:key(event) then
    self.state.query = self.field.text
  end
  return true
end

local function on_mouse(self, event)
  if self.model == nil or self.explains then return end
  if self.cleanup then
    if event.kind == "wheel" then cleanup.scroll(self, event.dy > 0 and 1 or -1) end
    return
  end
  if event.kind == "wheel" then return move(event.dy > 0 and 1 or -1)(self) end
  if event.kind ~= "press" then return end
  for _, hit in ipairs(self.hits) do
    if event.x >= hit.x and event.x < hit.x + hit.width
      and event.y >= hit.y and event.y < hit.y + hit.height then
      -- The selection can also be there without a click.
      local is_second = self.clicked == hit.id and self.state.selected == hit.id
      self.state.selected, self.clicked = hit.id, hit.id
      if is_second then open(self) end
      return
    end
  end
end

local function tick(self)
  self.ticks = self.ticks + 1
  jobs.poll(self)
  commits.read(self)
  local message = self.message
  if message and message.how == nil and rex.time.monotonic() - message.at > MESSAGE then
    say(self, nil)
  end
end

local function draw_body(self, view, frame, y)
  if self.cleanup then return cleanup.draw(self, frame) end
  if self.explains then return look.legend(frame) end
  local function note(style, text)
    for i, line in ipairs(look.wrap(text, frame.width - 2)) do
      if i <= frame.height then look.pieces(frame, 2, i, frame.width - 1, { { style, line } }) end
    end
  end
  if self.model == nil then
    if self.load_problem then return note(look.red, self.load_problem) end
    return note(look.dim, "Reading…")
  end
  local wait = view.describe_wait and view.describe_wait(self)
  if wait then return note(look.dim, wait) end
  local groups, shown = arrange(self)
  list.settle(self, groups)
  view.draw(self, frame, y, groups, shown)
  if self.state.selected == nil then
    if #self.model.items == 0 then
      return note(look.dim, "No Worktree and no Issue yet: name a git repo in the config, or run "
        .. "moira inside it")
    end
    local is_filtered = self.state.query ~= "" or find_account(self)
    note(look.dim, is_filtered and "Nothing matches" or "Nothing goes on")
  end
end

rex.block_type{
  name = "dev.moira.dashboard",
  title = "moira",
  description = "Every Worktree and Issue by what needs you: an inbox, a board and a rail. "
    .. "And every Worktree by whether it is safe to remove.",
  -- The view it starts in: `inbox`, `board`, `rail` or `cleanup`.
  options = { view = "string?" },
  create = function(self)
    -- Rex keeps the state when it starts the block again.
    self.state.view = self.state.view or self.options.view
    self.state.query = self.state.query or ""
    self.ticks, self.jobs, self.windows, self.logs = 0, {}, {}, {}
    self.tops, self.hits = {}, {}
    -- The IDs of the Worktrees selected for cleanup.
    self.marked = {}
    -- `is_updating` until the first listing is there.
    self.fetches, self.is_updating = 0, true
    self:after(0, begin)
    self:every(TICK, tick)
    self:every(AGENTS, look_at_agents)
    self:every(LIST, function(block) load(block) end)
  end,
  methods = METHODS,
  key = on_key,
  on = {
    mouse = on_mouse,
    paste = function(self, event)
      if self.model == nil or self.cleanup then return end
      if self.field == nil then filter(self, self.state.query) end
      self.field:insert((event.text:gsub("%s+", " ")))
      self.state.query = self.field.text
    end,
  },
  draw = function(self, frame)
    self.hits, self.shown_path = {}, nil
    local view = find_view(self)
    local bottom = bars.describe_bottom(self, self.cleanup and cleanup.hints(self), frame.width)
    local top, rest = frame:cut_top(1)
    local body, last = rest:cut_bottom(math.min(#bottom, math.max(0, rest.height - 1)))
    local account = self.model and find_account(self)
    bars.draw_top(self, top, account, self.model and shows_current_cycle(self))
    draw_body(self, view, body, 2)
    for y, line in ipairs(bottom) do
      if y <= last.height then look.pieces(last, 2, y, last.width, line) end
    end
    -- Rex knows the keys as the user changed them.
    if self.message == nil and not self.cleanup and last.height == #bottom then
      local _, line = last:cut_bottom(1)
      local _, indented = line:cut_left(1)
      indented:hints()
    end
  end,
}
