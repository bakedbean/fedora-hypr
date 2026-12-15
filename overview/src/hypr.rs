//! What Hyprland knows about monitors, workspaces and windows (`hyprctl -j`),
//! and the two things the overview asks of it: focus a window, close a window.
//!
//! Parsing is separate from running hyprctl so it can be tested on fixtures
//! (`--dump-layout` and the unit tests).

use serde_json::Value;
use std::process::Command;

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub name: String,
    /// position in Hyprland's global layout, logical px
    pub x: i32,
    pub y: i32,
    /// logical size (physical / scale, rotated by the transform)
    pub w: i32,
    pub h: i32,
    pub scale: f64,
    pub focused: bool,
    /// workspace names shown now: the active one, and an open special workspace
    pub active_ws: String,
    pub special_ws: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Workspace {
    /// `hyprctl` gives a special workspace no usable id in 0.57; key on the name
    pub name: String,
    pub id: Option<i64>,
    pub special: bool,
    pub monitor: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub addr: u64,
    /// the ext_foreign_toplevel identifier (Hyprland's `stableId`)
    pub stable_id: String,
    pub class: String,
    pub title: String,
    pub workspace: String,
    pub monitor: String,
    /// global layout position and size, logical px
    pub at: (i32, i32),
    pub size: (i32, i32),
    /// 0 = the focused window
    pub focus_history: i64,
    /// an inactive tab of a group (still a window; shown like any other)
    pub hidden: bool,
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub monitors: Vec<Monitor>,
    pub workspaces: Vec<Workspace>,
    pub windows: Vec<Window>,
}

pub fn parse_addr(s: &str) -> Option<u64> {
    u64::from_str_radix(s.trim_start_matches("0x"), 16).ok()
}

fn i(v: &Value) -> i32 {
    v.as_i64().unwrap_or(0) as i32
}

pub fn parse_monitors(v: &Value) -> Vec<Monitor> {
    let Some(a) = v.as_array() else { return vec![] };
    a.iter()
        .filter(|m| !m["disabled"].as_bool().unwrap_or(false))
        .filter_map(|m| {
            let scale = m["scale"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0);
            let (pw, ph) = (i(&m["width"]), i(&m["height"]));
            // transforms 1, 3, 5, 7 rotate by 90 degrees
            let (pw, ph) = if i(&m["transform"]) % 2 == 1 {
                (ph, pw)
            } else {
                (pw, ph)
            };
            let special = m["specialWorkspace"]["name"].as_str().unwrap_or("");
            Some(Monitor {
                name: m["name"].as_str()?.to_string(),
                x: i(&m["x"]),
                y: i(&m["y"]),
                w: (pw as f64 / scale).round() as i32,
                h: (ph as f64 / scale).round() as i32,
                scale,
                focused: m["focused"].as_bool().unwrap_or(false),
                active_ws: m["activeWorkspace"]["name"].as_str().unwrap_or("").into(),
                special_ws: (!special.is_empty()).then(|| special.to_string()),
            })
        })
        .collect()
}

pub fn parse_workspaces(v: &Value) -> Vec<Workspace> {
    let Some(a) = v.as_array() else { return vec![] };
    a.iter()
        .filter_map(|w| {
            let name = w["name"].as_str()?.to_string();
            Some(Workspace {
                special: name.starts_with("special:") || w["type"].as_str() == Some("special"),
                id: w["id"].as_i64(),
                monitor: w["monitor"].as_str().unwrap_or("").into(),
                name,
            })
        })
        .collect()
}

