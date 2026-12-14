-- Evaluate ~/.config/hypr/hyprland.lua (HOME and FH_PATH from the environment)
-- against a stub `hl` and print every keybinding it registers, one per line:
--   MODS<TAB>KEY<TAB>DESCRIPTION<TAB>KIND<TAB>ARG
-- MODS is the sorted, upper-cased modifier list; KIND is "exec" with the shell
-- command as ARG, or the hl.dsp path of any other dispatcher ("function" for a
-- Lua function). Used by tests/binds_test.sh.
-- With FH_DUMP_GESTURES=1 it prints the touchpad gestures instead:
--   FINGERS<TAB>DIRECTION<TAB>ACTION
-- where ACTION is a built-in action's name, or "exec:<cmd>" for each command
-- a function action runs through hl.exec_cmd (the function is called once).
local function proxy(path)
  return setmetatable({ path = path }, {
    __index = function(self, key)
      return proxy(self.path .. "." .. key)
    end,
    __call = function(self, first)
      if self.path == "hl.dsp.exec_cmd" then
        return { kind = "exec", arg = first }
      end
      return { kind = self.path, arg = "" }
    end,
  })
end

local noop
noop = setmetatable({}, {
  __index = function()
    return noop
  end,
  __call = function()
    return noop
  end,
})

local function emit(keys, dispatcher, opts)
  local mods, key = {}, nil
  for part in tostring(keys):gmatch("[^+]+") do
    part = part:gsub("^%s+", ""):gsub("%s+$", "")
    local upper = part:upper()
    if upper == "SUPER" or upper == "SHIFT" or upper == "CTRL" or upper == "ALT" then
      table.insert(mods, upper)
    else
      key = part
    end
  end
  table.sort(mods)
  local kind, arg = "function", ""
  if type(dispatcher) == "table" then
    kind, arg = dispatcher.kind, dispatcher.arg or ""
  end
  print(table.concat({ table.concat(mods, " "), (key or ""):upper(), (opts and opts.description) or "", kind, arg }, "\t"))
  return noop
end

local dump_gestures = os.getenv("FH_DUMP_GESTURES") == "1"
local executed

local function gesture(spec)
  if not dump_gestures then
    return
  end
  local action = tostring(spec.action)
  if type(spec.action) == "function" then
    executed = {}
    spec.action()
    action = "exec:" .. table.concat(executed, ";")
    executed = nil
  end
  print(table.concat({ tostring(spec.fingers), tostring(spec.direction), action }, "\t"))
end

local function exec_cmd(cmd)
  if executed then
    table.insert(executed, cmd)
  end
end

hl = setmetatable({
  dsp = proxy("hl.dsp"),
  bind = dump_gestures and function()
    return noop
  end or emit,
  gesture = gesture,
  exec_cmd = exec_cmd,
  get_config = function() end,
}, {
  __index = function()
    return noop
  end,
})

dofile(os.getenv("HOME") .. "/.config/hypr/hyprland.lua")
