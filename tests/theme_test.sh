#!/usr/bin/env bash
# Exercises the theme engine in a throwaway HOME inside the image. No compositor needed:
# every fh-restart-* is guarded by pgrep and becomes a no-op.
set -euo pipefail
export HOME; HOME=$(mktemp -d)
export FH_PATH=/usr/share/fedora-hypr

fh-theme-set tokyo-night
cur="$HOME/.config/fedora-hypr/current"
test "$(cat "$cur/theme.name")" = tokyo-night
grep -q 'rgb(7aa2f7)' "$cur/theme/hyprland.lua"           # {{ accent_strip }}
grep -q 'background-color=#1a1b26' "$cur/theme/mako.ini"    # {{ background }}
grep -q '@define-color foreground #a9b1d6' "$cur/theme/waybar.css"
grep -q 'background = "#1a1b26"' "$cur/theme/alacritty.toml"
test -L "$cur/background" && test -f "$(readlink "$cur/background")"
test "$(fh-theme-current)" = tokyo-night
fh-theme-list | grep -qx tokyo-night
fh-theme-list | grep -qx rose-pine

# the HYPEDORA wallpaper ships with the default theme, decodes, and can be cycled to
test "$(magick identify -format '%m %w %h' "$cur/theme/backgrounds/6-hypedora.png")" = "PNG 5120 3200"
for _ in "$cur"/theme/backgrounds/*; do
  [[ $(readlink "$cur/background") == */6-hypedora.png ]] && break
  fh-theme-bg-next
done
[[ $(readlink "$cur/background") == */6-hypedora.png ]]

# switching themes swaps atomically and cycles backgrounds within a theme
fh-theme-set gruvbox
test "$(fh-theme-current)" = gruvbox
first=$(readlink "$cur/background"); fh-theme-bg-next; second=$(readlink "$cur/background")
test "$first" != "$second" || test "$(ls "$cur/theme/backgrounds" | wc -l)" -le 1

# user overlay wins over built-in
mkdir -p "$HOME/.config/fedora-hypr/themes/tokyo-night"
echo 'accent = "#ff0000"' > "$HOME/.config/fedora-hypr/themes/tokyo-night/colors.toml"
fh-theme-set tokyo-night
grep -q 'rgb(ff0000)' "$cur/theme/hyprland.lua"

# unknown theme is an error
! fh-theme-set does-not-exist 2>/dev/null

# path traversal / invalid names are rejected
! fh-theme-set '../../etc' 2>/dev/null
! fh-theme-set 'a/b' 2>/dev/null

# sed metacharacters in a colors.toml value don't corrupt the rendered output
mkdir -p "$HOME/.config/fedora-hypr/themes/tokyo-night"
cat > "$HOME/.config/fedora-hypr/themes/tokyo-night/colors.toml" <<'EOF'
accent = "#ff0000"
cursor = "a&b|c"
EOF
mkdir -p "$HOME/.config/fedora-hypr/themed"
echo 'X{{ accent }}Y' > "$HOME/.config/fedora-hypr/themed/probe.txt.tpl"
fh-theme-set tokyo-night
grep -qx 'X#ff0000Y' "$cur/theme/probe.txt"
rm -rf "$HOME/.config/fedora-hypr/themes/tokyo-night" "$HOME/.config/fedora-hypr/themed"

# A backslash in a value can't break out of a Lua string literal in *.lua templates
# (a trailing one would otherwise escape the closing quote); other templates get it verbatim.
mkdir -p "$HOME/.config/fedora-hypr/themes/tokyo-night" "$HOME/.config/fedora-hypr/themed"
printf '%s\n' 'accent = "#ff0000"' 'cursor = "x\"' > "$HOME/.config/fedora-hypr/themes/tokyo-night/colors.toml"
echo 'return "{{ cursor }}", "{{ cursor_strip }}"' > "$HOME/.config/fedora-hypr/themed/probe.lua.tpl"
echo '{{ cursor }}' > "$HOME/.config/fedora-hypr/themed/probe.txt.tpl"
fh-theme-set tokyo-night
test "$(lua -e "print((dofile('$cur/theme/probe.lua')))")" = 'x\'
grep -qxF 'x\' "$cur/theme/probe.txt"
rm -rf "$HOME/.config/fedora-hypr/themes/tokyo-night" "$HOME/.config/fedora-hypr/themed"

# A user theme made for the old .conf config ships hyprland.conf: it is converted to
# hyprland.lua (variables inlined, gradient as a table), not replaced by the template.
mkdir -p "$HOME/.config/fedora-hypr/themes/tokyo-night"
printf '%s\n' '$rose = 0xffebbcba' '$pine = 0xff31748f' 'general {' '    col.active_border = $rose $pine 90deg' '}' \
  'windowrulev2 = bordercolor $rose,fullscreen:1' \
  > "$HOME/.config/fedora-hypr/themes/tokyo-night/hyprland.conf"
fh-theme-set tokyo-night
grep -qF 'active_border = { colors = { "0xffebbcba", "0xff31748f" }, angle = 90 }' "$cur/theme/hyprland.lua"
grep -qF 'hl.window_rule({ match = { fullscreen = true }, border_color = "0xffebbcba" })' "$cur/theme/hyprland.lua"
! grep -q 'accent' "$cur/theme/hyprland.lua"
rm -rf "$HOME/.config/fedora-hypr/themes/tokyo-night"

echo "theme_test: OK"
