-- The dashboard as a block of Rex: the Inbox, the Board and the Rail. Rex runs it in a
-- process of its own, which `setup` registers with the `bin` as a setting. It changes
-- nothing itself: moira and the action `moira_open` do.
local agents = require("moira.dashboard.agents")
local binary = require("moira.binary")
local items = require("moira.dashboard.items")
local jobs = require("moira.dashboard.jobs")
local judge = require("moira.dashboard.judge")
local list = require("moira.dashboard.list")
local look = require("moira.dashboard.look")

binary.bin = rex.settings.bin or binary.bin

-- In the order `tab` goes through them.
local VIEWS = {
  require("moira.dashboard.inbox"),
  require("moira.dashboard.board"),
  require("moira.dashboard.rail"),
}

-- How often to look, in seconds: for answers, at the agents, and at everything.
local TICK, AGENTS, LIST = 0.25, 2, 30
-- How long a message stays that isn't a problem.
local MESSAGE = 6
-- The most lines that problems and messages take.
local MOST_LINES = 5
-- The commits in the details.
local COMMITS = 5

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
  local shown =
    items.choose(self.model, find_account(self), shows_current_cycle(self), self.state.query)
  return find_view(self).group(shown), shown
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

local function load(self)
  -- Something can have changed since that one began.
  if self.is_loading then
    self.loads_again = true
    return
  end
  self.is_loading = true
  jobs.moira(self, { "list" }, function(block, listed, err)
    block.is_loading = false
    block.load_problem = err and err.message
    if listed then
      block.model = items.read(listed)
      -- The Issue that was selected can have a Worktree now.
      local worktree = block.model.worktree_of[block.state.selected or ""]
      if worktree then block.state.selected = worktree end
      look_at_agents(block)
    end
    if block.loads_again then
      block.loads_again = false
      load(block)
    end
  end)
end

-- What an action or a program said on stderr, without the names of who said it.
local function clean(stderr)
  local said = stderr:match("^%s*(.-)%s*$"):gsub("^Error: ", ""):gsub("^moira: ", "")
  return said ~= "" and said or "it failed without saying why"
end

