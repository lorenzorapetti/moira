-- How the dashboard looks: its styles, and the glyphs that say how an Agent and a PR are.
local M = {}

local style = rex.tui.style
M.plain, M.bold = style{}, style{ bold = true }
M.dim = style{ fg = { light = "#707078", dark = "#8a8a96" } }
M.red, M.green = style{ fg = "red" }, style{ fg = "green" }
M.yellow, M.cyan = style{ fg = "yellow" }, style{ fg = "cyan" }
M.blue, M.magenta = style{ fg = "blue" }, style{ fg = "magenta" }
-- Of whole lines, over what is in them.
M.title_line = style{ bg = { light = "#e4e4ea", dark = "#1c1c24" } }
M.selected_line = style{ bg = { light = "#d4dcf4", dark = "#2c3248" } }

local AGENT = "◆"
local SPINNER = { "⠋", "⠙", "⠸", "⠴", "⠦", "⠇" }
-- From the Nerd Fonts.
local OPEN, DRAFT, MERGED, CLOSED = "", "", "", ""
local PASSED, FAILED, RUNNING = "", "", "◌"
local APPROVED, CHANGES, CONFLICT = "", "", ""

-- What a Worktree selected for cleanup has.
M.MARK = "✓"

-- The width of the three glyphs of a PR. Each has a space after it, as some fonts draw
-- them wider than a cell.
M.PR_WIDTH = 6

-- The text, or as much of it as fits and an ellipsis.
function M.fit(text, width)
  if width <= 0 then return "" end
  if rex.text.width(text) <= width then return text end
  return rex.text.truncate(text, width - 1) .. "…"
end

function M.wrap(text, width) return rex.text.wrap(text, math.max(1, width)) end

-- The bar at the left of what is selected.
function M.selection_bar(frame)
  for y = 1, frame.height do frame:print(1, y, M.blue, "▌") end
end

-- Prints { style, text } pieces from x on, no further than `right`. Returns the next x.
function M.pieces(frame, x, y, right, pieces)
  for _, piece in ipairs(pieces) do
    if x > right then break end
    local text = M.fit(piece[2], right - x + 1)
    frame:print(x, y, piece[1], text)
    x = x + rex.text.width(text)
  end
  return x
end

-- What turns while something goes on.
function M.spinner(self) return { M.cyan, SPINNER[self.ticks % #SPINNER + 1] } end

-- The Agent of an item as { style, glyph }, or nil if none has anything to say.
function M.agent(self, item)
  local state = item.agent and item.agent.state
  if state == "blocked" then return { M.yellow, AGENT } end
  if state == "error" then return { M.red, AGENT } end
  if state == "done" then return { M.green, AGENT } end
  if state == "working" then return M.spinner(self) end
  return nil
end

local CHECKS = {
  failed = { M.red, FAILED },
  cancelled = { M.dim, FAILED },
  pending = { M.yellow, RUNNING },
  passed = { M.green, PASSED },
}
local REVIEWS = {
  changes_requested = { M.yellow, CHANGES },
  approved = { M.green, APPROVED },
}

-- The PR, its checks and its review, each as { style, glyph } or nil. Conflicts take the
-- place of the review, since nobody can merge before they are solved.
local function pr_glyphs(pr)
  if pr == nil then return nil, nil, nil end
  if pr.state == "merged" then return { M.magenta, MERGED }, nil, nil end
  if pr.state == "closed" then return { M.red, CLOSED }, nil, nil end
  local state = pr.draft and { M.dim, DRAFT } or { M.green, OPEN }
  local review = pr.reviews and REVIEWS[pr.reviews]
  if pr.mergeability == "conflict" then review = { M.red, CONFLICT } end
  return state, pr.checks and CHECKS[pr.checks.state], review
end

-- Prints the glyphs of a PR, each in its own place.
function M.pr(frame, x, y, pr)
  local glyphs = { pr_glyphs(pr) }
  for place = 1, 3 do
    local glyph = glyphs[place]
    if glyph then frame:print(x + (place - 1) * 2, y, glyph[1], glyph[2]) end
  end
end

-- The one glyph of a PR that matters most, as { style, glyph }: what stops it, or else how
-- far it is. Nil without a PR.
function M.main_pr_glyph(pr)
  local state, checks, review = pr_glyphs(pr)
  if review and pr.mergeability == "conflict" then return review end
  if checks and pr.checks.state ~= "passed" then return checks end
  return review or state
end

local GLYPHS = {
  { "Agent" },
  { M.yellow, AGENT, "waits for you" },
  { M.green, AGENT, "is done" },
  { M.red, AGENT, "failed" },
  { M.cyan, SPINNER[1], "works" },
  { "Pull request" },
  { M.green, OPEN, "open" },
  { M.dim, DRAFT, "draft" },
  { M.magenta, MERGED, "merged" },
  { M.red, CLOSED, "closed" },
  { "Checks" },
  { M.green, PASSED, "passed" },
  { M.red, FAILED, "failed" },
  { M.dim, FAILED, "cancelled" },
  { M.yellow, RUNNING, "running" },
  { "Review" },
  { M.green, APPROVED, "approved" },
  { M.yellow, CHANGES, "changes requested" },
  { M.red, CONFLICT, "conflicts, solve them first" },
  { "Cleanup" },
  { M.blue, M.MARK, "selected" },
}

local KEYS = {
  { "Keys" },
  { M.bold, "⏎", "go to its Tab, or make it" },
  { M.bold, "s", "Start the Issue" },
  { M.bold, "␣", "select for cleanup, or not" },
  { M.bold, "x", "select all that is finished" },
  { M.bold, "c", "clean up the selected or finished" },
  { M.bold, "o O", "the PR or Issue in the browser" },
  { M.bold, "j k", "move, g and G to the ends" },
  { M.bold, "[ ]", "previous or next group" },
  { M.bold, "h l", "previous or next column" },
  { M.bold, "/", "filter, esc clears it" },
  { M.bold, "a", "next account" },
  { M.bold, "C", "only the current cycle, or all" },
  { M.bold, "⇥", "next view" },
  { M.bold, "r", "fetch everything again" },
  { M.bold, "q", "close" },
}

-- Explains every glyph and key, side by side if there is room.
function M.legend(frame)
  local function print_lines(column, lines)
    for y, line in ipairs(lines) do
      if y > column.height then break end
      if line[3] then
        M.pieces(column, 3, y, column.width, { { line[1], line[2] } })
        M.pieces(column, 7, y, column.width, { { M.dim, line[3] } })
      else
        M.pieces(column, 2, y, column.width, { { M.bold, line[1] } })
      end
    end
  end
  local glyphs, keys
  if frame.width >= 80 then
    glyphs, keys = frame:cut_left(38)
  else
    glyphs, keys = frame:cut_top(math.min(#GLYPHS, frame.height))
  end
  print_lines(glyphs, GLYPHS)
  print_lines(keys, KEYS)
end

return M
