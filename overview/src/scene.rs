//! Hyprland state -> what each monitor shows: its workspaces as sections, in
//! order, each with its windows, laid out by `layout`.

use crate::hypr::{self, State};
use crate::layout::{self, Rect, SectionIn, SectionOut};

#[derive(Clone, Debug)]
pub struct Section {
    pub workspace: String,
    pub label: String,
    /// shown on its monitor right now
    pub active: bool,
    /// indices into `State::windows`, in display order
    pub windows: Vec<usize>,
    pub out: SectionOut,
}

#[derive(Clone, Debug)]
pub struct MonScene {
    /// index into `State::monitors`
    pub monitor: usize,
    pub sections: Vec<Section>,
}

/// Every monitor's sections. `measure` gives a label's width in logical px.
/// `sizes` overrides a monitor's logical size (the layer surface's configure).
pub fn build(
    st: &State,
    sizes: &dyn Fn(usize) -> Option<(f64, f64)>,
    measure: &dyn Fn(&str) -> f64,
    p: &layout::Params,
) -> Vec<MonScene> {
    st.monitors
        .iter()
        .enumerate()
        .map(|(mi, m)| {
            let mut ws: Vec<&hypr::Workspace> = st
                .workspaces
                .iter()
                .filter(|w| w.monitor == m.name)
                .filter(|w| st.windows.iter().any(|c| c.workspace == w.name))
                .collect();
            // windows whose workspace hyprctl did not list still get a section
            let mut extra: Vec<hypr::Workspace> = vec![];
            for c in st.windows.iter().filter(|c| c.monitor == m.name) {
                if st.workspace(&c.workspace).is_none()
                    && !extra.iter().any(|w| w.name == c.workspace)
                {
                    extra.push(hypr::Workspace {
                        name: c.workspace.clone(),
                        id: c.workspace.parse().ok(),
                        special: c.workspace.starts_with("special:"),
                        monitor: m.name.clone(),
                    });
                }
            }
            ws.extend(extra.iter());
            ws.sort_by_key(|w| hypr::workspace_order(w));
            let mut sections: Vec<Section> = ws
                .iter()
                .map(|w| {
                    let mut windows: Vec<usize> = (0..st.windows.len())
                        .filter(|&i| st.windows[i].workspace == w.name)
                        .collect();
                    // reading order of where they sit on the workspace
                    windows.sort_by_key(|&i| (st.windows[i].at.1, st.windows[i].at.0, i));
                    Section {
                        workspace: w.name.clone(),
                        label: hypr::workspace_label(w),
                        active: w.name == m.active_ws || Some(&w.name) == m.special_ws.as_ref(),
                        windows,
                        out: SectionOut {
                            rect: Rect::default(),
                            label: Rect::default(),
                            tiles: vec![],
                        },
                    }
                })
                .collect();
            let ins: Vec<SectionIn> = sections
                .iter()
                .map(|s| SectionIn {
                    label_w: measure(&s.label),
                    aspects: s
                        .windows
                        .iter()
                        .map(|&i| {
                            let (w, h) = st.windows[i].size;
                            w as f64 / h.max(1) as f64
                        })
                        .collect(),
                })
                .collect();
            let (w, h) = sizes(mi).unwrap_or((m.w as f64, m.h as f64));
            for (s, o) in sections.iter_mut().zip(layout::layout(w, h, &ins, p)) {
                s.out = o;
            }
            MonScene {
                monitor: mi,
                sections,
            }
        })
        .collect()
}

/// The layout as JSON, for `--dump-layout` (tests/check.sh drives it on fixtures).
pub fn to_json(st: &State, scenes: &[MonScene]) -> serde_json::Value {
    let r = |r: &Rect| serde_json::json!([r.x, r.y, r.w, r.h]);
    serde_json::Value::Array(
        scenes
            .iter()
            .map(|m| {
                serde_json::json!({
                    "monitor": st.monitors[m.monitor].name,
                    "sections": m.sections.iter().map(|s| serde_json::json!({
                        "workspace": s.workspace,
                        "label": s.label,
                        "active": s.active,
                        "rect": r(&s.out.rect),
                        "windows": s.windows.iter().zip(&s.out.tiles).map(|(&i, t)| serde_json::json!({
                            "address": format!("{:#x}", st.windows[i].addr),
                            "class": st.windows[i].class,
                            "tile": r(t),
                        })).collect::<Vec<_>>(),
                    })).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_per_monitor() {
        let m = serde_json::from_str(include_str!("../tests/fixtures/monitors.json")).unwrap();
        let w = serde_json::from_str(include_str!("../tests/fixtures/workspaces.json")).unwrap();
        let c = serde_json::from_str(include_str!("../tests/fixtures/clients.json")).unwrap();
        let st = State::parse(&m, &w, &c);
        let sc = build(&st, &|_| None, &|s| s.len() as f64 * 8.0, &Default::default());
        let names = |i: usize| -> Vec<&str> {
            sc[i].sections.iter().map(|s| s.workspace.as_str()).collect()
        };
        assert_eq!(names(0), ["1", "3"]);
        assert_eq!(names(1), ["10", "mail", "special:scratch"]);
        // the shown workspaces are marked
        assert!(sc[0].sections[1].active && !sc[0].sections[0].active);
        assert!(sc[1].sections[0].active && sc[1].sections[2].active);
        // left before right on workspace 3
        let ws3: Vec<_> = sc[0].sections[1].windows.iter().map(|&i| st.windows[i].title.as_str()).collect();
        assert_eq!(ws3, ["left", "right"]);
    }
}