/// Windows that can be shown: mapped, on a workspace. `monitors` resolves the
/// client's numeric monitor id when its workspace is unknown.
pub fn parse_clients(v: &Value, workspaces: &[Workspace], monitors_json: &Value) -> Vec<Window> {
    let Some(a) = v.as_array() else { return vec![] };
    let mon_by_id = |id: i64| -> Option<String> {
        monitors_json
            .as_array()?
            .iter()
            .find(|m| m["id"].as_i64() == Some(id))
            .and_then(|m| m["name"].as_str())
            .map(String::from)
    };
    a.iter()
        .filter(|c| c["mapped"].as_bool().unwrap_or(true))
        .filter_map(|c| {
            let workspace = c["workspace"]["name"].as_str()?.to_string();
            if workspace.is_empty() {
                return None;
            }
            let monitor = workspaces
                .iter()
                .find(|w| w.name == workspace)
                .map(|w| w.monitor.clone())
                .filter(|m| !m.is_empty())
                .or_else(|| mon_by_id(c["monitor"].as_i64()?))?;
            Some(Window {
                addr: parse_addr(c["address"].as_str()?)?,
                stable_id: c["stableId"].as_str().unwrap_or("").into(),
                class: c["class"].as_str().unwrap_or("").into(),
                title: c["title"].as_str().unwrap_or("").into(),
                workspace,
                monitor,
                at: (i(&c["at"][0]), i(&c["at"][1])),
                size: (i(&c["size"][0]).max(1), i(&c["size"][1]).max(1)),
                focus_history: c["focusHistoryID"].as_i64().unwrap_or(i64::MAX),
                hidden: c["hidden"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

impl State {
    pub fn parse(monitors: &Value, workspaces: &Value, clients: &Value) -> State {
        let ws = parse_workspaces(workspaces);
        State {
            monitors: parse_monitors(monitors),
            windows: parse_clients(clients, &ws, monitors),
            workspaces: ws,
        }
    }

    /// Ask Hyprland. The three queries run in parallel: they sit on the path
    /// between the gesture and the first frame.
    pub fn query() -> Result<State, String> {
        let spawn = |what: &'static str| std::thread::spawn(move || hyprctl_json(what));
        let (m, w, c) = (spawn("monitors"), spawn("workspaces"), spawn("clients"));
        let join = |h: std::thread::JoinHandle<Result<Value, String>>| {
            h.join().map_err(|_| "hyprctl thread panicked".to_string())?
        };
        let (m, w, c) = (join(m)?, join(w)?, join(c)?);
        Ok(State::parse(&m, &w, &c))
    }

    /// Keep only what the focused monitor shows (`--workspace`): its active
    /// workspace and, when one is open over it, its special workspace. Every
    /// other monitor goes too, so it gets no overlay.
    ///
    /// No monitor focused: the first stands in and is marked focused, so its
    /// overlay takes the keyboard. No monitor at all: nothing is left, which
    /// the caller treats as an empty workspace. A workspace (and so its
    /// windows) must also be on that monitor: the three hyprctl queries run in
    /// parallel, and one that moved monitors between them would otherwise be
    /// kept with no section to show it in.
    pub fn retain_current_workspace(&mut self) {
        let Some(mut m) = self
            .monitors
            .iter()
            .find(|m| m.focused)
            .or(self.monitors.first())
            .cloned()
        else {
            *self = State::default();
            return;
        };
        m.focused = true;
        let shown = |ws: &str, mon: &str| mon == m.name && (ws == m.active_ws || Some(ws) == m.special_ws.as_deref());
        self.workspaces.retain(|w| shown(&w.name, &w.monitor));
        self.windows.retain(|w| shown(&w.workspace, &w.monitor));
        self.monitors = vec![m];
    }

    pub fn workspace(&self, name: &str) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| w.name == name)
    }
}

fn hyprctl_json(what: &str) -> Result<Value, String> {
    let out = Command::new("hyprctl")
        .args(["-j", what])
        .output()
        .map_err(|e| format!("hyprctl: {e}"))?;
    if !out.status.success() {
        return Err(format!("hyprctl -j {what} failed"));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("hyprctl -j {what}: {e}"))
}

/// Run a dispatcher, Lua form first and the legacy one as fallback (a session
/// on an older image after `bootc rollback`). Both name the window by address,
/// which is a hex number we parsed ourselves: nothing user-controlled reaches Lua.
fn dispatch(lua: String, legacy: [String; 2]) {
    let ok = Command::new("hyprctl")
        .args(["dispatch", &lua])
        .output()
        .map(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).contains("rror"))
        .unwrap_or(false);
    if !ok {
        let _ = Command::new("hyprctl").arg("dispatch").args(legacy).output();
    }
}

pub fn focus_window(addr: u64) {
    dispatch(
        format!("hl.dsp.focus({{ window = \"address:{addr:#x}\" }})"),
        ["focuswindow".into(), format!("address:{addr:#x}")],
    );
}

pub fn close_window(addr: u64) {
    dispatch(
        format!("hl.dsp.window.close({{ window = \"address:{addr:#x}\" }})"),
        ["closewindow".into(), format!("address:{addr:#x}")],
    );
}

/// A label for a workspace section: its name, without the `special:` prefix.
pub fn workspace_label(w: &Workspace) -> String {
    match w.name.strip_prefix("special:") {
        Some(rest) if !rest.is_empty() => format!("{rest} (special)"),
        Some(_) => "special".into(),
        None => w.name.clone(),
    }
}

/// Order of workspace sections: numbered ones by id, then named, then special.
pub fn workspace_order(w: &Workspace) -> (u8, i64, String) {
    match (w.special, w.id) {
        (true, _) => (2, 0, w.name.clone()),
        (false, Some(id)) if id > 0 => (0, id, String::new()),
        _ => (1, 0, w.name.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> State {
        let m = serde_json::from_str(include_str!("../tests/fixtures/monitors.json")).unwrap();
        let w = serde_json::from_str(include_str!("../tests/fixtures/workspaces.json")).unwrap();
        let c = serde_json::from_str(include_str!("../tests/fixtures/clients.json")).unwrap();
        State::parse(&m, &w, &c)
    }

    #[test]
    fn monitors_are_logical_and_rotated() {
        let s = fixture();
        let e = &s.monitors[0];
        assert_eq!((e.name.as_str(), e.w, e.h), ("eDP-1", 1600, 1000));
        assert_eq!(e.active_ws, "3");
        assert_eq!(e.special_ws, None);
        // DP-2 is 3840x2160 at scale 1.5 rotated by transform 1
        let d = &s.monitors[1];
        assert_eq!((d.w, d.h), (1440, 2560));
        assert_eq!(d.special_ws.as_deref(), Some("special:scratch"));
    }

    #[test]
    fn unmapped_clients_are_skipped_and_specials_keyed_by_name() {
        let s = fixture();
        assert!(s.windows.iter().all(|w| w.addr != 0xdead));
        let sp = s.windows.iter().find(|w| w.class == "scratch-term").unwrap();
        assert_eq!(sp.workspace, "special:scratch");
        assert_eq!(sp.monitor, "DP-2");
        assert!(s.workspace("special:scratch").unwrap().special);
        assert_eq!(s.workspace("special:scratch").unwrap().id, None);
    }

    #[test]
    fn current_workspace_only() {
        let addrs = |s: &State| -> Vec<u64> { s.windows.iter().map(|w| w.addr).collect() };
        // eDP-1 is focused and shows workspace 3
        let mut s = fixture();
        s.retain_current_workspace();
        assert_eq!(s.monitors.len(), 1);
        assert_eq!(s.monitors[0].name, "eDP-1");
        assert_eq!(addrs(&s), [0xa2, 0xa3]);
        // DP-2 shows 10 with the scratch special workspace open over it: both
        let mut s = fixture();
        for m in s.monitors.iter_mut() {
            m.focused = m.name == "DP-2";
        }
        s.retain_current_workspace();
        assert_eq!(s.monitors[0].name, "DP-2");
        assert_eq!(addrs(&s), [0xa4, 0xa6]);
        let mut ws: Vec<_> = s.workspaces.iter().map(|w| w.name.as_str()).collect();
        ws.sort();
        assert_eq!(ws, ["10", "special:scratch"]);
    }

    #[test]
    fn current_workspace_without_a_focused_monitor() {
        // the first monitor stands in, and takes the keyboard
        let mut s = fixture();
        for m in s.monitors.iter_mut() {
            m.focused = false;
        }
        s.retain_current_workspace();
        assert_eq!((s.monitors[0].name.as_str(), s.monitors[0].focused), ("eDP-1", true));
        assert_eq!(s.windows.len(), 2);
        // no monitor at all: nothing to show
        let mut s = fixture();
        s.monitors.clear();
        s.retain_current_workspace();
        assert!(s.windows.is_empty() && s.monitors.is_empty());
    }

    #[test]
    fn current_workspace_that_moved_monitors_mid_query() {
        // monitors still says eDP-1 shows 3; workspaces (and so the clients)
        // already put 3 on DP-2: no section could show it, so nothing is kept
        let mut s = fixture();
        for w in s.workspaces.iter_mut().filter(|w| w.name == "3") {
            w.monitor = "DP-2".into();
        }
        for c in s.windows.iter_mut().filter(|c| c.workspace == "3") {
            c.monitor = "DP-2".into();
        }
        s.retain_current_workspace();
        assert!(s.windows.is_empty());
    }

    #[test]
    fn labels_and_order() {
        let s = fixture();
        let mut ws: Vec<_> = s.workspaces.iter().collect();
        ws.sort_by_key(|w| workspace_order(w));
        let labels: Vec<_> = ws.iter().map(|w| workspace_label(w)).collect();
        assert_eq!(labels, ["1", "3", "10", "mail", "scratch (special)"]);
    }
}