local function open(self)
  local item = selected(self)
  if item == nil or self.is_opening then return end
  local args, name
  if item.kind == "issue" then
    name = item.issue.key
    args = {
      target = item.issue.key,
      project = item.project_paths[1],
      projects = item.project_paths,
      ask_branch = true,
    }
  else
    name = item.branch
    -- moira would make it again.
    if not rex.fs.exists(item.path) then
      say(self, "the Worktree " .. name .. " isn't there any more", "problem")
      return load(self)
    end
    args = { target = item.branch, as_branch = true, project = item.project_path }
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
    if run.code ~= 0 then return say(block, clean(run.stderr), "problem") end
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
  -- Without JSON, moira says in words what it did.
  local command = { binary.bin, "--protocol", tostring(binary.PROTOCOL), "start" }
  for _, path in ipairs(item.project_paths or { item.project_path }) do
    command[#command + 1] = "--project=" .. path
  end
  command[#command + 1] = "--"
  command[#command + 1] = issue.key
  say(self, "Starting " .. issue.key .. "…", "busy")
  jobs.run(self, command, function(block, run)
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
  -- What failed at a source comes with the next listing.
  jobs.moira(self, { "refresh" }, function(block, _, err)
    say(block, err and err.message, "problem")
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
        say(block, "xdg-open failed: " .. clean(run.stderr), "problem")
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

-- What the keys do once there is something to show.
local KEYS = {
  j = move(1), down = move(1), k = move(-1), up = move(-1),
  g = move(-math.huge), home = move(-math.huge), G = move(math.huge), ["end"] = move(math.huge),
  ["]"] = jump(1), ["["] = jump(-1),
  l = go_sideways(1), right = go_sideways(1), h = go_sideways(-1), left = go_sideways(-1),
  enter = open,
  s = start,
  o = browse("pr", "PR"),
  O = browse("issue", "Issue"),
  a = next_account,
  C = function(self) self.state.current_cycle = not shows_current_cycle(self) end,
  ["/"] = function(self) filter(self, self.state.query) end,
  esc = clear_filter,
}
-- And what they always do.
local ANY_TIME = {
  tab = next_view(1), ["shift+tab"] = next_view(-1), backtab = next_view(-1),
  r = refresh,
  ["?"] = function(self) self.explains = true end,
  q = function(self) self:close() end,
}

local function press(self, key)
  local does = ANY_TIME[key] or self.model and KEYS[key]
  if does then does(self) end
end

local function on_key(self, event)
  if self.message and self.message.how == "problem" then say(self, nil) end
  if self.explains then
    self.explains = false
    if event.key == "?" or event.key == "esc" then return end
  end
  if self.field then
    if event.key == "esc" then return clear_filter(self) end
    if event.key == "enter" then
      self.field = nil
    elseif event.key == "up" or event.key == "down" then
      press(self, event.key)
    elseif self.field:key(event) then
      self.state.query = self.field.text
    end
    return
  end
  press(self, event.key)
end

local function on_mouse(self, event)
  if self.model == nil or self.explains then return end
  if event.kind == "wheel" then return move(event.dy > 0 and 1 or -1)(self) end
  if event.kind ~= "press" then return end
  for _, hit in ipairs(self.hits) do
    if event.x >= hit.x and event.x < hit.x + hit.width
      and event.y >= hit.y and event.y < hit.y + hit.height then
      if self.state.selected == hit.id then return open(self) end
      self.state.selected = hit.id
      return
    end
  end
end

-- Reads the commits of the Worktree in the details, once it stays there for a moment, and
-- again after each listing.
local function read_log(self)
  local path = self.shown_path
  local is_new = path ~= self.path_before
  self.path_before = path
  if path == nil or is_new then return end
  local known = self.logs[path]
  if known and known.model == self.model then return end
  local run, reason = rex.exec({
    "git", "--no-optional-locks", "-C", path, "log", "-" .. COMMITS, "--format=%cr%x09%s",
  }, { timeout = 3 })
  local log = { model = self.model, commits = {} }
  self.logs[path] = log
  if run == nil or run.code ~= 0 then
    log.problem = "can't read the commits: " .. clean(run and run.stderr or tostring(reason))
    return
  end
  for line in run.stdout:gmatch("[^\n]+") do
    local age, subject = line:match("^(.-)\t(.*)$")
    log.commits[#log.commits + 1] = { age = age:gsub(" ago$", ""), subject = subject }
  end
end

local function tick(self)
  self.ticks = self.ticks + 1
  jobs.poll(self)
  read_log(self)
  local message = self.message
  if message and message.how == nil and rex.time.monotonic() - message.at > MESSAGE then
    say(self, nil)
  end
end

local function describe_age(seconds)
  if seconds < 60 then return "just now" end
  if seconds < 3600 then return math.floor(seconds / 60) .. "m ago" end
  if seconds < 86400 then return math.floor(seconds / 3600) .. "h ago" end
  return math.floor(seconds / 86400) .. "d ago"
end

-- What is shown, and how old it is.
local function describe_listing(self)
  local model = self.model
  if model == nil then return {} end
  local parts = {}
  local function add(style, text)
    if #parts > 0 then parts[#parts + 1] = { look.dim, " · " } end
    parts[#parts + 1] = { style, text }
  end
  local account = find_account(self)
  if account then add(look.bold, account) end
  if shows_current_cycle(self) then add(look.dim, "this cycle") end
  if model.failing or self.load_problem then
    add(look.red, "⚠ " .. (self.load_problem and "moira" or model.failing) .. " fails")
  elseif model.age then
    add(look.dim, describe_age(model.age + rex.time.monotonic() - model.read))
  elseif model.has_sources then
    add(look.dim, "never fetched")
  end
  return parts
end

local function draw_top(self, frame)
  local parts, width = describe_listing(self), 1
  for _, part in ipairs(parts) do width = width + rex.text.width(part[2]) end
  local left, right = frame:cut_right(math.min(width, math.max(0, frame.width - 12)))
  look.pieces(right, 1, 1, right.width, parts)
  local prompt, input = left:cut_left(3)
  prompt:print(1, 1, self.field and look.bold or look.dim, " / ")
  if self.field then return input:field(self.field) end
  local query = self.state.query
  look.pieces(input, 1, 1, input.width - 1, {
    { query ~= "" and look.bold or look.dim, query ~= "" and query or "filter" },
  })
end

-- The problems, and then the message or the keys.
local function describe_bottom(self, view, width)
  local lines = {}
  local function add(style, text)
    for line in text:gmatch("[^\n]+") do
      for _, part in ipairs(look.wrap(line, width - 2)) do
        if #lines < MOST_LINES then lines[#lines + 1] = { { style, part } } end
      end
    end
  end
  local message = self.message
  if message then add(message.how == "problem" and look.yellow or look.plain, message.text) end
  if self.model and self.load_problem then add(look.red, "⚠ " .. self.load_problem) end
  if self.rex_problem then add(look.red, "⚠ " .. self.rex_problem) end
  for _, problem in ipairs(self.model and self.model.problems or {}) do
    add(look.red, "⚠ " .. problem)
  end
  if message == nil then
    local hints, used = {}, 0
    for _, hint in ipairs(view.hints) do
      used = used + rex.text.width(hint[1] .. hint[2]) + 3
      if used > width then break end
      hints[#hints + 1] = { look.bold, hint[1] }
      hints[#hints + 1] = { look.dim, " " .. hint[2] .. "  " }
    end
    lines[#lines + 1] = hints
  end
  return lines
end

local function draw_body(self, view, frame, y)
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
  description = "Every Worktree and Issue by what needs you: an inbox, a board and a rail.",
  -- The view it starts in: `inbox`, `board` or `rail`.
  options = { view = "string?" },
  create = function(self)
    -- Rex keeps the state when it starts the block again.
    self.state.view = self.state.view or self.options.view
    self.state.query = self.state.query or ""
    self.ticks, self.jobs, self.windows, self.logs = 0, {}, {}, {}
    self.tops, self.hits = {}, {}
    self:after(0, load)
    self:every(TICK, tick)
    self:every(AGENTS, look_at_agents)
    self:every(LIST, load)
  end,
  key = on_key,
  on = {
    mouse = on_mouse,
    paste = function(self, event)
      if self.model == nil then return end
      if self.field == nil then filter(self, self.state.query) end
      self.field:insert((event.text:gsub("%s+", " ")))
      self.state.query = self.field.text
    end,
  },
  draw = function(self, frame)
    self.hits, self.shown_path = {}, nil
    local view = find_view(self)
    local bottom = describe_bottom(self, view, frame.width)
    local top, rest = frame:cut_top(1)
    local body, last = rest:cut_bottom(math.min(#bottom, math.max(0, rest.height - 1)))
    draw_top(self, top)
    draw_body(self, view, body, 2)
    for y, line in ipairs(bottom) do
      if y <= last.height then look.pieces(last, 2, y, last.width, line) end
    end
  end,
}
