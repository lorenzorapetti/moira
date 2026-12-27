-- What the stand-ins for Rex share: programs and JSON.
local json = require("dkjson")

local M = {}

-- Stops the run past any pcall of the plugin.
function M.broken(message)
  io.stderr:write("stand-in: " .. message .. "\n")
  os.exit(1)
end

local function quote(text)
  return "'" .. text:gsub("'", "'\\''") .. "'"
end

function M.read(path)
  local file = assert(io.open(path))
  local text = file:read("*a")
  file:close()
  return text
end

local function take(path)
  local text = M.read(path)
  os.remove(path)
  return text
end

-- `rex.exec`, which runs the real program.
function M.exec(argv, opts)
  opts = opts or {}
  local words = {}
  for i, word in ipairs(argv) do
    if type(word) ~= "string" then M.broken("rex.exec: argument " .. i .. " isn't a string") end
    words[i] = quote(word)
  end
  if os.execute("command -v " .. words[1] .. " >/dev/null") ~= 0 then
    return nil, argv[1] .. ": executable file not found in PATH"
  end
  local out, err = os.tmpname(), os.tmpname()
  local command = table.concat(words, " ") .. " >" .. out .. " 2>" .. err .. " </dev/null"
  if opts.cwd then command = "cd " .. quote(opts.cwd) .. " && " .. command end
  local pipe = io.popen("(" .. command .. "); echo $?")
  local code = tonumber(pipe:read("*a"))
  pipe:close()
  return { code = code, ok = code == 0, stdout = take(out), stderr = take(err) }
end

-- Every name in a value, in order.
local function sort_names(value)
  local names, seen = {}, {}
  local function collect(part)
    if type(part) ~= "table" then return end
    for name, inner in pairs(part) do
      if type(name) == "string" and not seen[name] then
        seen[name] = true
        names[#names + 1] = name
      end
      collect(inner)
    end
  end
  collect(value)
  table.sort(names)
  return names
end

M.json = {
  -- With the names in order, as in Rex.
  encode = function(value) return json.encode(value, { keyorder = sort_names(value) }) end,
  decode = function(text)
    local value, _, err = json.decode(text)
    if err then return nil, err end
    return value
  end,
}

return M
