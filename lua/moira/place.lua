-- Where the dashboard opens: in a tab, a popup or a split.
local binary = require("moira.binary")
local tabs = require("moira.tabs")

local M = {}

local FLAVOR = "dev.moira.dashboard"
local TERMINAL = "com.superlogical.terminal"
local VIEWS = { inbox = true, board = true, rail = true }
-- The width of the split in columns, and its share where Rex can't tell the size.
local COLUMNS, SHARE = 40, 0.22

local function find_node(node, block_id)
  if node.split == nil then return node.block_id == block_id and node or nil end
  return find_node(node.split.before, block_id) or find_node(node.split.after, block_id)
end

-- The share of the window that the split takes. A terminal says how many columns its own
-- share is.
local function find_share(session_id, layer)
  for _, block in ipairs(layer.blocks or {}) do
    if block.creator_name == TERMINAL then
      local size = rex.call("block.method", {
        session_id = session_id, block_id = block.block_id, method = "size", args = {},
      })
      local node = find_node(layer.layout, block.block_id)
      if size and node and (size.columns or 0) > 0 then
        return math.min(0.5, COLUMNS / (size.columns / node.rect[3]))
      end
    end
  end
  return SHARE
end

-- The dashboard in the layers of a window for which `is_right` is true, or nil.
local function find_dashboard(window, is_right)
  for _, layer in ipairs(window.layers or {}) do
    for _, block in ipairs(is_right(layer) and layer.blocks or {}) do
      if block.flavor == FLAVOR then return block.block_id end
    end
  end
end

local function is_tiled(layer) return layer.kind == "tiled" end
local function is_floating(layer) return layer.kind ~= "tiled" end
local function is_alone(layer) return is_tiled(layer) and #layer.blocks == 1 end
local function is_split(layer) return is_tiled(layer) and #layer.blocks > 1 end

local function find_window(view, block_id)
  for _, window in ipairs(view.windows or {}) do
    for _, layer in ipairs(window.layers or {}) do
      for _, block in ipairs(layer.blocks or {}) do
        if block.block_id == block_id then return window end
      end
    end
  end
end

local function check(result, err)
  if err then binary.fail("can't open the dashboard: " .. tostring(err)) end
  return result
end

local function open_tab(ctx, view, layout)
  for _, window in ipairs(view.windows or {}) do
    if find_dashboard(window, is_alone) then
      local err = tabs.show(ctx, ctx.session_id, window.window_id)
      if err then binary.fail("the app couldn't switch to the dashboard: " .. err) end
      return
    end
  end
  check(rex.session.new_window{ layout = layout })
end

local function open_popup(layout)
  check(rex.session.new_layer{ bounds = { 0.05, 0.05, 0.9, 0.9 }, focus = true, layout = layout })
end

-- At the right of everything in the window.
local function open_split(ctx, window, layout)
  for _, layer in ipairs(window.layers) do
    if is_tiled(layer) then
      local root = layer.layout
      return check(rex.session.new_split{
        anchor_id = root.split and root.split.split_id or root.block_id,
        direction = "horizontal",
        side = "after",
        -- The share of what is there already.
        ratio = 1 - find_share(ctx.session_id, layer),
        focus = true,
        layout = layout,
      })
    end
  end
end

-- Opens the dashboard, or goes to the one that has a tab in this session already. A
-- second time in the same window closes the popup or split.
function M.dashboard(ctx, args)
  local place = args.place or "tab"
  local name = args.view or (place == "split" and "rail" or "inbox")
  if not VIEWS[name] then binary.fail("there is no view " .. name .. ": use inbox, board or rail") end
  if ctx.session_id == nil then binary.fail("the dashboard opens in a session, and none is shown") end
  local layout = rex.layout.block{ flavor = FLAVOR, options = { view = name } }
  local view = check(rex.session.view{})
  if place == "tab" then return open_tab(ctx, view, layout) end
  if place ~= "popup" and place ~= "split" then
    binary.fail("the dashboard has no place " .. place .. ": use tab, popup or split")
  end
  local window = ctx.block_id and find_window(view, ctx.block_id)
  if window == nil then binary.fail("a " .. place .. " opens next to a pane, and none is focused") end
  local existing = find_dashboard(window, place == "popup" and is_floating or is_split)
  if existing then
    check(rex.call("block.close", { session_id = ctx.session_id, block_id = existing }))
  elseif place == "popup" then
    open_popup(layout)
  else
    open_split(ctx, window, layout)
  end
end

return M
