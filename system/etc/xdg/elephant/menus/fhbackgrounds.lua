-- The background picker's entries (fh-workspace-bg menu): it writes them, with their thumbnails,
-- to a file and opens `walker -m menus:fhbackgrounds -t fh-backgrounds`.
Name = "fhbackgrounds"
NamePretty = "Backgrounds"
HideFromProviderlist = true
FixedOrder = true
-- Elephant substitutes %VALUE%, %CLIPBOARD%… in a command without quoting, so nothing variable goes
-- in here; a command without %VALUE% gets the entry's Value on stdin.
Actions = { activate = "fh-workspace-bg pick" }

function GetEntries()
  local runtime = os.getenv("XDG_RUNTIME_DIR")
  local display = os.getenv("WAYLAND_DISPLAY")
  if not runtime or not display then
    return {}
  end
  local file = io.open(runtime .. "/fedora-hypr-backgrounds-" .. display:gsub("/", "_") .. ".json")
  if not file then
    return {}
  end
  local entries = {}
  local decoded = jsonDecode(file:read("*a"))
  file:close()
  for _, e in ipairs(type(decoded) == "table" and decoded or {}) do
    table.insert(entries, { Text = e.Text, Icon = e.Icon, Value = e.Value })
  end
  return entries
end
