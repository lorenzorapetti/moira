-- Programs that run while the block goes on. Rex calls a block for one thing at a time,
-- so whatever it waits for itself freezes its keys. `moira background` runs the program
-- instead, and leaves its answer in a file.
local binary = require("moira.binary")

local M = {}

-- After how long no answer comes any more, in seconds: `moira background` gives a program
-- 10 minutes.
local LOST = 11 * 60

-- What an action or a program said on stderr, without the names of who said it.
function M.clean(stderr)
  local said = stderr:match("^%s*(.-)%s*$"):gsub("^Error: ", ""):gsub("^moira: ", "")
  return said ~= "" and said or "it failed without saying why"
end

-- Runs a program. Calls `done(self, run)` once it ended, with its `code`, `stdout` and
-- `stderr`. Without a `code` it didn't run to its end, and `stderr` says why. With
-- `is_unlimited` in the `options`, it can take as long as it needs.
function M.run(self, argv, done, options)
  local is_unlimited = options and options.is_unlimited
  local args = { "background" }
  if is_unlimited then args[#args + 1] = "--no-timeout" end
  args[#args + 1] = "--"
  for _, arg in ipairs(argv) do args[#args + 1] = arg end
  local run, reason = rex.exec(binary.argv(args), { cwd = "/", timeout = 10 })
  local started, err
  if run then
    started, err = binary.read(run, "background")
  else
    err = { message = "can't run " .. binary.bin .. ": " .. tostring(reason) }
  end
  if err then return done(self, { stdout = "", stderr = err.message }) end
  self.jobs[#self.jobs + 1] = {
    answer = started.answer,
    done = done,
    gives_up_at = is_unlimited and math.huge or rex.time.monotonic() + LOST,
  }
end

-- Runs this command line of the moira command `name`. `done` gets what `binary.read`
-- returns.
local function run_moira(self, name, argv, done, options)
  M.run(self, argv, function(block, run)
    if run.code == nil then return done(block, nil, { message = run.stderr }) end
    done(block, binary.read(run, name))
  end, options)
end

-- The same for a command of moira.
function M.moira(self, args, done) run_moira(self, args[1], binary.argv(args), done) end

-- The same for a command that has to know which pane it runs for: the block's own.
function M.moira_in_pane(self, args, done, options)
  local argv = { "env", "REX_BLOCK=" .. self.id }
  for _, arg in ipairs(binary.argv(args)) do argv[#argv + 1] = arg end
  run_moira(self, args[1], argv, done, options)
end

-- Runs a command of moira while the block waits, for one that answers at once. Returns
-- its answer, or nil if it has none.
function M.ask(args)
  local run = rex.exec(binary.argv(args), { cwd = "/", timeout = 2 })
  if run == nil then return nil end
  return (binary.read(run, args[1]))
end

-- Takes the answers that are there by now, and gives up on those that are lost.
function M.poll(self)
  local waiting, ended = {}, {}
  for _, job in ipairs(self.jobs) do
    local text = rex.fs.exists(job.answer) and rex.fs.read(job.answer)
    if text then
      rex.fs.remove(job.answer)
      ended[#ended + 1] = { done = job.done, run = rex.json.decode(text) }
    elseif rex.time.monotonic() > job.gives_up_at then
      local run = { stdout = "", stderr = "a program in the background left no answer" }
      ended[#ended + 1] = { done = job.done, run = run }
    else
      waiting[#waiting + 1] = job
    end
  end
  self.jobs = waiting
  for _, job in ipairs(ended) do job.done(self, job.run) end
end

return M
