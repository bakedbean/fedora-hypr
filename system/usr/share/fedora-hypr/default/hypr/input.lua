-- https://wiki.hypr.land/Configuring/Basics/Variables/#input
-- Adapted from third-party MIT-licensed code; see LICENSE-THIRD-PARTY in the source repo

hl.config({
  input = {
    kb_layout = "us",
    kb_variant = "",
    kb_model = "",
    kb_options = "compose:caps",
    kb_rules = "",

    follow_mouse = 1,

    -- -1.0 - 1.0, 0 means no modification.
    sensitivity = 0,

    touchpad = {
      natural_scroll = false,
    },
  },

  misc = {
    key_press_enables_dpms = true, -- key press will trigger wake
    mouse_move_enables_dpms = true, -- mouse move will trigger wake
  },
})

-- Three-finger swipe up: every window on every workspace with live previews, like
-- Mission Control. Swipe down: the same, for the current workspace's windows only.
-- Either swipe closes whichever is open. Picking one jumps to its workspace.
-- (The horizontal workspace swipe is in the user's ~/.config/hypr/input.lua.)
hl.gesture({
  fingers = 3,
  direction = "up",
  action = function()
    hl.exec_cmd("fh-window-overview")
  end,
})
hl.gesture({
  fingers = 3,
  direction = "down",
  action = function()
    hl.exec_cmd("fh-window-overview --workspace")
  end,
})
