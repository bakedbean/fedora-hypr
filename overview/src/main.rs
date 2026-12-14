//! fedora-hypr-overview: every window on every workspace, live, Mission-Control style.

mod hypr;
mod layout;
mod scene;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--dump-layout") {
        let dir = std::path::PathBuf::from(args.get(1).map(String::as_str).unwrap_or("."));
        let read = |f: &str| -> serde_json::Value {
            let s = std::fs::read_to_string(dir.join(f)).unwrap_or_else(|e| {
                eprintln!("{}: {e}", dir.join(f).display());
                std::process::exit(2)
            });
            serde_json::from_str(&s).unwrap_or_else(|e| {
                eprintln!("{f}: {e}");
                std::process::exit(2)
            })
        };
        let st = hypr::State::parse(&read("monitors.json"), &read("workspaces.json"), &read("clients.json"));
        let sc = scene::build(&st, &|_| None, &|s| s.len() as f64 * 8.0, &Default::default());
        println!("{}", serde_json::to_string_pretty(&scene::to_json(&st, &sc)).unwrap());
    }
}
