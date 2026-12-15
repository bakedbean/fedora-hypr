-- The background picker's entries (fh-workspace-bg menu): it writes them, with their thumbnails,
-- to a file and opens `walker -m menus:fhbackgrounds -t fh-backgrounds`.
Name = "fhbackgrounds"
NamePretty = "Backgrounds"
HideFromProviderlist = true
FixedOrder = true

function GetEntries()
  local file = io.open((os.getenv("XDG_RUNTIME_DIR") or "/tmp") .. "/fedora-hypr-backgrounds.json")
  if not file then
    return {}
  end
  local entries = jsonDecode(file:read("*a"))
  file:close()
  return type(entries) == "table" and entries or {}
end
